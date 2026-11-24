# The mock turbopuffer server, `crates/tpx-mock-tpuf`. `cargo xtask images
# mock-tpuf` builds it on the host as a static musl binary and builds this
# image from a context holding only that binary, so the image build needs no
# network and no Rust toolchain. Tagged tpx-mock-tpuf:dev.
FROM scratch
COPY tpx-mock-tpuf /tpx-mock-tpuf
ENV MOCK_LISTEN=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["/tpx-mock-tpuf"]
