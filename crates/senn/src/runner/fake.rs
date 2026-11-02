//! Test double for [`Runner`]: records every command and answers with a closure.

use std::cell::RefCell;

use crate::error::Result;
use crate::event::Step;
use crate::runner::{Cmd, Output, Runner};

type Respond = Box<dyn Fn(&Cmd) -> Option<String>>;

/// A [`Runner`] that runs nothing.
pub struct Fake {
    calls: RefCell<Vec<Cmd>>,

    steps: RefCell<Vec<Step>>,

    respond: Respond,
}

impl Fake {
    /// `respond` returns `Some(stdout)` for exit code 0, `None` for exit code 1.
    pub fn new(respond: impl Fn(&Cmd) -> Option<String> + 'static) -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            steps: RefCell::new(Vec::new()),
            respond: Box::new(respond),
        }
    }

    /// The step of each command so far, in order.
    pub fn steps(&self) -> Vec<Step> {
        self.steps.borrow().clone()
    }

    /// All commands so far, in order.
    pub fn calls(&self) -> Vec<Cmd> {
        self.calls.borrow().clone()
    }

    /// The programs of all commands so far, in order.
    pub fn programs(&self) -> Vec<String> {
        self.calls
            .borrow()
            .iter()
            .map(|c| c.program.clone())
            .collect()
    }
}

#[allow(clippy::unused_async_trait_impl, reason = "a fake answers at once")]
impl Runner for Fake {
    async fn exec(&self, cmd: &Cmd, step: &Step) -> Result<Output> {
        self.calls.borrow_mut().push(cmd.clone());
        self.steps.borrow_mut().push(step.clone());
        Ok((self.respond)(cmd).map_or_else(
            || Output {
                code: Some(1),
                stdout: String::new(),
            },
            |stdout| Output { code: Some(0), stdout },
        ))
    }
}
