//! A performance overlay: a small rounded, translucent panel (per-pixel alpha through
//! `UpdateLayeredWindow`) in a click-through, topmost tool window at the game window's client-area
//! top-left, on a thread of its own, refreshed twice a second. `VICTORY_OVERLAY=0`: hidden at the
//! start. F10 changes it while one of this process's windows is in front: the picked style,
//! then the other (box or bar), then hidden. The same thread
//! draws the F1 options menu (`crate::menu`) in a window of its own, centred on the game's, and in
//! the first-load session (`VICTORY_PRIME=1`, `crate::prime`) a banner at the top of the game's
//! until the world is drawn, then an opaque black window over its whole client area with the
//! session's progress; that session has no panel, F10 or F1. Not for exclusive
//! fullscreen (the swap chain is windowed, flip model, so a topmost window above it is composed
//! as usual). CPU and GPU percentages are the whole system's, VRAM's second figure is the DXGI
//! budget.
//!
//! Ported from Neptune by Dolberth (Dolberthi/neptune-dolberth-nvidia-8gb; the overlay is
//! zm0kie's), GPL-3.0-or-later, without its F12 screenshots.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, Once};

use windows::Win32::Graphics::Dxgi::{
    DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3,
};
use windows_sys::Win32::Foundation::{FILETIME, HWND, POINT, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, GetSystemTimes};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::pixels::{Bitmap, short_cpu, short_gpu};

/// Frames per second and ms per frame, times 100, from the present path's one-second meter.
static FPS_X100: AtomicU64 = AtomicU64::new(0);
static MS_X100: AtomicU64 = AtomicU64::new(0);
static VISIBLE: AtomicBool = AtomicBool::new(true);
/// The panel drawn as one line across the top ([`render_bar`]) instead of the box.
static BAR: AtomicBool = AtomicBool::new(false);
/// The style picked in the options (`VICTORY_OVERLAY_STYLE`, the F1 menu): F10 shows it
/// first, then the other, then hides the panel ([`f10_next`]).
static PICKED_BAR: AtomicBool = AtomicBool::new(false);

/// `VICTORY_OVERLAY=0`: the panel hidden at the start (F10 and the F1 menu show it).
/// `VICTORY_OVERLAY_STYLE=bar`: drawn as the bar at the top. The first-load session
/// (`VICTORY_PRIME=1`) shows its black screen instead, and F10 and F1 do nothing then.
fn visible_at_start() {
    if std::env::var_os("VICTORY_OVERLAY").is_some_and(|v| v == "0") || crate::prime::on() {
        VISIBLE.store(false, Ordering::Relaxed);
    }
    if std::env::var_os("VICTORY_OVERLAY_STYLE").is_some_and(|v| v == "bar") {
        BAR.store(true, Ordering::Relaxed);
        PICKED_BAR.store(true, Ordering::Relaxed);
    }
}

/// Draws the panel as the bar at the top or as the box (the F1 menu).
pub(crate) fn set_bar(on: bool) {
    BAR.store(on, Ordering::Relaxed);
    PICKED_BAR.store(on, Ordering::Relaxed);
}

/// What F10 does to the panel, as (shown, bar), from the panel as it is and the style picked
/// in the options: hidden, it shows in the picked style; in the picked style, it changes to
/// the other; in the other, it hides (and the next press starts from the picked one again).
fn f10_next(shown: bool, bar: bool, picked_bar: bool) -> (bool, bool) {
    if !shown {
        (true, picked_bar)
    } else if bar == picked_bar {
        (true, !picked_bar)
    } else {
        (false, picked_bar)
    }
}

const VK_F10: i32 = 0x79;
const REFRESH: usize = 1;
const KEYS: usize = 2;

/// What the panel shows.
#[derive(Clone, Default)]
pub(crate) struct Stats {
    fps: f64,
    ms: f64,
    cpu: f64,
    gpu: Option<f64>,
    /// This process's working set, system memory used and total, in GB.
    ram: (f64, f64, f64),
    /// Video memory used and budget, in GB.
    vram: Option<(f64, f64)>,
    cpu_name: String,
    gpu_name: String,
    /// Draws per frame, from the same meter.
    draws: f64,
    /// Of the last thirty seconds of that meter's frame rates: the highest, the lowest and the
    /// mean (none before there are two).
    half_minute: Option<(f64, f64, f64)>,
    /// The console, the render and output sizes, the upscaler, frame generation.
    picture: crate::info::Picture,
    /// Frames shown a second (with frame generation, more than `fps`, the frames rendered).
    shown: f64,
}

/// Draws per frame, times 100, and the meter's last thirty frame rates (one a second).
static DRAWS_X100: AtomicU64 = AtomicU64::new(0);
static RATES: Mutex<std::collections::VecDeque<f64>> = Mutex::new(std::collections::VecDeque::new());

/// Called once a second by the present path's meter.
pub(crate) fn set_frame(fps: f64, ms: f64, draws: f64) {
    FPS_X100.store((fps * 100.0) as u64, Ordering::Relaxed);
    MS_X100.store((ms * 100.0) as u64, Ordering::Relaxed);
    DRAWS_X100.store((draws * 100.0) as u64, Ordering::Relaxed);
    crate::prime::frame(draws);
    let mut rates = RATES.lock().unwrap_or_else(|e| e.into_inner());
    rates.push_back(fps);
    while rates.len() > 30 {
        rates.pop_front();
    }
}

/// Draws per frame, and the highest, lowest and mean of the last thirty seconds' frame rates.
fn more_figures() -> (f64, Option<(f64, f64, f64)>) {
    let rates = RATES.lock().unwrap_or_else(|e| e.into_inner());
    let half_minute = (rates.len() >= 2).then(|| {
        let (high, low) = rates.iter().fold((f64::MIN, f64::MAX), |(h, l), &r| (h.max(r), l.min(r)));
        (high, low, rates.iter().sum::<f64>() / rates.len() as f64)
    });
    (DRAWS_X100.load(Ordering::Relaxed) as f64 / 100.0, half_minute)
}

/// Shows or hides the panel (the F1 menu).
pub(crate) fn set_visible(on: bool) {
    VISIBLE.store(on, Ordering::Relaxed);
    BAR.store(PICKED_BAR.load(Ordering::Relaxed), Ordering::Relaxed);
}

fn frame_figures() -> (f64, f64) {
    (FPS_X100.load(Ordering::Relaxed) as f64 / 100.0, MS_X100.load(Ordering::Relaxed) as f64 / 100.0)
}

