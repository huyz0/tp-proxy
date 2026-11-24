# P06 contracts

What P07 codes against. Everything is in `tpx-cache`.

## Fingerprints

```rust
pub trait HeaderSource { fn each_value(&self, name: &str, f: &mut dyn FnMut(&[u8])); }
impl HeaderSource for [Header];
impl HeaderSource for Vec<Header>;

pub fn fingerprint<H: HeaderSource + ?Sized>(
    namespace: Option<LogicalNamespaceRef<'_>>, names: &[Box<str>], headers: &H,
) -> Fingerprint;

pub const MAX_KEY_SETS: usize = 8;
```

The filter implements `HeaderSource` over Envoy's header map, giving every
value of a name in request order. Names are lowercased.
