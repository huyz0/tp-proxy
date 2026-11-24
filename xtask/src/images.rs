//! `xtask images <name>`: build the Docker images the Docker tiers run.
//!
//! - `module`: stock `envoyproxy/envoy:v1.37.0` plus `crates/tpx-module`
//!   (`deploy/docker/module.Dockerfile`, P01.1).
//! - `probe`: the same image around the P01 spike module, for re-running the
//!   P01 probes in an image rather than with the module mounted.
//!
//! The minifugu image arrives with P02.

use std::path::Path;

use crate::proc::{Outcome, on_path, run};

/// One buildable image: where its crate lives, the `.so` stem it produces,
/// and the tag it gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Image {
    pub name: &'static str,
    pub crate_dir: &'static str,
    pub lib: &'static str,
    pub tag: &'static str,
}

/// Every image `xtask images` can build.
pub const IMAGES: &[Image] = &[
    Image {
        name: "module",
        crate_dir: "crates/tpx-module",
        lib: "tpx_module",
        tag: "tpx-module:dev",
    },
    Image {
        name: "probe",
        crate_dir: "spikes/p01-envoy/module",
        lib: "tpx_p01_probe",
        tag: "tpx-p01-probe:dev",
    },
];

const DOCKERFILE: &str = "deploy/docker/module.Dockerfile";

/// The `docker build` arguments for `image`, run from the repository root.
pub fn build_args(image: &Image) -> Vec<String> {
    vec![
        "build".into(),
        "-f".into(),
        DOCKERFILE.into(),
        "--build-arg".into(),
        format!("CRATE={}", image.crate_dir),
        "--build-arg".into(),
        format!("LIB={}", image.lib),
        "-t".into(),
        image.tag.into(),
        ".".into(),
    ]
}

/// Look up an image by name, naming the valid ones (or the phase that adds
/// it) when the name is unknown.
pub fn find(name: &str) -> Result<&'static Image, String> {
    if name == "minifugu" {
        return Err("`images minifugu` is not built yet; it arrives in P02".into());
    }
    IMAGES.iter().find(|i| i.name == name).ok_or_else(|| {
        let names: Vec<_> = IMAGES.iter().map(|i| i.name).collect();
        format!(
            "unknown image `{name}`; expected one of: {}",
            names.join(", ")
        )
    })
}

/// `xtask images <name>`.
pub fn build(root: &Path, name: &str) -> Outcome {
    let image = find(name)?;
    if !root.join(image.crate_dir).join("Cargo.toml").is_file() {
        return Err(format!("{}/Cargo.toml is missing", image.crate_dir));
    }
    if !on_path("docker") {
        return Err("`images` needs `docker` on PATH".into());
    }
    let args = build_args(image);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run(root, "docker", &args, &[])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::testutil::write;

    #[test]
    fn module_image_builds_the_module_crate_from_the_repo_root() {
        let args = build_args(find("module").unwrap());
        assert_eq!(
            args,
            [
                "build",
                "-f",
                "deploy/docker/module.Dockerfile",
                "--build-arg",
                "CRATE=crates/tpx-module",
                "--build-arg",
                "LIB=tpx_module",
                "-t",
                "tpx-module:dev",
                "."
            ]
        );
        assert!(build_args(find("probe").unwrap()).contains(&"LIB=tpx_p01_probe".to_string()));
    }

    #[test]
    fn unknown_and_future_images_fail_with_a_reason() {
        assert!(find("minifugu").unwrap_err().contains("P02"));
        let err = find("nope").unwrap_err();
        assert!(err.contains("module, probe"), "{err}");
    }

    #[test]
    fn every_image_names_a_real_crate_and_the_dockerfile_exists() {
        let root = crate::proc::workspace_root();
        assert!(root.join(DOCKERFILE).is_file());
        for i in IMAGES {
            assert!(
                root.join(i.crate_dir).join("Cargo.toml").is_file(),
                "{}",
                i.crate_dir
            );
        }
    }

    #[test]
    fn build_refuses_a_missing_crate_before_calling_docker() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "README.md", "x");
        assert!(
            build(dir.path(), "module")
                .unwrap_err()
                .contains("Cargo.toml is missing")
        );
        assert!(build(dir.path(), "nope").is_err());
    }
}
