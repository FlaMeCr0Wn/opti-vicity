//! The first-load session (`VICTORY_PRIME=1`): the launcher starts the game
//! this way on the first run of an engine (a new engine, or a clean test
//! that deleted the cache with its first-run mark).
//! The player gets through the title's start screens and into their world
//! as usual (a banner at the top of the game window, `crate::overlay`, says
//! what is going on); once the world is drawn the session takes over: the
//! picture is covered by a black screen with the session's progress, the
//! title gets no player input ([`crate::menu::input_blocked`], and a resting
//! pad for real controllers) and its sound is silenced (`victory-hle`'s audio
//! module), until the world stops asking for new pipelines. The scripted
//! presses (`VICTORY_AUTO_INPUT`, `VICTORY_AUTO_A`) reach the title all the
//! same. F1 and F10 do nothing for the whole session.
//!
//! A watcher thread, started by the first [`on`] that finds the switch set,
//! follows the session through its phases:
//!
//! * loading (start screens, menus and loading), until the presented frames
//!   draw `VICTORY_PRIME_WORLD_DRAWS` (default 200; the title's menus draw
//!   about 50, its world 300 to 4000) or more a frame in a meter's second:
//!   the world is drawn. No time limit: the player may sit in the
//!   menus, and closing the game just ends the session (the launcher sees
//!   that);
//! * world and settling ([`blocking`] from here on), until for
//!   `VICTORY_PRIME_QUIET_S` (default 15) seconds the title asked for no
//!   pipeline new to the book. What is still compiling is not waited for: the book and
//!   the list of what the world draws with are written when the title asks,
//!   and Prepare compiles all of it right after, with processes of its own
//!   (60-120 pipelines a second against about 8 by the workers in the game,
//!   measured 2026-12-01: the session went on 4 minutes after the world for
//!   pipelines Prepare made again anyway);
//! * done: the pipeline library is saved, the shader book written, and the
//!   process ends with [`DONE_CODE`], on which the launcher compiles
//!   everything and starts the game as usual.
//!
//! `VICTORY_PRIME_MAX_S` (default 300) caps the time from the world drawn to
//! the end: a world that never gets quiet ends the session with
//! [`DONE_CODE`] all the same.
//!
//! With the switch unset nothing here runs and nothing else changes.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The exit code of the session's end: the world was drawn and (unless
/// `VICTORY_PRIME_MAX_S` came first) it stopped asking for new pipelines.
pub const DONE_CODE: u32 = 83;

/// `VICTORY_PRIME=1`: this run is the first-load session. Read once; the
/// first read that finds it set logs it and starts the watcher.
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("VICTORY_PRIME").is_some_and(|v| v == "1");
        if on {
            let rules = Rules::from_env();
            tracing::info!(
                world_draws = rules.world_draws,
                quiet_s = rules.quiet,
                max_s = rules.max,
                "first-load session (VICTORY_PRIME=1): the player enters the world; from there a black screen, \
                 no sound and no player input until it stops asking for new pipelines, then the game ends itself"
            );
            START.get_or_init(Instant::now);
            let spawned = std::thread::Builder::new().name("victory-prime".into()).spawn(move || watch(rules));
            if let Err(e) = spawned {
                tracing::warn!(error = %e, "first-load session: watcher not started; it will not end itself");
            }
        }
        on
    })
}

/// The session has taken over (the world is drawn): black screen, no player
/// input, no sound. False without `VICTORY_PRIME=1`.
pub fn blocking() -> bool {
    on() && PHASE.load(Relaxed) != Phase::Loading as u8
}

/// Where the session is, as the overlay shows it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Phase {
    /// The player is on the start screens or the title is loading: the
    /// world is not drawn yet.
    Loading,
    /// The world is drawn and the title is still asking for new pipelines
    /// (one in the last [`BUSY_S`] seconds).
    World,
    /// The world is drawn and no new pipeline was asked for a while:
    /// counting towards `VICTORY_PRIME_QUIET_S`.
    Settling,
    /// Saving, then the process ends.
    Done,
}

/// The session's start (the first [`on`] that found the switch set).
static START: OnceLock<Instant> = OnceLock::new();
/// Shaders translated and host pipelines made since the start.
static TRANSLATED: AtomicU64 = AtomicU64::new(0);
static MADE: AtomicU64 = AtomicU64::new(0);
/// Milliseconds after the start of the last pipeline the title asked for anew.
static LAST_MS: AtomicU64 = AtomicU64::new(0);
static PHASE: AtomicU8 = AtomicU8::new(Phase::Loading as u8);
/// Each second's draws per presented frame, with its time (seconds after the
/// start), from the present path's meter (`overlay::set_frame`).
static DRAWS: Mutex<Vec<(f64, f64)>> = Mutex::new(Vec::new());

