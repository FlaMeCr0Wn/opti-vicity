//! Open-world texture streaming: what a host copy of a texture the title
//! fills holds yet ([`advance`], [`shows_old`]), the budgets that may grow
//! with the PC's or the card's room (the uploads ahead, the staging blocks
//! kept in the low-memory mode), a softer answer to running out of memory,
//! sooner reads of partly mapped textures, views of a texture streamed in
//! part shown from the levels that landed, and a 5-second "streaming" line.
//! (Ported from Skunk, a VIctory-NVIDIA fork, GPL-3.0-or-later.)
//!
//! Every switch is off unless set, and the engine then behaves as before
//! (each switch is said once in the log when it is on):
//! - `VICTORY_TEXTURE_LANDED` (`1`: every pooled piece; `reused`: only pieces
//!   of a block that held another texture; unset or `0`: off): a slot whose
//!   texture's host copy never had an upload recorded shows the neutral grey
//!   texture instead of what the block's memory held before (noise) or zeros
//!   (black).
//! - `VICTORY_AHEAD_WIDE=1`: the uploads ahead (`VICTORY_UPLOAD_AHEAD`) keep
//!   more in flight by the PC's free memory, in 32 MB batches, on 3 threads;
//!   `VICTORY_AHEAD_MB` sets the bytes in flight outright.
//! - `VICTORY_PRESSURE_BY_CARD=1`: the low-memory mode forced on
//!   (`VICTORY_HOST_PRESSURE=on`) keeps 4 staging blocks while the PC itself
//!   is not short, not 1.
//! - `VICTORY_OOM_SOFT=1`: a single E_OUTOFMEMORY shrinks uploads for 2 s
//!   instead of stopping them all for 500 ms.
//! - `VICTORY_PARTIAL_RECHECK_FRAMES` (30, as before): from that many frames
//!   on a partly mapped texture is read again once more of it is mapped.
//! - `VICTORY_TEXTURE_MINLOD=1`: a title slot of a texture streamed in part
//!   shows its levels from the first one whose bytes were all there.
//! - `VICTORY_STREAM_RESERVE=1`: the lean room kept for render targets
//!   (`crate::resource::targets_room_kept`).

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// A switch that is on only when set to `1`, said once when it is on.
fn on_when_one(name: &'static str, cell: &'static std::sync::OnceLock<bool>, what: &str) -> bool {
    *cell.get_or_init(|| {
        let on = std::env::var_os(name).is_some_and(|v| v == "1");
        if on {
            tracing::info!("{what} ({name}=1)");
        }
        on
    })
}

// ---------------------------------------------------------------------------
// What a host copy holds: the "landed" state machine.
// ---------------------------------------------------------------------------

/// [`crate::resource::HostTexture::landed`]: no upload was ever recorded
/// into it (it holds what its memory held: zeros, or another texture's bytes
/// in a piece of a block used before).
pub(crate) const EMPTY: u8 = 0;
/// An upload is recorded into a list (or the copy queue ahead) that runs
/// before any list recorded after it on the same queue reads it.
pub(crate) const RECORDED: u8 = 1;
/// An upload into it was submitted or has run.
pub(crate) const LANDED: u8 = 2;

/// Which host copies a slot must not show before an upload was recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Gate {
    Off,
    /// Pieces of a block that held another texture before (noise).
    Reused,
    /// Every pooled piece (also first-use pieces, whose zeros are black).
    Pooled,
}

/// `VICTORY_TEXTURE_LANDED`: off unless set to `1` (every pooled piece) or
/// `reused`.
pub(crate) fn gate() -> Gate {
    static GATE: std::sync::OnceLock<Gate> = std::sync::OnceLock::new();
    *GATE.get_or_init(|| {
        let gate = match std::env::var("VICTORY_TEXTURE_LANDED").as_deref().map(str::trim) {
            Ok("1") => Gate::Pooled,
            Ok("reused") => Gate::Reused,
            _ => Gate::Off,
        };
        if gate != Gate::Off {
            tracing::info!(
                ?gate,
                "a slot whose texture never had an upload recorded shows the neutral texture, not the old bytes of its piece (VICTORY_TEXTURE_LANDED)"
            );
        }
        gate
    })
}