/// Starts the overlay thread for the game window `hwnd` (the first call only).
pub(crate) fn start(hwnd: windows::Win32::Foundation::HWND, adapter: Option<IDXGIAdapter3>) {
    static ONCE: Once = Once::new();
    let game = hwnd.0 as usize;
    // The first-load session's watcher, if it is not running yet.
    crate::prime::on();
    ONCE.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("victory-overlay".into())
            .spawn(move || run(game as HWND, adapter));
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "overlay thread not started");
        }
    });
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn ft(t: FILETIME) -> u64 {
    u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)
}

/// System CPU load since the last call, in percent.
struct Cpu(u64, u64);
impl Cpu {
    fn read() -> (u64, u64) {
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut idle, mut kernel, mut user) = (z, z, z);
        // SAFETY: plain out-parameters.
        unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
        // Kernel time includes idle.
        (ft(idle), ft(kernel) + ft(user))
    }
    fn percent(&mut self) -> f64 {
        let (idle, total) = Cpu::read();
        let (di, dt) = (idle.saturating_sub(self.0), total.saturating_sub(self.1));
        *self = Cpu(idle, total);
        if dt == 0 { 0.0 } else { (dt - di.min(dt)) as f64 * 100.0 / dt as f64 }
    }
}

/// The 3D engines' load summed over the instances (PDH, English names so any Windows language works).
struct Gpu3d(*mut std::ffi::c_void, *mut std::ffi::c_void);
impl Gpu3d {
    fn new() -> Option<Self> {
        use windows_sys::Win32::System::Performance::*;
        let (mut query, mut counter) = (std::ptr::null_mut(), std::ptr::null_mut());
        let path = wide(r"\GPU Engine(*engtype_3D)\Utilization Percentage");
        // SAFETY: out handles and a NUL-terminated path.
        unsafe {
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                return None;
            }
            if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 {
                PdhCloseQuery(query);
                return None;
            }
            PdhCollectQueryData(query);
        }
        Some(Gpu3d(query, counter))
    }
    fn percent(&self) -> Option<f64> {
        use windows_sys::Win32::System::Performance::*;
        // SAFETY: the sizing call, then a buffer of the size it named (8-aligned).
        unsafe {
            if PdhCollectQueryData(self.0) != 0 {
                return None;
            }
            let (mut size, mut count) = (0u32, 0u32);
            PdhGetFormattedCounterArrayW(self.1, PDH_FMT_DOUBLE, &mut size, &mut count, std::ptr::null_mut());
            if size == 0 {
                return None;
            }
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let items = buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            if PdhGetFormattedCounterArrayW(self.1, PDH_FMT_DOUBLE, &mut size, &mut count, items) != 0 {
                return None;
            }
            let sum = (0..count as usize)
                .map(|i| &*items.add(i))
                .filter(|item| item.FmtValue.CStatus == 0 || item.FmtValue.CStatus == 1)
                .map(|item| item.FmtValue.Anonymous.doubleValue)
                .sum::<f64>();
            Some(sum.clamp(0.0, 100.0))
        }
    }
}

fn cpu_name() -> String {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let key = wide(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0");
    let value = wide("ProcessorNameString");
    let mut buf = [0u16; 128];
    let mut bytes = std::mem::size_of_val(&buf) as u32;
    // SAFETY: a buffer of the size passed.
    let rc = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut bytes)
    };
    if rc != 0 {
        return "CPU".into();
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len]).trim().to_string()
}

const MB: f64 = 1024.0 * 1024.0;
const GB: f64 = MB * 1024.0;

fn sample(cpu: &mut Cpu, gpu: Option<&Gpu3d>, adapter: Option<&IDXGIAdapter3>, names: &(String, String)) -> Stats {
    // SAFETY: plain structs filled by the calls.
    let (working, used, total) = unsafe {
        let mut pm = std::mem::zeroed::<PROCESS_MEMORY_COUNTERS_EX>();
        pm.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        GetProcessMemoryInfo(GetCurrentProcess(), std::ptr::from_mut(&mut pm).cast(), pm.cb);
        let mut ms = std::mem::zeroed::<MEMORYSTATUSEX>();
        ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        GlobalMemoryStatusEx(&mut ms);
        (pm.WorkingSetSize as f64, (ms.ullTotalPhys - ms.ullAvailPhys) as f64, ms.ullTotalPhys as f64)
    };
    let mut vram = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    // SAFETY: a plain query filling our struct.
    let vram = match adapter.map(|a| unsafe { a.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut vram) }) {
        Some(Ok(())) => Some((vram.CurrentUsage as f64 / GB, vram.Budget as f64 / GB)),
        _ => None,
    };
    let (fps, ms) = frame_figures();
    let (draws, half_minute) = more_figures();
    Stats {
        draws,
        half_minute,
        fps,
        ms,
        cpu: cpu.percent(),
        gpu: gpu.and_then(Gpu3d::percent),
        ram: (working / GB, used / GB, total / GB),
        vram,
        cpu_name: names.0.clone(),
        gpu_name: names.1.clone(),
        picture: crate::info::picture(),
        shown: crate::info::shown(fps),
    }
}

/// "960x540 → 1920x1080", or the one size when they are the same.
fn sizes(p: &crate::info::Picture) -> String {
    match (p.render, p.output) {
        (Some(r), Some(o)) if r != o => format!("{}x{} \u{2192} {}x{}", r[0], r[1], o[0], o[1]),
        (_, Some(o)) => format!("{}x{}", o[0], o[1]),
        (Some(r), None) => format!("{}x{}", r[0], r[1]),
        (None, None) => "...".into(),
    }
}

/// "AMD FSR 3 · 2x", "DLSS · 4x" or off.
fn framegen_text(p: &crate::info::Picture, fps: f64, shown: f64) -> String {
    match p.framegen {
        Some("DLSS") => format!("DLSS \u{b7} {}x", crate::streamline::shown_per_frame()),
        Some(maker) if fps > 0.0 => format!("{maker} FSR 3 \u{b7} {:.1}x", shown / fps),
        Some(maker) => format!("{maker} FSR 3"),
        None => crate::menu::t("desligada", "off").into(),
    }
}

/// Whether a window of this process is in front.
fn ours_in_front() -> bool {
    let mut pid = 0u32;
    // SAFETY: plain queries.
    unsafe {
        let front = GetForegroundWindow();
        GetWindowThreadProcessId(front, &mut pid);
        !front.is_null() && pid == GetCurrentProcessId()
    }
}

