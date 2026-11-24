# The ext_proc backend, `crates/tpx-extproc`. `cargo xtask images extproc`
# builds it on the host as a static musl binary and builds this image from a
# context holding only that binary, like the mocks. It serves Envoy's ext_proc
# filter on --socket (default /run/tpx/extproc.sock, shared with Envoy through
# a volume) and Prometheus text on --metrics-addr (default 0.0.0.0:9902).
# Tagged tpx-extproc:dev.
FROM scratch
# Scratch has no directories; WORKDIR makes the two a deployment (and the
# tests) copy the filter config and the credential files into.
WORKDIR /etc/envoy
WORKDIR /etc/tpx
WORKDIR /
COPY tpx-extproc /tpx-extproc
EXPOSE 9902
ENTRYPOINT ["/tpx-extproc"]
