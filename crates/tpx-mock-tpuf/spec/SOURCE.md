# Source of `openapi.yml`

- Repository: https://github.com/turbopuffer/turbopuffer-openapi (MIT)
- Commit: `e5109a6a77e32743f99e131566bf43be8a568140` (2026-11-20)
- File: `openapi.yml`, copied byte for byte.

To move the pin, copy the file from a newer commit, update the commit above,
and run `cargo test -p tpx-mock-tpuf`: the route coverage test fails if the
spec gained a path the mock does not serve.
