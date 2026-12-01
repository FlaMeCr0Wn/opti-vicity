//! Why draws and dispatches were not run on the host, counted in every
//! build. The frame line's "dropped N without a host pipeline" counts every
//! draw `draw.rs` drops, for whatever reason: with no pipeline being made it
//! stood at about 12% of the draws, the signs' letters among what was
//! missing, and only a diagnostics build said why. These counters cost an
//! atomic add on the drop path only (and a lock for the kinds kept by
//! pipeline), nothing on a draw that runs.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::object::This;

/// The reasons, by number.
pub(crate) const LEFT_OUT: usize = 0;
pub(crate) const VARIANT_MAKING: usize = 1;
pub(crate) const MAKING: usize = 2;
pub(crate) const FAILED: usize = 3;
pub(crate) const NO_PIPELINE: usize = 4;
pub(crate) const OTHER_KIND: usize = 5;
pub(crate) const BIND: usize = 6;
pub(crate) const INDEX: usize = 7;
pub(crate) const RECTANGLES: usize = 8;
pub(crate) const BUILDER: usize = 9;
pub(crate) const OTHER: usize = 10;

const NAMES: [&str; 11] = [
    "left out by name (ray tracing off)",
    "its variant for the bound target formats not made yet",
    "its pipeline not made yet",
    "a shader that does not translate, or the host refused the pipeline",
    "no pipeline set",
    "a pipeline of another kind",
    "its bindings could not be set",
    "its index buffer not found",
    "its rectangles not expanded",
    "a stage of the ray-tracing structure builder (off)",
    "other",
];

static COUNTS: [AtomicU64; 11] = [const { AtomicU64::new(0) }; 11];

/// Pipelines dropped for the kinds worth naming, by title pipeline: the
/// kind, the drops, and its shaders' hashes (taken at its first drop,
/// while the pipeline is alive).
static PIPELINES: Mutex<Option<HashMap<usize, (usize, u64, String)>>> = Mutex::new(None);

thread_local! {
    /// The reason the draw or dispatch being prepared on this thread
    /// failed for, set where it failed and taken by [`count`].
    static LAST: Cell<usize> = const { Cell::new(OTHER) };
}

/// A draw is being prepared: no reason yet.
pub(crate) fn begin() {
    LAST.set(OTHER);
}

/// Why the draw being prepared fails: `false`, for `return` at the place.
pub(crate) fn not(kind: usize) -> bool {
    LAST.set(kind);
    false
}

/// As [`not`], for a failure with the pipeline `this` that is worth naming.
pub(crate) fn not_with(kind: usize, this: This) -> bool {
    LAST.set(kind);
    if matches!(kind, VARIANT_MAKING | FAILED | BIND) && !this.is_null() {
        let mut map = PIPELINES.lock().unwrap_or_else(|e| e.into_inner());
        map.get_or_insert_with(HashMap::new)
            .entry(this as usize)
            .or_insert_with(|| (kind, 0, crate::pipeline::hashes_of(this)))
            .1 += 1;
    }
    false
}

/// `this` has no host pipeline for a draw into views of the formats
/// `bound` (`None`: a dispatch): why ([`not_with`]).
pub(crate) fn missing(this: This, bound: Option<&crate::pipeline::host::TargetFormats>) -> bool {
    if this.is_null() {
        return not(NO_PIPELINE);
    }
    not_with(crate::pipeline::missing_kind(this, bound), this)
}

/// The draw or dispatch was dropped: counted under the reason set last.
pub(crate) fn count() {
    COUNTS[LAST.replace(OTHER)].fetch_add(1, Ordering::Relaxed);
}

/// Counted under `kind` directly.
pub(crate) fn count_as(kind: usize) {
    COUNTS[kind].fetch_add(1, Ordering::Relaxed);
    LAST.set(OTHER);
}

/// The reason most draws were dropped for since the last [`log`], and its share of the drops
/// (the overlay's detailed style, twice a second: loads only); none while nothing was dropped.
pub(crate) fn top() -> Option<(usize, f64)> {
    let counts = COUNTS.each_ref().map(|c| c.load(Ordering::Relaxed));
    let all: u64 = counts.iter().sum();
    let (kind, &most) = counts.iter().enumerate().max_by_key(|&(_, n)| *n)?;
    (most > 0).then(|| (kind, most as f64 / all as f64))
}

/// Frames counted since the last [`log`].
static FRAMES: AtomicU64 = AtomicU64::new(0);

/// `n` more frames went by (the frame line's window).
pub(crate) fn frames(n: u32) {
    FRAMES.fetch_add(u64::from(n), Ordering::Relaxed);
}

/// The reasons per frame since the last call, and the pipelines dropped
/// most for the kinds named; all taken anew.
pub(crate) fn log() {
    let frames = FRAMES.swap(0, Ordering::Relaxed) as f64;
    let counts = COUNTS.each_ref().map(|c| c.swap(0, Ordering::Relaxed));
    let pipelines = PIPELINES.lock().unwrap_or_else(|e| e.into_inner()).take();
    if counts.iter().all(|&n| n == 0) {
        return;
    }
    let frames = frames.max(1.0);
    let mut why: Vec<(usize, u64)> = counts.iter().copied().enumerate().filter(|&(_, n)| n > 0).collect();
    why.sort_unstable_by(|a, b| b.1.cmp(&a.1));
    let text: Vec<String> = why
        .iter()
        .map(|&(k, n)| format!("{:.1} {}", n as f64 / frames, NAMES[k]))
        .collect();
    tracing::info!("draws dropped per frame, by why: {}", text.join("; "));
    let mut top: Vec<(usize, u64, String)> = pipelines.into_iter().flatten().map(|(_, v)| v).collect();
    top.sort_unstable_by(|a, b| b.1.cmp(&a.1));
    for (kind, n, hashes) in top.iter().take(8) {
        tracing::info!(
            per_frame = format_args!("{:.1}", *n as f64 / frames),
            why = NAMES[*kind],
            shaders = %hashes,
            "a pipeline whose draws were dropped"
        );
    }
}
