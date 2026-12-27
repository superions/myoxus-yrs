# myoxus-yrs

A Myoxus-maintained fork of [Yrs](https://github.com/y-crdt/y-crdt), the Rust
implementation of the [Yjs](https://yjs.dev/) collaborative editing CRDT.

This fork starts from **Yrs 0.28.2** and adds security hardening, soundness
fixes, CRDT/Unicode bug fixes, and server-focused APIs needed by Myoxus for
untrusted collaborative sync, document lifetime, editing history, and persisted
data. It is maintained by **Daniel Scharf** and is an independent project. The
original Yrs authors are Kevin Jahns and Bartosz Sypytkowski.

## What changes, and why?

| Change | Benefit | Compatibility impact |
| --- | --- | --- |
| Memory-safety & iterative delete/GC hardening | Fixes 3 heap use-after-free bugs on adversarial updates (clock wrap/duplicate client sections, GC of deleted types with live children, cross-parent squashing / GC origins) and eliminates recursive stack overflow on 50,000-level nested deletions/GC. | Strictly rejects malformed duplicate client sections and clock-wrapping blocks; valid Yjs updates are unaffected. |
| Internal `unsafe` soundness & aliasing fixes | Removes aliasing UB in `Any::to_json`, `AtomicRef` (now backed by `arc_swap::ArcSwapOption` and deprecated), `*Event` (`OnceCell`), `AcquireTransaction*` pinning, `Observer`, `UndoManager` (`Weak<Mutex<...>>`), `XmlHookRef` (`#[repr(transparent)]`), and `Doc` (`Send`/`Sync` gated behind `sync`). | SemVer-additive; `Doc` is only `Send + Sync` when the `sync` feature is enabled. |
| Remote DoS hardening | Replaces identity `ClientHasher` with a per-process randomly keyed hasher; enforces `ClientID::try_new` bounds (`< 2^53`, or `<= u32::MAX` with `small-client`); caps initial `try_reserve` at 1024; fixes varint/V2/IdMap/IdSet/JsonPath/Awareness/Sync-protocol DoS bugs; bounds `Any` depth (`512`) and uses iterative serialization/traversal. | Rejects out-of-range client IDs, overlong varints, and overly nested untrusted `Any` payloads. |
| CRDT, Unicode & deterministic encoding fixes | Fixes emoji/non-BMP `YArray::to_json`, UTF-16 surrogate splitting (`#801`), `ItemSlice::encode`, V2 31-bit clock diff overflow, unsigned `> 2^31` clocks, `Update::merge` delete-set preservation, pending updates (`#780`), `merge_updates` total order (`#797`, `#802`, `#805`), `WeakLink` (`#781`), `UndoManager` (`#799`, `#674`), deterministic `Serialize for Any`, and canonical `StateVector::encode`. | Encoded `StateVector` and `Any` outputs are deterministic; existing wire encodings remain readable. |
| First-class `DecodeLimits` & zero-`Doc` `Update::summary()` | Enforces configurable limits (`max_depth`, `max_clients`, `max_blocks`, `max_delete_ranges`, `max_string_bytes`, `max_binary_bytes`, `max_any_entries`, `max_decoded_elements`, `reject_trailing_bytes`) and inspects updates without allocating a `Doc`. | Purely additive public API. |
| Unconditionally `Send + Sync` `Update` | Decouples unintegrated wire update blocks from live `Branch` observers and `Doc` handles so decoded `Update` values are `Send + Sync` even under `--no-default-features`. | Purely additive (`Update` gains `Send + Sync` unconditionally). |
| `Awareness` capacity & TTL eviction | Adds `with_max_clients` / `set_max_clients` / `evict_stale(max_age)` to bound client memory and reclaim stale disconnected tombstones. | Purely additive; uncapped by default. |
| Weak parent/subdocument ownership, `Any::BigInt(i64)`, sorted `Any::Map`, `compact_str` | Preserves all Myoxus fork features: cycle-free subdocument lifetimes, selective undo/redo clearing, tag 122 BigInt preservation, exact numeric bounds, and `compact_str` inline string storage. | Retained from `0.28.2-myoxus.1`. |
| Rust Edition 2024, MSRV 1.95, zero-warning `// SAFETY:` hygiene | Compiles cleanly with `cargo clippy --all-targets --all-features -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc`, `#![deny(unsafe_op_in_unsafe_fn)]`, and documented `// SAFETY:` proofs on every remaining `unsafe` block. | Requires Rust `1.95` or newer. |

[Detailed changes and tradeoffs](docs/CHANGES.md) explain the boundaries of each
change. [Upstream provenance](docs/UPSTREAM.md) records the exact release and
checksum. See [SECURITY.md](SECURITY.md) for vulnerability reporting and server
hardening guidance. This fork does not claim universal drop-in compatibility
with Yrs.

## Installation

The package name is `myoxus-yrs`; the Rust library name remains `yrs`, so existing
`use yrs::...` imports and the upstream examples can keep their names.

```toml
[dependencies]
yrs = { package = "myoxus-yrs", version = "0.28.3" }
```

Commit `Cargo.lock` for reproducible application builds. Unreleased changes can
be selected from this GitHub repository with Cargo's `git` and exact `rev`
options. A different package name does not automatically replace transitive
dependencies on upstream `yrs`; both packages can otherwise coexist with
distinct Rust types.

```rust
use yrs::{DecodeLimits, Doc, GetString, StateVector, Text, Transact, Update};

let doc = Doc::new();
let text = doc.get_or_insert_text("body");
text.insert(&mut doc.transact_mut(), 0, "Hello from Myoxus");

let bytes = doc.transact().encode_state_as_update_v1(&StateVector::default());
let limits = DecodeLimits::default().with_reject_trailing_bytes(true);
let update = Update::decode_v1_with_limits(&bytes, &limits).unwrap();
assert_eq!(update.summary().item_count, 1);
assert_eq!(text.get_string(&doc.transact()), "Hello from Myoxus");
```

Release history (see [release and registry notes](docs/RELEASING.md) and
[CHANGELOG.md](CHANGELOG.md)):

- `0.28.3` — first stable SemVer release of `myoxus-yrs`, based on upstream Yrs 0.28.2: hardened security, soundness, CRDT correctness, `DecodeLimits`, `Update::summary()`, unconditional `Send + Sync` `Update`, `Awareness` eviction, Rust Edition 2024 / MSRV 1.95.
- [0.28.2-myoxus.1](https://crates.io/crates/myoxus-yrs/0.28.2-myoxus.1) — published on crates.io on 2026-11-29 (based on Yrs 0.28.2).
- [0.28.0-myoxus.1](https://crates.io/crates/myoxus-yrs/0.28.0-myoxus.1) — initial standalone Myoxus prerelease published on 2026-10-17 (based on Yrs 0.28.0).

## Features and API documentation

The inherited features are `sync`, `weak` and `small-client`; the default
feature set is empty. `small-client` selects 32-bit client identifiers for
older peers. Select it according to your existing peer/protocol requirements.
`sync` requires observer callbacks to be `Send + Sync` and makes `Doc` `Send + Sync`;
`weak` enables weak references and quotations. Decoded `Update` values are
unconditionally `Send + Sync` under all feature combinations.

Build local API documentation with `cargo doc --no-deps --all-features` (or read
the published docs on [docs.rs](https://docs.rs/myoxus-yrs/)).
Upstream documentation is useful background, but it does not describe all
fork-specific behavior.

## Development and maintenance

[Testing](docs/TESTING.md) covers the inherited tests, fork regressions,
security/soundness/DoS/correctness suites, standalone `fuzz/` targets, and
checksum-verified upstream datasets. Allocator probes are an explicit manual
diagnostic and are excluded from normal tests, including `--all-features`.

Upstream updates must be reviewed against the documented changes and qualified
before adoption. Changes that become unnecessary should be removed. Maintainer
activity follows Myoxus needs; there is no promised release or support schedule.

## License and authorship

MIT, including the Myoxus adaptations. See [LICENSE](LICENSE).

- Original Yrs: Kevin Jahns and Bartosz Sypytkowski.
- Myoxus adaptations and maintenance: **Daniel Scharf**, copyright 2026.

The upstream copyright and permission notices remain intact. Test datasets
downloaded for qualification retain the attribution supplied with the datasets;
they are not bundled in the crate.
