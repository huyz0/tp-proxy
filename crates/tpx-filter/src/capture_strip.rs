//! What the bridge is sent of a write: the body as forwarded, less the
//! encryption member the filter inserted. A record never needs the
//! tenant's key name: replay resolves the tenant again, and the proxy
//! injects its key then (ADR 0032).
//!
//! The scanner inserts the member, followed by a comma when other members
//! follow, before the first token after the opening brace (`tpx_json`), so
//! the member is found by position and length alone: nothing on the
//! capture leg parses the body again.

/// Where the stripping of one body stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    /// Before the opening brace.
    Brace,
    /// After it, in whitespace.
    Space,
    /// Inside the member: this many of its bytes are still to drop.
    Member(usize),
    /// Just after the member: a comma here is the scanner's, and goes too.
    Comma,
    /// Past it: everything is sent.
    Done,
}

/// Removes the inserted member from the bytes a capture stream is sent.
/// It is fed the forwarded body in order, one chunk at a time.
#[derive(Debug, Clone)]
pub struct Strip {
    at: At,
    len: usize,
}

impl Strip {
    /// For a body into which the filter inserted a member of `inserted`
    /// bytes (without its comma); 0 for a body it left alone.
    #[must_use]
    pub const fn new(inserted: usize) -> Self {
        Self {
            at: if inserted == 0 { At::Done } else { At::Brace },
            len: inserted,
        }
    }

    /// The parts of `chunk` to send, in order: the bytes before the member
    /// and those after it, either possibly empty.
    pub fn keep<'a>(&mut self, chunk: &'a [u8]) -> [&'a [u8]; 2] {
        let (mut i, mut cut) = (0, None);
        while i < chunk.len() && self.at != At::Done {
            let b = chunk[i];
            match self.at {
                At::Brace => {
                    if b == b'{' {
                        self.at = At::Space;
                    }
                    i += 1;
                }
                At::Space if b.is_ascii_whitespace() => i += 1,
                At::Space => {
                    cut = Some(i);
                    self.at = At::Member(self.len);
                }
                At::Member(n) => {
                    let take = n.min(chunk.len() - i);
                    cut.get_or_insert(i);
                    i += take;
                    self.at = if take == n {
                        At::Comma
                    } else {
                        At::Member(n - take)
                    };
                }
                At::Comma => {
                    if b == b',' {
                        cut.get_or_insert(i);
                        i += 1;
                    }
                    self.at = At::Done;
                }
                At::Done => {}
            }
        }
        match cut {
            Some(from) => [&chunk[..from], &chunk[i..]],
            None => [chunk, &[]],
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use proptest::prelude::*;
    use tpx_json::{NoSources, Rules, Scanner};

    use super::*;

    const MEMBER: &[u8] = br#""encryption":{"mode":"customer-managed","key_name":"k"}"#;

    /// The body the scanner forwards for `client`, in the chunks given.
    fn forwarded(client: &[u8], at: &[usize]) -> Vec<Vec<u8>> {
        let mut s = Scanner::with(
            Arc::new(Rules::turbopuffer_write()),
            Some(MEMBER.to_vec().into()),
            NoSources,
        );
        let mut out = Vec::new();
        let mut from = 0;
        for &to in at.iter().chain([&client.len()]) {
            let to = to.clamp(from, client.len());
            out.push(s.feed(&client[from..to]).unwrap().bytes().to_vec());
            from = to;
        }
        s.finish().unwrap();
        out
    }

    fn stripped(chunks: &[Vec<u8>], len: usize) -> Vec<u8> {
        let mut s = Strip::new(len);
        chunks.iter().flat_map(|c| s.keep(c).concat()).collect()
    }

    #[test]
    fn the_client_body_comes_back_whatever_the_chunks() {
        for client in [
            &br#"{"upsert_rows":[{"id":1}]}"#[..],
            b"{}",
            b" \n{ \"a\" : 1 } ",
            b"{ }",
        ] {
            let whole = forwarded(client, &[]);
            assert!(whole.concat().windows(MEMBER.len()).any(|w| w == MEMBER));
            for at in [&[][..], &[1], &[1, 2, 3], &[3, 30, 31]] {
                let chunks = forwarded(client, at);
                assert_eq!(stripped(&chunks, MEMBER.len()), client, "{at:?}");
            }
            // Byte by byte, as forwarded.
            let one: Vec<Vec<u8>> = whole.concat().iter().map(|b| vec![*b]).collect();
            assert_eq!(stripped(&one, MEMBER.len()), client);
        }
    }

    #[test]
    fn a_body_with_nothing_inserted_is_sent_as_it_is() {
        let mut s = Strip::new(0);
        assert_eq!(s.keep(b"{\"a\":1}"), [&b"{\"a\":1}"[..], b""]);
    }

    proptest! {
        /// Any split of the forwarded body strips back to the client's.
        #[test]
        fn any_split_strips_back_to_the_clients_body(
            rows in 0usize..4,
            cuts in proptest::collection::vec(0usize..200, 0..6),
        ) {
            let rows: Vec<String> = (0..rows).map(|i| format!("{{\"id\":{i}}}")).collect();
            let client = format!("{{\"upsert_rows\":[{}]}}", rows.join(","));
            let whole = forwarded(client.as_bytes(), &[]).concat();
            let mut cuts = cuts;
            cuts.sort_unstable();
            let mut chunks = Vec::new();
            let mut from = 0;
            for c in cuts.into_iter().chain([whole.len()]) {
                let c = c.clamp(from, whole.len());
                chunks.push(whole[from..c].to_vec());
                from = c;
            }
            prop_assert_eq!(stripped(&chunks, MEMBER.len()), client.as_bytes());
        }
    }
}
