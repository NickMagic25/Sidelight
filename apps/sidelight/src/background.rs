//! Work done away from the window: each job on a thread of its own, in a Tokio runtime of its own.
use std::future::Future;
use std::time::{Duration, SystemTime};

/// How many threads the job's runtime has.
#[derive(Clone, Copy)]
pub(crate) enum Threads {
    One,
    /// A worker per processor core: installs and the phone's own lists, which may hand work to other tasks.
    Many,
}

/// Starts `work` on a new thread; its answer arrives on the receiver (nothing, if the runtime couldn't start).
pub(crate) fn run<F>(
    threads: Threads,
    work: impl FnOnce() -> F + Send + 'static,
) -> futures::channel::oneshot::Receiver<F::Output>
where
    F: Future + 'static,
    F::Output: Send + 'static,
{
    let (answer, answered) = futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let runtime = match threads {
            Threads::One => tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build(),
            Threads::Many => tokio::runtime::Runtime::new(),
        };
        match runtime {
            Ok(runtime) => {
                let _ = answer.send(runtime.block_on(async { work().await }));
            }
            Err(e) => log::error!("A background job couldn't start: {e}"),
        }
    });
    answered
}

/// `run`, as a task for the window: `done` turns the answer into its message.
pub(crate) fn task<T, M>(
    threads: Threads,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl Fn(T::Output) -> M + Send + 'static,
) -> iced::Task<M>
where
    T: Future + 'static,
    T::Output: Send + 'static,
    M: Send + 'static,
{
    let answered = run(threads, work);
    iced::Task::future(async move { answered.await.ok() })
        .and_then(move |answer| iced::Task::done(done(answer)))
}

/// Whether `wait` has passed since `from`, by the clock: an `Instant` stops while a Mac or Linux computer sleeps. A clock
/// set back counts as passed.
pub(crate) fn passed(from: SystemTime, wait: Duration) -> bool {
    from.elapsed().map_or(true, |gone| gone >= wait)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_goes_by_the_clock() {
        let (now, hour) = (SystemTime::now(), Duration::from_secs(3600));
        assert!(!passed(now, hour));
        assert!(!passed(now - hour / 2, hour));
        assert!(passed(now - hour, hour));
        assert!(passed(now + hour * 24, hour), "the clock was set back");
    }

    /// A timer can only be made inside a runtime, so the work must be started in one, not just waited for.
    #[test]
    fn work_may_be_a_bare_timer() {
        let waited = run(Threads::One, || {
            tokio::time::sleep(std::time::Duration::ZERO)
        });
        assert_eq!(futures::executor::block_on(waited), Ok(()));
    }
}
