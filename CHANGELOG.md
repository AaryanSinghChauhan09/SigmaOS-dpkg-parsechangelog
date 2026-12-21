# Changelog

## Unreleased

### Added

- ship changelog.Debian.gz in .deb payload (2026-12-20, `a30017c`)
- dpkg-deb packaging for the SigmaOS Debian overlay (2026-12-19, `9621736`)
- add --distribution changelog filter (2026-12-19, `4c67ee7`)

### Fixed

- strip ELF payload and repair changelog test (2026-12-20, `2222d92`)
- reference common-licenses/GPL-3 in copyright (2026-12-20, `36f3bf6`)
- normalize --version to SigmaOS/GPLv3 and replace dummy test with AAA tests (2026-12-19, `305cab5`)
- faithful dpkg-parsechangelog port — verified byte-identical vs dpkg 1.22.6 (2026-12-09, `151815d`)

### Changed

- perl warn/$! fidelity — numeric warnings, errno exits, IoCtx handles (2026-12-15, `c3d0292`)
- fix verrevcmp to canonical dpkg algorithm (2026-12-09, `5ebec08`)
- dpkg-parsechangelog: terminate trailerless entries at next header (2026-12-09, `29f5ca8`)
- dpkg-parsechangelog-compatible Debian changelog parser (2026-12-09, `80daa3f`)
