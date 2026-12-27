# Releases and crates.io

`myoxus-yrs` maintains the hardened Yrs `0.28.x` (Yjs v13) LTS line on top of
upstream Yrs 0.28.2 with memory-safety, `unsafe` soundness, remote DoS,
CRDT/Unicode correctness fixes, backported open upstream `0.28.x` PRs,
`DecodeLimits`, zero-`Doc` `Update::summary()`, unconditionally `Send + Sync`
`Update`, `Awareness` eviction, Rust Edition 2024 (MSRV 1.95), and zero-warning
`// SAFETY:` hygiene. Previous `-myoxus.1` versions were prereleases; starting
with `0.28.3`, `myoxus-yrs` uses standard SemVer releases while recording the
exact upstream Yrs lineage in `[package.metadata.myoxus]`. No registry upload is
performed by the test workflow.

Published releases:
- [0.28.4](https://crates.io/crates/myoxus-yrs/0.28.4)
  (2026-12-27, Yrs 0.28.2, commit `4c924a6980dfc9ae6c7f444457075138149f3471`,
  tag `v0.28.4`, SHA-256
  `5eb15d53b08cd2b7fccf163b101682abf530c34dd7a6f232d91b66c19c164ffc`).
- [0.28.3](https://crates.io/crates/myoxus-yrs/0.28.3)
  (2026-12-27, Yrs 0.28.2, commit `a9e2380d5b2800a6f33efb0e3ea1a629e85288a3`,
  tag `v0.28.3`, SHA-256
  `33062b0f09c6fd3016bf285837e5fdfd34cff2a7817c0948d4db44155845f498`).
- [0.28.2-myoxus.1](https://crates.io/crates/myoxus-yrs/0.28.2-myoxus.1)
  (2026-11-29, Yrs 0.28.2, commit `48df2df57e96656346b96ee139d992fdf49a591d`,
  tag `v0.28.2-myoxus.1`, SHA-256
  `042bcb247b8ec72c1050ddec7f5610949a3214c148d4f8e43b9f5d7f21b4980f`).
- [0.28.0-myoxus.1](https://crates.io/crates/myoxus-yrs/0.28.0-myoxus.1)
  (2026-10-17, Yrs 0.28.0, commit `e94cdc97212f719a2f4b2b8c1b8fee391c349ec8`,
  tag `v0.28.0-myoxus.1`, SHA-256
  `a58aeb8433e47a73bc37f84f9ef40db7fe9d1cd413cb0e70303677372eac8de2`).

## What registry publication adds

A crates.io release lets consumers install a versioned package through the
normal Cargo registry and discover it through Cargo search and crates.io.
docs.rs normally builds API documentation for published Rust packages.
Consumers can use:

```toml
[dependencies]
yrs = { package = "myoxus-yrs", version = "0.28.4" }
```

GitHub dependencies are already usable without a registry release. crates.io
adds distribution and discovery; it does not certify quality or compatibility,
and it does not automatically replace transitive dependencies on `yrs`.

## Publication requirements

Publishing needs an available crate name, a crates.io account with a verified
email address, and authorized registry credentials. Keep credentials outside
the repository.

Before upload, review the license, authors, package contents, changelog,
security advisories (`cargo audit` / `cargo deny`), and compatibility notes;
run the full feature/sanitizer/Miri/MSRV test matrix and
`cargo publish --dry-run --locked`. Publish only the exact reviewed commit
and create a matching version tag.

Published version contents cannot be replaced. A correction needs a new
version; yanking prevents new resolution of a bad version while preserving
existing lockfile builds. The registry has a limited deletion policy, so do
not treat an upload as a disposable draft.

Upstream-based version numbers describe lineage. They do not promise the same
API as upstream. Each release must state its Yrs baseline and the changes to
the previous Myoxus release. Check prerelease resolution behavior before
moving to a stable release or changing the version scheme.

References: [Cargo publishing](https://doc.rust-lang.org/cargo/reference/publishing.html),
[package aliases](https://doc.rust-lang.org/cargo/reference/specifying-dependencies.html#renaming-dependencies-in-cargotoml),
[docs.rs builds](https://docs.rs/about/builds).
