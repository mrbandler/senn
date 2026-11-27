//! Test double for [`Executor`]: records every command and answers with a closure.

use std::cell::RefCell;

use crate::error::Result;
use crate::event::Step;
use crate::executor::{Command, Executor, Output};

/// Answers a command: `Some(stdout)` for exit code 0, `None` for exit code 1.
type Respond = Box<dyn Fn(&Command) -> Option<String>>;

/// An [`Executor`] that runs nothing.
pub struct Fake {
    /// Every command run so far.
    calls: RefCell<Vec<Command>>,

    /// The step of each command run so far.
    steps: RefCell<Vec<Step>>,

    /// Decides the answer of each command.
    respond: Respond,
}

impl Fake {
    /// `respond` returns `Some(stdout)` for exit code 0, `None` for exit code 1.
    pub fn new(respond: impl Fn(&Command) -> Option<String> + 'static) -> Self {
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
    pub fn calls(&self) -> Vec<Command> {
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
impl Executor for Fake {
    async fn exec(&self, command: &Command, step: &Step) -> Result<Output> {
        self.calls.borrow_mut().push(command.clone());
        self.steps.borrow_mut().push(step.clone());
        Ok((self.respond)(command).map_or_else(
            || Output {
                code: Some(1),
                stdout: String::new(),
            },
            |stdout| Output { code: Some(0), stdout },
        ))
    }
}
