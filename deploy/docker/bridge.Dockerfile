# The capture bridge, `crates/tpx-bridge`. `cargo xtask images bridge` builds
# it on the host as a static musl binary (librdkafka included, compiled with
# musl-gcc) and builds this image from a context holding only that binary.
# Tagged tpx-bridge:dev. Mount the config at /etc/tpx/bridge.json, or pass
# `--config <path>` as the command, and give the spool a volume at
# /var/lib/tpx-bridge.
FROM scratch
COPY tpx-bridge /tpx-bridge
EXPOSE 9090 9091 9092
ENTRYPOINT ["/tpx-bridge"]
CMD ["--config", "/etc/tpx/bridge.json"]
