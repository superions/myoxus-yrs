# Changelog

## 0.28.3 (2026-12-27)

First stable SemVer release of `myoxus-yrs`, based on upstream `yrs 0.28.2` (SemVer-additive security hardening, `unsafe` soundness fixes, CRDT/Unicode correctness fixes, and standalone server features):

- **Memory safety & stack hardening (`YRS-01`):** Fix 3 heap use-after-free bugs on adversarial updates (clock wrap + duplicate client section + `BlockStore::push` skip-only invariant; `Item::gc` iterative `all_deleted()` check for deleted types with live children; `ItemPtr::try_squash` parent/parent_sub check and Yjs GC-origin parity). Convert `TransactionMut::delete` and `Item::gc`/`ItemContent::gc` to iterative traversal (verified on 50,000-level nested maps on a 2 MiB stack under AddressSanitizer).
- **Crate-internal `unsafe` soundness & aliasing UB (`YRS-02`):** Replace `Any::to_json` unsafe `as_mut_vec` append with safe UTF-8 writes; reimplement `AtomicRef` safely on `arc_swap::ArcSwapOption` with `T: Send + Sync` (and mark `#[deprecated]`); gate `Doc` `Send`/`Sync` behind `feature = "sync"`; fix `Doc::as_raw(&self)` and document `# Safety` on `Doc::from_raw`; migrate all 5 `*Event` structs from `UnsafeCell` to `std::cell::OnceCell`; remove unsound `impl Unpin` on `AcquireTransaction`/`AcquireTransactionMut`; add `#[repr(transparent)]` on `XmlHookRef`; synchronize `Observer::trigger` and `Branch` observer maps; migrate `UndoManager` from raw `AtomicPtr` to `Weak<Mutex<Inner<M>>>` with `BranchID` scopes and panic-safe `Drop`; make `BlockStore::get_item(&self)` read-only; use `split_at_mut` in `squash_left` and `test_utils`; delete dead `Update::next_target`.
- **Remote DoS hardening (`YRS-03`):** Replace identity `ClientHasher` with a per-process randomly keyed hasher; enforce `ClientID::try_new` bounds (`< 2^53`, or `<= u32::MAX` with `small-client`) across all decode boundaries; cap initial `try_reserve` at 1024; fix `varint.rs` shift/overlong/min-i64/32-bit bugs and `Cursor::read_exact` overflow; harden `DecoderV2` sub-decoders with checked arithmetic, EOF termination, surrogate-split checks, and a decoded-element budget (`DecoderV2::with_element_limit`); fix `IdMap`/`IdSet`/`ContentJSON`/pending-merge decode edge cases; bound `Any` decode depth (`512`) and use iterative `Any`/`Out`/`Xml*`/`JsonPath` traversal and `Any::drop_iterative`; fix `JsonPath` panics and harden `Awareness` & sync protocol framing/clocks/panic-safe observer dispatch.
- **CRDT correctness, Unicode, deterministic encoding & upstream backports (`YRS-04`):** Fix non-BMP/emoji `YArray::to_json` infinite loop, UTF-16 surrogate splitting (`#801`), `DiffAssembler::process`, `SplittableString::block_offset`, `ItemSlice::encode` `HAS_RIGHT_ORIGIN`, `EncoderV2` 31-bit diff overflow, unsigned `> 2^31` clock comparisons, `apply_delete` `Skip` ranges, clean binary search in `find_index`, `#780` pending updates, `#797`/`#802`/`#805` `merge_updates` total order and skip/overlap handling, `Update::merge` delete-set preservation, `#781` `WeakLink` bounds/unlinking, `#799`/`#674` undo/redo, deterministic `Serialize for Any`, sorted zero-filtered `StateVector::encode`, `StateVector::contains`, `StickyIndex::get_item`, `In::Doc`, `Doc::Prelim`, `Any::TryFrom` bounds, and `AnyDeserializer::deserialize_seq`.
- **Standalone server features (`YRS-07`, `YRS-08`, `YRS-09`):** Add `DecodeLimits` (`default()`, `unlimited()`, `reject_trailing_bytes`) with `Update::decode_v1_with_limits`, `Update::decode_v2_with_limits`, `Update::decode_with_limits`, `StateVector::decode_v1_with_limits`, `IdSet::decode_with_limits`, and zero-`Doc` `Update::summary()` / `UpdateSummary`. Decouple decoded `Update` wire blocks from live `Branch`/`Doc` handles so `Update` is unconditionally `Send + Sync` under all feature sets. Add `Awareness::with_max_clients` / `set_max_clients` / `evict_stale(max_age)`.
- **Edition 2024, MSRV 1.95, supply chain & CI (`YRS-05`, `YRS-09`):** Migrate to Rust Edition 2024 with `rust-version = "1.95"`, `#![deny(unsafe_op_in_unsafe_fn)]`, `#![warn(clippy::undocumented_unsafe_blocks)]`, `// SAFETY:` comments on every remaining `unsafe` block, and zero compiler/clippy/rustdoc warnings; relax `compact_str = "0.10"`; update `Cargo.lock` (`serde_json >= 1.0.157`, zero `cargo audit` advisories/warnings); register `benches/text_utf16.rs`; add `SECURITY.md`, `deny.toml`, standalone `fuzz/` crate, and expanded CI + scheduled audit workflows.

## 0.28.2-myoxus.1 (2026-11-29)

- Rebase onto published upstream `yrs 0.28.2` (commit `1c77e8b456828535ed7e71284cd43a14c5d9c237`, SHA-256 `66d201de14c6b37b866118d07877abb471f07959c2c6a5cfb0f94235944804d3`), incorporating upstream memory-safety and decoder fixes from 0.28.1 and 0.28.2 (including `Block::split` use-after-free fix, `BlockSet.exclude` cutoff fix, malformed update/v2 decoder security fixes, pending-update retry block-loss fix, snapshot splitting fix, and merged PR #728 selective undo/redo clearing).
- Retain the Myoxus parent/subdocument weak ownership graph, deterministic sorted `Any::Map` encoding, `Any::BigInt(i64)` / lib0 tag 122 preservation, exact integer/float boundary checks, and `compact_str` replacement for `smallstr`.

## 0.28.0-myoxus.1 — 2026-10-17

Initial standalone Myoxus fork based on Yrs 0.28.0.

- Break parent/subdocument ownership cycles while keeping orphan children usable.
- Preserve the other history stack during selective undo/redo clearing.
- Sort `Any::Map` keys during binary encoding.
- Preserve distinct BigInt values and reject inexact numeric boundary conversions.
- Replace `smallstr` with `compact_str` 0.10.0.
- Carry focused warning fixes without suppressing remaining diagnostics.
- Add the `myoxus-yrs` package identity, provenance, MIT attribution and standalone CI.

See [detailed changes](docs/CHANGES.md) for compatibility implications.
