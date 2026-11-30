//! The title's frame rate (`VICTORY_FRAME_INTERVAL_MS`, off without it): the
//! rate Grand Theft Auto VI asks for is a setting of its own, and two
//! places in its code are changed at load to read another.
//!
//! What the title does (game_scarlett_master.exe 1.0.2.1, image offsets):
//!
//! - Its graphics settings hold a frame rate (+0x210 of the settings object,
//!   30 on Series X). Two functions that apply the settings, +0x1e0fb30 and
//!   +0x22434a0, turn it into a frame time: `frame_us = 1e6 /
//!   clamp(rate)`, 0 and 1000 or more being 1000 (the code's "no limit"),
//!   stored at +0x98f84ac.
//! - +0x247ab10 sets the frame interval from it: the display's rate is 60,
//!   or 120 if its mode list (the output's `GetDisplayModeList`) has a
//!   120 Hz mode (+0x2481ca0); the divisor is `min(display / rate, 4)`, or
//!   1 for a rate above the display's; the interval is a table at
//!   +0x61ece60 (`[16667, 16667, 33333, 50000, 66667]` at 60 Hz, `[8333,
//!   8333, 16667, 25000, 33333]` at 120 Hz) and goes to
//!   `SetFrameIntervalX` (device +0x270), with `ScheduleFrameEventX`
//!   (+0x278) after it. At 30 and 60 Hz: 33,333 us, the flat 33.3 ms of the
//!   menus and videos.
//! - +0x120530, once a flag (+0x7453ec9, set by +0x21b77c0) is up, is a
//!   limiter of its own on `QueryPerformanceCounter`: it waits until
//!   `1000 / trunc(1e6 / frame_us)` ms have passed since the last frame.
//! - +0x3eaf5d0 hands `1e6 / frame_us` to scripts, and +0x234490 scales
//!   per-frame amounts by it (1.0 below 60 except 0.7 at 40, 0.5 from 60).
//!
//! - The simulation: +0x22264d0 hands each of its timers the real time
//!   since the last frame (`QueryPerformanceCounter`); +0x2226040 makes the
//!   step of it, at most 1/15 s and at least `1 / rate` (+0x6849844, made
//!   at +0x22435de and +0x2241190 from +0x2241fd0, which reads the same
//!   setting). So at 30 every frame shorter than 33.3 ms still moves game
//!   time 33.3 ms: a fixed 30 Hz step for fast frames, delta time for slow
//!   ones.
//!
//! So reporting a 120 Hz display alone changes nothing at 30 (divisor 4,
//! 33,333 us). Here the two loads of the setting (`mov eax, [reg+210h]`)
//! become `mov eax, rate ; nop`, so the title's frame time, interval and
//! own limiter follow the rate asked for, and +0x2241fd0 returns the rate
//! too (1000 for no limit), so the shortest step follows; the setting
//! itself is left as it is. Each site's bytes, from the load to the store of the frame time, are
//! compared before anything is written; a site whose bytes differ is left
//! alone and said so (another build of the title).

/// The switch: the interval in milliseconds our frame clock ticks at
/// (`victory-gpu`'s `frame`), 0 for no wait at all. `None` if unset or
/// malformed (said why).
pub fn asked_interval_ms() -> Option<f64> {
    let spec = std::env::var("VICTORY_FRAME_INTERVAL_MS").ok()?;
    let ms = parse_interval_ms(&spec);
    if ms.is_none() {
        eprintln!("VIctory: VICTORY_FRAME_INTERVAL_MS={spec}: expected milliseconds from 0 (no wait) to 1000");
    }
    ms
}

/// `16.667` â†’ 16.667; 0 is allowed (no wait), more than a second is not.
pub fn parse_interval_ms(spec: &str) -> Option<f64> {
    spec.trim().parse::<f64>().ok().filter(|ms| ms.is_finite() && (0.0..=1000.0).contains(ms))
}

/// The frame rate the title is given for an interval: `1000 / ms` rounded
/// (16.667 â†’ 60, 8.333 â†’ 120, 33.333 â†’ 30), 0 for no wait (the title's own
/// "no limit"). `VICTORY_TITLE_FPS=<rate>` gives it outright, `off` leaves the
/// title as it is (only our clock changes).
pub fn title_rate(interval_ms: f64, title_fps: Option<&str>) -> Option<u32> {
    match title_fps.map(str::trim) {
        Some("off") => None,
        Some(rate) => rate.parse::<u32>().ok().filter(|r| *r <= 1000),
        None if interval_ms <= 0.0 => Some(0),
        None => Some(((1000.0 / interval_ms).round() as u32).clamp(1, 1000)),
    }
}

