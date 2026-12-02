//! 1Password secrets backend of Senn, protocol 1 (see [`senn_protocol`]).
//!
//! Reads one request from stdin, fetches the secret with `op read` and writes the
//! response to stdout. Errors go to stderr as miette diagnostics and never contain a value.
//!
//! `op` is the 1Password CLI. The Nix package puts it on `PATH` after any `op` that is
//! already there, so a system wrapper (for example from NixOS `programs._1password`) wins.

mod error;
mod onepassword;
mod vault;

use std::io::Write;

use crate::error::Error;
use crate::onepassword::OnePassword;
use crate::vault::Vault;

/// Answers the request on stdin and writes the response to stdout.
fn main() -> miette::Result<()> {
    let input = std::io::read_to_string(std::io::stdin()).map_err(Error::Stdin)?;
    let output = OnePassword.answer(&input)?;

    std::io::stdout()
        .write_all(output.as_bytes())
        .map_err(Error::Stdout)?;

    Ok(())
}
