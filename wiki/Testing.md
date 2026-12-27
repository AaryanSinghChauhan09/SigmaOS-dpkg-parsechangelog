# Testing — autopkgtest/piuparts/sbuild-inspired verification

> **Component:** `sigmaos-dpkg-parsechangelog` | **Inspiration:** Debian `autopkgtest`, `piuparts`, `sbuild` | **Standard:** AAA + FIRST

This page documents the testing and verification standard for `SigmaOS-dpkg-parsechangelog`, inspired by Debian's clean-room package QA while preserving SigmaOS identity.

## 1. Test design standards (AAA + FIRST)

Every test is structured with explicit **Arrange / Act / Assert** phases and kept **Fast, Isolated, Repeatable, Self-validating, and Timely** (offline, no network, no `gh` calls).

- Test happy paths and negative/failure paths: malformed changelog, missing stdin, invalid flags, gzip/CRLF bodies, non-UTF-8 (U+FFFD replacement)
- Never add `todo!()`, `unimplemented!()`, or placeholder assertions; every check executes real implementation code
- No `unsafe` code (`#![forbid(unsafe_code)]` at crate root)
- No hardcoded secrets; read credentials from environment variables or `SigmaOS-secret-manager`

## 2. Verification gate (mandatory before commit)

Run on the final tree before committing or reporting pass:

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo build
cargo test
```

When `[contract]` (`provides` / `depends_on`) fields change, also run:

```sh
make verify   # in sigmaos-work/SigmaOS/
```

## 3. Debian-style test categories

| Category | Debian inspiration | SigmaOS equivalent |
|----------|-------------------|--------------------|
| **Isolated unit tests** | `autopkgtest` (package-level, isolated) | `tests/` + `#[cfg(test)]` modules in `src/` |
| **Install/remove/purge** | `piuparts` (clean rootfs lifecycle) | CLI input-validation tests (missing/invalid files, flags) |
| **Clean-room build** | `sbuild`/`pbuilder` (chroot build) | Release profile: `opt-level=3`, `lto=true`, `codegen-units=1` |
| **Regression watch** | Debian point-release CI | [`Regression-matrix.md`](Regression-matrix.md) |

## 4. Current test evidence

- `cargo test 12/12`; differential vs `dpkg-parsechangelog 1.22.6`: 14,088 comparisons byte-identical (2,348 real changelogs × 6 option sets) plus edge cases (stdin, gzip, CRLF, malformed)
- Known edges: `--distribution` is an intentional SigmaOS extension (upstream rejects it); non-UTF-8 changelog bodies emit U+FFFD vs raw-byte passthrough

## 5. Negative-path coverage (to extend)

- Malformed `debian/changelog` → parse error with non-zero exit code
- Missing input file → `Io` error with non-zero exit code
- Unknown flag → exit code 2 + usage

## See also

- [Packaging](Packaging.md) — QA & `.deb` publishing
- [Regression-matrix](Regression-matrix.md) — regression results
- [Security](Security.md) — security hygiene