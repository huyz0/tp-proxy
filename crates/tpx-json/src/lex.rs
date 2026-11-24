//! Lexical pieces of the scanner: whitespace, the fast skip through nested
//! values, the strict grammar of a top-level number or literal, and the
//! container stack.

use memchr::memchr2;

/// Deepest nesting a value may reach. `serde_json` refuses past 128, so every
/// body it accepts is within this; turbopuffer is assumed to be at least as
/// strict.
pub const MAX_DEPTH: usize = 512;

/// JSON's four whitespace bytes.
pub(crate) const fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

const ONES: u64 = 0x0101_0101_0101_0101;
const HIGHS: u64 = 0x8080_8080_8080_8080;

/// A mask with the high bit set in the first byte of `v` that is zero. Only
/// the lowest set bit is exact; bits above it may be false.
const fn zero_bytes(v: u64) -> u64 {
    v.wrapping_sub(ONES) & !v & HIGHS
}

/// Whether `b` can matter inside a nested value: a quote or a bracket. Also
/// true for `Y`, `_`, `y` and DEL, which share the brackets' bit pattern; the
/// caller ignores those.
const fn maybe_structural(b: u8) -> bool {
    b == b'"' || b & 0xD9 == 0x59
}

/// Index of the first byte in `bytes` that may be structural inside a nested
/// value (see [`maybe_structural`]). Eight bytes at a time: number-heavy
/// rows hold one such byte every few hundred.
pub(crate) fn find_structural(bytes: &[u8]) -> Option<usize> {
    let mut words = bytes.chunks_exact(8);
    let mut base = 0;
    for w in &mut words {
        let x = word(w);
        let quotes = zero_bytes(x ^ (ONES * u64::from(b'"')));
        let brackets = zero_bytes((x & (ONES * 0xD9)) ^ (ONES * 0x59));
        let hits = quotes | brackets;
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

/// The little-endian word at `w`, which is exactly eight bytes.
fn word(w: &[u8]) -> u64 {
    let mut arr = [0u8; 8];
    arr.copy_from_slice(w);
    u64::from_le_bytes(arr)
}

/// Index of the first `"` or `\` in `bytes`. Most strings in a write are
/// short keys and ids, for which an inline eight-byte test beats the setup of
/// a vectorised search; past [`SHORT`] bytes the search takes over.
fn find_quote_or_backslash(bytes: &[u8]) -> Option<usize> {
    const SHORT: usize = 32;
    let head = &bytes[..bytes.len().min(SHORT)];
    let mut words = head.chunks_exact(8);
    let mut base = 0;
    for w in &mut words {
        let x = word(w);
        let hits =
            zero_bytes(x ^ (ONES * u64::from(b'"'))) | zero_bytes(x ^ (ONES * u64::from(b'\\')));
        if hits != 0 {
            return Some(base + (hits.trailing_zeros() / 8) as usize);
        }
        base += 8;
    }
    if let Some(i) = words
        .remainder()
        .iter()
        .position(|&b| b == b'"' || b == b'\\')
    {
        return Some(base + i);
    }
    memchr2(b'"', b'\\', &bytes[head.len()..]).map(|i| head.len() + i)
}

/// Where a top-level number or literal is in its grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scalar {
    /// After `-`: a digit must follow.
    Minus,
    /// After a leading `0`.
    Zero,
    /// In the integer digits.
    Int,
    /// After `.`: a digit must follow.
    Dot,
    /// In the fraction digits.
    Frac,
    /// After `e` or `E`.
    Exp,
    /// After the exponent's sign: a digit must follow.
    ExpSign,
    /// In the exponent digits.
    ExpDigits,
    /// Matched `pos` bytes of `true`, `false` or `null`.
    Literal(&'static [u8], u8),
}

/// What a byte does to a scalar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// The byte belongs to the scalar.
    More(Scalar),
    /// The scalar ended before this byte, which belongs to what follows.
    End,
    /// The scalar is malformed.
    Bad,
}

impl Scalar {
    /// The state after a value's first byte, or `None` if no scalar starts so.
    pub(crate) const fn start(b: u8) -> Option<Self> {
        Some(match b {
            b'-' => Self::Minus,
            b'0' => Self::Zero,
            b'1'..=b'9' => Self::Int,
            b't' => Self::Literal(b"true", 1),
            b'f' => Self::Literal(b"false", 1),
            b'n' => Self::Literal(b"null", 1),
            _ => return None,
        })
    }

    /// Whether the scalar may end here.
    pub(crate) const fn complete(self) -> bool {
        match self {
            Self::Zero | Self::Int | Self::Frac | Self::ExpDigits => true,
            Self::Literal(word, pos) => pos as usize == word.len(),
            Self::Minus | Self::Dot | Self::Exp | Self::ExpSign => false,
        }
    }

    /// Feed one byte.
    pub(crate) fn step(self, b: u8) -> Step {
        let next = match (self, b) {
            (Self::Literal(word, pos), _) if (pos as usize) < word.len() => {
                return if word[pos as usize] == b {
                    Step::More(Self::Literal(word, pos + 1))
                } else {
                    Step::Bad
                };
            }
            (Self::Minus, b'0') => Self::Zero,
            (Self::Minus | Self::Int, b'1'..=b'9') | (Self::Int, b'0') => Self::Int,
            (Self::Zero | Self::Int, b'.') => Self::Dot,
            (Self::Dot | Self::Frac, b'0'..=b'9') => Self::Frac,
            (Self::Zero | Self::Int | Self::Frac, b'e' | b'E') => Self::Exp,
            (Self::Exp, b'+' | b'-') => Self::ExpSign,
            (Self::Exp | Self::ExpSign | Self::ExpDigits, b'0'..=b'9') => Self::ExpDigits,
            _ if self.complete() => return Step::End,
            _ => return Step::Bad,
        };
        Step::More(next)
    }
}

/// The kinds of the open containers inside one top-level value, one bit per
/// level, so nesting costs no allocation.
#[derive(Debug, Clone)]
pub(crate) struct Stack {
    bits: [u64; MAX_DEPTH / 64],
    depth: usize,
}

impl Stack {
    pub(crate) const fn new() -> Self {
        Self {
            bits: [0; MAX_DEPTH / 64],
            depth: 0,
        }
    }

    pub(crate) const fn depth(&self) -> usize {
        self.depth
    }

    /// Open a container; `false` when it would exceed [`MAX_DEPTH`].
    pub(crate) fn push(&mut self, object: bool) -> bool {
        if self.depth == MAX_DEPTH {
            return false;
        }
        let (word, bit) = (self.depth / 64, self.depth % 64);
        if object {
            self.bits[word] |= 1 << bit;
        } else {
            self.bits[word] &= !(1 << bit);
        }
        self.depth += 1;
        true
    }

    /// Close a container; `false` when none is open or it is the other kind.
    pub(crate) fn pop(&mut self, object: bool) -> bool {
        let Some(top) = self.depth.checked_sub(1) else {
            return false;
        };
        let is_object = self.bits[top / 64] & (1 << (top % 64)) != 0;
        if is_object != object {
            return false;
        }
        self.depth = top;
        true
    }
}

/// Skip to the end of a string whose opening quote is already consumed.
/// `Ok` is the index after the closing quote; `Err` carries whether the
/// chunk ended just after a backslash.
pub(crate) fn skip_string(chunk: &[u8], mut i: usize, escape: bool) -> Result<usize, bool> {
    if escape {
        if i >= chunk.len() {
            return Err(true);
        }
        i += 1;
    }
    loop {
        match find_quote_or_backslash(chunk.get(i..).unwrap_or_default()) {
            None => return Err(false),
            Some(k) if chunk[i + k] == b'"' => return Ok(i + k + 1),
            Some(k) => {
                i += k + 2;
                if i > chunk.len() {
                    return Err(true);
                }
            }
        }
    }
}

/// Unescape a top-level key's raw bytes (without quotes) into `into`.
pub(crate) fn decode_key(raw: &[u8], into: &mut String) -> Result<(), &'static str> {
    into.clear();
    if raw.iter().all(|&b| b >= 0x20 && b != b'\\') {
        let s = std::str::from_utf8(raw).map_err(|_| "top-level key is not UTF-8")?;
        into.push_str(s);
        return Ok(());
    }
    let mut quoted = Vec::with_capacity(raw.len() + 2);
    quoted.push(b'"');
    quoted.extend_from_slice(raw);
    quoted.push(b'"');
    let s: String = serde_json::from_slice(&quoted).map_err(|_| "malformed top-level key")?;
    into.push_str(&s);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_quotes_and_backslashes_at_every_position() {
        for len in 0..80 {
            assert_eq!(find_quote_or_backslash(&vec![b'a'; len]), None);
            for at in 0..len {
                for b in *b"\"\\" {
                    let mut v = vec![b'['; len];
                    v[at] = b;
                    assert_eq!(
                        find_quote_or_backslash(&v),
                        Some(at),
                        "{b} at {at} of {len}"
                    );
                }
            }
        }
    }

    #[test]
    fn finds_quotes_and_brackets_at_every_position() {
        for len in 0..40 {
            for at in 0..len {
                for b in *b"\"[]{}" {
                    let mut v = vec![b'1'; len];
                    v[at] = b;
                    assert_eq!(find_structural(&v), Some(at), "{b} at {at} of {len}");
                }
            }
            let v = b"0123456789.,-+eE :truefalsnul\t\r\n".repeat(2);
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

    fn scalar(s: &[u8]) -> bool {
        let Some(mut st) = Scalar::start(s[0]) else {
            return false;
        };
        for &b in &s[1..] {
            match st.step(b) {
                Step::More(n) => st = n,
                Step::End | Step::Bad => return false,
            }
        }
        st.complete()
    }

    #[test]
    fn scalars_follow_the_json_grammar() {
        for ok in [
            "0", "-0", "7", "-12", "0.5", "1.25e10", "1E+2", "3e-7", "true", "false", "null",
        ] {
            assert!(scalar(ok.as_bytes()), "{ok}");
        }
        for bad in [
            "-", "01", "1.", ".5", "1e", "1e+", "+1", "tru", "truex", "nul", "nulL", "x", "1.e2",
            "--1",
        ] {
            assert!(!scalar(bad.as_bytes()), "{bad}");
        }
        assert_eq!(Scalar::Int.step(b','), Step::End);
        assert_eq!(Scalar::Literal(b"null", 4).step(b'}'), Step::End);
        assert_eq!(Scalar::Dot.step(b','), Step::Bad);
    }

    #[test]
    fn the_stack_matches_kinds_and_bounds_depth() {
        let mut s = Stack::new();
        assert!(!s.pop(true));
        for i in 0..MAX_DEPTH {
            assert!(s.push(i % 3 == 0));
        }
        assert!(!s.push(true));
        assert_eq!(s.depth(), MAX_DEPTH);
        for i in (0..MAX_DEPTH).rev() {
            assert!(!s.pop(i % 3 != 0), "wrong kind at {i}");
            assert!(s.pop(i % 3 == 0));
        }
        assert_eq!(s.depth(), 0);
    }
}
