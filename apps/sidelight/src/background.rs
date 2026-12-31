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

/// What a thread's stack may grow to. The usual 2 MB overflowed in a test build, first with an install nested in a look
/// for updates, then with a pairing file sent after an install.
const ROOM: usize = 16 * 1024 * 1024;

/// A thread for work that has a runtime.
pub(crate) fn thread(work: impl FnOnce() + Send + 'static) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .stack_size(ROOM)
        .spawn(work)
        .expect("Background work needs a thread")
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
    thread(move || {
        let runtime = match threads {
            Threads::One => tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build(),
            Threads::Many => tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_stack_size(ROOM)
                .build(),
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

/// `work` made and run with the room it has in the app, for a test waiting for it. Only made on a test's own thread, a
/// job overflowed Windows' 2 MB.
#[cfg(test)]
pub(crate) fn wait<F: Future<Output: Send>>(work: impl FnOnce() -> F + Send) -> F::Output {
    let runtime = || {
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        let runtime = runtime.enable_all().build().unwrap();
        runtime.block_on(async { work().await })
    };
    std::thread::scope(|scope| {
        let big = std::thread::Builder::new().stack_size(ROOM);
        big.spawn_scoped(scope, runtime).unwrap().join().unwrap()
    })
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

/// Sleeps for `wait` by the clock, a minute at a time: one long sleep would stand still while the computer slept.
pub(crate) fn sleep_by_the_clock(wait: Duration) {
    let from = SystemTime::now();
    while !passed(from, wait) {
        std::thread::sleep(wait.min(Duration::from_secs(60)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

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

    /// 6.4 MB of nested calls.
    fn deep(n: u32) -> u64 {
        let room = std::hint::black_box([n as u8; 64 * 1024]);
        match n {
            0 => room[0] as u64,
            _ => deep(n - 1) + room[1] as u64,
        }
    }

    #[test]
    fn every_job_has_room_for_an_install() {
        for threads in [Threads::One, Threads::Many] {
            let went = run(threads, || async {
                let handed_on = tokio::spawn(async { deep(100) });
                deep(100) + handed_on.await.unwrap()
            });
            assert!(futures::executor::block_on(went).is_ok());
        }
    }

    /// Read from the code itself: a thread with a runtime comes from `thread`, never straight from the system.
    #[test]
    fn no_runtime_on_a_small_thread() {
        let mut folders = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        let mut small = Vec::new();
        while let Some(folder) = folders.pop() {
            for file in std::fs::read_dir(folder).unwrap() {
                let path = file.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let code = std::fs::read_to_string(&path).unwrap();
                    let code = code.split("\nmod tests").next().unwrap();
                    let runtime =
                        code.contains("runtime::Builder") || code.contains("Runtime::new");
                    if runtime && code.contains("thread::spawn(") {
                        small.push(path);
                    }
                }
            }
        }
        assert!(small.is_empty(), "{small:?}");
    }
}
