# minifugu, the keyless turbopuffer emulator (github.com/Symbolic-ai/minifugu),
# is published to crates.io but not as an image. It needs Rust 1.98, newer
# than the workspace toolchain, so it builds inside the Rust image rather than
# on the host. Built by `cargo xtask images minifugu` as tpx-minifugu:0.2.2.
#
# Base images come from mirror.gcr.io (Google's Docker Hub mirror): anonymous
# Docker Hub pulls hit rate limits on shared CI runners.
#
# Behind a TLS-intercepting proxy, `xtask images` passes the proxy's CA as the
# optional `cacert` build secret (TPX_BUILD_CA_CERT); without it the secret is
# absent and cargo uses the image's own trust store.
FROM mirror.gcr.io/library/rust:1.98.0-slim-bookworm AS build
RUN --mount=type=secret,id=cacert,required=false \
    if [ -f /run/secrets/cacert ]; then export CARGO_HTTP_CAINFO=/run/secrets/cacert; fi; \
    cargo install minifugu --locked --version 0.2.2 --root /out

FROM mirror.gcr.io/library/debian:bookworm-slim
COPY --from=build /out/bin/minifugu /usr/local/bin/minifugu
ENV MINIFUGU_LISTEN=0.0.0.0:8787
EXPOSE 8787
ENTRYPOINT ["/usr/local/bin/minifugu"]
