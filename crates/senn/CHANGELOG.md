# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.0](https://github.com/mrbandler/senn/compare/senn-v0.3.0...senn-v0.4.0) - 2026-12-03

### <!-- 0 -->🚀 Features

- [**breaking**] clean up Tailscale devices on reinstall and destroy, and keep host keys in the herd ([#38](https://github.com/mrbandler/senn/pull/38))
- [**breaking**] run host pipelines in parallel, with live output and a log for every run ([#37](https://github.com/mrbandler/senn/pull/37))

### <!-- 1 -->🐛 Bug Fixes

- [**breaking**] keep deploy-rs from writing the herd's known hosts, and run every ssh tool through the ssh module ([#45](https://github.com/mrbandler/senn/pull/45))
- [**breaking**] harden ssh, secrets and output after a full review and live tests ([#40](https://github.com/mrbandler/senn/pull/40))

### <!-- 4 -->♻️ Refactoring

- [**breaking**] run every step as a job through an executor, and limit parallel hosts ([#39](https://github.com/mrbandler/senn/pull/39))

### <!-- 5 -->🧪 Testing

- decode ssh and curl calls in one place and share one fake Tailscale API ([#46](https://github.com/mrbandler/senn/pull/46))

## [0.3.0](https://github.com/mrbandler/senn/compare/senn-v0.2.0...senn-v0.3.0) - 2026-10-29

### <!-- 3 -->📚 Documentation

- add a README for each library crate ([#26](https://github.com/mrbandler/senn/pull/26))
- link the book and the API documentation ([#23](https://github.com/mrbandler/senn/pull/23))

## [0.2.0](https://github.com/mrbandler/senn/compare/senn-v0.1.0...senn-v0.2.0) - 2026-10-29

### <!-- 1 -->🐛 Bug Fixes

- boot Hetzner servers with UEFI and wait for the tailnet ([#21](https://github.com/mrbandler/senn/pull/21))

### <!-- 4 -->♻️ Refactoring

- [**breaking**] make the error and protocol action enums non_exhaustive ([#22](https://github.com/mrbandler/senn/pull/22))

## [0.1.0](https://github.com/mrbandler/senn/compare/senn-v0.0.0...senn-v0.1.0) - 2026-10-28

### <!-- 0 -->🚀 Features

- *(cli)* add plan, apply and deploy with the 1Password secrets backend ([#13](https://github.com/mrbandler/senn/pull/13))

### <!-- 3 -->📚 Documentation

- refresh the README and the community files ([#17](https://github.com/mrbandler/senn/pull/17))

### <!-- 4 -->♻️ Refactoring

- move the secrets backend protocol into its own crate ([#15](https://github.com/mrbandler/senn/pull/15))

### <!-- 8 -->🔧 Miscellaneous

- drop Windows support ([#16](https://github.com/mrbandler/senn/pull/16))
- start senn from rust-template ([#6](https://github.com/mrbandler/senn/pull/6))
