//! (Ported from Skunk, a VIctory-NVIDIA fork, GPL-3.0-or-later.)
//!
//! What waited for submissions dropped by a thread of its own
//! (`VICTORY_BURY_THREAD=1`; off by default: by whoever calls [`super::bury`],
//! as before).
//!
//! [`super::bury`] runs on the thread that lands flights, after each landing
//! and before the line is told of it, and on a thread that holds the
//! submission lock after a submission that was waited for. Dropping the last
//! reference of a host buffer, texture or heap is a call into the system's
//! video memory manager; in the Series S runs b1 and b2 of 2026-11-27 (RTX
//! 5060, 8 GB) the landing thread spent 62 to 76 ms of a 91 ms frame there
//! ("the rest" of the landing line) and was landing 78 to 93 ms a frame in
//! all, so every wait for flights (0.65 a frame, title memory read by a fill
//! of upload memory) stood behind it: 45 to 53 ms a frame of the submitting
//! thread.
//!
//! With the switch the batch goes to this thread and the caller goes on.
//! Nothing is dropped earlier than before: a batch holds only what
//! [`super::bury_lag`] submissions have finished since. Later, by the
//! thread's own lateness; if it is more than `VICTORY_BURY_THREAD_BEHIND_MS`
//! (500) behind, the caller drops its batch itself as before, so memory let
//! go is never kept from the card for longer than that by this thread.
//!
//! What it says, every five seconds it worked in: how much it dropped, in how
//! long (the time taken off the landing thread and the submitting thread),
//! and the kinds of objects that took most of it.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, OnceLock};

use super::Retired;

type Batch = Vec<(u64, Retired)>;

pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_BURY_THREAD").is_some_and(|v| v == "1"))
}

/// How far behind the thread may be, in microseconds, before callers drop
/// their batches themselves.
fn behind_most() -> u64 {
    static US: OnceLock<u64> = OnceLock::new();
    *US.get_or_init(|| {
        std::env::var("VICTORY_BURY_THREAD_BEHIND_MS").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(500) * 1000
    })
}

/// The batches given and not taken yet, each with when it was given.
static QUEUE: Mutex<VecDeque<(u64, Batch)>> = Mutex::new(VecDeque::new());
static MORE: Condvar = Condvar::new();
/// When the oldest batch not dropped yet was given ([`super::now_us`], never
/// 0); 0: there is none. Written under [`QUEUE`]'s lock.
static OLDEST: AtomicU64 = AtomicU64::new(0);
/// Batches the callers dropped themselves, as the thread was too far behind.
static REFUSED: AtomicU64 = AtomicU64::new(0);

/// Whether a caller that would give a batch at `now` keeps it instead:
/// the oldest batch waiting was given at `oldest` (0: none waits).
fn too_far_behind(oldest: u64, now: u64, most: u64) -> bool {
    oldest != 0 && now.saturating_sub(oldest) > most
}

/// Takes `done` to be dropped by the thread; gives it back if there is no
/// thread or it is too far behind.
pub(super) fn give(done: Batch) -> Option<Batch> {
    static STARTED: OnceLock<bool> = OnceLock::new();
    let started = *STARTED.get_or_init(|| {
        let made = std::thread::Builder::new().name("victory-bury".into()).spawn(worker);
        match &made {
            Ok(_) => tracing::info!(
                behind_ms = behind_most() / 1000,
                "objects that waited for submissions are dropped by a thread of their own (VICTORY_BURY_THREAD=1)"
            ),
            Err(e) => tracing::warn!(error = %e, "no thread to drop objects (VICTORY_BURY_THREAD=1): dropped as before"),
        }
        made.is_ok()
    });
    if !started {
        return Some(done);
    }
    let now = super::now_us().max(1);
    if too_far_behind(OLDEST.load(Relaxed), now, behind_most()) {
        REFUSED.fetch_add(1, Relaxed);
        return Some(done);
    }
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if OLDEST.load(Relaxed) == 0 {
        OLDEST.store(now, Relaxed);
    }
    queue.push_back((now, done));
    drop(queue);
    MORE.notify_one();
    None
}

/// What the thread did since its last line.
#[derive(Default)]
struct Told {
    batches: u64,
    objects: u64,
    ns: u64,
    longest_ns: u64,
    behind_us: u64,
    /// By kind of object: how many, nanoseconds.
    kinds: HashMap<&'static str, (u64, u64)>,
}

