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
# The image build itself is not yet run in CI (spikes/p01-envoy/FINDINGS.md,
# "Image build"); the first step below prints the builder's glibc.
FROM envoyproxy/envoy:v1.37.0 AS build
RUN ldd --version | head -1
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates curl build-essential clang libclang-dev git \
    && rm -rf /var/lib/apt/lists/*
# Download first so a failed download fails the build (curl | sh would not).
RUN curl -sSf -o /tmp/rustup.sh https://sh.rustup.rs \
    && sh /tmp/rustup.sh -y --profile minimal --default-toolchain 1.97.0
ENV PATH=/root/.cargo/bin:$PATH
ARG CRATE=crates/tpx-module
ARG LIB=tpx_module
# The whole tree (`.dockerignore` drops target/ and .git): the module's
# path dependencies inherit fields from the root workspace manifest.
COPY . /src
WORKDIR /src/${CRATE}
RUN cargo build --release && cp target/release/lib${LIB}.so /lib${LIB}.so

FROM envoyproxy/envoy:v1.37.0
ARG LIB=tpx_module
COPY --from=build /lib${LIB}.so /usr/local/lib/lib${LIB}.so
ENV ENVOY_DYNAMIC_MODULES_SEARCH_PATH=/usr/local/lib
