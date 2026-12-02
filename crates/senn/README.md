# senn

The logic of [Senn](https://github.com/mrbandler/senn), Git-native infrastructure for single
operators, built on Nix and OpenTofu.

This crate is internal to Senn. The `senn` command is a thin layer over it, and its API can
change in any release. You probably want one of these instead:

- **The command:** install [`senn-cli`](https://crates.io/crates/senn-cli), or see the
  [install options](https://github.com/mrbandler/senn#install).
- **A secrets backend in Rust:** use [`senn-protocol`](https://crates.io/crates/senn-protocol).

## What is in it

| Module | What it does |
| --- | --- |
| `flow` | Loads a herd and runs `plan`, `apply` and `deploy`, one type per job. |
| `manifest` | The manifest that the herd flake writes for the CLI. |
| `tools` | The clients of the external tools: OpenTofu, Tailscale, SSH, secrets backend, HTTP. |
| `executor` | Runs the external tools, with a fake for tests. |
| `event` | Reports the steps of a run and how they end. |

Errors are typed, with `thiserror` and `miette::Diagnostic`. They name programs, hosts and
secret references, never secret values.

## License

Licensed under `MIT`. See [LICENSE](https://github.com/mrbandler/senn/blob/main/LICENSE).