/// The frame time the title derives from a rate, in microseconds, as its
/// code computes it (single-precision division, truncated).
pub fn title_frame_us(rate: u32) -> u32 {
    let clamped = if rate == 0 || rate >= 1000 { 1000 } else { rate };
    (1_000_000.0_f32 / clamped as f32) as u32
}

/// The interval the title then asks for (`SetFrameIntervalX`), in
/// microseconds, on a display of 60 Hz (or 120 Hz).
pub fn title_interval_us(rate: u32, display_120: bool) -> u32 {
    const TABLE: [[u32; 5]; 2] = [[16667, 16667, 33333, 50000, 66667], [8333, 8333, 16667, 25000, 33333]];
    let fps = (1_000_000.0_f32 / title_frame_us(rate) as f32) as u32 & 0xffff;
    let display = if display_120 { 120 } else { 60 };
    let index = if fps <= display { (display / fps.max(1)).min(4) } else { 1 };
    TABLE[usize::from(display_120)][index as usize]
}

/// A read of the setting to change: its offset in the image, what it is,
/// and the bytes there (compared first; the replacement goes at the start).
pub struct Site {
    pub at: usize,
    pub kind: Kind,
    pub bytes: &'static [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `mov eax, [reg+210h]` before the frame time is made of it: becomes
    /// `mov eax, rate ; nop` (6 bytes).
    Load,
    /// +0x2241fd0, the rate the timers' shortest step is made of (`1 /
    /// rate`, +0x6849844): `cmp dword [rax+210h], 0` becomes `mov eax, rate
    /// ; jmp` to its `vcvtsi2ss` (7 bytes). Left as it was, the timers step at
    /// least 1/30 s however short the frame: at 60 frames a second the game
    /// ran at twice its speed (run fps-1, menus). For no limit, 1000.
    SimRate,
    /// +0x3eaf5d0, the rate the scripts are told (`1e6 / frame_us`,
    /// truncated): `mov eax, [rip+disp32]` (the frame time) becomes `mov
    /// eax, rate ; ret` (6 bytes). See [`SCRIPTS_SITE`].
    ScriptsRate,
}

/// The function that tells the scripts the frame rate (+0x3eaf5d0): its
/// first instruction, `mov eax, [rip+disp32]` of the frame time
/// (+0x98f84ac). At 60 the scripts are told 59 ([`scripts_told`]): from 60
/// on the title halves a per-frame count it hands them (+0x234490: 1.0
/// below 60, 0.5 from 60), made for twice the frames it draws here, so the
/// world's scripted motion ran at half speed. After
/// trustno1-coder/VIctory-NVIDIA PR #65 (59 told, 0.985 of real time
/// measured at 30 to 36 frames a second) and kylepelham/El1xr's
/// `sim_target.rs`, as Leonida Continued (ProjectLeonida/mandy) has it.
pub const SCRIPTS_SITE: Site = Site { at: 0x3eaf5d0, kind: Kind::ScriptsRate, bytes: &[0x8b, 0x05, 0xd6, 0x8e, 0xa4, 0x05] };

/// The rate the scripts are told for the title's `rate`: 59 at 60, nothing
/// changed at any other rate. `VICTORY_SCRIPTS_59=0` leaves them as they were.
pub fn scripts_told(rate: u32, switch: Option<&str>) -> Option<u32> {
    (rate == 60 && switch.map(str::trim) != Some("0")).then_some(59)
}

/// Environment variable of the longest step the title's game time takes in
/// one frame, in milliseconds (`100`, `125`, `200` or `250`; unset, `0` or
/// `67`: the title's own 1/15 s).
pub const MAX_STEP_ENV: &str = "VICTORY_SIM_MAX_STEP_MS";

