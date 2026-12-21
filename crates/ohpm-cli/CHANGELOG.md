# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.7.1](https://github.com/harmony-contrib/ohpm-rs/compare/ohpm-cli-v0.7.0...ohpm-cli-v0.7.1) - 2026-12-21

### Other

- Check locked dependencies against local advisories ([#25](https://github.com/harmony-contrib/ohpm-rs/pull/25))

- Require a matching lockfile for frozen installs ([#24](https://github.com/harmony-contrib/ohpm-rs/pull/24))

- Let callers restrict links to the selected module ([#34](https://github.com/harmony-contrib/ohpm-rs/pull/34))

- Report dependency progress and support cancellation ([#33](https://github.com/harmony-contrib/ohpm-rs/pull/33))

- Preview HAR entries and explain excluded files ([#31](https://github.com/harmony-contrib/ohpm-rs/pull/31))

- Search scoped package indexes by module and page ([#32](https://github.com/harmony-contrib/ohpm-rs/pull/32))

- Route HTTP and HTTPS through their configured proxies ([#23](https://github.com/harmony-contrib/ohpm-rs/pull/23))

- Reject edits only to parameterized dependencies ([#22](https://github.com/harmony-contrib/ohpm-rs/pull/22))

- Preserve JSON5 comments and formatting on dependency edits ([#21](https://github.com/harmony-contrib/ohpm-rs/pull/21))

- Preserve existing dependencies when adding packages ([#20](https://github.com/harmony-contrib/ohpm-rs/pull/20))

## [0.7.0](https://github.com/harmony-contrib/ohpm-rs/compare/ohpm-cli-v0.6.2...ohpm-cli-v0.7.0) - 2026-11-17

### Added

- *(native)* port cargo-ohrs into ohpm-rs and migrate the CLI to bpaf ([#11](https://github.com/harmony-contrib/ohpm-rs/pull/11))

- *(init)* scaffold har, hsp, and application projects ([#10](https://github.com/harmony-contrib/ohpm-rs/pull/10))

## [0.6.2](https://github.com/harmony-contrib/ohpm-rs/compare/ohpm-cli-v0.6.1...ohpm-cli-v0.6.2) - 2026-11-16

### Other

- publish prebuilt binaries for cargo-binstall ([#8](https://github.com/harmony-contrib/ohpm-rs/pull/8))

## [0.6.1](https://github.com/harmony-contrib/ohpm-rs/compare/ohpm-cli-v0.6.0...ohpm-cli-v0.6.1) - 2026-11-06

### Other

- add release-plz publishing workflow ([#6](https://github.com/harmony-contrib/ohpm-rs/pull/6))
