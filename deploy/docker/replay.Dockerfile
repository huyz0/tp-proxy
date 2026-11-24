# The replayer, `crates/tpx-replay`. `cargo xtask images replay` builds it
# on the host as a static musl binary (librdkafka included, compiled with
# musl-gcc) and builds this image from a context holding only that binary.
# Tagged tpx-replay:dev. A job runs to its stop position and exits: mount
# its config at /etc/tpx/replay.json, or pass `--config <path>` (or
# `offsets --config <path>`) as the command. It needs read access to the
# claim-check store the bridge writes, and holds no turbopuffer key.
FROM scratch
# Scratch has no directories, and `docker cp` needs a file's parent.
WORKDIR /etc/tpx
COPY tpx-replay /tpx-replay
ENTRYPOINT ["/tpx-replay"]
CMD ["--config", "/etc/tpx/replay.json"]