/// The title's game timers step `clamp(real time, 1 / rate, 1/15 s)` a
/// frame (+0x2226040, which the frame's timer at +0x22264d0 runs): a frame
/// longer than 66.7 ms moves game time 66.7 ms, so below 15 frames a second,
/// and at every hitch longer than that, the world runs slower than the wall
/// clock and the sound. The ceiling is the constant at [`MAX_STEP_TITLE`],
/// loaded in these two places (`vmovss xmm, [rip+disp32]`, the displacement
/// its last four bytes). After kylepelham/El1xr 9372c47f (game time against
/// the wall clock 0.92 and 0.89 with the title's ceiling, 0.97 and 0.98 with
/// 100 ms), as Leonida Continued (ProjectLeonida/mandy) has it.
const MAX_STEP_LOADS: [(usize, [u8; 4]); 2] = [(0x2226045, [0xc5, 0xfa, 0x10, 0x1d]), (0x2226833, [0xc5, 0xfa, 0x10, 0x05])];

/// The title's ceiling of a frame's game step: its value and the `.rdata`
/// constant that holds it.
const MAX_STEP_TITLE: (f32, usize) = (1.0 / 15.0, 0x6159ec0);

/// The ceilings that can be asked for: milliseconds, the value, and a
/// constant of the image's `.rdata` that already holds it (nothing is added
/// to the image).
const MAX_STEPS: [(u32, f32, usize); 4] = [(100, 0.1, 0x6159dfc), (125, 0.125, 0x615a6b8), (200, 0.2, 0x6159f8c), (250, 0.25, 0x6159ca4)];

/// The ceiling [`MAX_STEP_ENV`] asks for: `Some(None)` for the title's own,
/// `None` if not one of them.
pub fn parse_max_step(text: &str) -> Option<Option<(u32, f32, usize)>> {
    match text.trim() {
        "" | "0" | "67" => Some(None),
        v => {
            let ms = v.parse::<u32>().ok()?;
            MAX_STEPS.iter().copied().find(|s| s.0 == ms).map(Some)
        }
    }
}

/// One place to check and maybe change: its offset, what must be there,
/// and what goes there (the same bytes for a place only checked).
#[derive(Debug, PartialEq, Eq)]
pub struct Write {
    pub at: usize,
    pub expect: Vec<u8>,
    pub new: Vec<u8>,
}

/// What makes the game step stop at `value` seconds, the constant at
/// `constant`: the title's ceiling and the new one checked to hold their
/// values, then the two loads pointed at the new one.
pub fn max_step_writes(value: f32, constant: usize) -> Vec<Write> {
    let load = |at: usize, op: [u8; 4], target: usize| {
        let disp = (target as i64 - (at as i64 + 8)) as i32;
        [&op[..], &disp.to_le_bytes()].concat()
    };
    let title = MAX_STEP_TITLE.0.to_le_bytes().to_vec();
    let asked = value.to_le_bytes().to_vec();
    let mut writes = vec![
        Write { at: MAX_STEP_TITLE.1, expect: title.clone(), new: title },
        Write { at: constant, expect: asked.clone(), new: asked },
    ];
    for (at, op) in MAX_STEP_LOADS {
        writes.push(Write { at, expect: load(at, op, MAX_STEP_TITLE.1), new: load(at, op, constant) });
    }
    writes
}

/// Applies `writes` to the image of `size` bytes at `base`, all or none:
/// nothing is written unless every place holds what is expected. How many
/// places were changed.
///
/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn apply_all(base: usize, size: usize, writes: &[Write]) -> usize {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let there = |w: &Write| {
        w.new.len() == w.expect.len()
            && w.at.checked_add(w.expect.len()).is_some_and(|end| end <= size)
            // SAFETY: inside the mapped image (checked first); only read.
            && unsafe { std::slice::from_raw_parts((base + w.at) as *const u8, w.expect.len()) } == w.expect
    };
    if !writes.iter().all(there) {
        return 0;
    }
    let mut changed = 0;
    for w in writes.iter().filter(|w| w.new != w.expect) {
        let at = base + w.at;
        let mut old = 0;
        // SAFETY: bytes of the image checked above, made writable for this
        // and put back; nothing runs them yet.
        unsafe {
            if VirtualProtect(at as *const _, w.new.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                continue;
            }
            std::ptr::copy_nonoverlapping(w.new.as_ptr(), at as *mut u8, w.new.len());
            VirtualProtect(at as *const _, w.new.len(), old, &mut old);
            FlushInstructionCache(GetCurrentProcess(), at as *const _, w.new.len());
        }
        changed += 1;
    }
    changed
}

