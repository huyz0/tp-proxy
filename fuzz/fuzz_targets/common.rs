//! Shared by the targets: turning fuzz bytes into a chunking.

/// Split `body` at the cut points the first bytes of `data` name. Returns the
/// chunks and the body. The first byte says how many cuts (up to 15) follow,
/// each as two bytes.
pub fn chunks(data: &[u8]) -> (Vec<&[u8]>, &[u8]) {
    let n = data.first().map_or(0, |b| usize::from(b & 0x0F));
    let header = (1 + 2 * n).min(data.len());
    let body = &data[header..];
    let mut cuts: Vec<usize> = data[1.min(data.len())..header]
        .chunks(2)
        .map(|c| usize::from(c[0]) << 8 | usize::from(*c.get(1).unwrap_or(&0)))
        .map(|c| c % (body.len() + 1))
        .collect();
    cuts.sort_unstable();
    let mut out = Vec::new();
    let mut at = 0;
    for c in cuts {
        out.push(&body[at..c]);
        at = c;
    }
    out.push(&body[at..]);
    (out, body)
}
