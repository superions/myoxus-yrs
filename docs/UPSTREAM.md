# Upstream source and attribution

- Project: [Yrs / y-crdt](https://github.com/y-crdt/y-crdt).
- Base package: `yrs` 0.28.2.
- Published archive: <https://static.crates.io/crates/yrs/yrs-0.28.2.crate>.
- Archive SHA-256: `66d201de14c6b37b866118d07877abb471f07959c2c6a5cfb0f94235944804d3`.
- Commit recorded by the archive:
  `1c77e8b456828535ed7e71284cd43a14c5d9c237`.
- Original license: MIT.
- Original authors: Kevin Jahns and Bartosz Sypytkowski.
- Myoxus adaptations: Daniel Scharf, copyright 2026, also under MIT.

`upstream/yrs-0.28.2.toml` and `upstream/yrs-0.28.2-vcs.json` retain the
unmodified manifest and VCS record from the published package. They describe
the upstream baseline, not the current package identity.

The repository begins with a source-only import of that checksum-verified
archive, followed by the maintained library changes and standalone packaging.
It does not import the private Myoxus Git history. The original MIT notice was
retained from the previously vendored Yrs source because the 0.28.2 archive
does not include a license file. The original notice is preserved verbatim in
`upstream/LICENSE-yrs`; LICENSE uses standard MIT formatting with all three
copyright holders, including Daniel Scharf for the adaptations.

The additional test datasets are fetched from the exact upstream commit.
`upstream/test-assets.json` records each expected Git blob identifier, verified
by the fetcher before a downloaded file is used. Associated dataset attribution
is fetched with the datasets. These large files stay outside version control
and the published crate.

For each future upstream update, record the release archive checksum, review
the source delta, remove superseded fixes where supported by regressions, and
rerun the affected standalone tests. A new upstream release does not by itself
prove that a fork-specific fix is obsolete.
