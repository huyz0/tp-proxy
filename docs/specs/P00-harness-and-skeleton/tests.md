# P00 test plan

Every negative criterion is a test in `xtask` that builds the bad case in a
temp directory, so each check is seen failing.

| Criterion | Test |
| --- | --- |
| P00-AC1 | `commit_msg::tests::p00_ac1_setup_hooks_on_a_fresh_clone_installs_the_ci_hook`, plus the `ci` job, which runs the hook setup and `cargo xtask ci` on a fresh clone |
| P00-AC2 | `sansio::tests::p00_ac2_clock_or_socket_in_a_library_crate_fails_naming_the_file` |
| P00-AC3 | `arch::tests::p00_ac3_core_depending_on_route_fails` |
| P00-AC4 | `crypto::tests::p00_ac4_filter_depending_on_rustls_fails` (a local stand-in crate named `rustls`, so it runs offline) |
| P00-AC5 | `secrets::tests::p00_ac5_formatting_an_exposed_secret_fails` |
| P00-AC6 | `trace::tests::p00_ac6_untraced_acceptance_id_fails` |
| P00-AC7 | `tests_kept::tests::p00_ac7_removing_a_test_without_the_trailer_fails` (a temp git repository) |
| P00-AC8 | `commit_msg::tests::p00_ac8_commit_msg_hook_rejects_fix_stuff` |

Each check also has a `the_real_workspace_passes` test or a positive case, so
a check that fails on everything is caught too.

Not tested: the cargo wrappers in `xtask/src/ci.rs` (they only spawn cargo,
and every CI run exercises them), and `deny.toml`, which the `deny` CI job
runs.
