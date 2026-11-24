# The module image: stock envoyproxy/envoy:v1.37.0 plus one dynamic-module .so,
# found through ENVOY_DYNAMIC_MODULES_SEARCH_PATH. The SDK is pinned to the same
# Envoy tag (the ABI is checked at load), and bindgen needs libclang (ADR 0001).
#
# Built by `cargo xtask images module` (crates/tpx-module, P07 onward) or
# `cargo xtask images probe` (the P01 spike), from the repository root:
#
#   docker build -f deploy/docker/module.Dockerfile \
#     --build-arg CRATE=crates/tpx-module --build-arg LIB=tpx_module -t tpx-module:dev .
#
# The build stage is the Envoy image itself (Ubuntu 22.04, glibc 2.35), so the
# .so never needs a newer glibc than the runtime has: a bookworm builder (glibc
# 2.36) can produce a module the stock image refuses to load (P01 findings).
# First built end to end in P07 (behind the sandbox's TLS proxy, through
# TPX_BUILD_CA_CERT); the first step below prints the builder's glibc.
FROM mirror.gcr.io/envoyproxy/envoy:v1.37.0 AS build
RUN ldd --version | head -1
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates curl build-essential clang libclang-dev git \
    && rm -rf /var/lib/apt/lists/*
# rustup-init straight from static.rust-lang.org (what sh.rustup.rs fetches),
# downloaded first so a failed download fails the build. Behind a
# TLS-intercepting proxy, `xtask images` supplies its CA as the optional
# `cacert` secret (TPX_BUILD_CA_CERT); it is absent otherwise.
RUN --mount=type=secret,id=cacert,required=false \
    if [ -f /run/secrets/cacert ]; then \
        export CURL_CA_BUNDLE=/run/secrets/cacert SSL_CERT_FILE=/run/secrets/cacert; fi; \
    curl -sSf -o /tmp/rustup-init \
        "https://static.rust-lang.org/rustup/dist/$(uname -m)-unknown-linux-gnu/rustup-init" \
    && chmod +x /tmp/rustup-init \
    && /tmp/rustup-init -y --profile minimal --default-toolchain 1.97.0
ENV PATH=/root/.cargo/bin:$PATH
ARG CRATE=crates/tpx-module
ARG LIB=tpx_module
# The whole tree (`.dockerignore` drops target/ and .git): the module's
# path dependencies inherit fields from the root workspace manifest.
COPY . /src
WORKDIR /src/${CRATE}
RUN --mount=type=secret,id=cacert,required=false \
    if [ -f /run/secrets/cacert ]; then export CARGO_HTTP_CAINFO=/run/secrets/cacert; fi; \
    cargo build --release && cp target/release/lib${LIB}.so /lib${LIB}.so

FROM mirror.gcr.io/envoyproxy/envoy:v1.37.0
ARG LIB=tpx_module
COPY --from=build /lib${LIB}.so /usr/local/lib/lib${LIB}.so
ENV ENVOY_DYNAMIC_MODULES_SEARCH_PATH=/usr/local/lib
