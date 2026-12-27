# Packaging — Debian-inspired QA & `.deb` publishing

> **Component:** `sigmaos-dpkg-parsechangelog` | **Suite:** `trixie` (`trixie-sigmaos` overlay) | **Inspiration:** Debian Policy, `dpkg`, `deb822`, `lintian`, `piuparts`

This page documents the Debian-inspired packaging and quality-assurance surface for `SigmaOS-dpkg-parsechangelog`. It is internal reference only: shipped code, CLI output, comments, and UI strings carry SigmaOS identity only (no upstream distro names).

## 1. Manifest as the control file

Debian packages declare their contract in `debian/control` (Package, Version, Section, Priority, Maintainer, Build-Depends, Depends, Description). SigmaOS expresses the equivalent contract in [`COMPONENT.toml`](../COMPONENT.toml):

| Debian `debian/control` field | SigmaOS equivalent | Location |
|-------------------------------|--------------------|----------|
| `Package` | `component.name` | `COMPONENT.toml` `[component]` |
| `Version` | `component.version` | `COMPONENT.toml` `[component]` |
| `Section` / `Priority` | `component.category` | `COMPONENT.toml` `[component]` |
| `Maintainer` | (project-level) | `AGENTS.md`, `CONTRIBUTING.md` |
| `Build-Depends` / `Depends` | `contract.depends_on` | `COMPONENT.toml` `[contract]` |
| `Description` | `component.description` | `COMPONENT.toml` `[component]` |
| Provides / capabilities | `contract.provides` | `COMPONENT.toml` `[contract]` |

Keep `COMPONENT.toml` truthful: `description` must not be a placeholder, and `provides`/`depends_on` must be accurate. When `[contract]` fields change, run `make verify` in `sigmaos-work/SigmaOS/`.

## 2. Changelog format (this component's domain)

`SigmaOS-dpkg-parsechangelog` parses Debian `debian/changelog` entries and emits JSON/deb822 output, differential-tested against `dpkg-parsechangelog 1.22.6`. The validation rules enforced by the `SigmaOS-changelog` `render_debian_changelog` path:

- Package: lowercase start, `a-z0-9`, `+-` `.` allowed after first char
- Version: `epoch:upstream-revision`, upstream starts with a digit
- Distribution: no `\n` `\r` `;`, alphanumeric `+-` `.` tokens
- Urgency: `low`, `medium`, `high`, `critical`, `emergency`
- Maintainer: `Name <email>` with `@` in email

## 3. QA inspired by lintian & piuparts

Debian `lintian` scans `.deb` packages for policy violations; `piuparts` tests install/upgrade/remove/purge in a clean rootfs. SigmaOS applies the same spirit:

- **Static checks:** `cargo clippy --all-targets --all-features -- -D warnings`, `cargo fmt --all -- --check`
- **Behavioral checks:** `cargo test` (AAA + FIRST, offline, no network)
- **Differential checks:** output compared byte-by-byte against `dpkg-parsechangelog 1.22.6` on real changelogs and edge cases (stdin, gzip, CRLF, malformed)

## 4. `.deb` publishing into `trixie-sigmaos`

Signed `.deb` publish into the `trixie-sigmaos` overlay via `SigmaOS-pkgs-deb/scripts/publish-deb.sh`. Installed-system verification on clean trixie: `apt install sigmaos-dpkg-parsechangelog`. Output is byte-identical to the Debian reference implementation on trixie.

Pin `trixie` (never floating `stable`); use `deb822` `.sources` with `Signed-By:` keyrings (never `apt-key`).

## 5. Reproducible builds

Export `SOURCE_DATE_EPOCH` and emit deterministic output so package-verification fixtures reproduce byte-for-byte. See [`Reproducible-Builds.md`](Reproducible-Builds.md).

## See also

- [Testing](Testing.md) — verification gate
- [Reproducible-Builds](Reproducible-Builds.md) — deterministic builds
- [Compatibility-Matrix](Compatibility-Matrix.md) — field-by-field Debian ↔ SigmaOS mapping
- [Regression-matrix](Regression-matrix.md) — regression results
- [Debian-Edition-And-Packaging-Guide](https://github.com/AaryanSinghChauhan09/SigmaOS.wiki/wiki/Debian-Edition-And-Packaging-Guide)