/// [`MAX_STEP_ENV`] for the title's image of `size` bytes at `base`: the
/// places changed (0 if unset, the title's own, or another build).
///
/// # Safety
/// As [`apply_all`].
#[cfg(windows)]
pub unsafe fn max_step(base: usize, size: usize) -> usize {
    let Ok(text) = std::env::var(MAX_STEP_ENV) else {
        return 0;
    };
    let (ms, value, constant) = match parse_max_step(&text) {
        Some(Some(asked)) => asked,
        Some(None) => return 0,
        None => {
            tracing::warn!(text, "{MAX_STEP_ENV} wants 100, 125, 200 or 250 (ms), or 0 for the title's 67");
            return 0;
        }
    };
    // SAFETY: forwarded from this function's contract.
    let changed = unsafe { apply_all(base, size, &max_step_writes(value, constant)) };
    if changed == 0 {
        tracing::warn!("{MAX_STEP_ENV}: not patched, the title's bytes are not the ones expected (another build?)");
    } else {
        tracing::info!(ms, changed, "the longest step the title's game time takes a frame ({MAX_STEP_ENV})");
    }
    changed
}

/// The three reads (game_scarlett_master.exe 1.0.2.1, image offsets).
pub const SITES: [Site; 3] = [
    // +0x1e0fb30: mov eax, [rdi+210h] ... mov [+0x98f84ac], eax
    Site {
        at: 0x1e0fc62,
        kind: Kind::Load,
        bytes: &[
            0x8b, 0x87, 0x10, 0x02, 0x00, 0x00, 0xba, 0xe8, 0x03, 0x00, 0x00, 0xc5, 0xfa, 0x10, 0x0d, 0x9f, 0xa1, 0x34, 0x04, 0xb9, 0xe8,
            0x03, 0x00, 0x00, 0x3d, 0xe8, 0x03, 0x00, 0x00, 0x0f, 0x42, 0xd0, 0x85, 0xc0, 0x0f, 0x44, 0xd1, 0xc5, 0xea, 0x2a, 0xc2, 0xc5,
            0xf2, 0x5e, 0xc0, 0xc4, 0xe1, 0xfa, 0x2c, 0xc0, 0x89, 0x05, 0x12, 0x88, 0xae, 0x07,
        ],
    },
    // +0x22434a0: mov eax, [rsi+210h] ... mov [+0x98f84ac], eax
    Site {
        at: 0x224359a,
        kind: Kind::Load,
        bytes: &[
            0x8b, 0x86, 0x10, 0x02, 0x00, 0x00, 0xba, 0xe8, 0x03, 0x00, 0x00, 0xc5, 0xfa, 0x10, 0x0d, 0x67, 0x68, 0xf1, 0x03, 0xb9, 0xe8,
            0x03, 0x00, 0x00, 0x3d, 0xe8, 0x03, 0x00, 0x00, 0x0f, 0x42, 0xd0, 0x85, 0xc0, 0x0f, 0x44, 0xd1, 0xb1, 0xff, 0xc5, 0xea, 0x2a,
            0xc2, 0xc5, 0xf2, 0x5e, 0xc0, 0xc4, 0xe1, 0xfa, 0x2c, 0xc0, 0x89, 0x05, 0xd8, 0x4e, 0x6b, 0x07,
        ],
    },
    // +0x2241fd0: cmp dword [rax+210h], 0 ; je ; call ; mov eax, [rax+210h] ; vcvtsi2ss xmm0, xmm0, rax
    Site {
        at: 0x2241fdb,
        kind: Kind::SimRate,
        bytes: &[
            0x83, 0xb8, 0x10, 0x02, 0x00, 0x00, 0x00, 0x74, 0x12, 0xe8, 0xc7, 0xa1, 0xe0, 0x02, 0x8b, 0x80, 0x10, 0x02, 0x00, 0x00, 0xc4,
            0xe1, 0xfa, 0x2a, 0xc0,
        ],
    },
];

/// Title data worth seeing while it runs (`VICTORY_TIMER_LOG=1`): the frame
/// time (+0x98f84ac) and the limiter's flag (+0x7453ec9).
pub const FRAME_US: usize = 0x98f84ac;
pub const LIMITER_ON: usize = 0x7453ec9;
/// The title's timers (each set up at +0x22261a9 with a step of 0.05 s and
/// 50 ms): +0 and +4 times, +0xc the step in seconds, +0x10 in milliseconds.
pub const TIMERS: [usize; 7] = [0xa943788, 0x856c6b4, 0xabbef40, 0xa958358, 0xa958380, 0x74fa558, 0xa943768];

