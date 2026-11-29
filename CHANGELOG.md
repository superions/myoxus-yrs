# Changelog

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
