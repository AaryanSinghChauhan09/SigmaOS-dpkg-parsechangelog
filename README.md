# SigmaOS-dpkg-parsechangelog

> `dpkg-parsechangelog`-compatible Debian changelog parser

Parses `debian/changelog` — including its strict format rules — and emits
structured output as JSON or deb822 control format, for tooling that needs
version, urgency, and per-version metadata.

## Details

- **Kind:** binary + library (`sigmaos-dpkg-parsechangelog`)
- **Language:** Rust
- **Maturity:** Implemented — `cargo test` + a **38-case differential
  suite** vs `dpkg-parsechangelog 1.22.6ubuntu6.6` (38/38 PASS);
  `--distribution` filter covered at unit + CLI level;
  `tests/build-deb.sh` PASS (dpkg-deb pack + changelog parse)
- **License:** GPL-3.0-or-later

## Build & Test

```sh
cargo build --release
cargo test
cargo clippy -- -D warnings
cargo fmt --check
tests/build-deb.sh
```

## Usage

```sh
sigmaos-dpkg-parsechangelog [--format json|rfc822] [--show-field FIELD]
    [--count] [--offset N] [--since DATE] [--until DATE]
    [--from VERSION] [--to VERSION] [--reverse]
    [--file PATH] [--all]
sigmaos-dpkg-parsechangelog --version
```

Accepts gzipped/bz2/lzma changelog files and the standard `debian/changelog`
path by default.

## What's next

Remaining perl-hash-order edge cases in diagnostics — see
`COMPONENT.toml`.

## See Also

- [SigmaOS-dpkg-source](https://github.com/AaryanSinghChauhan09/SigmaOS-dpkg-source)
- [SigmaOS-dpkg-gencontrol](https://github.com/AaryanSinghChauhan09/SigmaOS-dpkg-gencontrol)
