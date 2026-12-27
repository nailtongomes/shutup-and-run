//! A service that broke inside comes back by itself (0.4.8).
//!
//! A bug that panics while it holds a lock leaves the lock broken: whatever
//! needs it panics too, the process stays up and nothing starts it again.
//! [`guard`] ends the process then, so that what keeps it (systemd, Docker's
//! `restart`, the Windows task) starts it clean; the same when the runtime
//! stops turning. [`keep`] is for a loop that breaks without breaking a
//! lock: only the loop starts again, and what runs is not touched.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// `EX_SOFTWARE`: an internal error. Not 0: systemd's `on-failure` and the
/// Windows task start again only what ended with an error.
pub const EXIT: i32 = 70;
const LOOK: Duration = Duration::from_secs(10);
/// Looks in a row with a runtime that did not turn: three minutes. Counted,
/// not timed, so a machine that slept is not taken for a stuck process.
const STILL: u32 = 18;
const KEEP_MAX: Duration = Duration::from_secs(60);

/// What `.lock().expect("name")` says of a lock another panic broke.
fn broken_lock(message: &str) -> bool {
    message.contains("PoisonError")
}

/// Whether the runtime has stood still for too long, a look at a time.
#[derive(Default)]
struct Pulse {
    last: u64,
    still: u32,
}

impl Pulse {
    fn stuck(&mut self, beats: u64) -> bool {
        self.still = if beats == self.last {
            self.still + 1
        } else {
            0
        };
        self.last = beats;
        self.still >= STILL
    }
}

/// From here on, a process that broke inside ends with [`EXIT`]. Called
/// once, by a service as it starts, inside its runtime; never by a command
/// or a test. `say` writes to the service's own log.
pub fn guard(say: impl Fn(&str) + Send + Sync + 'static) {
    let say = Arc::new(say);
    let before = std::panic::take_hook();
    let told = say.clone();
    std::panic::set_hook(Box::new(move |info| {
        before(info);
        let message = info.payload().downcast_ref::<String>();
        if message.is_some_and(|m| broken_lock(m)) {
            told("an internal error left this process unable to go on: ending it, to be started again");
            std::process::exit(EXIT);
        }
    }));
    let beats = Arc::new(AtomicU64::new(1));
    let beating = beats.clone();
    tokio::spawn(async move {
        loop {
            beating.fetch_add(1, Ordering::Relaxed);
            tokio::time::sleep(LOOK / 2).await;
        }
    });
    let watcher = std::thread::Builder::new().name("alive".into());
    let _ = watcher.spawn(move || {
        let mut pulse = Pulse::default();
        loop {
            std::thread::sleep(LOOK);
            if pulse.stuck(beats.load(Ordering::Relaxed)) {
                say("nothing moved in this process for three minutes: ending it, to be started again");
                std::process::exit(EXIT);
            }
        }
    });
}

/// Runs `make`'s loop, and runs it again when it panics: after a second,
/// then two, up to a minute. A loop that returns has ended.
pub fn keep<F, Fut>(name: &'static str, make: F)
where
    F: Fn() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        let mut wait = Duration::from_secs(1);
        loop {
            let began = tokio::time::Instant::now();
            match tokio::spawn(make()).await {
                Err(err) if err.is_panic() => {}
                _ => return,
            }
            if began.elapsed() > KEEP_MAX {
                wait = Duration::from_secs(1);
            }
            tracing::error!(
                name,
                wait_secs = wait.as_secs(),
                "an internal error stopped a part of this service: starting that part again"
            );
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(KEEP_MAX);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn a_broken_lock_is_told_from_any_other_panic() {
        let lock = Arc::new(Mutex::new(0));
        let held = lock.clone();
        let _ = std::thread::spawn(move || {
            let _held = held.lock().unwrap();
            panic!("a bug");
        })
        .join();
        for use_it in [
            (|l: &Mutex<i32>| *l.lock().expect("book")) as fn(&Mutex<i32>) -> i32,
            |l| *l.lock().unwrap(),
        ] {
            let lock = lock.clone();
            let panic = std::thread::spawn(move || use_it(&lock))
                .join()
                .unwrap_err();
            assert!(broken_lock(panic.downcast_ref::<String>().unwrap()));
        }
        assert!(!broken_lock("index out of bounds: the len is 0"));
    }

    #[test]
    fn only_three_minutes_without_a_turn_is_stuck() {
        let mut pulse = Pulse::default();
        assert!(!pulse.stuck(1));
        for _ in 1..STILL {
            assert!(!pulse.stuck(1));
        }
        // One turn, however late, starts the count again.
        assert!(!pulse.stuck(2));
        for _ in 1..STILL {
            assert!(!pulse.stuck(2));
        }
        assert!(pulse.stuck(2));
    }

    #[tokio::test]
    async fn a_loop_that_breaks_starts_again_and_one_that_ends_does_not() {
        let runs = Arc::new(AtomicU64::new(0));
        let counted = runs.clone();
        keep("test", move || {
            let runs = counted.clone();
            async move {
                assert!(runs.fetch_add(1, Ordering::Relaxed) > 0, "a bug");
            }
        });
        tokio::time::sleep(Duration::from_millis(3_500)).await;
        assert_eq!(runs.load(Ordering::Relaxed), 2);
    }
}