impl Told {
    fn drop_batch(&mut self, given: u64, batch: Batch) {
        let began = std::time::Instant::now();
        self.batches += 1;
        self.objects += batch.len() as u64;
        self.behind_us = self.behind_us.max(super::now_us().saturating_sub(given));
        for (_, retired) in batch {
            let kind = match &retired {
                Retired::Any(_, kind) => *kind,
                Retired::Resource(_) => "a resource a descriptor slot showed",
            };
            let dropping = std::time::Instant::now();
            drop(retired);
            let e = self.kinds.entry(kind).or_default();
            *e = (e.0 + 1, e.1 + dropping.elapsed().as_nanos() as u64);
        }
        let ns = began.elapsed().as_nanos() as u64;
        self.ns += ns;
        self.longest_ns = self.longest_ns.max(ns);
    }

    fn line(&mut self, seconds: f64) -> String {
        let mut kinds: Vec<(&str, (u64, u64))> = self.kinds.drain().collect();
        kinds.sort_unstable_by_key(|k| std::cmp::Reverse(k.1.1));
        let most: Vec<String> =
            kinds.iter().take(4).map(|(kind, (n, ns))| format!("{:.1} ms {n} of {kind}", *ns as f64 / 1e6)).collect();
        let told = std::mem::take(self);
        format!(
            "objects dropped by a thread of their own (VICTORY_BURY_THREAD=1), in the last {seconds:.1} s: {} in {} batches, {:.1} ms \
             that landings and submissions did not spend ({:.1} ms a second); the longest batch {:.1} ms, the thread at most {:.1} ms \
             behind; {} batches dropped by their callers as it was too far behind (VICTORY_BURY_THREAD_BEHIND_MS={}); the most time: {}",
            told.objects,
            told.batches,
            told.ns as f64 / 1e6,
            told.ns as f64 / 1e6 / seconds.max(1e-3),
            told.longest_ns as f64 / 1e6,
            told.behind_us as f64 / 1e3,
            REFUSED.swap(0, Relaxed),
            behind_most() / 1000,
            if most.is_empty() { "nothing".into() } else { most.join(", ") },
        )
    }
}

fn worker() {
    let mut told = Told::default();
    let mut said = std::time::Instant::now();
    loop {
        let (given, batch) = {
            let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(next) = queue.pop_front() {
                    // In hand: still the oldest not dropped.
                    OLDEST.store(next.0, Relaxed);
                    break next;
                }
                OLDEST.store(0, Relaxed);
                queue = MORE.wait(queue).unwrap_or_else(|e| e.into_inner());
            }
        };
        told.drop_batch(given, batch);
        if said.elapsed() >= std::time::Duration::from_secs(5) {
            tracing::info!("{}", told.line(said.elapsed().as_secs_f64()));
            said = std::time::Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_caller_keeps_its_batch_only_when_the_thread_is_too_far_behind() {
        assert!(!too_far_behind(0, 10_000_000, 500_000));
        assert!(!too_far_behind(1_000_000, 1_400_000, 500_000));
        assert!(!too_far_behind(1_000_000, 1_500_000, 500_000));
        assert!(too_far_behind(1_000_000, 1_500_001, 500_000));
        // (A clock read before the oldest was noted.)
        assert!(!too_far_behind(2_000_000, 1_000_000, 500_000));
    }

    #[test]
    fn a_batch_is_dropped_whole_and_counted_by_kind() {
        struct Counts(std::sync::Arc<AtomicU64>);
        impl Drop for Counts {
            fn drop(&mut self) {
                self.0.fetch_add(1, Relaxed);
            }
        }
        let dropped = std::sync::Arc::new(AtomicU64::new(0));
        let batch: Batch = (0..5).map(|i| (i, Retired::Any(Box::new(Counts(dropped.clone())), "a test's"))).collect();
        let mut told = Told::default();
        told.drop_batch(crate::host::now_us(), batch);
        assert_eq!(dropped.load(Relaxed), 5);
        assert_eq!((told.batches, told.objects), (1, 5));
        assert_eq!(told.kinds.get("a test's").map(|k| k.0), Some(5));
        let line = told.line(5.0);
        assert!(line.contains("5 in 1 batches") && line.contains("5 of a test's"), "{line}");
        assert_eq!(told.objects, 0);
    }
}
