//! One read of a kind per folder at a time (#843): the right rail, the file
//! tree, the Changes tab and live cards all ask for a folder's status, each
//! on its own schedule, and on a huge work tree one `git status` can take
//! minutes. Without this, every ask started another one beside the ones
//! still running, until their processes and output filled the memory.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// Reads of one kind keyed by where they run. One asked for while another
/// of its key runs waits for that one to end, then shares the next: never
/// two at once for a key, and every caller gets a read started after it
/// asked, so nothing that changed before it asked is missed.
pub(super) struct Flights<K, T> {
    slots: Mutex<HashMap<K, Slot<T>>>,
    landed: Condvar,
}

struct Slot<T> {
    /// Reads started for this key so far; the running one is the last.
    started: u64,
    running: bool,
    /// Callers using this key (the one reading included); it's forgotten
    /// when the last one leaves.
    users: usize,
    /// The last read that ended, with its number, kept while others wait.
    last: Option<(u64, T)>,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self {
            started: 0,
            running: false,
            users: 0,
            last: None,
        }
    }
}

impl<K: Eq + Hash + Clone, T: Clone> Flights<K, T> {
    pub(super) fn new() -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
            landed: Condvar::new(),
        }
    }

    /// `read()` for `key`, or the result of the one read for `key` that
    /// started after this call and ran for another caller. Blocks while
    /// another read for `key` runs.
    pub(super) fn run(&self, key: &K, read: impl FnOnce() -> T) -> T {
        let mut slots = self.lock();
        let slot = slots.entry(key.clone()).or_default();
        slot.users += 1;
        // One running now started before this call asked.
        let wanted = slot.started + 1;
        loop {
            let slot = slots
                .get_mut(key)
                .expect("a key is kept while anyone uses it");
            if let Some((number, value)) = &slot.last
                && *number >= wanted
            {
                let value = value.clone();
                Self::leave(&mut slots, key);
                return value;
            }
            if !slot.running {
                slot.started += 1;
                slot.running = true;
                let flight = Flight {
                    flights: self,
                    key,
                    number: slot.started,
                    landed: false,
                };
                drop(slots);
                return flight.land(read());
            }
            slots = self
                .landed
                .wait(slots)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<K, Slot<T>>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn leave(slots: &mut HashMap<K, Slot<T>>, key: &K) {
        let Some(slot) = slots.get_mut(key) else {
            return;
        };
        slot.users -= 1;
        if slot.users == 0 && !slot.running {
            slots.remove(key);
        }
    }

    /// Keys with a read running or callers waiting.
    #[cfg(test)]
    fn in_use(&self) -> usize {
        self.lock().len()
    }

    /// Callers using `key`, the one reading included.
    #[cfg(test)]
    fn users(&self, key: &K) -> usize {
        self.lock().get(key).map_or(0, |slot| slot.users)
    }
}

/// The read running for a key. It ends with [`Flight::land`]; dropped
/// without landing (its read panicked), it frees the key for the next.
struct Flight<'a, K: Eq + Hash + Clone, T: Clone> {
    flights: &'a Flights<K, T>,
    key: &'a K,
    number: u64,
    landed: bool,
}

impl<K: Eq + Hash + Clone, T: Clone> Flight<'_, K, T> {
    fn land(mut self, value: T) -> T {
        let mut slots = self.flights.lock();
        if let Some(slot) = slots.get_mut(self.key) {
            // Kept only for those waiting on it: no copy for nobody. Copied
            // before it counts as landed, so a copy that fails frees the key.
            let kept = (slot.users > 1).then(|| value.clone());
            slot.running = false;
            if let Some(kept) = kept {
                slot.last = Some((self.number, kept));
            }
        }
        self.landed = true;
        Flights::leave(&mut slots, self.key);
        self.flights.landed.notify_all();
        value
    }
}

impl<K: Eq + Hash + Clone, T: Clone> Drop for Flight<'_, K, T> {
    fn drop(&mut self) {
        if self.landed {
            return;
        }
        let mut slots = self.flights.lock();
        if let Some(slot) = slots.get_mut(self.key) {
            slot.running = false;
        }
        Flights::leave(&mut slots, self.key);
        self.flights.landed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    /// Waits until `key` has `users` callers, so a test knows the late ones
    /// are already waiting before it lets the first read end.
    fn until_users(flights: &Flights<&'static str, usize>, key: &'static str, users: usize) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while flights.users(&key) != users {
            assert!(Instant::now() < deadline, "callers never arrived");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn callers_during_a_read_wait_for_it_and_share_one_next_read() {
        let flights = Arc::new(Flights::<&'static str, usize>::new());
        let reads = Arc::new(AtomicUsize::new(0));
        let running = Arc::new(AtomicUsize::new(0));
        let most_at_once = Arc::new(AtomicUsize::new(0));
        let (release, released) = mpsc::channel::<()>();
        let released = Arc::new(Mutex::new(released));
        let reader = {
            let (reads, running, most_at_once, released) = (
                reads.clone(),
                running.clone(),
                most_at_once.clone(),
                released.clone(),
            );
            move || {
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                most_at_once.fetch_max(now, Ordering::SeqCst);
                let number = reads.fetch_add(1, Ordering::SeqCst) + 1;
                if number == 1 {
                    released.lock().unwrap().recv().unwrap();
                }
                running.fetch_sub(1, Ordering::SeqCst);
                number
            }
        };
        let first = {
            let (flights, reader) = (flights.clone(), reader.clone());
            thread::spawn(move || flights.run(&"repo", reader))
        };
        until_users(&flights, "repo", 1);
        let late: Vec<_> = (0..3)
            .map(|_| {
                let (flights, reader) = (flights.clone(), reader.clone());
                thread::spawn(move || flights.run(&"repo", reader))
            })
            .collect();
        until_users(&flights, "repo", 4);
        assert_eq!(reads.load(Ordering::SeqCst), 1, "nobody read beside it");
        release.send(()).unwrap();

        assert_eq!(first.join().unwrap(), 1);
        let late: Vec<usize> = late.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(late, vec![2, 2, 2], "the late ones share one later read");
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        assert_eq!(most_at_once.load(Ordering::SeqCst), 1);
        assert_eq!(flights.in_use(), 0, "nothing kept once everyone left");
    }

    #[test]
    fn a_caller_after_a_read_ended_reads_again() {
        let flights = Flights::<&'static str, usize>::new();
        let reads = AtomicUsize::new(0);
        let read = || reads.fetch_add(1, Ordering::SeqCst) + 1;
        assert_eq!(flights.run(&"repo", read), 1);
        assert_eq!(flights.run(&"repo", read), 2);
        assert_eq!(flights.in_use(), 0);
    }

    #[test]
    fn other_keys_read_while_one_is_running() {
        let flights = Arc::new(Flights::<&'static str, usize>::new());
        let (release, released) = mpsc::channel::<()>();
        let slow = {
            let flights = flights.clone();
            thread::spawn(move || {
                flights.run(&"huge", move || {
                    released.recv().unwrap();
                    1
                })
            })
        };
        until_users(&flights, "huge", 1);
        assert_eq!(flights.run(&"small", || 2), 2);
        release.send(()).unwrap();
        assert_eq!(slow.join().unwrap(), 1);
    }

    #[test]
    fn a_read_that_panics_frees_its_key() {
        let flights = Flights::<&'static str, usize>::new();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            flights.run(&"repo", || panic!("the read failed"))
        }));
        assert!(panicked.is_err());
        assert_eq!(flights.in_use(), 0);
        assert_eq!(flights.run(&"repo", || 7), 7);
    }
}
