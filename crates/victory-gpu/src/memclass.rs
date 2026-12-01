//! A census of title memory by what the title asked it to be, and of what
//! our copies cost in each kind (`VICTORY_MEM_CENSUS=1`; off by default).
//!
//! On the console the title says, for each allocation, how each processor
//! reaches it: the protection's graphics bits (no access, read only, read
//! and write, coherent, uncached), the CPU's write-combined or uncached
//! bits, and in the flags the bandwidth it wants (standard or the GPU's
//! optimal). A kind the GPU only reads, or one the CPU never reads, would
//! need less of our copying: this counts, per kind, the bytes the
//! refreshes take from title memory, the bytes sent up to copies in the
//! card's memory, and the bytes fetched back from the card, so that a
//! change of how a kind is kept can be weighed first.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};

/// What is counted, by number.
pub(crate) const REFRESHED: usize = 0;
pub(crate) const SENT: usize = 1;
pub(crate) const FETCHED: usize = 2;
const METRICS: usize = 3;
const METRIC_NAMES: [&str; METRICS] = ["taken from title memory", "sent up to the card", "fetched back from the card"];

/// Kinds told apart, at most (the first is memory no allocation of the
/// title's named: the host heap, our own, or a kind past the table).
const KINDS: usize = 32;

/// Whether the census runs.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_MEM_CENSUS"))
}

/// The kinds met so far: (protection, flags) by number, 0 left for "none".
static KEYS: Mutex<Vec<(u32, u64)>> = Mutex::new(Vec::new());
static USED: AtomicUsize = AtomicUsize::new(1);
static COUNTS: [[AtomicU64; KINDS]; METRICS] = [const { [const { AtomicU64::new(0) }; KINDS] }; METRICS];
/// Bytes of title memory asked for, by kind, alive now.
static ALIVE: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];

/// The title's allocations: start to (end, kind).
static RANGES: RwLock<BTreeMap<usize, (usize, usize)>> = RwLock::new(BTreeMap::new());

/// The number of the kind (protection, flags), made if new.
fn kind_of(protect: u32, flags: u64) -> usize {
    let key = (protect, flags & 0x3ff);
    let mut keys = KEYS.lock().unwrap_or_else(|e| e.into_inner());
    if keys.is_empty() {
        keys.push((0, 0));
    }
    if let Some(n) = keys.iter().position(|&k| k == key) {
        return n;
    }
    if keys.len() >= KINDS {
        return 0;
    }
    keys.push(key);
    USED.store(keys.len(), Ordering::Relaxed);
    keys.len() - 1
}

/// The title allocated `[at, at + len)` with the console's protection
/// `protect` and the XMem `flags`.
pub fn title_memory_class(at: usize, len: usize, protect: u32, flags: u64) {
    if !on() || len == 0 {
        return;
    }
    let kind = kind_of(protect, flags);
    ALIVE[kind].fetch_add(len as u64, Ordering::Relaxed);
    RANGES.write().unwrap_or_else(|e| e.into_inner()).insert(at, (at + len, kind));
}

/// The title let go of `[at, at + len)` (`len` 0: the allocation at `at`).
pub(crate) fn freed(at: usize, len: usize) {
    if !on() {
        return;
    }
    let mut ranges = RANGES.write().unwrap_or_else(|e| e.into_inner());
    let end = if len == 0 { at + 1 } else { at.saturating_add(len) };
    let gone: Vec<usize> = ranges.range(at..end).map(|(&from, _)| from).collect();
    for from in gone {
        if let Some((to, kind)) = ranges.remove(&from) {
            ALIVE[kind].fetch_sub((to - from) as u64, Ordering::Relaxed);
        }
    }
}

/// `bytes` at title address `at` counted under `metric`.
pub(crate) fn add(metric: usize, at: usize, bytes: usize) {
    if !on() || bytes == 0 {
        return;
    }
    let kind = {
        let ranges = RANGES.read().unwrap_or_else(|e| e.into_inner());
        match ranges.range(..=at).next_back() {
            Some((_, &(end, kind))) if at < end => kind,
            _ => 0,
        }
    };
    COUNTS[metric][kind].fetch_add(bytes as u64, Ordering::Relaxed);
}

/// What the protection and flags say, in words.
fn describe(protect: u32, flags: u64) -> String {
    if (protect, flags) == (0, 0) {
        return "no allocation of the title's (host heap, ours)".into();
    }
    let gpu = match protect & 0x1f800 {
        0 => "GPU: none",
        0x800 => "GPU: no access",
        0x1000 => "GPU: read only",
        0x2000 => "GPU: read-write",
        0x4000 | 0x8000 | 0x10000 => "GPU: executable",
        _ => "GPU: mixed",
    };
    let cpu = match protect & 0xff {
        0x01 => "CPU: no access",
        0x02 => "CPU: read only",
        0x04 => "CPU: read-write",
        _ => "CPU: other",
    };
    let mut out = format!("{gpu}, {cpu}");
    if protect & 0x400 != 0 {
        out.push_str(", CPU write-combined");
    }
    if protect & 0x200 != 0 {
        out.push_str(", CPU uncached");
    }
    if protect & 0x20000 != 0 {
        out.push_str(", coherent");
    }
    if protect & 0x40000 != 0 {
        out.push_str(", GPU uncached");
    }
    if flags & 0x20 != 0 {
        // XMEM_MAPPABLE: an address range; the size asked for is what may
        // be mapped, not memory in use.
        out.push_str(", reserved for physical pages");
    }
    out.push_str(match flags & 0x380 {
        0x280 => ", GPU optimal bandwidth required",
        0x380 => ", GPU optimal bandwidth preferred",
        0x080 => ", standard bandwidth required",
        0x180 => ", standard bandwidth preferred",
        _ => "",
    });
    out.push_str(&format!(" (protection {protect:#x}, flags {:#x})", flags & 0x3ff));
    out
}

/// Frames since the last [`log`].
static FRAMES: AtomicU64 = AtomicU64::new(0);

/// `n` more frames went by (the frame line's window).
pub(crate) fn frames(n: u32) {
    FRAMES.fetch_add(u64::from(n), Ordering::Relaxed);
}

/// One line per kind with traffic since the last call, per frame (every
/// 5 s, beside the frame line).
pub(crate) fn log() {
    if !on() {
        return;
    }
    let frames = (FRAMES.swap(0, Ordering::Relaxed) as f64).max(1.0);
    let keys = KEYS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let used = USED.load(Ordering::Relaxed).min(KINDS);
    let mut lines: Vec<(u64, String)> = Vec::new();
    for kind in 0..used {
        let n = [0, 1, 2].map(|m| COUNTS[m][kind].swap(0, Ordering::Relaxed));
        let alive = ALIVE[kind].load(Ordering::Relaxed);
        if n.iter().all(|&b| b == 0) && alive == 0 {
            continue;
        }
        let (protect, flags) = keys.get(kind).copied().unwrap_or((0, 0));
        let text: Vec<String> =
            (0..METRICS).map(|m| format!("{:.1} MB {}", n[m] as f64 / frames / 1e6, METRIC_NAMES[m])).collect();
        lines.push((
            n.iter().sum(),
            format!("{} MB asked for, {} per frame: {}", alive >> 20, describe(protect, flags), text.join(", ")),
        ));
    }
    lines.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    for (_, line) in lines {
        tracing::info!("memory census (VICTORY_MEM_CENSUS=1): {line}");
    }
}
