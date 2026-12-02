//! 1Password, read through the `op` CLI.

use std::process::{Command, Stdio};

use crate::error::Error;
use crate::vault::Vault;

/// 1Password, read through the `op` CLI.
pub struct OnePassword;

impl Vault for OnePassword {
    /// Reads the secret with `op read --no-newline`.
    ///
    /// `op` gets no stdin, because stdin carries the request. Its stderr goes to the
    /// operator, so sign-in prompts and errors from `op` stay visible.
    ///
    /// - `reference`: the `op://` reference of the secret.
    ///
    /// Returns the value of the secret, without a final newline.
    fn read(&self, reference: &str) -> Result<String, Error> {
        let output = Command::new("op")
            .args(["read", "--no-newline", "--", reference]) // `--` ends the flags, so `op` never reads the reference as one.
            .stdin(Stdio::null())
            .stderr(Stdio::inherit())
            .output()
            .map_err(Error::OpMissing)?;

        if !output.status.success() {
            return Err(Error::OpFailed(reference.to_owned()));
        }

        String::from_utf8(output.stdout).map_err(|_| Error::NotUtf8(reference.to_owned()))
    }
}
