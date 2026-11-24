# P01.1: the module image. Stock envoyproxy/envoy:v1.37.0 plus the probe .so,
# found through ENVOY_DYNAMIC_MODULES_SEARCH_PATH. The SDK is pinned to the same
# Envoy tag (the ABI is checked at load), and bindgen needs libclang.
#
#   docker build -f spikes/p01-envoy/module.Dockerfile -t tpx-p01-probe spikes/p01-envoy
#
# P07 moves the production version to deploy/docker/module.Dockerfile.
#
# The build stage is the Envoy image itself (Ubuntu 22.04, glibc 2.35), so the
# .so never needs a newer glibc than the runtime has; a bookworm builder
# (glibc 2.36) can produce a module the stock image refuses to load.
FROM envoyproxy/envoy:v1.37.0 AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates curl build-essential clang libclang-dev git \
    && rm -rf /var/lib/apt/lists/*
# Download first so a failed download fails the build (curl | sh would not).
RUN curl -sSf -o /tmp/rustup.sh https://sh.rustup.rs \
    && sh /tmp/rustup.sh -y --profile minimal --default-toolchain 1.92.0
ENV PATH=/root/.cargo/bin:$PATH
WORKDIR /src
COPY module/Cargo.toml module/Cargo.lock ./
COPY module/src ./src
RUN cargo build --release

FROM envoyproxy/envoy:v1.37.0
COPY --from=build /src/target/release/libtpx_p01_probe.so /usr/local/lib/libtpx_p01_probe.so
ENV ENVOY_DYNAMIC_MODULES_SEARCH_PATH=/usr/local/lib
