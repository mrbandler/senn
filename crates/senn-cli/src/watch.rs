//! What Ctrl-C does to a run: end it at once, or first wait for a program that must stop on
//! its own.

use std::pin::{Pin, pin};
use std::task::Poll;

/// How a watched run ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Ending<T> {
    /// The work ended on its own, with this output.
    Done(T),

    /// Ctrl-C ended the work.
    Interrupted,
}

/// Drives the work of a run and decides what Ctrl-C does to it.
pub struct Watch<S, G> {
    /// Returns the next Ctrl-C as a future.
    signal: S,

    /// Returns how many programs run that must stop on their own (`Command::keep_on_drop`).
    guarded: G,
}

impl<S, F, G> Watch<S, G>
where
    S: FnMut() -> F,
    F: Future,
    G: Fn() -> usize,
{
    /// A watch that waits for Ctrl-C with `signal` and counts the programs that must stop on
    /// their own with `guarded`.
    ///
    /// - `signal`: returns the next Ctrl-C as a future.
    /// - `guarded`: returns how many such programs run right now.
    pub const fn new(signal: S, guarded: G) -> Self {
        Self { signal, guarded }
    }

    /// Drives `work` to its end, or until Ctrl-C. After Ctrl-C, while a guarded program runs,
    /// it calls `on_wait` and lets `work` run on until that program stops or Ctrl-C comes
    /// again. `work` is dropped before this returns, and with it every child process.
    ///
    /// - `work`: the work of the run.
    /// - `on_wait`: tells the operator that Senn waits.
    ///
    /// Returns how the run ended.
    pub async fn run<T>(&mut self, work: impl Future<Output = T>, on_wait: impl FnOnce()) -> Ending<T> {
        let mut work = pin!(work);

        tokio::select! {
            output = &mut work => return Ending::Done(output),
            _ = (self.signal)() => {},
        }

        if (self.guarded)() > 0 {
            on_wait();
            self.wait(work.as_mut()).await;
        }

        Ending::Interrupted
    }

    /// After a first Ctrl-C: tofu got it too and stops on its own. Dropping `work` would close
    /// its output pipes, and its next write would end it by SIGPIPE before it saves its state.
    /// So `work` runs on until no guarded program runs, or until a second Ctrl-C.
    ///
    /// - `work`: the work of the run, not finished yet.
    async fn wait<W: Future>(&mut self, mut work: Pin<&mut W>) {
        let guarded = &self.guarded;
        let stopped = std::future::poll_fn(|cx| {
            if work.as_mut().poll(cx).is_ready() || guarded() == 0 {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        });

        tokio::select! {
            () = stopped => {},
            _ = (self.signal)() => {},
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    /// Sets its flag when it drops, so a test sees that the work was dropped.
    struct Dropped(Rc<Cell<bool>>);

    impl Drop for Dropped {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    /// A test signal: the first `count` calls are a Ctrl-C at once, every later call never
    /// comes.
    ///
    /// - `count`: how many Ctrl-C there are.
    ///
    /// Returns the signal function.
    fn signals(count: &Cell<usize>) -> impl FnMut() -> Pin<Box<dyn Future<Output = ()>>> + '_ {
        move || {
            let left = count.get();
            count.set(left.saturating_sub(1));

            Box::pin(async move {
                if left == 0 {
                    std::future::pending::<()>().await;
                }
            })
        }
    }

    #[tokio::test]
    async fn work_that_ends_first_returns_its_output() {
        let count = Cell::new(0);
        let mut watch = Watch::new(signals(&count), || 0);

        let ending = watch.run(async { 7 }, || {}).await;

        assert_eq!(ending, Ending::Done(7));
    }

    #[tokio::test]
    async fn ctrl_c_without_a_guarded_program_drops_the_work_at_once() {
        let count = Cell::new(1);
        let dropped = Rc::new(Cell::new(false));
        let flag = Dropped(Rc::clone(&dropped));
        let waited = Cell::new(false);
        let mut watch = Watch::new(signals(&count), || 0);

        let work = async move {
            let _flag = flag;
            std::future::pending::<()>().await;
        };
        let ending = watch.run(work, || waited.set(true)).await;

        assert_eq!(ending, Ending::Interrupted);
        assert!(dropped.get(), "the work was not dropped");
        assert!(!waited.get(), "Senn waited without a guarded program");
    }

    #[tokio::test]
    async fn ctrl_c_during_a_guarded_program_waits_until_the_work_ends() {
        let count = Cell::new(1);
        let guarded = Cell::new(1);
        let waited = Cell::new(false);
        let mut watch = Watch::new(signals(&count), || guarded.get());

        let work = async {
            tokio::task::yield_now().await;
            guarded.set(0);
            5
        };
        let ending = watch.run(work, || waited.set(true)).await;

        assert_eq!(ending, Ending::Interrupted);
        assert!(waited.get(), "Senn did not say that it waits");
        assert_eq!(guarded.get(), 0, "the work did not run on");
    }

    #[tokio::test]
    async fn the_wait_ends_when_the_guarded_program_stops() {
        let count = Cell::new(1);
        let guarded = Cell::new(1);
        let mut watch = Watch::new(signals(&count), || guarded.get());

        let work = async {
            tokio::task::yield_now().await;
            guarded.set(0);
            std::future::pending::<()>().await;
        };
        let ending = watch.run(work, || {}).await;

        assert_eq!(ending, Ending::Interrupted);
    }

    #[tokio::test]
    async fn a_second_ctrl_c_ends_the_wait_at_once() {
        let count = Cell::new(2);
        let mut watch = Watch::new(signals(&count), || 1);

        let ending = watch.run(std::future::pending::<()>(), || {}).await;

        assert_eq!(ending, Ending::Interrupted);
        assert_eq!(count.get(), 0, "the second Ctrl-C was not used");
    }
}
