# Reproducible builds — SOURCE_DATE_EPOCH & deterministic output

> **Component:** `sigmaos-dpkg-parsechangelog` | **Inspiration:** Debian Reproducible Builds, `SOURCE_DATE_EPOCH` | **Goal:** byte-identical output for deterministic package-verification fixtures

This page documents reproducible-build practices for `SigmaOS-dpkg-parsechangelog`, inspired by the Debian Reproducible Builds project while preserving SigmaOS identity.

## 1. Deterministic dates

Render all timestamps with `SOURCE_DATE_EPOCH`-aware date rendering. Do not embed `System::now()` or local wall-clock time in generated artifacts, changelogs, or reports. Given the same inputs and the same `SOURCE_DATE_EPOCH`, output must be byte-identical.

## 2. Deterministic build profile

`Cargo.toml` uses a release profile optimized for determinism:

```toml
[profile.release]
opt-level = 3
lto = true
codegen-units = 1
```

## 3. Offline-first, credential-free determinism

The tool takes changelog input as a file or stdin and makes no network or `gh` calls. Given the same changelog input and options, the JSON/deb822 output is deterministic — ideal for CI regression comparison and package-verification fixtures.

## 4. Verification

Rebuild from a clean checkout with `SOURCE_DATE_EPOCH` pinned and compare artifacts byte-for-byte against the reference build:

```sh
export SOURCE_DATE_EPOCH=1798387200
cargo build --release
# compare sha256 of artifacts against the reference build
```

Record results in `wiki/Regression-matrix.md` under the `reproducible` category.

## See also

- [Packaging](Packaging.md) — QA & `.deb` publishing
- [Testing](Testing.md) — verification gate
- [Regression-matrix](Regression-matrix.md) — regression results