# myoxus-yrs

**Actively maintained, security-hardened Yrs `0.28.x` (Yjs v13) LTS fork** of
[Yrs](https://github.com/y-crdt/y-crdt), the Rust implementation of the
[Yjs](https://yjs.dev/) collaborative editing CRDT.

While upstream `y-crdt/y-crdt` has moved `main` to the breaking `0.30.0`
unified-node rewrite for Yjs v14, **`myoxus-yrs` continues to maintain,
harden, and backport fixes for the Yrs `0.28.x` / Yjs v13 line** needed by
production Rust servers, editors, and collaborative applications.

Built on upstream **Yrs 0.28.2**, `myoxus-yrs` ships ASan/Miri/fuzz-verified
memory-safety and DoS hardening, CRDT/Unicode bug fixes, backported open
upstream `0.28.x` PRs, and additive server-focused APIs (`DecodeLimits`,
zero-`Doc` `Update::summary()`, unconditionally `Send + Sync` `Update`, and
`Awareness` eviction). It keeps the Rust library name `yrs` (`use yrs::...`)
and is maintained by **Daniel Scharf** under the MIT license as an independent
project. The original Yrs authors are Kevin Jahns and Bartosz Sypytkowski.

## Why `myoxus-yrs` (`0.28.x` / Yjs v13 LTS)?

| Area | What `myoxus-yrs` provides | Compatibility impact |
| --- | --- | --- |
| Active `0.28.x` (Yjs v13) maintenance | Backports high-value open upstream `0.28.x` bug fixes and performance improvements that now conflict with upstream `0.30`, preserving original Git authorship and MIT attribution. | Retains the Yrs `0.28.x` / Yjs v13 wire and API line. |
| Memory-safety & iterative delete/GC hardening | Fixes 3 heap use-after-free bugs on adversarial updates (clock wrap/duplicate client sections, GC of deleted types with live children, cross-parent squashing / GC origins) and eliminates recursive stack overflow on 50,000-level nested deletions/GC. | Strictly rejects malformed duplicate client sections and clock-wrapping blocks; valid Yjs updates are unaffected. |
| Internal `unsafe` soundness & aliasing fixes | Removes aliasing UB in `Any::to_json`, `AtomicRef` (reimplemented on `arc_swap::ArcSwapOption` and `#[deprecated]`), `*Event` (`OnceCell`), `AcquireTransaction*` pinning, `Observer`, `UndoManager` (`Weak<Mutex<...>>`), `XmlHookRef` (`#[repr(transparent)]`), and `Doc` (`Send`/`Sync` gated behind `sync`). | SemVer-additive; `Doc` is `Send + Sync` when the `sync` feature is enabled. |
| Remote DoS hardening | Replaces identity `ClientHasher` with a per-process randomly keyed hasher; enforces `ClientID::try_new` bounds (`< 2^53`, or `<= u32::MAX` with `small-client`); caps initial `try_reserve` at 1024; hardens varints, `DecoderV2`, `IdMap`, `IdSet`, `JsonPath`, `Awareness`, and sync protocol; bounds `Any` depth (`512`) with iterative traversal/`drop_iterative`. | Rejects out-of-range client IDs, overlong varints, and overly nested untrusted `Any` payloads. |
| CRDT, Unicode & deterministic encoding fixes | Fixes `Text::apply_delta` formatting after deletions (`#785`), `UndoManager` squashed-redo origin tracing (`#757`), snapshot right-origin encoding (`#813`), clock-gap update/diff encoding & `has_missing_updates()` (`#712`), single-pass delete-range compaction (`#777`), emoji/non-BMP `YArray::to_json`, UTF-16 surrogate splitting (`#801`), V2 31-bit diff overflow, unsigned `> 2^31` clocks, `Update::merge` delete-set preservation, pending updates (`#780`, `#805`), `merge_updates` total order (`#797`, `#802`), `WeakLink` (`#781`), `UndoManager` (`#799`, `#674`), deterministic `Serialize for Any`, and canonical `StateVector::encode`. | Encoded `StateVector` and `Any` outputs are deterministic; existing wire encodings remain readable. |
| First-class `DecodeLimits` & zero-`Doc` `Update::summary()` | Enforces configurable limits (`max_depth`, `max_clients`, `max_blocks`, `max_delete_ranges`, `max_string_bytes`, `max_binary_bytes`, `max_any_entries`, `max_decoded_elements`, `reject_trailing_bytes`) and inspects updates without allocating a `Doc`. | Purely additive public API. |
| Unconditionally `Send + Sync` `Update` | Decouples unintegrated wire update blocks from live `Branch` observers and `Doc` handles so decoded `Update` values are `Send + Sync` even under `--no-default-features`. | Purely additive (`Update` gains `Send + Sync` unconditionally). |
| `Awareness` capacity & TTL eviction | Adds `with_max_clients` / `set_max_clients` / `evict_stale(max_age)` to bound client memory and reclaim stale disconnected tombstones. | Purely additive; uncapped by default. |
| Weak parent/subdocument ownership, `Any::BigInt(i64)`, sorted `Any::Map`, `compact_str` | Preserves all Myoxus fork features: cycle-free subdocument lifetimes, selective undo/redo clearing, tag 122 BigInt preservation, exact numeric bounds, and `compact_str` inline string storage. | Documented divergences from upstream `0.28.2` (`Any::BigInt(i64)`, `sync`-gated `Doc: Send + Sync`). |
| Rust Edition 2024, MSRV 1.95, zero-warning `// SAFETY:` hygiene | Compiles cleanly with `cargo clippy --all-targets --all-features -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc`, `#![deny(unsafe_op_in_unsafe_fn)]`, `#![warn(clippy::undocumented_unsafe_blocks)]`, and zero `cargo audit` advisories. | Requires Rust `1.95` or newer. |

[Detailed changes and tradeoffs](docs/CHANGES.md) explain the boundaries of each
change. [Upstream provenance](docs/UPSTREAM.md) records the exact release and
checksum. See [SECURITY.md](SECURITY.md) for vulnerability reporting and server
hardening guidance. This fork does not claim universal drop-in compatibility
with upstream Yrs; intentional API differences are documented in
[docs/CHANGES.md](docs/CHANGES.md).

## Upstream Yrs `0.28.x` PR & Issue Coverage

`myoxus-yrs` tracks known `0.28.x` security issues, bug reports, and open
upstream pull requests on [`y-crdt/y-crdt`](https://github.com/y-crdt/y-crdt).

### Directly ported upstream PRs (`0.28.4`, preserving original Git authorship)

| Upstream PR / Issue | Author(s) | Summary & `myoxus-yrs` notes |
| --- | --- | --- |
| [y-crdt/y-crdt#785](https://github.com/y-crdt/y-crdt/pull/785) ([issue #760](https://github.com/y-crdt/y-crdt/issues/760)) | [@oyobbeb](https://github.com/oyobbeb) (Yeongbin Jeong) | Fix `clean_format_gap` mutating live cursor attributes after deletion in `Text::apply_delta` (Yjs `cleanupFormattingGap` parity). |
| [y-crdt/y-crdt#757](https://github.com/y-crdt/y-crdt/pull/757) ([issue #756](https://github.com/y-crdt/y-crdt/issues/756)) | [@donaldheppner](https://github.com/donaldheppner) (Don Heppner) | Clamp squashed redone copy in `ItemPtr::redo` to `trace.len()` so redone list items keep the right left origin. |
| [y-crdt/y-crdt#813](https://github.com/y-crdt/y-crdt/pull/813) ([issue #696](https://github.com/y-crdt/y-crdt/issues/696)) | [@kerneltime](https://github.com/kerneltime) (Ritesh H Shukla), [@osazemeu](https://github.com/osazemeu) | Write `item.right_origin` when a snapshot slices a block (`ItemSlice::encode`), matching Yjs `splitItem` ordering (supersedes `0.28.3` flag-clearing workaround). |
| [y-crdt/y-crdt#712](https://github.com/y-crdt/y-crdt/pull/712) ([issue #673](https://github.com/y-crdt/y-crdt/issues/673)) | [@TiraO](https://github.com/TiraO) (Tira Odhner) | Encode blocks integrated past a client's clock gap in state diffs & transaction updates (omitting leading skips) and report skipped ranges in `ReadTxn::has_missing_updates()`. |
| [y-crdt/y-crdt#777](https://github.com/y-crdt/y-crdt/pull/777) | [@donaldheppner](https://github.com/donaldheppner) (Don Heppner) | Compact all deleted ranges of a client in one pass (`ClientBlockList::squash_deleted_ranges`), adapted to safe `split_at_mut` (zero `unsafe`) and checked GC `u32` spans. |

### Open upstream `0.28.x` PRs & issues already addressed in `0.28.3` and earlier

| Upstream PR / Issue | Author / Reporter | Included since | How addressed in `myoxus-yrs` |
| --- | --- | --- | --- |
| [y-crdt/y-crdt#821](https://github.com/y-crdt/y-crdt/pull/821) ([issue #749](https://github.com/y-crdt/y-crdt/issues/749)) | [@styris-ame](https://github.com/styris-ame), [@lancespeelmon](https://github.com/lancespeelmon) | `0.28.3` | Iterative `TransactionMut::delete` and `Item::gc`/`ItemContent::gc` (ASan-verified at 50,000 nesting levels on a 2 MiB stack). |
| [y-crdt/y-crdt#807](https://github.com/y-crdt/y-crdt/issues/807) | [@coolapso](https://github.com/coolapso) | `0.28.3` | Iterative `ItemContent::all_deleted()` check before `Item::gc` drops a `Box<Branch>` (ASan-verified). |
| [y-crdt/y-crdt#806](https://github.com/y-crdt/y-crdt/issues/806) | [@maxgrenderjones](https://github.com/maxgrenderjones) | `0.28.3` | Clock-wrap & duplicate client-section rejection, skip-only `BlockStore::push`, cross-parent squash & GC-origin parity, unsigned `> 2^31` clocks, plus weak `ParentLink` subdoc ownership. |
| [y-crdt/y-crdt#805](https://github.com/y-crdt/y-crdt/pull/805) | [@kerneltime](https://github.com/kerneltime) | `0.28.3` | Retries pending updates when merged/out-of-order updates fill clock gaps. |
| [y-crdt/y-crdt#802](https://github.com/y-crdt/y-crdt/pull/802) | [@kerneltime](https://github.com/kerneltime) | `0.28.3` | Rejects/drops empty delete-set ranges during decode and compaction. |
| [y-crdt/y-crdt#801](https://github.com/y-crdt/y-crdt/pull/801) | [@kerneltime](https://github.com/kerneltime) | `0.28.3` | Preserves exact byte length when splitting UTF-16 surrogate pairs. |
| [y-crdt/y-crdt#799](https://github.com/y-crdt/y-crdt/pull/799) | [@donaldheppner](https://github.com/donaldheppner) | `0.28.3` | Recreates undone/redone items in deterministic ID order in `UndoManager`. |
| [y-crdt/y-crdt#797](https://github.com/y-crdt/y-crdt/pull/797) | [@MauritsDescamps](https://github.com/MauritsDescamps) | `0.28.3` | Total ordering for `Item` vs `GC` blocks sharing an ID in `merge_updates`. |
| [y-crdt/y-crdt#787](https://github.com/y-crdt/y-crdt/pull/787) | [@satoren](https://github.com/satoren) | `0.28.3` | Comprehensive malformed-update/DoS decoder hardening + standalone 7-target `fuzz/` crate. |
| [y-crdt/y-crdt#783](https://github.com/y-crdt/y-crdt/pull/783) | [@dbridgford](https://github.com/dbridgford) | `0.28.3` | Decodes `ContentJSON` with exact `len` strings instead of `len + 1`. |
| [y-crdt/y-crdt#781](https://github.com/y-crdt/y-crdt/pull/781) | [@satoren](https://github.com/satoren) | `0.28.3` | Handles inverted `WeakLink` quote ranges (`end < start`) without panicking. |
| [y-crdt/y-crdt#716](https://github.com/y-crdt/y-crdt/pull/716) ([issue #820](https://github.com/y-crdt/y-crdt/issues/820)) | [@satoren](https://github.com/satoren), [@DiuDiu777](https://github.com/DiuDiu777) | `0.28.3` | Reimplemented `AtomicRef` safely over `arc_swap::ArcSwapOption` with `T: Send + Sync` and marked `#[deprecated]` (SemVer-preserving alternative to removal). |
| [y-crdt/y-crdt#684](https://github.com/y-crdt/y-crdt/pull/684) | [@adamteale](https://github.com/adamteale) | `0.28.3` | Rejects `clock + len` `u32` overflow in update decoding (`checked_add`). |
| [y-crdt/y-crdt#674](https://github.com/y-crdt/y-crdt/pull/674) | [@MadeByDouglas](https://github.com/MadeByDouglas) | `0.28.3` | Clamps redone items that merged with a neighbour so undo only removes the original length. |
| [y-crdt/y-crdt#664](https://github.com/y-crdt/y-crdt/pull/664) | [@davidbrochart](https://github.com/davidbrochart) | `0.28.0-myoxus.1` | Preserves lib0 BigInt tag `122` via `Any::BigInt(i64)` and exact integer/float boundary checks. |
| [y-crdt/y-crdt#648](https://github.com/y-crdt/y-crdt/pull/648) | [@petergaultney](https://github.com/petergaultney) | `0.28.3` | Clean binary search in `find_index` without underflow before the first block. |
| [y-crdt/y-crdt#728](https://github.com/y-crdt/y-crdt/pull/728) | [@superions](https://github.com/superions) *(upstreamed from this fork)* | `0.28.0-myoxus.1` | Selective `clear_undo` / `clear_redo` clearing (merged into upstream Yrs `0.28.1`). |

*Attribution note: Credits acknowledge the upstream contributors and reporters
whose work identified or solved these issues under the MIT license. Listing an
upstream contributor does not imply their endorsement of this fork.*

## Installation

The package name is `myoxus-yrs`; the Rust library name remains `yrs`, so existing
`use yrs::...` imports and the upstream examples can keep their names.

```toml
[dependencies]
yrs = { package = "myoxus-yrs", version = "0.28.4" }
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

- `0.28.4` — backports 5 open upstream `0.28.x` bug-fix & performance PRs (`#785`, `#757`, `#813`, `#712`, `#777`) with preserved Git authorship, Edition 2024 / zero-`unsafe` adaptations, and full upstream `0.28.x` PR/issue coverage documentation.
- [0.28.3](https://crates.io/crates/myoxus-yrs/0.28.3) — first stable SemVer release of `myoxus-yrs` (2026-12-27, based on Yrs 0.28.2): hardened memory safety, `unsafe` soundness, remote DoS protection, CRDT/Unicode correctness, `DecodeLimits`, `Update::summary()`, unconditional `Send + Sync` `Update`, `Awareness` eviction, Rust Edition 2024 / MSRV 1.95.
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

Upstream updates and open `0.28.x` PRs are reviewed individually against our
security/soundness invariants and qualified via CI (Linux/macOS/Windows feature
matrix, MSRV 1.95, `wasm32`, AddressSanitizer, Miri, Clippy, Rustdoc, and
`cargo audit`) before adoption. Maintainer activity follows Myoxus needs; there
is no promised release or support schedule.

## License and authorship

MIT, including the Myoxus adaptations and ported upstream PRs. See [LICENSE](LICENSE).

- Original Yrs: Kevin Jahns and Bartosz Sypytkowski.
- Myoxus adaptations and maintenance: **Daniel Scharf**, copyright 2026.
- Ported upstream PR contributors: credited individually in Git commit authorship, [CHANGELOG.md](CHANGELOG.md), and the coverage tables above.

The upstream copyright and permission notices remain intact. Test datasets
downloaded for qualification retain the attribution supplied with the datasets;
they are not bundled in the crate.
