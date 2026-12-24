//! Models that stay loaded for a while: the next selection starts at once, and the tray process
//! does not hold them forever.

use crate::{Stop, go_on};
use std::sync::{Mutex, PoisonError, TryLockError};
use std::time::{Duration, Instant};

const IDLE: Duration = Duration::from_secs(120);

struct Slot<T> {
    kept: Option<T>,
    used: Option<Instant>,
    /// A thread waits to drop what is kept.
    watched: bool,
}

pub(crate) struct Keep<T>(Mutex<Slot<T>>);

impl<T: Send> Keep<T> {
    pub const fn new() -> Self {
        Self(Mutex::new(Slot {
            kept: None,
            used: None,
            watched: false,
        }))
    }

    /// `work` with what was kept, made by `make` when there is nothing. One caller at a time;
    /// waiting for the turn ends when `stop` says so.
    pub fn with<R>(
        &'static self,
        stop: Stop,
        make: impl FnOnce() -> Result<T, String>,
        work: impl FnOnce(&mut T) -> Result<R, String>,
    ) -> Result<R, String> {
        let mut slot = loop {
            go_on(stop)?;
            match self.0.try_lock() {
                Ok(slot) => break slot,
                Err(TryLockError::Poisoned(e)) => break e.into_inner(),
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        // Out of the slot while in use: a panic loses it instead of leaving it half done.
        let mut kept = match slot.kept.take() {
            Some(kept) => kept,
            None => make()?,
        };
        let done = work(&mut kept);
        slot.kept = Some(kept);
        slot.used = Some(Instant::now());
        if !slot.watched {
            slot.watched = true;
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(IDLE / 4);
                    if self.drop_idle(IDLE) {
                        break;
                    }
                }
            });
        }
        done
    }

    /// `true`: dropped, nothing left to watch.
    fn drop_idle(&self, idle: Duration) -> bool {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let over = slot.used.is_none_or(|at| at.elapsed() >= idle);
        if over {
            slot.kept = None;
            slot.watched = false;
        }
        over
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_between_calls_and_dropped_when_idle() {
        static KEEP: Keep<u32> = Keep::new();
        let add = |make: u32| {
            KEEP.with(
                &|| false,
                || Ok(make),
                |n| {
                    *n += 1;
                    Ok(*n)
                },
            )
        };
        assert_eq!(add(10), Ok(11));
        assert_eq!(add(50), Ok(12));
        // An error, a cancelled read for one, does not throw the models away.
        assert!(
            KEEP.with(&|| false, || Ok(0), |_| Err::<(), _>("no".into()))
                .is_err()
        );
        assert!(KEEP.with(&|| true, || Ok(0), |_| Ok(())).is_err());
        assert!(!KEEP.drop_idle(IDLE));
        assert_eq!(add(50), Ok(13));
        assert!(KEEP.drop_idle(Duration::ZERO));
        assert_eq!(add(50), Ok(51));
    }
}
