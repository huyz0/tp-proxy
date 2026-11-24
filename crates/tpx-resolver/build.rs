//! Generates the `tpx.resolver.v1` client and server from the frozen proto.
//! `protox` compiles it in Rust, so no `protoc` is needed on the build host.

use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?).join("../../proto");
    let file = root.join("tpx/resolver/v1/resolver.proto");
    println!("cargo:rerun-if-changed={}", file.display());
    let fds = protox::compile([&file], [&root])?;
    tonic_prost_build::configure()
        // Header values may hold bearer tokens. As `Bytes` they can be built
        // over an owner that zeroizes when the encoder lets go of it.
        .bytes(".tpx.resolver.v1.Header.value")
        // Sorted, so it moves into `Kms` without a copy.
        .btree_map(".tpx.resolver.v1.Kms.encryption_context")
        // These carry bearer tokens, API keys and CMEK key names. Their
        // `Debug` is written by hand in lib.rs and redacts them, so a
        // `{:?}` on any proto message cannot print a secret.
        .skip_debug([
            ".tpx.resolver.v1.Header",
            ".tpx.resolver.v1.Credential",
            ".tpx.resolver.v1.Credential.source",
            ".tpx.resolver.v1.Kms",
        ])
        .compile_fds(fds)?;
    Ok(())
}
