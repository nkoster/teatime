# 0002. Bounded tagged binary frames

Phase 1 uses length-prefixed messages with explicit numeric tags and
fixed-width big-endian metadata. Terminal input stays binary and the display
payload stays UTF-8. Each decoder validates its fixed fields before allocation
or processing. Field positions and tags belong to the wire specification.

Postcard has a published compact Serde wire format, but the peers would still
need a pinned schema and a framing limit. Bincode has similar schema coupling
and its original project is unmaintained. Protocol Buffers adds independent
field evolution and good cross-language tooling at the cost of schema
generation and a larger dependency surface. JSON and a binary encoding for
terminal input would be convenient for inspection but add expansion and loose
numeric or schema conventions. The v1 schema is small enough for a fixed
encoding. Revisit this decision when structured terminal deltas require
more complex schema evolution. Handwritten parsing requires byte-level test
vectors and fuzz testing.

References: [Postcard specification](https://postcard.jamesmunns.com/wire-format),
[Bincode status](https://docs.rs/crate/bincode/latest/source/README.md),
[Protocol Buffers encoding](https://protobuf.dev/programming-guides/encoding/).