/// The panel's gap to the window corner, and its scale, for a frame `h` pixels tall (the design is
/// made for 1080).
pub(crate) fn scale(h: usize) -> f32 {
    (h as f32 / 1080.0).clamp(0.75, 4.0)
}

pub(crate) fn margin(h: usize) -> usize {
    (8.0 * scale(h)).round() as usize
}

const FACE: &str = "Segoe UI";
const BG: [u8; 3] = [12, 13, 16];
const DIM: [u8; 3] = [140, 146, 158];
const DIMMER: [u8; 3] = [104, 110, 122];
const WHITE: [u8; 3] = [240, 242, 246];
/// Font slots: big number, semibold value, regular row, small hardware line.
const BIG: usize = 0;
const VALUE: usize = 1;
const ROW: usize = 2;
const SMALL: usize = 3;

/// GDI as a glyph rasteriser only: each run is drawn white on black, without smoothing, at
/// [`SS`] times the size into a scratch DIB, and each pixel's share of lit samples becomes the
/// coverage the pure canvas blends in the run's colour. (GDI's own grey-scale smoothing gave
/// some runs a heavier weight than others of the same font, run to run.)
struct Gdi {
    dc: HDC,
    fonts: [HFONT; 4],
    /// Ascent of each font, in pixels.
    ascent: [i32; 4],
}

/// Samples per pixel on each axis.
const SS: i32 = 4;

impl Gdi {
    fn new(s: f32) -> Option<Gdi> {
        let face = wide(FACE);
        let make = |px: f32, weight: i32| {
            // SAFETY: a plain font creation.
            unsafe {
                CreateFontW(-(px * s * SS as f32).round() as i32, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, NONANTIALIASED_QUALITY as u32, 0, face.as_ptr())
            }
        };
        // SAFETY: a memory DC compatible with the screen.
        let dc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
        let fonts = [make(34.0, 600), make(15.0, 600), make(14.0, 400), make(12.5, 400)];
        let mut g = Gdi { dc, fonts, ascent: [0; 4] };
        if dc.is_null() || fonts.iter().any(|f| f.is_null()) {
            return None; // Drop frees what exists.
        }
        for i in 0..4 {
            // SAFETY: live DC and font; a plain struct filled by the call.
            unsafe {
                SelectObject(dc, g.fonts[i]);
                let mut tm = std::mem::zeroed::<TEXTMETRICW>();
                GetTextMetricsW(dc, &mut tm);
                g.ascent[i] = (tm.tmAscent + SS / 2) / SS;
            }
        }
        Some(g)
    }

    /// The run's size at [`SS`] times.
    fn extent(&self, font: usize, t: &[u16]) -> (i32, i32) {
        let mut size = SIZE { cx: 0, cy: 0 };
        // SAFETY: live DC and font, a slice and its length.
        unsafe {
            SelectObject(self.dc, self.fonts[font]);
            GetTextExtentPoint32W(self.dc, t.as_ptr(), t.len() as i32, &mut size);
        }
        (size.cx, size.cy)
    }

    fn measure(&self, font: usize, text: &str) -> (i32, i32) {
        let t: Vec<u16> = text.encode_utf16().collect();
        let (w, h) = self.extent(font, &t);
        ((w + SS - 1) / SS, (h + SS - 1) / SS)
    }

