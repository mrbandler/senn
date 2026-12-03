# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.0](https://github.com/mrbandler/senn/compare/v0.3.0...v0.4.0) - 2026-12-03

### <!-- 0 -->🚀 Features

- [**breaking**] clean up Tailscale devices on reinstall and destroy, and keep host keys in the herd ([#38](https://github.com/mrbandler/senn/pull/38))
- [**breaking**] run host pipelines in parallel, with live output and a log for every run ([#37](https://github.com/mrbandler/senn/pull/37))

### <!-- 1 -->🐛 Bug Fixes

- [**breaking**] harden ssh, secrets and output after a full review and live tests ([#40](https://github.com/mrbandler/senn/pull/40))

### <!-- 3 -->📚 Documentation

- update the AI disclosure in the README and the AI policy ([#43](https://github.com/mrbandler/senn/pull/43))

### <!-- 4 -->♻️ Refactoring

- [**breaking**] run every step as a job through an executor, and limit parallel hosts ([#39](https://github.com/mrbandler/senn/pull/39))

## [0.3.0](https://github.com/mrbandler/senn/compare/v0.2.0...v0.3.0) - 2026-10-29

### <!-- 0 -->🚀 Features

- *(template)* pin senn from FlakeHub ([#25](https://github.com/mrbandler/senn/pull/25))

### <!-- 3 -->📚 Documentation

- link the book and the API documentation ([#23](https://github.com/mrbandler/senn/pull/23))

## [0.2.0](https://github.com/mrbandler/senn/compare/v0.1.0...v0.2.0) - 2026-10-29

### <!-- 0 -->🚀 Features

- *(nix)* manage the tailnet policy and MagicDNS from the herd ([#19](https://github.com/mrbandler/senn/pull/19))

### <!-- 1 -->🐛 Bug Fixes

- boot Hetzner servers with UEFI and wait for the tailnet ([#21](https://github.com/mrbandler/senn/pull/21))
- *(nix)* drop x86_64-darwin, which nixpkgs no longer supports ([#18](https://github.com/mrbandler/senn/pull/18))

## [0.1.0](https://github.com/mrbandler/senn/compare/v0.0.0...v0.1.0) - 2026-10-28

### <!-- 0 -->🚀 Features

- *(cli)* add plan, apply and deploy with the 1Password secrets backend ([#13](https://github.com/mrbandler/senn/pull/13))
- *(nix)* host definitions with generated tofu config and deploy nodes ([#11](https://github.com/mrbandler/senn/pull/11))

### <!-- 3 -->📚 Documentation

- refresh the README and the community files ([#17](https://github.com/mrbandler/senn/pull/17))

### <!-- 4 -->♻️ Refactoring

- move the secrets backend protocol into its own crate ([#15](https://github.com/mrbandler/senn/pull/15))

### <!-- 7 -->👷 CI/CD

- release one version for the whole product ([#14](https://github.com/mrbandler/senn/pull/14))

### <!-- 8 -->🔧 Miscellaneous

- drop Windows support ([#16](https://github.com/mrbandler/senn/pull/16))
- start senn from rust-template ([#6](https://github.com/mrbandler/senn/pull/6))
