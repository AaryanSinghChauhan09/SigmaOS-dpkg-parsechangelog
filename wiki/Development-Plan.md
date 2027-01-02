# SigmaOS-dpkg-parsechangelog — Development Plan

> **Last Updated:** 2027-01-02 · **Domain:** Package Management & Distro Parity · **Maturity:** `Implemented`

## 1. Current State & Contract

- **Description:** dpkg-parsechangelog-compatible Debian changelog parser (JSON/deb822 output)
- **Language / Scope:** `Rust` (2 source files, 3596 non-empty LOC, 2 test files)
- **Provides:** `dpkg-parsechangelog`, `sigmaos-dpkg-parsechangelog`
- **Depends On:** None declared
- **Test Evidence:** cargo test 12/12; differential vs dpkg-parsechangelog 1.22.6: 14,088 comparisons byte-identical (2,348 real changelogs x 6 option sets) plus edge cases (stdin, gzip, CRLF, malformed). Known edges: `--distribution` is an intentional SigmaOS extension (upstream rejects it); non-UTF-8 changelog bodies emit U+FFFD vs raw-byte passthrough.

## 2. Open-Source OS Parity Benchmarks

External distributions are referenced strictly as engineering benchmarks; shipped `SigmaOS-dpkg-parsechangelog` code and docs remain 100% SigmaOS-branded (`GPL-3.0-or-later`).

- **Fleet Domain Benchmarks:** Arch pacman/libalpm + AUR, Debian trixie dpkg/apt/deb822/sbuild/lintian/piuparts/autopkgtest, LMDE/Mint apt-mint, NixOS declarative manifests, Fedora dnf, openSUSE zypper, FreeBSD pkg.
- **Debian / Stable Baseline:** Debian `trixie` `dpkg`, `apt` 3.0 EDSP, `deb822` `.sources` with `signed-by=`, `sbuild`, `piuparts`, `autopkgtest`, and `SOURCE_DATE_EPOCH`
- **Cross-Distro Inspiration:** Arch `pacman`/`libalpm`, Mint `mintupdate`/`apt-mint`, Fedora `dnf5`/`rpm-ostree`, Gentoo `portage`/`USE` flags, and CachyOS `x86-64-v3` repo tuning
- **Domain Engineering Rule:** Never use `apt-key` or floating `stable`; reject path traversal (`..`), enforce checksum/signature verification, and use atomic state updates.

## 3. Phased Development Roadmap

### Phase 1 — Active Milestone
- remaining perl-hash-order edge cases in diagnostics

### Phase 2 — Open-Source OS Parity & Hardening
- Verify lockfile/manifest/`deb822` parsing, checksum validation, and failure-path tests.
- Maintain CLI flag parity (`--dry-run`, `--arch`, `--json`, `-h/--help`).
- Keep `COMPONENT.toml` `[contract]` `provides`/`depends_on` synced with `SigmaOS/COMPONENTS.toml`.

### Phase 3 — Fleet Integration & Release Readiness
- Keep `COMPONENT.toml` (`provides`/`depends_on`) and `tools-sigmaos.sh` synced with `SigmaOS/COMPONENTS.toml`.
- Maintain AAA + FIRST unit and `tests/` CLI integration tests (including deterministic failure-path tests).
- Sync `STATUS.md`, `CHANGELOG.md`, and `wiki/` to `origin/main` and `<repo>.wiki.git`.

## 4. Verification Gate

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo build
cargo test
```

## 5. See Also

- [Home](Home.md)
- [README](../README.md) · [STATUS](../STATUS.md) · [COMPONENT.toml](../COMPONENT.toml)
- [Future Plan: Linux & BSD Parity](https://github.com/AaryanSinghChauhan09/SigmaOS/wiki/Future-Plan-Linux-and-BSD-Parity)
- [Competitor Parity & Gap Matrix](https://github.com/AaryanSinghChauhan09/SigmaOS/wiki/Competitor-Parity-And-Gap-Matrix)