    /// Draws `text` with its top-left at (x, y) in `rgb`.
    fn draw(&self, canvas: &mut Bitmap, font: usize, text: &str, x: i32, y: i32, rgb: [u8; 3]) {
        let t: Vec<u16> = text.encode_utf16().collect();
        let (big_w, big_h) = self.extent(font, &t);
        // A pixel of room on the right for overhanging glyphs.
        let (w, h) = ((big_w + SS - 1) / SS + 1, (big_h + SS - 1) / SS);
        if big_w <= 0 || h <= 0 {
            return;
        }
        let (dw, dh) = (w * SS, h * SS);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: dw,
                biHeight: -dh,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [RGBQUAD { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbReserved: 0 }],
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: a DIB section of dw x dh x 4 bytes (zeroed: black) selected for the text, read
        // after GdiFlush, and freed here.
        unsafe {
            let dib = CreateDIBSection(self.dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if dib.is_null() || bits.is_null() {
                return;
            }
            let old = SelectObject(self.dc, dib);
            SelectObject(self.dc, self.fonts[font]);
            SetBkMode(self.dc, TRANSPARENT as i32);
            SetTextColor(self.dc, 0x00ff_ffff);
            TextOutW(self.dc, 0, 0, t.as_ptr(), t.len() as i32);
            GdiFlush();
            let samples = std::slice::from_raw_parts(bits.cast::<u8>(), (dw * dh) as usize * 4);
            let full = (SS * SS) as u32;
            for row in 0..h {
                for col in 0..w {
                    let (px, py) = (x + col, y + row);
                    if px < 0 || py < 0 {
                        continue;
                    }
                    let mut lit = 0;
                    for sy in row * SS..(row + 1) * SS {
                        let line = (sy * dw) as usize * 4;
                        for sx in col * SS..(col + 1) * SS {
                            lit += u32::from(samples[line + sx as usize * 4 + 1] > 127);
                        }
                    }
                    if lit > 0 {
                        canvas.over(px as usize, py as usize, rgb, (lit * 255 + full / 2) / full);
                    }
                }
            }
            SelectObject(self.dc, old);
            DeleteObject(dib);
        }
    }
}

impl Drop for Gdi {
    fn drop(&mut self) {
        // SAFETY: objects this value made.
        unsafe {
            for f in self.fonts {
                if !f.is_null() {
                    DeleteObject(f);
                }
            }
            if !self.dc.is_null() {
                DeleteDC(self.dc);
            }
        }
    }
}

fn fps_colour(fps: f64) -> [u8; 3] {
    if fps >= 55.0 {
        [96, 220, 130]
    } else if fps >= 30.0 {
        [250, 204, 70]
    } else {
        [255, 98, 88]
    }
}

/// Draws the panel for a frame `frame_h` pixels tall: a premultiplied RGBA bitmap, sized to its
/// content.
pub(crate) fn render(stats: &Stats, frame_h: usize) -> Option<Bitmap> {
    let s = scale(frame_h);
    let px = |v: f32| (v * s).round() as i32;
    let g = Gdi::new(s)?;
    let (pad, gap) = (px(12.0), px(10.0));
    let pct = |p: f64| format!("{p:.0}%");
    let rate = |r: f64| if r < 10.0 { format!("{r:.1} fps") } else { format!("{r:.0} fps") };
    let t = crate::menu::t;
    let fg_on = stats.picture.framegen.is_some();
    let mut rows: Vec<(&str, String)> = vec![
        ("Console", stats.picture.console.to_owned()),
        (t("Resolução", "Resolution"), sizes(&stats.picture)),
        ("Upscaler", stats.picture.upscaler.to_owned()),
        (t("Geração de quadros", "Frame generation"), framegen_text(&stats.picture, stats.fps, stats.shown)),
    ];
    if fg_on {
        rows.push((t("Quadros reais", "Real frames"), rate(stats.fps)));
    }
    rows.extend([
        ("30 s high", stats.half_minute.map_or("...".into(), |(high, _, _)| rate(high))),
        ("30 s low", stats.half_minute.map_or("...".into(), |(_, low, _)| rate(low))),
        ("30 s avg", stats.half_minute.map_or("...".into(), |(_, _, mean)| format!("{mean:.1} fps"))),
        ("Draws", format!("{:.0} / frame", stats.draws)),
        ("CPU", pct(stats.cpu)),
        ("GPU", stats.gpu.map_or("n/a".into(), pct)),
        ("RAM", format!("{:.1} GB  \u{b7}  {:.1} / {:.0} GB", stats.ram.0, stats.ram.1, stats.ram.2)),
        ("VRAM", stats.vram.map_or("n/a".into(), |(u, b)| format!("{u:.1} / {b:.1} GB"))),
    ]);
    let hardware = [
        short_cpu(&stats.cpu_name),
        short_gpu(&stats.gpu_name),
        format!("{:.0} GB RAM  \u{b7}  opti-vicity  \u{b7}  build {}", stats.ram.2.round(), option_env!("VICTORY_BUILD").unwrap_or("?")),
    ];
    // With frame generation, the frames shown (the real ones have a row of their own).
    let fps_text = format!("{:.0}", stats.shown);
    let ms_text = format!("{:.1} ms", stats.ms);
    // Width: the widest line, with at least a comfortable minimum.
    let top = g.measure(BIG, &fps_text).0 + px(6.0) + g.measure(SMALL, "FPS").0 + gap * 2 + g.measure(VALUE, &ms_text).0;
    let body = rows.iter().map(|(l, v)| g.measure(ROW, l).0 + gap * 2 + g.measure(ROW, v).0);
    let foot = hardware.iter().map(|t| g.measure(SMALL, t).0);
    let inner = body.chain(foot).chain([top]).max().unwrap_or(0).max(px(190.0));
    let (w, row_h) = (inner + 2 * pad, g.measure(ROW, "Ag").1 + px(3.0));
    let big_h = g.measure(BIG, "0").1;
    let small_h = g.measure(SMALL, "Ag").1 + px(1.0);
    let sep = px(9.0);
    let h = pad + big_h + sep + rows.len() as i32 * row_h + sep + hardware.len() as i32 * small_h + pad - px(1.0);
    let mut bm = Bitmap::new(w as usize, h as usize);
    bm.fill_round((0, 0, w as usize, h as usize), 10.0 * s, BG, 218);

    let right = |font, text: &str| w - pad - g.measure(font, text).0;
    let mut y = pad;
    // The big number with FPS beside it on the same baseline; the frame time at the right edge.
    g.draw(&mut bm, BIG, &fps_text, pad, y, fps_colour(stats.shown));
    let nx = pad + g.measure(BIG, &fps_text).0 + px(6.0);
    g.draw(&mut bm, SMALL, if fg_on { "FPS (FG)" } else { "FPS" }, nx, y + g.ascent[BIG] - g.ascent[SMALL], DIM);
    g.draw(&mut bm, VALUE, &ms_text, right(VALUE, &ms_text), y + g.ascent[BIG] - g.ascent[VALUE], WHITE);
    y += big_h + sep / 2;
    let line = |bm: &mut Bitmap, y: i32| {
        for x in pad..w - pad {
            bm.over(x as usize, y as usize, [255, 255, 255], 24);
        }
    };
    line(&mut bm, y);
    y += sep - sep / 2;
    for (label, value) in &rows {
        g.draw(&mut bm, ROW, label, pad, y, DIM);
        g.draw(&mut bm, ROW, value, right(ROW, value), y, WHITE);
        y += row_h;
    }
    y += sep / 2 - 1;
    line(&mut bm, y);
    y += sep - sep / 2 + 1;
    for (i, t) in hardware.iter().enumerate() {
        g.draw(&mut bm, SMALL, t, pad, y, if i < 2 { DIM } else { DIMMER });
        y += small_h;
    }
    Some(bm)
}

/// Draws the panel as one line for the top of a frame `frame_h` pixels tall: the frame rate large
/// at the left with its frame time under "FPS", then each figure as a small grey name over its
/// value, left to right, split into groups by thin lines. A premultiplied RGBA bitmap, sized to
/// its content.
pub(crate) fn render_bar(stats: &Stats, frame_h: usize) -> Option<Bitmap> {
    let s = scale(frame_h);
    let px = |v: f32| (v * s).round() as i32;
    let g = Gdi::new(s)?;
    let (pad_x, pad_y, gap, group_gap) = (px(14.0), px(6.0), px(18.0), px(26.0));
    let pct = |p: f64| format!("{p:.0}%");
    let rate = |r: f64| if r < 10.0 { format!("{r:.1}") } else { format!("{r:.0}") };
    let t = crate::menu::t;
    let fg_on = stats.picture.framegen.is_some();
    // Groups of (name, value): the frame rates, the machine, the picture.
    let mut rates: Vec<(&str, String)> = Vec::new();
    if fg_on {
        rates.push((t("Reais", "Real"), rate(stats.fps)));
    }
    rates.extend([
        (t("30 s mín", "30 s low"), stats.half_minute.map_or("...".into(), |(_, low, _)| rate(low))),
        (t("30 s méd", "30 s avg"), stats.half_minute.map_or("...".into(), |(_, _, mean)| format!("{mean:.1}"))),
    ]);
    let machine: Vec<(&str, String)> = vec![
        ("CPU", pct(stats.cpu)),
        ("GPU", stats.gpu.map_or("n/a".into(), pct)),
        ("RAM", format!("{:.1} GB", stats.ram.0)),
        ("VRAM", stats.vram.map_or("n/a".into(), |(u, b)| format!("{u:.1} / {b:.1} GB"))),
    ];
    let picture: Vec<(&str, String)> = vec![
        (t("Resolução", "Resolution"), sizes(&stats.picture)),
        ("Upscaler", stats.picture.upscaler.to_owned()),
        ("FG", framegen_text(&stats.picture, stats.fps, stats.shown)),
    ];
    let groups = [rates, machine, picture];
    let fps_text = format!("{:.0}", stats.shown);
    let fps_label = if fg_on { "FPS (FG)" } else { "FPS" };
    let ms_text = format!("{:.1} ms", stats.ms);
    let big_w = g.measure(BIG, &fps_text).0;
    let side_w = g.measure(SMALL, fps_label).0.max(g.measure(SMALL, &ms_text).0);
    let cell_w = |(name, value): &(&str, String)| g.measure(SMALL, name).0.max(g.measure(VALUE, value).0);
    let cells: i32 = groups.iter().map(|group| group.iter().map(cell_w).sum::<i32>() + gap * (group.len() as i32 - 1).max(0)).sum();
    let w = pad_x + big_w + px(6.0) + side_w + groups.len() as i32 * group_gap + cells + pad_x;
    let (big_h, small_h, value_h) = (g.measure(BIG, "0").1, g.measure(SMALL, "Ag").1, g.measure(VALUE, "Ag").1);
    let h = pad_y + big_h.max(small_h + value_h) + pad_y;
    let mut bm = Bitmap::new(w as usize, h as usize);
    bm.fill_round((0, 0, w as usize, h as usize), 8.0 * s, BG, 218);
    let big_y = (h - big_h) / 2;
    g.draw(&mut bm, BIG, &fps_text, pad_x, big_y, fps_colour(stats.shown));
    // "FPS" level with the top of the number, the frame time under it.
    let mut x = pad_x + big_w + px(6.0);
    let pair_y = (h - small_h - value_h) / 2;
    g.draw(&mut bm, SMALL, fps_label, x, pair_y, DIM);
    g.draw(&mut bm, SMALL, &ms_text, x, pair_y + small_h, WHITE);
    x += side_w;
    for group in &groups {
        // A thin line between groups.
        let line_x = x + group_gap / 2;
        for y in pad_y + px(2.0)..h - pad_y - px(2.0) {
            bm.over(line_x as usize, y as usize, [255, 255, 255], 36);
        }
        x += group_gap;
        for (i, cell) in group.iter().enumerate() {
            if i > 0 {
                x += gap;
            }
            g.draw(&mut bm, SMALL, cell.0, x, pair_y, DIM);
            g.draw(&mut bm, VALUE, &cell.1, x, pair_y + small_h, WHITE);
            x += cell_w(cell);
        }
    }
    Some(bm)
}

const ACCENT: [u8; 3] = [90, 160, 255];
const GREEN: [u8; 3] = [96, 220, 130];
const YELLOW: [u8; 3] = [250, 204, 70];
const SOFT: [u8; 3] = [200, 204, 212];

/// Draws the F1 options menu for a frame `frame_h` pixels tall.
pub(crate) fn render_menu(frame_h: usize) -> Option<Bitmap> {
    let s = scale(frame_h) * 1.25;
    let px = |v: f32| (v * s).round() as i32;
    let g = Gdi::new(s)?;
    let t = crate::menu::t;
    let picture = crate::info::picture();
    let (fps, _) = frame_figures();
    let status = format!(
        "{}  \u{b7}  {}  \u{b7}  {}  \u{b7}  FG {}",
        picture.console,
        sizes(&picture),
        picture.upscaler,
        framegen_text(&picture, fps, crate::info::shown(fps))
    );
    let title = t("Opções  \u{b7}  opti-vicity", "Options  \u{b7}  opti-vicity");
    let help = t(
        "\u{2191}\u{2193} escolher     \u{2190}\u{2192} mudar     Enter confirmar     F1/Esc fechar",
        "\u{2191}\u{2193} pick     \u{2190}\u{2192} change     Enter confirm     F1/Esc close",
    );
    let (live_tag, restart_tag) = (t("AO VIVO", "LIVE"), t("AO REINICIAR", "AT RESTART"));
    let arrows = |v: &str| format!("\u{2039}   {v}   \u{203a}");
    crate::menu::with(|m| {
        let pad = px(22.0);
        let gap = px(28.0);
        let row_h = g.measure(ROW, "Ag").1.max(g.measure(VALUE, "Ag").1) + px(12.0);
        let label_w = m.items.iter().map(|i| g.measure(ROW, i.label).0).max().unwrap_or(0);
        let value_w = m.items.iter().flat_map(|i| i.values.iter()).map(|(_, v)| g.measure(VALUE, &arrows(v)).0).max().unwrap_or(0);
        let tag_w = g.measure(SMALL, live_tag).0.max(g.measure(SMALL, restart_tag).0);
        let actions = crate::menu::actions();
        let inner = [
            label_w + px(12.0) + tag_w + gap + value_w,
            g.measure(VALUE, title).0,
            g.measure(SMALL, help).0,
            g.measure(SMALL, &status).0,
            px(420.0),
        ]
        .into_iter()
        .max()
        .unwrap_or(0);
        let w = inner + 2 * pad;
        let small_h = g.measure(SMALL, "Ag").1 + px(2.0);
        let title_h = g.measure(VALUE, "Ag").1 + px(4.0);
        let sep = px(14.0);
        let h = pad + title_h + 2 * small_h + sep + m.items.len() as i32 * row_h + sep + actions.len() as i32 * row_h + sep + small_h + pad;
        let mut bm = Bitmap::new(w as usize, h as usize);
        bm.fill_round((0, 0, w as usize, h as usize), 12.0 * s, BG, 236);
        let line = |bm: &mut Bitmap, y: i32| {
            for x in pad..w - pad {
                bm.over(x as usize, y as usize, [255, 255, 255], 28);
            }
        };
        let mut y = pad;
        g.draw(&mut bm, VALUE, title, pad, y, WHITE);
        y += title_h;
        g.draw(&mut bm, SMALL, help, pad, y, DIM);
        y += small_h;
        g.draw(&mut bm, SMALL, &status, pad, y, ACCENT);
        y += small_h + sep / 2;
        line(&mut bm, y);
        y += sep - sep / 2;
        let row = |bm: &mut Bitmap, y: i32, picked: bool| {
            if picked {
                bm.fill_round(((pad / 2) as usize, y as usize, (w - pad) as usize, row_h as usize), 7.0 * s, [255, 255, 255], 24);
                bm.fill_round(((pad / 2) as usize, (y + px(5.0)) as usize, px(3.0) as usize, (row_h - px(10.0)) as usize), 1.5 * s, ACCENT, 255);
            }
        };
        let centre = |font: usize, y: i32| y + (row_h - g.measure(font, "Ag").1) / 2;
        for (i, item) in m.items.iter().enumerate() {
            let picked = m.at == i;
            row(&mut bm, y, picked);
            g.draw(&mut bm, ROW, item.label, pad, centre(ROW, y), if picked { WHITE } else { SOFT });
            let (shown, live) = m.shown(i);
            let changed = m.changed(i);
            let tag = if live { Some((live_tag, GREEN)) } else if changed { Some((restart_tag, YELLOW)) } else { None };
            if let Some((tag, colour)) = tag {
                g.draw(&mut bm, SMALL, tag, pad + label_w + px(12.0), centre(SMALL, y), colour);
            }
            let value = arrows(&shown);
            let colour = if changed && !live { YELLOW } else { WHITE };
            g.draw(&mut bm, VALUE, &value, w - pad - g.measure(VALUE, &value).0, centre(VALUE, y), colour);
            y += row_h;
        }
        y += sep / 2;
        line(&mut bm, y);
        y += sep - sep / 2;
        for (k, action) in actions.iter().enumerate() {
            let picked = m.at == m.items.len() + k;
            row(&mut bm, y, picked);
            g.draw(&mut bm, ROW, action, pad, centre(ROW, y), if picked { WHITE } else { SOFT });
            y += row_h;
        }
        y += sep;
        let (note, colour) = if m.note.is_empty() {
            (t("Itens AO VIVO mudam na hora; os outros valem ao reiniciar", "LIVE settings change at once; the others apply at restart").to_owned(), DIMMER)
        } else {
            (m.note.clone(), YELLOW)
        };
        g.draw(&mut bm, SMALL, &note, pad, y, colour);
        Some(bm)
    })
}

/// The first-load session's phase in words.
fn phase_text(phase: crate::prime::Phase) -> &'static str {
    use crate::prime::Phase;
    let t = crate::menu::t;
    match phase {
        Phase::Loading => t("Carregando\u{2026}", "Loading\u{2026}"),
        Phase::World | Phase::Settling => t("Mundo carregado, compilando o que falta\u{2026}", "World loaded, compiling what is left\u{2026}"),
        Phase::Done => t("Pronto, reiniciando\u{2026}", "Done, restarting\u{2026}"),
    }
}

