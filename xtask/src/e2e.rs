//! `xtask e2e [tier] [--no-build] [--backend module|extproc]`: the Docker
//! tiers. Each tier is one `#[ignore]`d test target, run with `--ignored`
//! after building the images it needs. `--backend extproc` runs the same
//! targets against stock Envoy and the ext_proc service (P11): the stack
//! reads `TPX_BACKEND`, and the module image gives way to the service's. Without a working Docker daemon it fails before running
//! anything: a Docker tier that passes because nothing ran proves nothing
//! (P02-AC7).

use std::path::Path;

use crate::proc::{Outcome, capture, on_path};

/// One Docker tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tier {
    pub name: &'static str,
    /// Images built first, by `xtask images` name.
    pub images: &'static [&'static str],
    pub package: &'static str,
    /// The integration test target (`tests/<test>.rs`).
    pub test: &'static str,
    /// Extra libtest arguments after `--ignored`.
    pub libtest: &'static [&'static str],
}

/// Every tier, in the order `xtask e2e` runs them.
pub const TIERS: &[Tier] = &[
    Tier {
        name: "mocks",
        images: &["minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "mocks",
        libtest: &[],
    },
    Tier {
        name: "read",
        images: &["module", "mock-resolver", "minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "read",
        libtest: &[],
    },
    Tier {
        name: "perf",
        images: &["module", "mock-resolver", "minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "perf",
        // Its tests measure latency: run side by side on a shared host they
        // load each other's measurements.
        libtest: &["--test-threads=1"],
    },
    Tier {
        name: "write",
        images: &["module", "mock-resolver", "minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "write",
        libtest: &[],
    },
    Tier {
        name: "isolation",
        images: &["module", "mock-resolver", "minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "isolation",
        libtest: &[],
    },
    Tier {
        name: "extproc",
        images: &["extproc", "mock-resolver", "minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "extproc",
        libtest: &[],
    },
    Tier {
        name: "capture",
        images: &["module", "mock-resolver", "minifugu", "mock-tpuf", "bridge"],
        package: "tpx-testkit",
        test: "capture",
        libtest: &[],
    },
    Tier {
        name: "replay",
        images: &[
            "module",
            "mock-resolver",
            "minifugu",
            "mock-tpuf",
            "bridge",
            "replay",
        ],
        package: "tpx-testkit",
        test: "replay",
        libtest: &[],
    },
];

/// Environment variables for one command.
pub type Envs<'a> = &'a [(&'a str, &'a str)];

/// What `e2e` needs from the outside, so its decisions are testable.
pub struct Env<'a> {
    /// `Ok` when a Docker daemon answers.
    pub docker: &'a dyn Fn() -> Result<(), String>,
    /// Build one image by name.
    pub image: &'a dyn Fn(&str) -> Outcome,
    /// Run `cargo` with these arguments and environment variables.
    pub cargo: &'a dyn Fn(&[&str], Envs<'_>) -> Outcome,
}

/// Whether a Docker daemon answers `docker info`.
///
/// # Errors
///
/// No `docker` on `PATH`, or the daemon does not answer.
pub fn docker_available(root: &Path) -> Result<(), String> {
    if !on_path("docker") {
        return Err("no `docker` on PATH".into());
    }
    capture(root, "docker", &["info", "--format", "{{.ServerVersion}}"]).map(drop)
}

/// The data plane a run drives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Module,
    ExtProc,
}

impl Backend {
    fn parse(s: &str) -> Result<Self, String> {
        match s {
            "module" => Ok(Self::Module),
            "extproc" => Ok(Self::ExtProc),
            other => Err(format!(
                "e2e: unknown backend `{other}`; expected module or extproc"
            )),
        }
    }

    /// The image a tier names, for this backend.
    fn image(self, name: &'static str) -> &'static str {
        match (self, name) {
            (Self::ExtProc, "module") => "extproc",
            _ => name,
        }
    }

    fn env(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Module => &[],
            Self::ExtProc => &[("TPX_BACKEND", "extproc")],
        }
    }
}

/// What `args` select.
struct Selection {
    tiers: Vec<&'static Tier>,
    build: bool,
    backend: Backend,
}

fn select(args: &[&str]) -> Result<Selection, String> {
    let mut build = true;
    let mut backend = Backend::Module;
    let mut names = Vec::new();
    let mut it = args.iter().copied();
    while let Some(a) = it.next() {
        match a {
            "--no-build" => build = false,
            "--backend" => {
                let v = it
                    .next()
                    .ok_or("e2e: --backend needs a value: module or extproc")?;
                backend = Backend::parse(v)?;
            }
            n => names.push(n),
        }
    }
    if names.is_empty() {
        let tiers = TIERS
            .iter()
            .filter(|t| {
                backend == Backend::Module
                    || t.images.iter().any(|i| ["module", "extproc"].contains(i))
            })
            .collect();
        return Ok(Selection {
            tiers,
            build,
            backend,
        });
    }
    let mut tiers = Vec::new();
    for n in names {
        let tier = TIERS.iter().find(|t| t.name == n).ok_or_else(|| {
            let all: Vec<_> = TIERS.iter().map(|t| t.name).collect();
            format!(
                "e2e: unknown tier `{n}`; expected one of: {}",
                all.join(", ")
            )
        })?;
        tiers.push(tier);
    }
    Ok(Selection {
        tiers,
        build,
        backend,
    })
}

/// Run the selected tiers.
pub fn run(args: &[&str], env: &Env<'_>) -> Outcome {
    let Selection {
        tiers,
        build,
        backend,
    } = select(args)?;
    (env.docker)().map_err(|e| {
        format!(
            "e2e: Docker is not available ({e}). The Docker tiers need a running \
             Docker daemon and never pass without one; start Docker and rerun."
        )
    })?;
    for tier in tiers {
        if build {
            for image in tier.images {
                (env.image)(backend.image(image))?;
            }
        }
        let mut args = vec![
            "test",
            "-p",
            tier.package,
            "--test",
            tier.test,
            "--",
            "--ignored",
        ];
        args.extend_from_slice(tier.libtest);
        (env.cargo)(&args, backend.env()).map_err(|e| format!("e2e {}: {e}", tier.name))?;
        println!("e2e: tier {} passed ({backend:?})", tier.name);
    }
    Ok(())
}

#[cfg(test)]
#[path = "e2e_tests.rs"]
mod tests;
