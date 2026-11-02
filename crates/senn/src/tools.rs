//! Clients for the programs and services Senn drives: OpenTofu, the Tailscale API, the secrets backend, SSH.

pub mod http;
pub mod secrets;
pub mod ssh;
pub mod tailnet;
pub mod tofu;