fn since_start() -> Duration {
    START.get_or_init(Instant::now).elapsed()
}

/// A shader was translated (`Shader::translated`).
pub(crate) fn shader_translated() {
    if !on() {
        return;
    }
    TRANSLATED.fetch_add(1, Relaxed);
}

/// A host pipeline was made, compiled or loaded from the library
/// (`HostPipeline::new`).
pub(crate) fn pipeline_made() {
    if !on() {
        return;
    }
    MADE.fetch_add(1, Relaxed);
}

/// The title created a pipeline new to the book (`pipeline::known::note`).
pub(crate) fn pipeline_asked() {
    if !on() {
        return;
    }
    LAST_MS.fetch_max(since_start().as_millis() as u64, Relaxed);
}

/// The present path's meter, once a second: the last second's draws per
/// presented frame.
pub(crate) fn frame(draws: f64) {
    if !on() {
        return;
    }
    let at = since_start().as_secs_f64();
    DRAWS.lock().unwrap_or_else(|e| e.into_inner()).push((at, draws));
}

/// What the black screen shows.
pub(crate) struct Shown {
    pub phase: Phase,
    /// Since the session's start.
    pub elapsed: Duration,
    pub translated: u64,
    pub made: u64,
}

pub(crate) fn shown() -> Shown {
    let phase = match PHASE.load(Relaxed) {
        1 => Phase::World,
        2 => Phase::Settling,
        3 => Phase::Done,
        _ => Phase::Loading,
    };
    Shown {
        phase,
        elapsed: since_start(),
        translated: TRANSLATED.load(Relaxed),
        made: MADE.load(Relaxed),
    }
}

/// The session's limits, from the switches.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rules {
    /// Draws per frame that mean the world is drawn.
    pub world_draws: f64,
    /// For this many seconds in a row.
    pub world_hold: f64,
    /// Seconds with nothing made that end the session.
    pub quiet: f64,
    /// Seconds after the world is drawn that end it whatever happens.
    pub max: f64,
}

impl Rules {
    fn from_env() -> Rules {
        let number = |name: &str, default: f64| {
            std::env::var(name).ok().and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(default)
        };
        Rules {
            world_draws: number("VICTORY_PRIME_WORLD_DRAWS", 200.0),
            world_hold: WORLD_HOLD_S,
            quiet: number("VICTORY_PRIME_QUIET_S", 15.0),
            max: number("VICTORY_PRIME_MAX_S", 300.0),
        }
    }
}

/// Seconds in a row of world-sized frames that mean the world is drawn: one
/// meter sample. It was 10 s, and with the world's first frames 2-5 s apart
/// (waiting on pipelines) its opening scene showed for 20 s before the black
/// screen; the menus never come near the draws the world takes.
const WORLD_HOLD_S: f64 = 1.0;
/// The span of one meter sample: the second before it.
const SAMPLE_S: f64 = 1.0;
/// A longer gap between two samples (no frame presented for that long: a
/// loading stall) breaks a run of world-sized frames.
const GAP_S: f64 = 6.0;
/// Something made this recently shows the phase as world rather than settling.
const BUSY_S: f64 = 2.0;

/// When the world was first drawn: the time of the sample that completed
/// `rules.world_hold` seconds of samples at or above `rules.world_draws`,
/// each covering the second before it, with no gap longer than [`GAP_S`].
pub(crate) fn world_drawn(rules: &Rules, draws: &[(f64, f64)]) -> Option<f64> {
    let mut run_from: Option<f64> = None;
    let mut before: Option<f64> = None;
    for &(at, d) in draws {
        let gap = before.is_some_and(|b| at - b > GAP_S);
        before = Some(at);
        if d < rules.world_draws {
            run_from = None;
            continue;
        }
        if gap || run_from.is_none() {
            run_from = Some(at - SAMPLE_S);
        }
        if run_from.is_some_and(|from| at - from >= rules.world_hold - 1e-9) {
            return Some(at);
        }
    }
    None
}

/// What the watcher does next.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Verdict {
    /// Go on; the phase to show.
    Going(Phase),
    /// End the process with this code.
    End(u32),
}

