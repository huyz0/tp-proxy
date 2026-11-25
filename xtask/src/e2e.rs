//! `xtask e2e [tier] [--no-build] [--backend module|extproc] [--prove]`: the Docker
//! tiers. Each tier is one `#[ignore]`d test target, run with `--ignored`
//! after building the images it needs. `--backend extproc` runs the same
//! targets against stock Envoy and the ext_proc service (P11): the stack
//! reads `TPX_BACKEND`, and the module image gives way to the service's. Without a working Docker daemon it fails before running
//! anything: a Docker tier that passes because nothing ran proves nothing
//! (P02-AC7). `--prove` (P12) runs only each tier's `prove_*` tests, which
//! break a security property on purpose and assert its check fails; tiers
//! with none are skipped, and a run that found none fails.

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
    /// Build the test in release: its own speed is what is measured.
    pub release: bool,
}

/// Every tier, in the order `xtask e2e` runs them.
pub const TIERS: &[Tier] = &[
    Tier {
        name: "mocks",
        images: &["minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "mocks",
        libtest: &[],
        release: false,
    },
    Tier {
        name: "read",
        images: &["module", "mock-resolver", "minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "read",
        libtest: &[],
        release: false,
    },
    Tier {
        name: "perf",
        images: &["module", "mock-resolver", "minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "perf",
        // Its tests measure latency: run side by side on a shared host they
        // load each other's measurements.
        libtest: &["--test-threads=1"],
        release: false,
    },
    Tier {
        name: "write",
        images: &["module", "mock-resolver", "minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "write",
        libtest: &[],
        release: false,
    },
    Tier {
        name: "isolation",
        images: &["module", "mock-resolver", "minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "isolation",
        libtest: &[],
        release: false,
    },
    Tier {
        name: "extproc",
        images: &["extproc", "mock-resolver", "minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "extproc",
        libtest: &[],
        release: false,
    },
    Tier {
        name: "capture",
        images: &["module", "mock-resolver", "minifugu", "mock-tpuf", "bridge"],
        package: "tpx-testkit",
        test: "capture",
        libtest: &[],
        release: false,
    },
    // P12: the sweep, the cold-start storm and the soak. Each measures, so
    // one at a time.
    Tier {
        name: "scale",
        images: &["module", "mock-resolver", "minifugu", "mock-tpuf", "bridge"],
        package: "tpx-testkit",
        test: "scale",
        libtest: &["--test-threads=1"],
        release: false,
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
        release: false,
    },
    // P12-AC5: the Envoy configs the user guide links, served unchanged.
    Tier {
        name: "docs",
        images: &["module", "extproc", "mock-resolver", "mock-tpuf"],
        package: "tpx-testkit",
        test: "docs",
        libtest: &[],
        release: false,
    },
    // How many requests a second the module serves on a set of CPUs, and
    // write latency by body size. Measures and judges nothing: no gate
    // runs it. One test at a time.
    Tier {
        name: "capacity",
        images: &["module", "mock-resolver", "minifugu", "mock-tpuf", "bridge"],
        package: "tpx-testkit",
        test: "capacity",
        libtest: &["--test-threads=1"],
        release: true,
    },
];

/// Environment variables for one command.
pub type Envs<'a> = &'a [(&'a str, &'a str)];

/// Runs `cargo` and returns its standard output.
pub type Lister<'a> = dyn Fn(&[&str], Envs<'_>) -> Result<String, String> + 'a;

/// What `e2e` needs from the outside, so its decisions are testable.
pub struct Env<'a> {
    /// `Ok` when a Docker daemon answers.
    pub docker: &'a dyn Fn() -> Result<(), String>,
    /// Build one image by name.
    pub image: &'a dyn Fn(&str) -> Outcome,
    /// Run `cargo` with these arguments and environment variables.
    pub cargo: &'a dyn Fn(&[&str], Envs<'_>) -> Outcome,
    /// Run `cargo` and return its standard output (to list tests).
    pub list: &'a Lister<'a>,
}

/// The tests a libtest `--list` printed.
fn listed(out: &str) -> usize {
    out.lines().filter(|l| l.ends_with(": test")).count()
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
    prove: bool,
}

fn select(args: &[&str]) -> Result<Selection, String> {
    let mut build = true;
    let mut prove = false;
    let mut backend = Backend::Module;
    let mut names = Vec::new();
    let mut it = args.iter().copied();
    while let Some(a) = it.next() {
        match a {
            "--no-build" => build = false,
            "--prove" => prove = true,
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
            prove,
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
        prove,
    })
}

/// Run the selected tiers.
pub fn run(args: &[&str], env: &Env<'_>) -> Outcome {
    let Selection {
        tiers,
        build,
        backend,
        prove,
    } = select(args)?;
    (env.docker)().map_err(|e| {
        format!(
            "e2e: Docker is not available ({e}). The Docker tiers need a running \
             Docker daemon and never pass without one; start Docker and rerun."
        )
    })?;
    let mut proved = 0;
    for tier in tiers {
        let mut base = vec!["test"];
        if tier.release {
            base.push("--release");
        }
        base.extend(["-p", tier.package, "--test", tier.test, "--", "--ignored"]);
        if prove {
            let mut list = base.clone();
            list.extend(["--list", "prove_"]);
            let n = listed(&(env.list)(&list, backend.env())?);
            if n == 0 {
                println!("e2e: tier {} has no prove_ test, skipped", tier.name);
                continue;
            }
            proved += n;
        }
        if build {
            for image in tier.images {
                (env.image)(backend.image(image))?;
            }
        }
        let mut args = base.clone();
        args.extend_from_slice(tier.libtest);
        if prove {
            args.push("prove_");
        }
        (env.cargo)(&args, backend.env()).map_err(|e| format!("e2e {}: {e}", tier.name))?;
        println!("e2e: tier {} passed ({backend:?})", tier.name);
    }
    if prove && proved == 0 {
        return Err("e2e --prove: no tier has a prove_ test, so nothing was proved".into());
    }
    if prove {
        println!("e2e: {proved} prove_ test(s) passed: each check failed on its broken case");
    }
    Ok(())
}

#[cfg(test)]
#[path = "e2e_tests.rs"]
mod tests;