/// Moves `state` forward to `to` (never back). Whether it reached
/// [`LANDED`] just now.
pub(crate) fn advance(state: &AtomicU8, to: u8) -> bool {
    let was = state.fetch_max(to, Relaxed);
    was < LANDED && to >= LANDED
}

/// Whether a host copy in state `state` would show bytes that are not the
/// title's: a pooled one (`reused`: its piece held another texture) that no
/// upload was ever recorded into.
pub(crate) fn shows_old(gate: Gate, pooled: bool, reused: bool, state: u8) -> bool {
    pooled
        && state == EMPTY
        && match gate {
            Gate::Off => false,
            Gate::Reused => reused,
            Gate::Pooled => true,
        }
}

/// Since the start: host copies made in a piece used before, of those made in
/// a block; slots given the neutral texture because their copy had nothing
/// (by draws' tables, the pass over textures picked by index); uploads ahead
/// that did not run.
pub(crate) static GATED: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
pub(crate) const GATED_REUSED: usize = 0;
pub(crate) const GATED_POOLED: usize = 1;
pub(crate) const GATED_TABLE: usize = 2;
pub(crate) const GATED_PASS: usize = 3;
pub(crate) const GATED_AHEAD_FAILED: usize = 4;

/// Host copies that landed since the last line, the milliseconds from their
/// making until then summed, and the longest.
static LANDED_SINCE: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// A host copy made at `made_ms` landed now.
pub(crate) fn note_landed(made_ms: u64) {
    let ms = crate::host::now_ms().saturating_sub(made_ms);
    LANDED_SINCE[0].fetch_add(1, Relaxed);
    LANDED_SINCE[1].fetch_add(ms, Relaxed);
    LANDED_SINCE[2].fetch_max(ms, Relaxed);
}

// ---------------------------------------------------------------------------
// The copy queue ahead.
// ---------------------------------------------------------------------------

/// `VICTORY_AHEAD_WIDE`.
pub(crate) fn ahead_wide() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    on_when_one("VICTORY_AHEAD_WIDE", &ON, "uploads ahead: more in flight by the PC's free memory, 32 MB batches, 3 threads")
}

/// The bytes of title memory on their way to the copy queue ahead at most:
/// by the PC's free memory (`headroom`: the less of free physical memory
/// and free commit, `None` not sampled yet). Their staging is upload memory
/// of the PC's; the textures they fill are made already, so the card's room
/// does not change with it. `limited`: a PC of 32 GB or less.
pub(crate) fn ahead_most(wide: bool, limited: bool, headroom: Option<u64>) -> u64 {
    static ASKED: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    if let Some(mb) = *ASKED.get_or_init(|| std::env::var("VICTORY_AHEAD_MB").ok().and_then(|v| v.trim().parse::<u64>().ok())) {
        return mb.clamp(8, 1024) * MIB;
    }
    ahead_most_by(wide, limited, headroom)
}

/// [`ahead_most`] unless set: without `wide` 32 MB on a PC of 32 GB or less
/// and 96 MB on others, as before.
fn ahead_most_by(wide: bool, limited: bool, headroom: Option<u64>) -> u64 {
    if !wide {
        return if limited { 32 * MIB } else { 96 * MIB };
    }
    match headroom {
        Some(free) if free >= 8 * GIB => 128 * MIB,
        Some(free) if free >= 4 * GIB => 96 * MIB,
        Some(free) if free >= 2 * GIB => 64 * MIB,
        Some(_) => 32 * MIB,
        None if limited => 64 * MIB,
        None => 96 * MIB,
    }
}

/// Bytes and textures of one copy-queue submission at most (without `wide`
/// 16 MB, as before).
pub(crate) fn ahead_batch(wide: bool) -> (u64, usize) {
    if wide { (32 * MIB, 64) } else { (16 * MIB, 64) }
}

/// Threads of the copy queue ahead (without `wide` 2, as before).
pub(crate) fn ahead_workers(wide: bool) -> usize {
    if wide { 3 } else { 2 }
}