/// Draws the first-load session's banner (`VICTORY_PRIME=1`, before the world is drawn) for a
/// frame `frame_h` pixels tall: what the player is to do and what happens next, in the panel's
/// style, sized to its content, for the top of the game window.
pub(crate) fn render_prime_banner(frame_h: usize) -> Option<Bitmap> {
    let s = scale(frame_h.max(1));
    let px = |v: f32| (v * s).round() as i32;
    let g = Gdi::new(s)?;
    let t = crate::menu::t;
    let first = t(
        "Primeira carregada desta vers\u{e3}o: entre no jogo (A / Espa\u{e7}o).",
        "First load of this version: enter the game (A / Space).",
    );
    let second = t(
        "Depois ele termina de preparar tudo e reinicia sozinho, j\u{e1} pronto.",
        "Then it finishes preparing everything and restarts by itself, ready.",
    );
    let (pad_x, pad_y, gap) = (px(18.0), px(10.0), px(4.0));
    let (w1, h1) = g.measure(VALUE, first);
    let (w2, h2) = g.measure(ROW, second);
    let (w, h) = (w1.max(w2) + 2 * pad_x, pad_y + h1 + gap + h2 + pad_y);
    let mut bm = Bitmap::new(w as usize, h as usize);
    bm.fill_round((0, 0, w as usize, h as usize), 10.0 * s, BG, 228);
    // A thin accent line along the left edge, as the menu marks its picked line.
    bm.fill_round((px(6.0) as usize, (pad_y) as usize, px(3.0) as usize, (h - 2 * pad_y) as usize), 1.5 * s, ACCENT, 255);
    g.draw(&mut bm, VALUE, first, (w - w1) / 2, pad_y, WHITE);
    g.draw(&mut bm, ROW, second, (w - w2) / 2, pad_y + h1 + gap, DIM);
    Some(bm)
}

