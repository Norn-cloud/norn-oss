# norn-git-lake

Git storage codecs with an object storage adapter. Ring 1: depends on `norn-canonical` for manifest bytes and on no other Norn crate. See the [Rust API](src/lib.rs) and [tests](src/tests.rs).

- [hash](src/hash.rs): SHA-1 and SHA-256 object names, and the links between commits, trees and tags.
- [zlib](src/zlib.rs) and [pack](src/pack.rs): bounded decompression, pack v2 parsing, delta application and pack building. `PackLimits` bounds every parse.
- [pktline](src/pktline.rs): Smart HTTP packet lines, ref advertisement, and push and fetch messages.
- [manifest](src/manifest.rs): the canonical repository manifest and the push decision types.
- [store](src/store.rs): packs and manifests in an object store, with a memory cache that can be wiped at any time. A manifest changes only by compare-and-swap.

A pack read as a whole, as in compaction, is refused if it does not match the digest in its manifest. An object read on its own is checked against its object ID, not against the digest of the whole pack. `PushPolicyJudge` supplies the push decision. This crate carries it out and never reads or writes a cell.

## Features

`native` is on by default and adds the object storage adapter. Without it the crate holds only the codecs, performs no I/O and compiles for `wasm32-unknown-unknown`. [norn-cell-rivet](../norn-cell-rivet/README.md) uses it without `native` and brings its own storage.