/// The last in-flight cap of the copy queue ahead, for the line.
pub(crate) static AHEAD_MOST: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// Pressure by the card.
// ---------------------------------------------------------------------------

/// `VICTORY_PRESSURE_BY_CARD`. (Skunk's switch also let the forced mode
/// pass 192 MB a frame instead of 64; here the texture pass's caps follow the
/// PC's own memory already, `crate::residency::texture_pass_limit`, so only
/// the staging blocks are left to it.)
pub(crate) fn pressure_by_card() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    on_when_one(
        "VICTORY_PRESSURE_BY_CARD",
        &ON,
        "the low-memory mode forced on keeps 4 staging blocks while the PC itself is not short",
    )
}

/// The card's room beyond what is in use and kept (bytes): budget less use,
/// the room kept for card copies and for render targets. `None` without the
/// system's numbers.
pub(crate) fn card_headroom(memory: Option<[u64; 4]>, kept: u64) -> Option<u64> {
    let [budget, used, ..] = memory?;
    Some(budget.saturating_sub(used.saturating_add(kept)))
}

/// Staging blocks kept empty: none on a critical commit, one while the PC
/// itself is short (`pc`) or the low-memory mode is on without
/// [`pressure_by_card`], [`STAGING_PRESSED`] when only the forced mode is on
/// (`pressure`, `by_card`), else `limit`.
pub(crate) fn staging_spares(critical: bool, pc: bool, pressure: bool, by_card: bool, limit: usize) -> usize {
    if critical {
        0
    } else if pc || (pressure && !by_card) {
        1
    } else if pressure {
        // (Never past a cap set lower, `VICTORY_STAGING_SPARE_BLOCKS`.)
        STAGING_PRESSED.min(limit.max(1))
    } else {
        limit
    }
}

/// See [`staging_spares`]: 256 MB of upload memory of the PC's.
pub(crate) const STAGING_PRESSED: usize = 4;

/// The last bytes-a-frame limit and card headroom the pass used, for the line.
pub(crate) static PREFETCH: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

// ---------------------------------------------------------------------------
// Running out of memory.
// ---------------------------------------------------------------------------

/// `VICTORY_OOM_SOFT`.
pub(crate) fn oom_soft() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    on_when_one(
        "VICTORY_OOM_SOFT",
        &ON,
        "a single E_OUTOFMEMORY shrinks uploads for 2 s instead of stopping them for 500 ms; a second one within 2 s stops them",
    )
}

/// Whether an E_OUTOFMEMORY at `now` (ms), the last one having been at
/// `last` (0: none), stops all uploads for a moment: always without `soft`,
/// else only a second one within 2 s.
pub(crate) fn oom_stops(now: u64, last: u64, soft: bool) -> bool {
    !soft || (last != 0 && now.saturating_sub(last) < 2000)
}

/// Since the start: E_OUTOFMEMORY that shrank uploads, and that stopped them.
pub(crate) static OOM: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

// ---------------------------------------------------------------------------
// Partly mapped textures.
// ---------------------------------------------------------------------------

/// The frames after which a partly mapped texture is read again whatever is
/// mapped: the old rule.
pub(crate) const PARTIAL_ALWAYS: u64 = 30;

/// `VICTORY_PARTIAL_RECHECK_FRAMES` (1-30; 30 unless set, the old rule,
/// which reads again every 30 frames and never asks what is mapped).
pub(crate) fn partial_frames() -> u64 {
    static N: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        let n = std::env::var("VICTORY_PARTIAL_RECHECK_FRAMES")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(PARTIAL_ALWAYS)
            .clamp(1, PARTIAL_ALWAYS);
        if n != PARTIAL_ALWAYS {
            tracing::info!(frames = n, "a partly mapped texture is read again this many frames after the last read if more of it is mapped (VICTORY_PARTIAL_RECHECK_FRAMES)");
        }
        n
    })
}