/// Draws the first-load session's screen (`VICTORY_PRIME=1`, from the world on) for a client area `w` x `h`:
/// opaque black over the whole of it, the session's progress centred, so that the title's own
/// picture never shows while it loads the world unattended.
pub(crate) fn render_prime(shown: &crate::prime::Shown, w: usize, h: usize) -> Option<Bitmap> {
    let (w, h) = (w.max(1), h.max(1));
    let s = scale(h) * 1.25;
    let px = |v: f32| (v * s).round() as i32;
    let g = Gdi::new(s)?;
    let t = crate::menu::t;
    let mut bm = Bitmap::new(w, h);
    for p in bm.px.chunks_exact_mut(4) {
        p.copy_from_slice(&[0, 0, 0, 255]);
    }
    let secs = shown.elapsed.as_secs();
    let elapsed = format!("{}:{:02}", secs / 60, secs % 60);
    // Only what is made: the world keeps asking for more as it loads, so an "of how many" would
    // grow under the player's eyes and read as a false total (none is known the first time).
    let counts = format!(
        "{} {}  \u{b7}  {} {}",
        shown.translated,
        t("shaders traduzidos", "shaders translated"),
        shown.made,
        t("pipelines prontos", "pipelines ready"),
    );
    let done = shown.phase == crate::prime::Phase::Done;
    let lines: [(usize, &str, [u8; 3], i32); 5] = [
        (BIG, t("Preparando o jogo pela primeira vez", "Preparing the game for the first time"), WHITE, px(14.0)),
        (
            ROW,
            t(
                "O jogo carrega o mundo uma vez para ficar pronto e depois reinicia sozinho",
                "The game loads the world once to get ready, then restarts by itself",
            ),
            DIM,
            px(34.0),
        ),
        (VALUE, phase_text(shown.phase), if done { GREEN } else { ACCENT }, px(10.0)),
        (BIG, &elapsed, WHITE, px(12.0)),
        (ROW, &counts, DIMMER, 0),
    ];
    let height: i32 = lines.iter().map(|&(font, text, _, after)| g.measure(font, text).1 + after).sum();
    let mut y = (h as i32 - height) / 2;
    for &(font, text, colour, after) in &lines {
        let (tw, th) = g.measure(font, text);
        g.draw(&mut bm, font, text, (w as i32 - tw) / 2, y, colour);
        y += th + after;
    }
    Some(bm)
}

