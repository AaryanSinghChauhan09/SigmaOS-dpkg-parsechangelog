# SigmaOS-dpkg-parsechangelog Component Wiki

dpkg-parsechangelog-compatible Debian changelog parser (JSON/deb822 output)

## Overview

SigmaOS-dpkg-parsechangelog is a SigmaOS component. **Language:** rust · **Tier:** 2 · **Stability:** beta

**Provides:** `dpkg-parsechangelog`, `sigmaos-dpkg-parsechangelog`

**Depends on:** (none)

**License:** GPL-3.0-or-later · **Maturity:** Implemented

**Test evidence:** cargo test 12/12; differential vs dpkg-parsechangelog 1.22.6: 14,088 comparisons byte-identical (2,348 real changelogs x 6 option sets) plus edge cases (stdin, gzip, CRLF, malformed). Known edges: `--distribution` is an intentional SigmaOS extension (upstream rejects it); non-UTF-8 changelog bodies emit U+FFFD vs raw-byte passthrough.

## Engineering principles

SigmaOS components follow fleet-wide rules: single responsibility,
fail-fast errors, secure defaults, SOLID/GRASP, DRY/KISS/YAGNI,
AAA + FIRST testing, SigmaOS identity only, GPL-3.0-or-later, and
`#![forbid(unsafe_code)]` outside kernel/driver modules.

## Development & verification

Run the build/test/lint gates before committing:

```sh
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

See `AGENTS.md` and `COMPONENT.toml` for the full contract and agent rules.

## Roadmap

**Next milestone:** remaining perl-hash-order edge cases in diagnostics

## See Also

- [Home](Home.md)
- [SigmaOS connector](https://github.com/AaryanSinghChauhan09/SigmaOS) — fleet registry and hub

---

*This page summarizes registry metadata; implementation details are established from the component repository's source, CI, and release evidence.*
