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
}

/// Every tier, in the order `xtask e2e` runs them.
pub const TIERS: &[Tier] = &[
    Tier {
        name: "mocks",
        images: &["minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "mocks",
    },
    Tier {
        name: "read",
        images: &["module", "mock-resolver", "minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "read",
    },
    Tier {
        name: "perf",
        images: &["module", "mock-resolver", "minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "perf",
    },
    Tier {
        name: "write",
        images: &["module", "mock-resolver", "minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "write",
    },
    Tier {
        name: "isolation",
        images: &["module", "mock-resolver", "minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "isolation",
    },
    Tier {
        name: "extproc",
        images: &["extproc", "mock-resolver", "minifugu", "mock-tpuf"],
        package: "tpx-testkit",
        test: "extproc",
    },
    Tier {
        name: "capture",
        images: &[],
        package: "tpx-testkit",
        test: "capture",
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
        let args = [
            "test",
            "-p",
            tier.package,
            "--test",
            tier.test,
            "--",
            "--ignored",
        ];
        (env.cargo)(&args, backend.env()).map_err(|e| format!("e2e {}: {e}", tier.name))?;
        println!("e2e: tier {} passed ({backend:?})", tier.name);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn record<'a>(
        log: &'a RefCell<Vec<String>>,
    ) -> (
        impl Fn(&str) -> Outcome + 'a,
        impl Fn(&[&str], Envs<'_>) -> Outcome + 'a,
    ) {
        (
            move |i: &str| {
                log.borrow_mut().push(format!("image {i}"));
                Ok(())
            },
            move |a: &[&str], e: Envs<'_>| {
                let env: String = e.iter().map(|(k, v)| format!("{k}={v} ")).collect();
                log.borrow_mut().push(format!("{env}cargo {}", a.join(" ")));
                Ok(())
            },
        )
    }

    #[test]
    fn p02_ac7_without_docker_e2e_fails_before_running_anything() {
        let log = RefCell::new(Vec::new());
        let (image, cargo) = record(&log);
        let env = Env {
            docker: &|| Err("no `docker` on PATH".into()),
            image: &image,
            cargo: &cargo,
        };
        let err = run(&["mocks"], &env).unwrap_err();
        assert!(err.contains("Docker is not available"), "{err}");
        assert!(err.contains("no `docker` on PATH"), "{err}");
        assert!(err.contains("never pass without one"), "{err}");
        assert!(log.borrow().is_empty(), "ran {:?}", log.borrow());
    }

    #[test]
    fn a_tier_builds_its_images_then_runs_its_ignored_tests() {
        let log = RefCell::new(Vec::new());
        let (image, cargo) = record(&log);
        let env = Env {
            docker: &|| Ok(()),
            image: &image,
            cargo: &cargo,
        };
        run(&["mocks"], &env).unwrap();
        assert_eq!(
            *log.borrow(),
            [
                "image minifugu",
                "image mock-tpuf",
                "cargo test -p tpx-testkit --test mocks -- --ignored"
            ]
        );
        log.borrow_mut().clear();
        run(&["--no-build"], &env).unwrap();
        assert_eq!(log.borrow().len(), TIERS.len());
        assert!(log.borrow().iter().all(|l| l.starts_with("cargo")));
    }

    #[test]
    fn p11_ac1_the_shared_tiers_run_on_the_extproc_backend() {
        let log = RefCell::new(Vec::new());
        let (image, cargo) = record(&log);
        let env = Env {
            docker: &|| Ok(()),
            image: &image,
            cargo: &cargo,
        };
        run(&["read", "--backend", "extproc"], &env).unwrap();
        assert_eq!(
            *log.borrow(),
            [
                "image extproc",
                "image mock-resolver",
                "image minifugu",
                "image mock-tpuf",
                "TPX_BACKEND=extproc cargo test -p tpx-testkit --test read -- --ignored"
            ]
        );
        // With no tier named, only the tiers that run a data plane.
        log.borrow_mut().clear();
        run(&["--no-build", "--backend", "extproc"], &env).unwrap();
        let ran = log.borrow();
        assert!(ran.iter().all(|l| l.starts_with("TPX_BACKEND=extproc")));
        assert!(!ran.iter().any(|l| l.contains("--test mocks")), "{ran:?}");
        drop(ran);
        let err = run(&["--backend"], &env).unwrap_err();
        assert!(err.contains("needs a value"), "{err}");
        let err = run(&["--backend", "wasm"], &env).unwrap_err();
        assert!(err.contains("unknown backend `wasm`"), "{err}");
    }

    #[test]
    fn failures_and_unknown_tiers_are_reported() {
        let env = Env {
            docker: &|| Ok(()),
            image: &|_| Ok(()),
            cargo: &|_, _| Err("1 test failed".into()),
        };
        let err = run(&["capture"], &env).unwrap_err();
        assert_eq!(err, "e2e capture: 1 test failed");
        let err = run(&["nope"], &env).unwrap_err();
        assert!(
            err.contains("unknown tier `nope`")
                && err.contains("mocks, read, perf, write, isolation, extproc, capture"),
            "{err}"
        );
        let env = Env {
            docker: &|| Ok(()),
            image: &|i| Err(format!("{i} failed")),
            cargo: &|_, _| Ok(()),
        };
        assert_eq!(run(&["mocks"], &env).unwrap_err(), "minifugu failed");
    }

    #[test]
    fn every_tier_names_a_real_test_target_and_known_images() {
        let root = crate::proc::workspace_root();
        for t in TIERS {
            let file = root
                .join("crates")
                .join(t.package)
                .join("tests")
                .join(format!("{}.rs", t.test));
            assert!(file.is_file(), "{}", file.display());
            for i in t.images {
                assert!(
                    crate::images::find(i).is_ok()
                        || crate::images::SERVICES.iter().any(|s| s.name == *i),
                    "{i}"
                );
            }
        }
    }

    /// A tier whose target holds no ignored test would pass with nothing
    /// run, and one with an unignored test would need Docker in tier 1.
    #[test]
    fn every_tier_target_holds_only_ignored_tests_and_at_least_one() {
        let root = crate::proc::workspace_root();
        for t in TIERS {
            let file = root
                .join("crates")
                .join(t.package)
                .join("tests")
                .join(format!("{}.rs", t.test));
            let text = std::fs::read_to_string(&file).unwrap();
            let tests = text.matches("#[tokio::test").count() + text.matches("#[test]").count();
            let ignored = text.matches("#[ignore = \"docker").count();
            assert!(tests > 0, "{}: no tests", file.display());
            assert_eq!(
                tests,
                ignored,
                "{}: every test is a Docker test",
                file.display()
            );
        }
    }

    #[test]
    fn docker_probe_fails_cleanly_when_docker_is_missing_or_down() {
        // Whatever this machine has, the probe answers without panicking,
        // and a failure names its cause.
        if let Err(e) = docker_available(Path::new(".")) {
            assert!(!e.is_empty());
        }
    }
}
