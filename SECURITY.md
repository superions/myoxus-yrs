# Security Policy

## Supported Versions

Security fixes are maintained for the current `myoxus-yrs` release line:

| Version | Supported |
| --- | --- |
| `0.28.3` | Yes |
| `0.28.2-myoxus.1` | Upgrade to `0.28.3` |
| `0.28.0-myoxus.1` | No |

## Reporting a Vulnerability

Please report security vulnerabilities privately via GitHub Security Advisories:

- <https://github.com/superions/myoxus-yrs/security/advisories/new>

Do **not** open public GitHub issues for suspected memory-safety bugs, undefined
behavior, remote denial-of-service inputs, or CRDT integrity issues.

When reporting an issue, please include:

- The affected `myoxus-yrs` version and enabled Cargo features (`sync`, `weak`, `small-client`).
- A minimal reproducer (for example, raw lib0 v1/v2 bytes or Rust test snippet).
- Observed impact (panic, OOM, stack overflow, sanitizer/Miri trace, or silent state divergence).

We aim to acknowledge reports within 5 business days and coordinate a fix and
release before public disclosure.

## Hardening Guidance for Servers

When decoding untrusted wire updates or state vectors over a network:

- Prefer `Update::decode_v1_with_limits`, `Update::decode_v2_with_limits`, and
  `StateVector::decode_v1_with_limits` with `DecodeLimits::default().with_reject_trailing_bytes(true)`
  (or tighter application-specific limits).
- Inspect incoming payloads with `Update::summary()` before allocating or
  mutating a live `Doc`.
- Configure `Awareness::with_max_clients` and periodically call
  `Awareness::evict_stale(max_age)` on long-lived collaborative servers.