/// Sets the layered window's picture and position in one go.
///
/// # Safety
/// `window` is a live layered window of this thread.
unsafe fn present(window: HWND, bm: &Bitmap, at: POINT) {
    // SAFETY: a 32-bit top-down DIB the size of the bitmap, filled with its premultiplied pixels
    // as BGRA, handed to UpdateLayeredWindow, then freed.
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: bm.w as i32,
                biHeight: -(bm.h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [RGBQUAD { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbReserved: 0 }],
        };
        let mut bits = std::ptr::null_mut();
        let dib = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if !dib.is_null() && !bits.is_null() {
            let dst = std::slice::from_raw_parts_mut(bits.cast::<u8>(), bm.px.len());
            for (d, s) in dst.chunks_exact_mut(4).zip(bm.px.chunks_exact(4)) {
                d.copy_from_slice(&[s[2], s[1], s[0], s[3]]);
            }
            let old = SelectObject(dc, dib);
            let size = SIZE { cx: bm.w as i32, cy: bm.h as i32 };
            let from = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            UpdateLayeredWindow(window, screen, &at, &size, dc, &from, 0, &blend, ULW_ALPHA);
            SelectObject(dc, old);
            DeleteObject(dib);
        }
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    // SAFETY: the standard handlers; the picture is set by `present`, not by painting.
    unsafe {
        match msg {
            WM_NCHITTEST => HTTRANSPARENT as isize,
            WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn run(game: HWND, adapter: Option<IDXGIAdapter3>) {
    let gpu_name = adapter
        .as_ref()
        // SAFETY: a plain query.
        .and_then(|a| unsafe { a.GetDesc().ok() })
        .map(|d| String::from_utf16_lossy(&d.Description).trim_end_matches('\0').trim().to_string())
        .unwrap_or_else(|| "GPU".into());
    let names = (cpu_name(), gpu_name.clone());
    let class = wide("VictoryOverlay");
    // SAFETY: window class and window made and used on this thread only.
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc);
        let window = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            class.as_ptr(),
            class.as_ptr(),
            WS_POPUP,
            0,
            0,
            10,
            10,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if window.is_null() {
            tracing::warn!("overlay window not created");
            return;
        }
        // The F1 menu's window: like the panel's, centred on the game's.
        let menu_window = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            class.as_ptr(),
            class.as_ptr(),
            WS_POPUP,
            0,
            0,
            10,
            10,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        // The first-load session's black screen, over the game's whole client area: owned by the
        // game's window and not topmost, so that it stays over the game when another program is
        // in front (the player still sees no picture) and never covers that program.
        let prime = crate::prime::on();
        let prime_window = if prime {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                class.as_ptr(),
                class.as_ptr(),
                WS_POPUP,
                0,
                0,
                10,
                10,
                game,
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            )
        } else {
            std::ptr::null_mut()
        };
        visible_at_start();
        crate::menu::open_at_start();
        tracing::info!(gpu = %gpu_name, panel = VISIBLE.load(Ordering::Relaxed), "overlay on (F10: panel style, then hidden; F1: options)");
        let mut cpu = Cpu(0, 0);
        cpu.percent();
        let gpu = Gpu3d::new();
        let mut f10 = false;
        let mut menu_keys = [false; crate::menu::WATCHED.len()];
        SetTimer(window, REFRESH, 500, None);
        // Often enough for a short press to be seen (frames last 50 ms and more).
        SetTimer(window, KEYS, 12, None);
        let draw_menu = || {
            if menu_window.is_null() {
                return;
            }
            let mut client = std::mem::zeroed::<RECT>();
            let mut origin = POINT { x: 0, y: 0 };
            let show = !prime
                && crate::SETTINGS_MENU_OPEN.load(Ordering::Relaxed)
                && IsWindow(game) != 0
                && IsIconic(game) == 0
                && GetClientRect(game, &mut client) != 0
                && ClientToScreen(game, &mut origin) != 0;
            let Some(bm) = show.then(|| render_menu(client.bottom.max(1) as usize)).flatten() else {
                ShowWindow(menu_window, SW_HIDE);
                return;
            };
            let at = POINT {
                x: origin.x + (client.right - bm.w as i32).max(0) / 2,
                y: origin.y + (client.bottom - bm.h as i32).max(0) / 2,
            };
            present(menu_window, &bm, at);
            SetWindowPos(menu_window, HWND_TOPMOST, at.x, at.y, bm.w as i32, bm.h as i32, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        };
        let refresh = |cpu: &mut Cpu| {
            let stats = sample(cpu, gpu.as_ref(), adapter.as_ref(), &names);
            let mut client = std::mem::zeroed::<RECT>();
            let mut origin = POINT { x: 0, y: 0 };
            let show = VISIBLE.load(Ordering::Relaxed)
                && IsWindow(game) != 0
                && IsIconic(game) == 0
                && IsWindowVisible(game) != 0
                && ours_in_front()
                && GetClientRect(game, &mut client) != 0
                && ClientToScreen(game, &mut origin) != 0;
            let frame_h = client.bottom.max(1) as usize;
            let drawn = || if BAR.load(Ordering::Relaxed) { render_bar(&stats, frame_h) } else { render(&stats, frame_h) };
            let Some(bm) = show.then(drawn).flatten() else {
                ShowWindow(window, SW_HIDE);
                return;
            };
            let m = margin(client.bottom.max(1) as usize) as i32;
            let at = POINT { x: origin.x + m, y: origin.y + m };
            present(window, &bm, at);
            SetWindowPos(window, HWND_TOPMOST, at.x, at.y, bm.w as i32, bm.h as i32, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        };
        // Shown whether or not the game is in front: owned by the game's window, it stays just
        // above it in the order of windows and goes behind whatever the player switched to.
        let draw_prime = || {
            if prime_window.is_null() {
                return;
            }
            let mut client = std::mem::zeroed::<RECT>();
            let mut origin = POINT { x: 0, y: 0 };
            let show = IsWindow(game) != 0
                && IsIconic(game) == 0
                && IsWindowVisible(game) != 0
                && GetClientRect(game, &mut client) != 0
                && ClientToScreen(game, &mut origin) != 0
                && client.right > 0
                && client.bottom > 0;
            // Before the world: the banner at the top, the game playable. From the world on: the
            // black screen over all of it.
            let black = crate::prime::blocking();
            let drawn = || {
                if black {
                    render_prime(&crate::prime::shown(), client.right as usize, client.bottom as usize)
                } else {
                    render_prime_banner(client.bottom as usize)
                }
            };
            let Some(bm) = show.then(drawn).flatten() else {
                ShowWindow(prime_window, SW_HIDE);
                return;
            };
            let at = if black {
                origin
            } else {
                POINT {
                    x: origin.x + (client.right - bm.w as i32).max(0) / 2,
                    y: origin.y + margin(client.bottom as usize) as i32 * 2,
                }
            };
            present(prime_window, &bm, at);
            // (Its place in the order of windows is the owner's business: not touched.)
            SetWindowPos(
                prime_window,
                std::ptr::null_mut(),
                at.x,
                at.y,
                bm.w as i32,
                bm.h as i32,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
            );
        };
        refresh(&mut cpu);
        draw_menu();
        draw_prime();
        let mut msg = std::mem::zeroed::<MSG>();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            if msg.message == WM_TIMER && msg.hwnd == window {
                if msg.wParam == REFRESH {
                    refresh(&mut cpu);
                    draw_prime();
                    if crate::SETTINGS_MENU_OPEN.load(Ordering::Relaxed) {
                        // The status line (sizes, frame generation) follows the game.
                        draw_menu();
                    }
                } else if !prime {
                    // Edge-triggered: acts on the press, not the hold.
                    let down = |vk| GetAsyncKeyState(vk) < 0;
                    let front = ours_in_front();
                    let d10 = down(VK_F10);
                    if front && d10 && !f10 {
                        let (shown, bar) = f10_next(
                            VISIBLE.load(Ordering::Relaxed),
                            BAR.load(Ordering::Relaxed),
                            PICKED_BAR.load(Ordering::Relaxed),
                        );
                        VISIBLE.store(shown, Ordering::Relaxed);
                        BAR.store(bar, Ordering::Relaxed);
                        refresh(&mut cpu);
                    }
                    f10 = d10;
                    let mut pressed = Vec::new();
                    for (was, &vk) in menu_keys.iter_mut().zip(crate::menu::WATCHED.iter()) {
                        let d = front && down(i32::from(vk));
                        if d && !*was {
                            pressed.push(vk);
                        }
                        *was = d;
                    }
                    let was_bar = BAR.load(Ordering::Relaxed);
                    if !pressed.is_empty() && crate::menu::pressed(&pressed) {
                        let was_visible = IsWindowVisible(window) != 0;
                        draw_menu();
                        if was_visible != VISIBLE.load(Ordering::Relaxed) || was_bar != BAR.load(Ordering::Relaxed) {
                            refresh(&mut cpu);
                        }
                    }
                }
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f10_shows_the_picked_style_then_the_other_then_hides() {
        // Picked the box: box, bar, hidden, box again.
        assert_eq!(f10_next(true, false, false), (true, true));
        assert_eq!(f10_next(true, true, false), (false, false));
        assert_eq!(f10_next(false, false, false), (true, false));
        // Picked the bar: bar, box, hidden, bar again.
        assert_eq!(f10_next(true, true, true), (true, false));
        assert_eq!(f10_next(true, false, true), (false, true));
        assert_eq!(f10_next(false, true, true), (true, true));
    }

    /// Writes a bitmap over the game-ish dark grey as a 24-bit BMP.
    fn save_bmp(bm: &Bitmap, path: &std::path::Path) {
        let row = (bm.w * 3).next_multiple_of(4);
        let mut out = Vec::with_capacity(54 + row * bm.h);
        let size = (54 + row * bm.h) as u32;
        out.extend(b"BM");
        out.extend(size.to_le_bytes());
        out.extend([0u8; 4]);
        out.extend(54u32.to_le_bytes());
        out.extend(40u32.to_le_bytes());
        out.extend((bm.w as i32).to_le_bytes());
        out.extend((bm.h as i32).to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(24u16.to_le_bytes());
        out.extend([0u8; 24]);
        for y in (0..bm.h).rev() {
            let start = out.len();
            for x in 0..bm.w {
                let p = &bm.px[(y * bm.w + x) * 4..][..4];
                let under = 70u32;
                let mix = |c: u8| (u32::from(c) + under * (255 - u32::from(p[3])) / 255).min(255) as u8;
                out.extend([mix(p[2]), mix(p[1]), mix(p[0])]);
            }
            out.resize(start + row, 0);
        }
        std::fs::write(path, out).unwrap();
    }

    /// `VICTORY_OVERLAY_SNAPSHOT_DIR=<folder>`: draws the panel (with frame
    /// generation on), the F1 menu and the first-load session's black screen and
    /// banner at 1080p into BMP files there, to look at.
    #[test]
    #[ignore]
    fn snapshot_panel_and_menu() {
        let Some(dir) = std::env::var_os("VICTORY_OVERLAY_SNAPSHOT_DIR") else { return };
        let dir = std::path::PathBuf::from(dir);
        crate::info::note_upscaler("FSR 3.1");
        crate::info::note_render([960, 540]);
        crate::info::note_output(1920, 1080);
        let stats = Stats {
            fps: 21.7,
            ms: 46.1,
            cpu: 34.0,
            gpu: Some(61.0),
            ram: (9.2, 21.0, 31.9),
            vram: Some((7.9, 11.1)),
            cpu_name: "AMD Ryzen 7 5800X3D 8-Core Processor".into(),
            gpu_name: "NVIDIA GeForce RTX 3080 Ti".into(),
            draws: 4872.0,
            half_minute: Some((22.5, 17.2, 20.9)),
            picture: crate::info::Picture {
                console: "Series S",
                upscaler: "FSR 3.1",
                render: Some([960, 540]),
                output: Some([1920, 1080]),
                framegen: Some("AMD"),
            },
            shown: 43.4,
        };
        save_bmp(&render(&stats, 1080).unwrap(), &dir.join("panel.bmp"));
        save_bmp(&render_bar(&stats, 1080).unwrap(), &dir.join("bar.bmp"));
        save_bmp(&render_menu(1080).unwrap(), &dir.join("menu.bmp"));
        let prime = crate::prime::Shown {
            phase: crate::prime::Phase::Settling,
            elapsed: std::time::Duration::from_secs(197),
            translated: 3412,
            made: 1876,
        };
        save_bmp(&render_prime(&prime, 1920, 1080).unwrap(), &dir.join("prime.bmp"));
        save_bmp(&render_prime_banner(1080).unwrap(), &dir.join("prime_banner.bmp"));
    }
}





