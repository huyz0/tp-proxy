# Mutation testing triage

`cargo xtask mutants` runs [cargo-mutants](https://mutants.rs) over the pure
crates (`tpx-core`, `tpx-route`, `tpx-json`, `tpx-cache`, `tpx-filter`),
nightly in `.github/workflows/nightly.yml`. A mutant that survives is a
change to the code that no test noticed. Each one either gets a test or a
bullet here saying why not, and the run fails on any survivor not listed.

A bullet holds the survivor's file and description in backticks, exactly as
`xtask mutants` prints it (line numbers are dropped so an edit above a
survivor does not untriage it), then the reason.

## How the first run went

The first full run (P12) left 70 survivors. These got tests instead of
bullets: hex digits in a captured body digest, a tenant id of exactly the
maximum length, distinct error messages, the encryption context's
contents, civil dates around centuries and leap days, each timestamp
separator on its own, a percent-encoded `prefix` key on list requests, a
namespace deep in a metadata array, a follower retrying after a
non-transport failure, and a slot dying at the very instant a full shard
makes room.

## Triaged survivors

Equivalent: bit operations on disjoint bits.

- `crates/tpx-core/src/capture/mod.rs: replace | with ^ in unhex` the high nibble is shifted clear of the low one, so `|` and `^` agree.
- `crates/tpx-route/src/list.rs: replace | with ^ in is_prefix_key` the same nibble join.
- `crates/tpx-json/src/lex.rs: replace | with ^ in find_structural` a byte cannot be both a quote and a bracket, so the lowest set bit, the only one read, is the same.
- `crates/tpx-json/src/lex.rs: replace | with ^ in find_quote_or_backslash` the same, for a quote and a backslash.
- `crates/tpx-cache/src/fingerprint.rs: replace | with ^ in put_len` the low seven bits never carry the continuation bit being set.
- `crates/tpx-cache/src/shard.rs: replace ^ with | in <impl Hasher for PassThroughHasher>::write` the state starts at zero and is folded once per key.
- `crates/tpx-cache/src/shard.rs: replace ^= with |= in <impl Hasher for PassThroughHasher>::write_u64` the same: one write onto zero.
- `crates/tpx-cache/src/shard.rs: replace <impl BuildHasher for PassThrough>::build_hasher -> PassThroughHasher with Default::default()` the hasher's default is the zero state it builds.

Equivalent: a hex digit that cannot appear in the one key matched.

- `crates/tpx-route/src/list.rs: delete match arm d @b'a'..= b'f' in hex` every byte of `prefix` is 0x6_ or 0x7_ with a decimal low digit, so a letter digit decodes to a byte that fails the match either way. The digit arm has its test.
- `crates/tpx-route/src/list.rs: delete match arm d @b'A'..= b'F' in hex` the same.
- `crates/tpx-route/src/list.rs: replace - with + in hex` on the letter arms, the same. On the digit arm `d + b'0'` keeps the digit's low nibble and adds a high nibble of 6, which the join absorbs for every byte of `prefix` (0x6_ and 0x7_), so `an_encoded_prefix_key_is_recognised_as_the_prefix` still passes; it is there for the behaviour, not the mutant.
- `crates/tpx-route/src/list.rs: replace - with / in hex` the letter arms, as above.
- `crates/tpx-route/src/list.rs: replace + with - in hex` the letter arms, as above.

Equivalent: a redundant check, the outcome decided by another.

- `crates/tpx-core/src/capture/time.rs: replace || with && in parse_rfc3339_millis` the remaining survivors are the month and day range checks, which the round trip through `civil` also enforces (`2026-13-01` and `2026-01-00` are refused by both).
- `crates/tpx-json/src/scanner/mod.rs: replace > with == in Scanner<M>::capture_key` the early cap only bounds what is buffered across chunks; the final `raw.len() > KEY_CAP` check refuses the same keys, which `a_long_key_is_refused_before_it_is_buffered` asserts at every split.
- `crates/tpx-json/src/scanner/mod.rs: replace > with >= in Scanner<M>::capture_key` the same.
- `crates/tpx-json/src/scanner/mod.rs: replace + with * in Scanner<M>::capture_key` the same.
- `crates/tpx-json/src/lex.rs: replace >= with < in decode_key` the fast path for keys without escapes; the slow path decodes them to the same string.
- `crates/tpx-cache/src/keys.rs: replace GrantKey::is_for -> bool with true` the namespace is already in the fingerprint the entry was found by; this guards a 64-bit hash collision.
- `crates/tpx-cache/src/keys.rs: replace <impl PartialEq for GrantKey>::eq -> bool with true` maps compare equality only after equal 64-bit prehashes, so it is reached only on a collision.
- `crates/tpx-cache/src/keys.rs: replace && with || in <impl PartialEq for GrantKey>::eq` the same.
- `crates/tpx-cache/src/keys.rs: replace <impl Hash for GrantKey>::hash with ()` the maps hash with `PassThrough`, which reads `prehash`, not `Hash`.
- `crates/tpx-cache/src/keys.rs: replace <impl Hash for FpKey>::hash with ()` the same.
- `crates/tpx-cache/src/keys.rs: replace <impl Prehashed for Arc<GrantKey>>::prehash -> u64 with 0` a constant hash puts every key in one bucket and one shard: slower, never wrong.
- `crates/tpx-cache/src/keys.rs: replace <impl Prehashed for Arc<GrantKey>>::prehash -> u64 with 1` the same.
- `crates/tpx-cache/src/keys.rs: replace <impl Prehashed for FpKey>::prehash -> u64 with 0` the same.
- `crates/tpx-cache/src/keys.rs: replace <impl Prehashed for FpKey>::prehash -> u64 with 1` the same.
- `crates/tpx-cache/src/stats.rs: replace > with >= in bump` adding zero is a no-op; the guard only skips the atomic.
- `crates/tpx-filter/src/body.rs: replace Pass::fail -> Self with Default::default()` the scanner keeps its error and returns it again from `finish`, so the request is still refused; the mutant only defers the refusal to the end of the body.

Equivalent: an error position or message, not the outcome.

- `crates/tpx-json/src/scanner/mod.rs: delete match arm (State::Start, _) in Scanner<M>::structural` the catch-all arm refuses the same bytes with another reason string.
- `crates/tpx-json/src/scanner/mod.rs: delete match arm (State::KeyNext, _) in Scanner<M>::structural` the same.
- `crates/tpx-json/src/scanner/mod.rs: delete match arm (State::Colon, _) in Scanner<M>::structural` the same.
- `crates/tpx-json/src/scanner/values.rs: replace - with + in Scanner<M>::nested` the byte offset in a nesting error's diagnostic, never shown to clients or used for control.
- `crates/tpx-json/src/scanner/values.rs: replace - with / in Scanner<M>::nested` the same.

Equivalent: an optimisation that leaves the bytes the same.

- `crates/tpx-json/src/emit.rs: replace match guard e == a with false in Emit::append` joining adjacent borrowed segments only saves a copy; the next arm copies both into the owned output, byte for byte the same.
- `crates/tpx-filter/src/headers.rs: replace + with * in RequestHeaders::from_pairs` a capacity hint.

Not worth a test.

- `crates/tpx-core/src/clock.rs: replace <impl Clock for SystemClock>::now -> Timestamp with Default::default()` the real clock is outside the pure crates' tests by rule (sans-I/O); the Docker tiers run it.
- `crates/tpx-core/src/secret.rs: replace <impl Drop for SecretString>::drop with ()` zeroising on drop cannot be observed without reading freed memory.
- `crates/tpx-core/src/secret.rs: replace <impl Drop for SecretBytes>::drop with ()` the same.
- `crates/tpx-json/src/rules.rs: replace * with +` the cap's own value: the tests are written against the constant, so they move with it. A change to it is a reviewed change to `rules.rs`.
- `crates/tpx-json/src/scanner/mod.rs: replace > with >= in Scanner<M>::hold` a value of exactly 64 KiB in a namespace-valued field is a boundary no real request reaches; the cap's purpose, refusing anything near it, is tested.
- `crates/tpx-cache/src/cache.rs: replace <impl std::fmt::Debug for Inner>::fmt -> std::fmt::Result with Ok(Default::default())` debug output only.
- `crates/tpx-cache/src/cache.rs: replace + with * in Cache::insert_since` the eviction metric's sum; which entries are evicted is tested, and the count is only reported.
- `crates/tpx-filter/src/body.rs: replace + with - in Pass::run` the head copy when a pass starts mid-slice with the scanner not suspended. A pass starts mid-slice only after a suspension, and such a pass starts suspended and takes the other branch.
- `crates/tpx-filter/src/filter.rs: replace Brain<R>::clock_now -> Timestamp with Default::default()` the filter tests' fake clock starts at the default instant and these reads time a body's source resolves for a metric; the cache's expiry runs on the cache's own clock, which is tested.
- `crates/tpx-filter/src/fake.rs: replace FakeActions::mark with ()` test fake bookkeeping.
- `crates/tpx-filter/src/fake.rs: replace += with *= in <impl EnvoyActions for FakeActions>::replace_request_body` test fake bookkeeping.
- `crates/tpx-filter/src/null.rs: replace <impl EnvoyActions for NullActions>::set_request_header with ()` the bench's null actions count edits for nothing but the bench.
- `crates/tpx-filter/src/null.rs: replace += with *= in <impl EnvoyActions for NullActions>::set_request_header` the same.
- `crates/tpx-filter/src/null.rs: replace <impl EnvoyActions for NullActions>::remove_request_header with ()` the same.
- `crates/tpx-filter/src/null.rs: replace += with *= in <impl EnvoyActions for NullActions>::remove_request_header` the same.
- `crates/tpx-filter/src/null.rs: replace <impl EnvoyActions for NullActions>::take_response_body -> Vec<u8> with vec![]` it already returns an empty body.
