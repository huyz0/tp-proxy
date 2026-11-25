//! The search for the next byte that matters inside a nested value: a quote
//! or a bracket. Most of a large write is numbers inside nested values, so
//! this search is where a bulk write's scan spends its time.

pub(crate) const ONES: u64 = 0x0101_0101_0101_0101;
const HIGHS: u64 = 0x8080_8080_8080_8080;

/// A mask with the high bit set in the first byte of `v` that is zero. Only
/// the lowest set bit is exact; bits above it may be false.
pub(crate) const fn zero_bytes(v: u64) -> u64 {
    v.wrapping_sub(ONES) & !v & HIGHS
}

/// Whether `b` can matter inside a nested value: a quote or a bracket. Also
/// true for `Y`, `_`, `y` and DEL, which share the brackets' bit pattern; the
/// caller ignores those.
const fn maybe_structural(b: u8) -> bool {
    b == b'"' || b & 0xD9 == 0x59
}

/// Index of the first byte in `bytes` that may be structural inside a nested
/// value (see [`maybe_structural`]). The first [`NEAR`] bytes are searched
/// eight at a time, which is cheapest when the next quote or bracket is
/// close, as it is between keys. Past them, a run of numbers is skipped a
/// [`BLOCK`] at a time with [`any_structural`], which the compiler turns into
/// vector compares; a block that has a hit is searched eight at a time.
// The scanner calls this once per structural byte, and on string-heavy rows
// a call costs about as much as its own work: inlining it there is the
// difference between this and the plain eight-byte search on those rows
// (`scan_text_per_kib`). `#[inline]` alone leaves it out of line.
#[allow(clippy::inline_always)]
#[inline(always)]
pub(crate) fn find_structural(bytes: &[u8]) -> Option<usize> {
    let mut words = bytes.chunks_exact(8);
    let mut base = 0;
    for w in &mut words {
        let hits = structural_lanes(word(w));
        if hits != 0 {
            return Some(base + (hits.trailing_zeros() / 8) as usize);
        }
        base += 8;
        if base == NEAR {
            return bytes
                .get(NEAR..)
                .and_then(find_structural_far)
                .map(|i| NEAR + i);
        }
    }
    words
        .remainder()
        .iter()
        .position(|&b| maybe_structural(b))
        .map(|i| base + i)
}

/// [`find_structural`] past its first [`NEAR`] bytes, a [`BLOCK`] at a time.
/// Kept out of line so that the body inlined into the scanner's loop stays
/// the near search alone. The block loop relies on the compiler to
/// vectorise it, which no check holds directly: `scan_vectors_per_kib` in
/// the bench baseline is what shows it when it stops.
#[inline(never)]
fn find_structural_far(bytes: &[u8]) -> Option<usize> {
    let mut base = 0;
    let mut blocks = bytes.chunks_exact(BLOCK);
    for b in &mut blocks {
        if any_structural(b) {
            return find_structural_words(b).map(|i| base + i);
        }
        base += BLOCK;
    }
    find_structural_words(blocks.remainder()).map(|i| base + i)
}

/// Bytes searched eight at a time before the block search starts.
const NEAR: usize = 32;

/// Bytes the block search tests at once.
const BLOCK: usize = 32;

/// Whether any byte of `block` may be structural. Branch-free over the whole
/// block, so that it vectorises: a short-circuiting search would not.
fn any_structural(block: &[u8]) -> bool {
    block
        .iter()
        .fold(0u8, |acc, &b| acc | u8::from(maybe_structural(b)))
        != 0
}

/// As [`find_structural`], eight bytes at a time throughout.
#[inline]
fn find_structural_words(bytes: &[u8]) -> Option<usize> {
    let mut words = bytes.chunks_exact(8);
    let mut base = 0;
    for w in &mut words {
        let hits = structural_lanes(word(w));
        if hits != 0 {
            return Some(base + (hits.trailing_zeros() / 8) as usize);
        }
        base += 8;
    }
    words
        .remainder()
        .iter()
        .position(|&b| maybe_structural(b))
        .map(|i| base + i)
}

/// The high bit of the first lane of `x` that may be structural (see
/// [`zero_bytes`] for which lanes above it are exact).
const fn structural_lanes(x: u64) -> u64 {
    let quotes = zero_bytes(x ^ (ONES * b'"' as u64));
    let brackets = zero_bytes((x & (ONES * 0xD9)) ^ (ONES * 0x59));
    quotes | brackets
}

/// The little-endian word at `w`, which is exactly eight bytes.
pub(crate) fn word(w: &[u8]) -> u64 {
    let mut arr = [0u8; 8];
    arr.copy_from_slice(w);
    u64::from_le_bytes(arr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_quotes_and_brackets_at_every_position() {
        // Past the near words, through two blocks, into the remainder.
        for len in 0..(NEAR + 2 * BLOCK + 10) {
            for at in 0..len {
                for b in *b"\"[]{}" {
                    let mut v = vec![b'1'; len];
                    v[at] = b;
                    assert_eq!(find_structural(&v), Some(at), "{b} at {at} of {len}");
                }
            }
            let v = b"0123456789.,-+eE :truefalsnul\t\r\n".repeat(4);
            assert_eq!(find_structural(&v[..len.min(v.len())]), None);
        }
        for b in 0..=255u8 {
            let structural = matches!(b, b'"' | b'[' | b']' | b'{' | b'}');
            if structural {
                assert!(maybe_structural(b));
            } else if maybe_structural(b) {
                assert!(matches!(b, b'Y' | b'_' | b'y' | 0x7F), "{b}");
            }
        }
    }

    proptest::proptest! {
        /// The byte-at-a-time search is the specification: the word and
        /// block searches must find exactly the byte it finds, on bodies
        /// where hits are sparse (numbers) and dense (any byte).
        #[test]
        fn the_fast_search_finds_what_the_byte_search_finds(
            sparse in proptest::collection::vec(
                proptest::sample::select(b"0123456789.,-e \"[]{}".to_vec()), 0..400),
            gap in 0usize..300,
            any in proptest::collection::vec(proptest::num::u8::ANY, 0..200),
        ) {
            let mut numbers = vec![b'1'; gap];
            numbers.extend_from_slice(&sparse);
            for v in [&numbers, &sparse, &any] {
                for start in [0, 1, 7, 31, 33] {
                    let v = v.get(start..).unwrap_or_default();
                    let spec = v.iter().position(|&b| maybe_structural(b));
                    proptest::prop_assert_eq!(find_structural(v), spec);
                }
            }
        }
    }
}