/// Whether a partly mapped texture last read in frame `at` with `then`
/// bytes mapped is read again in `frame`, `now` bytes being mapped (`None`:
/// not asked). Before `fast` frames: not; from 30 on: always, as before;
/// between: when more is mapped.
pub(crate) fn partial_reread(frame: u64, at: u64, fast: u64, then: u64, now: Option<u64>) -> bool {
    if frame < at + fast {
        return false;
    }
    if frame >= at + PARTIAL_ALWAYS {
        return true;
    }
    now.is_some_and(|now| now > then)
}

/// Since the start: reads of partly mapped textures made before the 30th
/// frame because more was mapped.
pub(crate) static PARTIAL_SOONER: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// The levels a view may show of a texture streamed in part.
// ---------------------------------------------------------------------------

/// `VICTORY_TEXTURE_MINLOD`.
pub(crate) fn min_lod() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    on_when_one(
        "VICTORY_TEXTURE_MINLOD",
        &ON,
        "slots of textures streamed in part show them from the first level all of whose bytes were there (blurred, not black)",
    )
}

/// The first level from `first` on all of whose bytes, and those of every
/// smaller level, lie in memory `there(from, to)` says is mapped: `Some(first)`
/// when all are, `None` when not even the smallest are (the texture is
/// all zeros anyway). Of a single-slice console layout (the tail block first,
/// then the levels from the smallest up, level 0 last); `Some(first)` for any
/// other layout (not clamped).
pub(crate) fn first_whole_level(layout: &victory_formats::texture::Layout, first: u32, there: impl Fn(u64, u64) -> bool) -> Option<u32> {
    let mips = &layout.mips;
    if layout.slices != 1 || mips.is_empty() || mips.len() > 32 || first as usize >= mips.len() {
        return Some(first);
    }
    let tail = (layout.first_tail_mip as usize).min(mips.len());
    // The tail's block: every level from `tail` on.
    let mut whole = mips.len() as u32;
    if tail < mips.len() {
        if !there(0, layout.alignment.min(layout.slice_size)) {
            return None;
        }
        whole = tail as u32;
    }
    // Then from the smallest level before the tail up to `first`.
    for level in (first as usize..tail).rev() {
        let end = if level == 0 { layout.slice_size } else { mips[level - 1].offset };
        let from = mips[level].offset;
        if end <= from || !there(from, end) {
            break;
        }
        whole = level as u32;
    }
    if whole as usize >= mips.len() { None } else { Some(whole.max(first)) }
}

thread_local! {
    /// The thread makes a title slot (the pass over textures picked by
    /// index, a flip, views made again): a view may be clamped to the
    /// levels that landed ([`min_lod`]); table slots, made once for a draw's
    /// table and kept, are not.
    pub(crate) static TITLE_SLOT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While it lives the thread makes title slots ([`TITLE_SLOT`]).
pub(crate) struct TitleSlot(bool);

impl TitleSlot {
    pub(crate) fn enter() -> TitleSlot {
        TitleSlot(TITLE_SLOT.replace(true))
    }
}

impl Drop for TitleSlot {
    fn drop(&mut self) {
        TITLE_SLOT.set(self.0);
    }
}

/// Since the start: views clamped to the levels that landed; uploads that
/// lowered the clamp (the slots made again).
pub(crate) static CLAMPED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

// ---------------------------------------------------------------------------
// The room kept for render targets.
// ---------------------------------------------------------------------------

/// `VICTORY_STREAM_RESERVE`: the lean room kept for render targets
/// (`crate::resource::targets_room_kept`).
pub(crate) fn lean_reserve() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    on_when_one(
        "VICTORY_STREAM_RESERVE",
        &ON,
        "the room kept for render targets is 2 GB on cards of 8 GB or less and goes after 6 s of no growth",
    )
}

// ---------------------------------------------------------------------------
// The pass's stops and the 5-second line.
// ---------------------------------------------------------------------------

/// Passes since the last line that stopped: at their time, at their bytes,
/// for want of commit (`admit_texture_pass`), while uploads were refused; and
/// passes in all.
pub(crate) static STOPS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
pub(crate) const STOP_TIME: usize = 0;
pub(crate) const STOP_BYTES: usize = 1;
pub(crate) const STOP_COMMIT: usize = 2;
pub(crate) const STOP_REFUSED: usize = 3;
pub(crate) const PASSES: usize = 4;