/// The phase rule. `now` is seconds after the start, `draws` the meter's
/// samples (seconds after the start, draws per frame) in order,
/// `last_asked` the seconds after the start of the last pipeline the title
/// asked for anew. Pipelines still compiling do not count: Prepare makes them.
pub(crate) fn judge(rules: &Rules, now: f64, draws: &[(f64, f64)], last_asked: f64) -> Verdict {
    // No limit before the world: the player takes the time they take.
    let Some(world) = world_drawn(rules, draws) else { return Verdict::Going(Phase::Loading) };
    // Quiet from the world's frames on: what was asked for while loading does not count.
    let quiet_since = world.max(last_asked);
    let quiet = now - quiet_since;
    if quiet >= rules.quiet || now - world >= rules.max {
        return Verdict::End(DONE_CODE);
    }
    Verdict::Going(if quiet < BUSY_S { Phase::World } else { Phase::Settling })
}

/// The watcher: judges the session twice a second until it ends.
fn watch(rules: Rules) {
    let mut shown = Phase::Loading;
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let now = since_start();
        let last = LAST_MS.load(Relaxed) as f64 / 1000.0;
        let (verdict, world) = {
            let draws = DRAWS.lock().unwrap_or_else(|e| e.into_inner());
            (judge(&rules, now.as_secs_f64(), &draws, last), world_drawn(&rules, &draws))
        };
        match verdict {
            Verdict::Going(phase) => {
                if shown == Phase::Loading && phase != Phase::Loading {
                    tracing::info!(
                        at_s = format!("{:.1}", world.unwrap_or(0.0)),
                        translated = TRANSLATED.load(Relaxed),
                        made = MADE.load(Relaxed),
                        waiting = crate::pipeline::making(),
                        "first-load session: the world is drawn; black screen, no sound, no player input \
                         until the title stops asking for new pipelines"
                    );
                }
                shown = phase;
                PHASE.store(phase as u8, Relaxed);
            }
            Verdict::End(code) => finish(code, world, &rules),
        }
    }
}

/// Run before the session ends the process (`victory-hle`'s audio module
/// takes its mute off).
static AT_END: OnceLock<fn()> = OnceLock::new();

/// Has `f` run before the session ends the process.
pub fn at_end(f: fn()) {
    let _ = AT_END.set(f);
}

