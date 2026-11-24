# The mock resolver, `crates/tpx-mock-resolver`. `cargo xtask images
# mock-resolver` builds it on the host as a static musl binary and builds
# this image from a context holding only that binary, like the mock
# turbopuffer. It answers on /run/tpx/resolver.sock, which tests share with
# Envoy through a named volume, and counts calls on 9901. Tagged
# tpx-mock-resolver:dev.
FROM scratch
COPY tpx-mock-resolver /tpx-mock-resolver
EXPOSE 9901
ENTRYPOINT ["/tpx-mock-resolver"]