/// The due slots and the frames the oldest waited at the last pass.
pub(crate) static DUE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Whether any switch of this module is on: only then is the line written
/// (and the card's room asked for it).
pub(crate) fn line_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        gate() != Gate::Off
            || ahead_wide()
            || pressure_by_card()
            || oom_soft()
            || min_lod()
            || lean_reserve()
            || partial_frames() != PARTIAL_ALWAYS
    })
}

/// The "streaming" line, at most every five seconds (called by the pass),
/// with any switch on ([`line_on`]).
pub(crate) fn tick() {
    if !line_on() {
        return;
    }
    static SAID: AtomicU64 = AtomicU64::new(0);
    static GATED_SAID: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
    static OOM_SAID: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    let now = crate::host::now_ms();
    let said = SAID.load(Relaxed);
    if said == 0 {
        let _ = SAID.compare_exchange(0, now.max(1), Relaxed, Relaxed);
        return;
    }
    if now.saturating_sub(said) < 5000 || SAID.compare_exchange(said, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let secs = now.saturating_sub(said) as f64 / 1e3;
    let [time, bytes, commit, refused, passes] = [0, 1, 2, 3, 4].map(|i| STOPS[i].swap(0, Relaxed));
    let [landed, landed_ms, landed_most] = [0, 1, 2].map(|i| LANDED_SINCE[i].swap(0, Relaxed));
    let gated: [u64; 5] = std::array::from_fn(|i| {
        let all = GATED[i].load(Relaxed);
        all.saturating_sub(GATED_SAID[i].swap(all, Relaxed))
    });
    let oom: [u64; 2] = std::array::from_fn(|i| {
        let all = OOM[i].load(Relaxed);
        all.saturating_sub(OOM_SAID[i].swap(all, Relaxed))
    });
    tracing::info!(
        "streaming, last {secs:.1} s: {passes} texture passes, stopped at their time {time}, at their bytes {bytes}, \
         for want of commit {commit}, uploads refused {refused}; due backlog {} slots (oldest {} frames); \
         bytes a frame {} MB, card headroom {} MB, pressure {} (the PC's own {}); host copies landed {landed}, \
         {:.0} ms from making on average, the longest {landed_most} ms; uploads ahead in flight cap {} MB; \
         neutral instead of old bytes: tables {}, pass {}, ahead failed {}; pooled made {}, of them reused {}; \
         out of memory: shrunk {}, stopped {}; partly mapped read sooner {}; clamped views {}, clamp lowered {}",
        DUE[0].load(Relaxed),
        DUE[1].load(Relaxed),
        PREFETCH[0].load(Relaxed) >> 20,
        PREFETCH[1].load(Relaxed) >> 20,
        crate::residency::pressured(),
        crate::residency::pc_pressured(),
        landed_ms as f64 / landed.max(1) as f64,
        AHEAD_MOST.load(Relaxed) >> 20,
        gated[GATED_TABLE],
        gated[GATED_PASS],
        gated[GATED_AHEAD_FAILED],
        gated[GATED_POOLED],
        gated[GATED_REUSED],
        oom[0],
        oom[1],
        PARTIAL_SOONER.load(Relaxed),
        CLAMPED[0].load(Relaxed),
        CLAMPED[1].load(Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The state only moves forward; landing is told once; a slot hides a
    /// copy only while nothing was recorded into it, only a pooled one, and
    /// never with the gate off (the default).
    #[test]
    fn a_copy_is_shown_only_once_an_upload_was_recorded() {
        let state = AtomicU8::new(EMPTY);
        assert!(shows_old(Gate::Pooled, true, false, state.load(Relaxed)));
        assert!(shows_old(Gate::Reused, true, true, state.load(Relaxed)));
        assert!(!shows_old(Gate::Reused, true, false, state.load(Relaxed)));
        assert!(!shows_old(Gate::Off, true, true, state.load(Relaxed)));
        assert!(!shows_old(Gate::Off, true, false, state.load(Relaxed)));
        // Not pooled: a committed texture of its own, never gated.
        assert!(!shows_old(Gate::Pooled, false, false, EMPTY));
        assert!(!advance(&state, RECORDED));
        assert_eq!(state.load(Relaxed), RECORDED);
        assert!(!shows_old(Gate::Pooled, true, true, state.load(Relaxed)));
        assert!(advance(&state, LANDED));
        // Told once, and never back.
        assert!(!advance(&state, LANDED));
        assert!(!advance(&state, RECORDED));
        assert_eq!(state.load(Relaxed), LANDED);
        assert!(!shows_old(Gate::Pooled, true, true, state.load(Relaxed)));
        // Landed straight from empty (the copy queue ahead).
        let ahead = AtomicU8::new(EMPTY);
        assert!(advance(&ahead, LANDED));
    }

    /// A title texture's host copy made in a block shows its piece's old
    /// bytes until an upload is recorded into it; then never again. (With
    /// the gate off, as in a test run without `VICTORY_TEXTURE_LANDED`, it
    /// is never hidden.)
    #[test]
    fn a_pooled_host_copy_is_hidden_until_an_upload_is_recorded() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        let Some(_host) = crate::host::host() else { return };
        // 128x128 BC7, eight levels.
        let desc = [3u32, 0, 0, 0, 128, 0, 128, 0x8_0001, 98, 1, 0, 0x105, 0, 0];
        let whole = crate::resource::placed_bytes(&desc).unwrap() as usize;
        // SAFETY: memory of our own that stays for the test.
        let at = unsafe { VirtualAlloc(std::ptr::null(), whole, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }.cast::<u8>();
        let texture = crate::resource::texture_at(at as u64, &desc).unwrap();
        crate::resource::want_level(texture, 0);
        let copy = crate::resource::host_copy(texture).unwrap();
        if !copy.pooled {
            return;
        }
        assert_eq!(copy.landed.load(Relaxed), EMPTY);
        assert_eq!(copy.shows_old(), gate() != Gate::Off && (gate() == Gate::Pooled || copy.reused));
        copy.recorded();
        assert!(!copy.shows_old());
        copy.landed_now();
        assert_eq!(copy.landed.load(Relaxed), LANDED);
        copy.recorded();
        assert_eq!(copy.landed.load(Relaxed), LANDED);
        assert!(!copy.shows_old());
    }

    /// Without `VICTORY_AHEAD_WIDE` the uploads ahead keep their old limits.
    #[test]
    fn uploads_ahead_scale_with_the_pcs_free_memory() {
        assert_eq!(ahead_most_by(false, true, Some(20 * GIB)), 32 * MIB);
        assert_eq!(ahead_most_by(false, false, None), 96 * MIB);
        assert_eq!(ahead_most_by(false, false, Some(GIB)), 96 * MIB);
        assert_eq!(ahead_most_by(true, true, Some(9 * GIB)), 128 * MIB);
        assert_eq!(ahead_most_by(true, true, Some(5 * GIB)), 96 * MIB);
        assert_eq!(ahead_most_by(true, true, Some(3 * GIB)), 64 * MIB);
        assert_eq!(ahead_most_by(true, true, Some(GIB)), 32 * MIB);
        assert_eq!(ahead_most_by(true, true, None), 64 * MIB);
        assert_eq!(ahead_batch(true), (32 * MIB, 64));
        assert_eq!(ahead_batch(false), (16 * MIB, 64));
        assert_eq!((ahead_workers(true), ahead_workers(false)), (3, 2));
    }

    /// Without `VICTORY_PRESSURE_BY_CARD` the staging blocks are as before:
    /// none on a critical commit, one in the low-memory mode, else the limit.
    #[test]
    fn staging_blocks_follow_the_pc_not_the_forced_mode() {
        // Switched off: the old rule.
        assert_eq!(staging_spares(true, false, true, false, 8), 0);
        assert_eq!(staging_spares(false, false, true, false, 8), 1);
        assert_eq!(staging_spares(false, true, true, false, 8), 1);
        assert_eq!(staging_spares(false, false, false, false, 8), 8);
        // Switched on.
        assert_eq!(staging_spares(true, false, true, true, 8), 0);
        assert_eq!(staging_spares(false, true, true, true, 8), 1);
        assert_eq!(staging_spares(false, false, true, true, 8), STAGING_PRESSED);
        // A cap set lower stays.
        assert_eq!(staging_spares(false, false, true, true, 2), 2);
        assert_eq!(staging_spares(false, false, false, true, 8), 8);
        assert_eq!(card_headroom(Some([8 * GIB, 5 * GIB, 0, 0]), GIB), Some(2 * GIB));
        assert_eq!(card_headroom(Some([8 * GIB, 7 * GIB, 0, 0]), 2 * GIB), Some(0));
        assert_eq!(card_headroom(None, 0), None);
    }

    /// Without `VICTORY_OOM_SOFT` every out-of-memory stops uploads, as before.
    #[test]
    fn one_out_of_memory_shrinks_and_a_second_stops() {
        assert!(!oom_stops(10_000, 0, true));
        assert!(oom_stops(10_500, 10_000, true));
        assert!(!oom_stops(13_000, 10_000, true));
        assert!(oom_stops(10_000, 0, false));
        assert!(oom_stops(13_000, 10_000, false));
    }

    #[test]
    fn partly_mapped_textures_are_read_again_sooner_when_more_is_mapped() {
        // Before the fast frames: never.
        assert!(!partial_reread(105, 100, 8, 10, Some(20)));
        // Between: when more is mapped.
        assert!(partial_reread(108, 100, 8, 10, Some(20)));
        assert!(!partial_reread(108, 100, 8, 10, Some(10)));
        assert!(!partial_reread(108, 100, 8, 10, None));
        // From 30 on: as before.
        assert!(partial_reread(130, 100, 8, 10, Some(10)));
        // The default (30) is the old rule: before 30 frames never, then always.
        assert!(!partial_reread(129, 100, PARTIAL_ALWAYS, 10, Some(20)));
        assert!(partial_reread(130, 100, PARTIAL_ALWAYS, 10, None));
    }

    fn layout(width: u32, height: u32, mips: u32, format: u32, mode: u32) -> victory_formats::texture::Layout {
        let words: [u32; 14] = [3, 0, 0, 0, width, 0, height, mips << 16 | 1, format, 1, 0, mode, 0, 0];
        // SAFETY: fourteen words are a resource description.
        let desc: crate::resource::ResourceDesc = unsafe { std::mem::transmute(words) };
        crate::resource::texture_layout(&desc).expect("a console layout").planes[0].layout.clone()
    }

    /// The console layout puts the tail and the small levels first: with the
    /// memory mapped up to where level `k` ends, levels from `k` on show.
    #[test]
    fn the_first_whole_level_follows_what_is_mapped() {
        // 1024x1024 BC7 (98), ten levels, 64 KiB swizzle (the mode the
        // texture tests use).
        let l = layout(1024, 1024, 10, 98, 0x105);
        let all = |_: u64, _: u64| true;
        assert_eq!(first_whole_level(&l, 0, all), Some(0));
        assert_eq!(first_whole_level(&l, 3, all), Some(3));
        assert_eq!(first_whole_level(&l, 0, |_, _| false), None);
        let tail = (l.first_tail_mip as usize).min(l.mips.len());
        assert!(tail >= 2, "a layout with levels before its tail");
        // Mapped up to where level 1 ends (level 0, the largest, is last).
        let upto = l.mips[0].offset;
        let prefix = move |from: u64, to: u64| from < to && to <= upto;
        assert_eq!(first_whole_level(&l, 0, prefix), Some(1));
        // Up to where level 2 ends.
        let upto2 = l.mips[1].offset;
        assert_eq!(first_whole_level(&l, 0, move |f, t| f < t && t <= upto2), Some(2));
        // A hole in level 2 alone: levels 3.. show, not 1.
        let (h0, h1) = (l.mips[2].offset, l.mips[1].offset);
        let hole = move |f: u64, t: u64| !(f < h1 && t > h0);
        assert_eq!(first_whole_level(&l, 0, hole), Some(3));
    }
}