/// Saves what was made and ends the process with `code`.
fn finish(code: u32, world: Option<f64>, rules: &Rules) -> ! {
    PHASE.store(Phase::Done as u8, Relaxed);
    let saving = Instant::now();
    if let Some(f) = AT_END.get() {
        f();
    }
    crate::pipeline::save_pipeline_cache();
    crate::pipeline::known::flush_now();
    let elapsed = since_start().as_secs_f64();
    let last = LAST_MS.load(Relaxed) as f64 / 1000.0;
    let world = world.unwrap_or(elapsed);
    let why = if elapsed - world.max(last) < rules.quiet {
        "VICTORY_PRIME_MAX_S came before the title stopped asking for new pipelines"
    } else {
        "the world is drawn and the title asks for no new pipelines (Prepare compiles what is left)"
    };
    tracing::info!(
        code,
        elapsed_s = format!("{elapsed:.1}"),
        world_at_s = format!("{world:.1}"),
        last_asked_s = format!("{last:.1}"),
        translated = TRANSLATED.load(Relaxed),
        made = MADE.load(Relaxed),
        waiting = crate::pipeline::making(),
        save_ms = saving.elapsed().as_millis() as u64,
        "first-load session ends: {why}"
    );
    // Time for the log thread to write that line and for the black screen
    // to show "restarting".
    std::thread::sleep(Duration::from_millis(1000).saturating_sub(saving.elapsed()).max(Duration::from_millis(300)));
    // Ended at once, as the options menu's restart does: unloading the DLLs
    // (Streamline's) may not come back.
    // SAFETY: this process, with what it made saved above.
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        TerminateProcess(GetCurrentProcess(), code);
    }
    unreachable!("the process has ended")
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: Rules = Rules { world_draws: 2000.0, world_hold: 10.0, quiet: 20.0, max: 300.0 };

    /// One sample a second from `from` to `to` (inclusive) at `draws`.
    fn seconds(from: u32, to: u32, draws: f64) -> Vec<(f64, f64)> {
        (from..=to).map(|s| (f64::from(s), draws)).collect()
    }

    #[test]
    fn menus_are_loading_for_as_long_as_they_take() {
        let draws = seconds(1, 3600, 400.0);
        assert_eq!(judge(&RULES, 3600.0, &draws, 0.0), Verdict::Going(Phase::Loading));
    }

    #[test]
    fn ten_seconds_of_world_frames_draw_the_world() {
        let mut draws = seconds(1, 30, 300.0);
        draws.extend(seconds(31, 39, 2500.0));
        assert_eq!(world_drawn(&RULES, &draws), None, "nine seconds are not enough");
        draws.push((40.0, 2600.0));
        assert_eq!(world_drawn(&RULES, &draws), Some(40.0));
    }

    #[test]
    fn with_the_default_hold_one_world_sample_draws_the_world() {
        let rules = Rules { world_draws: 200.0, world_hold: WORLD_HOLD_S, ..RULES };
        // The menus (about 50), then the world's first frame, 5 s after the last.
        let mut draws = seconds(1, 60, 50.0);
        assert_eq!(world_drawn(&rules, &draws), None);
        draws.push((65.0, 954.0));
        assert_eq!(world_drawn(&rules, &draws), Some(65.0));
    }

    #[test]
    fn a_dip_or_a_stall_starts_the_count_again() {
        let mut draws = seconds(1, 8, 3000.0);
        draws.push((9.0, 1500.0));
        draws.extend(seconds(10, 15, 3000.0));
        // No frame presented from 15 s to 25 s: a loading stall.
        draws.extend(seconds(25, 33, 3000.0));
        assert_eq!(world_drawn(&RULES, &draws), None);
        draws.push((34.0, 3000.0));
        assert_eq!(world_drawn(&RULES, &draws), Some(34.0));
    }

    #[test]
    fn the_world_stays_drawn_when_the_draws_drop_later() {
        let mut draws = seconds(1, 10, 3000.0);
        draws.extend(seconds(11, 20, 100.0));
        assert_eq!(world_drawn(&RULES, &draws), Some(10.0));
    }

    #[test]
    fn quiet_after_the_world_ends_the_session() {
        let draws = seconds(1, 100, 3000.0);
        // The world at 10 s; the last new pipeline asked for at 50 s.
        assert_eq!(judge(&RULES, 51.0, &draws, 50.0), Verdict::Going(Phase::World));
        assert_eq!(judge(&RULES, 60.0, &draws, 50.0), Verdict::Going(Phase::Settling));
        assert_eq!(judge(&RULES, 69.9, &draws, 50.0), Verdict::Going(Phase::Settling));
        assert_eq!(judge(&RULES, 70.0, &draws, 50.0), Verdict::End(DONE_CODE));
    }

    #[test]
    fn quiet_counts_from_the_world_not_from_loading() {
        let mut draws = seconds(1, 40, 100.0);
        draws.extend(seconds(41, 80, 3000.0));
        // Nothing new asked for since 5 s, the world at 50 s: quiet from 50 s.
        assert_eq!(judge(&RULES, 60.0, &draws, 5.0), Verdict::Going(Phase::Settling));
        assert_eq!(judge(&RULES, 70.0, &draws, 5.0), Verdict::End(DONE_CODE));
    }

    #[test]
    fn new_pipelines_asked_for_keep_it_going() {
        let draws = seconds(1, 100, 3000.0);
        // The world at 10 s, a new pipeline asked for at 89 s.
        assert_eq!(judge(&RULES, 90.0, &draws, 89.0), Verdict::Going(Phase::World));
        assert_eq!(judge(&RULES, 109.0, &draws, 89.0), Verdict::End(DONE_CODE));
    }

    #[test]
    fn the_cap_counts_from_the_world() {
        // Ten minutes in the menus, the world at 610 s, busy ever after.
        let mut draws = seconds(1, 600, 100.0);
        draws.extend(seconds(601, 1000, 3000.0));
        assert_eq!(judge(&RULES, 909.5, &draws, 909.0), Verdict::Going(Phase::World));
        assert_eq!(judge(&RULES, 910.0, &draws, 909.0), Verdict::End(DONE_CODE));
    }

    #[test]
    fn nothing_without_the_switch() {
        // The tests run without `VICTORY_PRIME`.
        if std::env::var_os("VICTORY_PRIME").is_none() {
            assert!(!on());
            assert!(!blocking());
            pipeline_made();
            shader_translated();
            pipeline_asked();
            frame(5000.0);
            assert_eq!(MADE.load(Relaxed), 0);
            assert_eq!(TRANSLATED.load(Relaxed), 0);
            assert_eq!(LAST_MS.load(Relaxed), 0);
            assert!(DRAWS.lock().unwrap().is_empty());
        }
    }
}