/// What goes at a site of `kind` for `rate`.
pub fn replacement(kind: Kind, rate: u32) -> Vec<u8> {
    match kind {
        // mov eax, rate ; nop
        Kind::Load => {
            let r = rate.to_le_bytes();
            vec![0xb8, r[0], r[1], r[2], r[3], 0x90]
        }
        // mov eax, rate ; jmp +13 (to the vcvtsi2ss, 20 bytes on)
        Kind::SimRate => {
            let r = (if rate == 0 { 1000 } else { rate }).to_le_bytes();
            vec![0xb8, r[0], r[1], r[2], r[3], 0xeb, 0x0d]
        }
        // mov eax, rate ; ret
        Kind::ScriptsRate => {
            let r = rate.to_le_bytes();
            vec![0xb8, r[0], r[1], r[2], r[3], 0xc3]
        }
    }
}

/// What became of a site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Patched {
    Done,
    /// Its bytes are not the ones expected: left alone.
    Differs,
    Failed(&'static str),
}

/// Makes each site of `sites` in the image of `size` bytes at `base` load
/// `rate`. What became of each, said in the log too.
///
/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize, rate: u32, sites: &[Site]) -> Vec<Patched> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    sites
        .iter()
        .map(|site| {
            let code = replacement(site.kind, rate);
            let len = code.len();
            let done = (|| {
                if site.bytes.len() < len || site.at.checked_add(site.bytes.len()).is_none_or(|end| end > size) {
                    return Patched::Failed("outside the image");
                }
                let at = base + site.at;
                // SAFETY: inside the mapped image (checked above).
                let there = unsafe { std::slice::from_raw_parts(at as *const u8, site.bytes.len()) };
                if there != site.bytes {
                    return Patched::Differs;
                }
                let mut old = 0;
                // SAFETY: the load's bytes, made writable for this and put
                // back; nothing runs them yet.
                unsafe {
                    if VirtualProtect(at as *const _, len, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                        return Patched::Failed("Windows would not make it writable");
                    }
                    std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, len);
                    VirtualProtect(at as *const _, len, old, &mut old);
                    FlushInstructionCache(GetCurrentProcess(), at as *const _, len);
                }
                Patched::Done
            })();
            let offset = format_args!("{:#x}", site.at);
            match done {
                Patched::Done => tracing::info!(site = %offset, kind = ?site.kind, rate, "frame rate: the title's read of its frame rate setting patched (VICTORY_FRAME_INTERVAL_MS)"),
                Patched::Differs => tracing::warn!(site = %offset, "frame rate: not patched, the title's bytes there are not the ones expected (another build?)"),
                Patched::Failed(why) => tracing::warn!(site = %offset, why, "frame rate: not patched"),
            }
            done
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intervals_and_rates() {
        assert_eq!(parse_interval_ms("16.667"), Some(16.667));
        assert_eq!(parse_interval_ms(" 0 "), Some(0.0));
        assert_eq!(parse_interval_ms("-1"), None);
        assert_eq!(parse_interval_ms("fast"), None);
        assert_eq!(parse_interval_ms("1001"), None);
        assert_eq!(title_rate(16.667, None), Some(60));
        assert_eq!(title_rate(8.333, None), Some(120));
        assert_eq!(title_rate(33.333, None), Some(30));
        assert_eq!(title_rate(0.0, None), Some(0));
        assert_eq!(title_rate(0.5, None), Some(1000));
        assert_eq!(title_rate(16.667, Some("off")), None);
        assert_eq!(title_rate(0.0, Some("90")), Some(90));
        assert_eq!(title_rate(0.0, Some("lots")), None);
    }

    /// The title's own arithmetic: its 30 is the 33,333 us the log shows,
    /// on a 60 Hz display and on a 120 Hz one.
    #[test]
    fn the_titles_intervals() {
        assert_eq!(title_frame_us(30), 33333);
        assert_eq!(title_frame_us(60), 16666);
        assert_eq!(title_frame_us(0), 1000);
        assert_eq!(title_frame_us(5000), 1000);
        assert_eq!(title_interval_us(30, false), 33333);
        assert_eq!(title_interval_us(30, true), 33333);
        assert_eq!(title_interval_us(40, true), 25000);
        assert_eq!(title_interval_us(60, false), 16667);
        assert_eq!(title_interval_us(60, true), 16667);
        assert_eq!(title_interval_us(120, true), 8333);
        assert_eq!(title_interval_us(120, false), 16667);
        assert_eq!(title_interval_us(0, false), 16667);
        assert_eq!(title_interval_us(0, true), 8333);
        assert_eq!(title_interval_us(20, false), 50000);
    }


    #[test]
    fn the_sites_are_reads_of_the_setting() {
        for site in SITES.iter().filter(|s| s.kind == Kind::Load) {
            // mov eax, [rdi/rsi+210h]
            assert_eq!(site.bytes[0], 0x8b);
            assert!(matches!(site.bytes[1], 0x86 | 0x87));
            assert_eq!(&site.bytes[2..6], &[0x10, 0x02, 0x00, 0x00]);
            // mov edx, 1000 follows; the window ends with the store of eax.
            assert_eq!(&site.bytes[6..11], &[0xba, 0xe8, 0x03, 0x00, 0x00]);
            assert_eq!(&site.bytes[site.bytes.len() - 6..site.bytes.len() - 4], &[0x89, 0x05]);
            // RIP-relative: the store is of +0x98f84ac.
            let disp = i32::from_le_bytes(site.bytes[site.bytes.len() - 4..].try_into().unwrap());
            let end = site.at + site.bytes.len();
            assert_eq!(end as i64 + i64::from(disp), FRAME_US as i64);
        }
        let sim = SITES.iter().find(|s| s.kind == Kind::SimRate).unwrap();
        // cmp dword [rax+210h], 0 ; ... ; mov eax, [rax+210h] at 14 ; vcvtsi2ss at 20
        assert_eq!(&sim.bytes[..7], &[0x83, 0xb8, 0x10, 0x02, 0x00, 0x00, 0x00]);
        assert_eq!(&sim.bytes[14..20], &[0x8b, 0x80, 0x10, 0x02, 0x00, 0x00]);
        assert_eq!(&sim.bytes[20..], &[0xc4, 0xe1, 0xfa, 0x2a, 0xc0]);
        let code = replacement(Kind::SimRate, 60);
        assert_eq!(code.len() + usize::from(code[6]), 20, "the jump lands on the vcvtsi2ss");
        assert_eq!(replacement(Kind::Load, 60), [0xb8, 60, 0, 0, 0, 0x90]);
        assert_eq!(replacement(Kind::SimRate, 0)[1..5], 1000u32.to_le_bytes());
    }

    /// The scripts' function answers 59 at once over its load of the frame
    /// time, whose displacement counts from the next instruction.
    #[test]
    fn the_scripts_are_told_fifty_nine_at_sixty() {
        let b = SCRIPTS_SITE.bytes;
        assert_eq!((b[0], b[1]), (0x8b, 0x05), "mov eax, [rip + disp32]");
        let disp = i32::from_le_bytes(b[2..6].try_into().unwrap());
        assert_eq!(SCRIPTS_SITE.at as i64 + 6 + i64::from(disp), FRAME_US as i64);
        assert_eq!(replacement(Kind::ScriptsRate, 59), [0xb8, 59, 0, 0, 0, 0xc3]);
        // One million over 60's frame time, truncated: 60, so 59 is told.
        assert_eq!((1_000_000f32 / title_frame_us(60) as f32) as i32, 60);
        assert_eq!(scripts_told(60, None), Some(59));
        assert_eq!(scripts_told(60, Some("0")), None);
        assert_eq!(scripts_told(30, None), None);
        assert_eq!(scripts_told(120, None), None);
    }

    /// The game step's loads are pointed from the title's 1/15 s at the
    /// constant asked for (Leonida Continued's test, same bytes).
    #[test]
    fn the_game_step_loads_point_at_the_ceiling_asked_for() {
        assert_eq!(parse_max_step(""), Some(None));
        assert_eq!(parse_max_step("67"), Some(None));
        assert_eq!(parse_max_step(" 100 "), Some(Some((100, 0.1, 0x6159dfc))));
        assert_eq!(parse_max_step("150"), None);
        let p = max_step_writes(0.1, 0x6159dfc);
        assert_eq!(p.len(), 4);
        assert_eq!((p[0].at, p[0].expect.as_slice()), (0x6159ec0, (1.0f32 / 15.0).to_le_bytes().as_slice()));
        assert_eq!(p[0].new, p[0].expect);
        assert_eq!((p[1].at, p[1].expect.as_slice()), (0x6159dfc, 0.1f32.to_le_bytes().as_slice()));
        assert_eq!(p[1].new, p[1].expect);
        assert_eq!(p[2].expect, [0xc5, 0xfa, 0x10, 0x1d, 0x73, 0x3e, 0xf3, 0x03]);
        assert_eq!(p[2].new, [0xc5, 0xfa, 0x10, 0x1d, 0xaf, 0x3d, 0xf3, 0x03]);
        assert_eq!(p[3].expect, [0xc5, 0xfa, 0x10, 0x05, 0x85, 0x36, 0xf3, 0x03]);
        assert_eq!(p[3].new, [0xc5, 0xfa, 0x10, 0x05, 0xc1, 0x35, 0xf3, 0x03]);
    }

    /// All or none: one place that differs leaves every place as it was.
    #[cfg(windows)]
    #[test]
    fn step_writes_are_all_or_none() {
        let mut image = vec![0u8; 0x100];
        let w = |at: usize, expect: &[u8], new: &[u8]| Write { at, expect: expect.to_vec(), new: new.to_vec() };
        image[0x10..0x12].copy_from_slice(&[1, 2]);
        image[0x20..0x22].copy_from_slice(&[3, 4]);
        let base = image.as_mut_ptr() as usize;
        // SAFETY: our own buffer, nothing runs it.
        unsafe {
            assert_eq!(apply_all(base, 0x100, &[w(0x10, &[1, 2], &[9, 9]), w(0x20, &[3, 5], &[3, 5])]), 0);
            assert_eq!(apply_all(base, 0x100, &[w(0x10, &[1, 2], &[9, 9]), w(0xff, &[0, 0], &[0, 0])]), 0);
            assert_eq!(image[0x10..0x12], [1, 2]);
            assert_eq!(apply_all(base, 0x100, &[w(0x10, &[1, 2], &[9, 9]), w(0x20, &[3, 4], &[3, 4])]), 1);
        }
        assert_eq!(image[0x10..0x12], [9, 9]);
    }

    #[cfg(windows)]
    #[test]
    fn sites_take_the_rate_and_others_are_left_alone() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree};
        // SAFETY: fresh memory of our own, written and run inside it.
        unsafe {
            let place = VirtualAlloc(std::ptr::null(), 0x10000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as *mut u8;
            assert!(!place.is_null());
            let bytes = SITES[0].bytes;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), place.add(0x100), bytes.len());
            let mut other = SITES[1].bytes.to_vec();
            other[2] = 0x14; // [rsi+214h]
            std::ptr::copy_nonoverlapping(other.as_ptr(), place.add(0x200), other.len());
            // The simulation's rate as a function: rax = settings (+0x210 = 30),
            // the window, ret.
            let settings = [30u32; 0x100];
            let sim = SITES[2].bytes;
            let mut f = vec![0x48, 0xb8];
            f.extend((settings.as_ptr() as u64).to_le_bytes());
            let window_at = f.len();
            f.extend(sim);
            f.push(0xc3);
            std::ptr::copy_nonoverlapping(f.as_ptr(), place.add(0x300), f.len());
            let mine = [
                Site { at: 0x100, kind: Kind::Load, bytes },
                Site { at: 0x200, kind: Kind::Load, bytes: SITES[1].bytes },
                Site { at: 0x300 + window_at, kind: Kind::SimRate, bytes: sim },
                Site { at: 0xfff0, kind: Kind::Load, bytes },
            ];
            let done = apply(place as usize, 0x10000, 60, &mine);
            assert_eq!(done[..3], [Patched::Done, Patched::Differs, Patched::Done]);
            assert!(matches!(done[3], Patched::Failed(_)));
            let after = std::slice::from_raw_parts(place.add(0x100), bytes.len());
            assert_eq!(after[..6], replacement(Kind::Load, 60)[..]);
            assert_eq!(after[6..], bytes[6..]);
            assert_eq!(std::slice::from_raw_parts(place.add(0x200), other.len()), &other[..]);
            let rate: extern "system" fn() -> f32 = std::mem::transmute(place.add(0x300));
            assert_eq!(rate(), 60.0);
            VirtualFree(place.cast(), 0, MEM_RELEASE);
        }
    }
}
