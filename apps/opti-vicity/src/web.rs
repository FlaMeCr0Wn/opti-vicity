//! The launcher's window as a page (`ui/index.html`) in WebView2, the Edge
//! engine Windows 11 has: the same work as the plain window (`ui` in main.rs,
//! still used when WebView2 is missing) with a picture behind it.
//!
//! The page asks with short text messages ("play", "set|key|value", ...);
//! the launcher answers with JSON objects (`{"t":"state",...}`).

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, GetAvailableCoreWebView2BrowserVersionString,
    COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW, ICoreWebView2, ICoreWebView2_3, ICoreWebView2Controller,
    ICoreWebView2Environment, ICoreWebView2File,
    ICoreWebView2WebMessageReceivedEventArgs, ICoreWebView2WebMessageReceivedEventArgs2,
};
use webview2_com::{
    CoTaskMemPWSTR, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, WebMessageReceivedEventHandler,
};
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, SYSTEMTIME, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::CreateSolidBrush;
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows_sys::Win32::UI::Shell::{
    BROWSEINFOW, SHBrowseForFolderW, SHGetPathFromIDListW, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetClientRect, GetMessageW, GetSystemMetrics, IDC_ARROW, LoadCursorW, LoadIconW, MINMAXINFO,
    MSG, PostMessageW, PostQuitMessage, RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, SW_MINIMIZE,
    SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, SendMessageW, SetForegroundWindow, ShowWindow,
    TranslateMessage, WM_APP, WM_DESTROY, WM_GETMINMAXINFO, WM_SIZE, WNDCLASSEXW,
    WS_OVERLAPPEDWINDOW, IsZoomed, NCCALCSIZE_PARAMS, SM_CXFRAME, SM_CXPADDEDBORDER, SM_CYFRAME,
    SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, WM_CLOSE,
    WM_NCCALCSIZE, WM_NCLBUTTONDOWN, HTCAPTION, WS_MAXIMIZEBOX, WS_THICKFRAME,
};

use crate::saves::Saves;
use crate::settings::{self, Config, t};
use crate::work::{self, Event, Plan};

const PAGE: &str = include_str!("../ui/index.html");
/// The window's style: one fixed size (no resizing frame, no maximize box).
const FIXED: u32 = WS_OVERLAPPEDWINDOW & !(WS_THICKFRAME | WS_MAXIMIZEBOX);
/// The official logo (the brand folder holds the icon too): if the icon cannot be read.
const LOGO: &str = include_str!("../../../docs/brand/opti-vicity-logo.svg");
/// The launcher's icon (the V/ mark, white on clear): the main picture for now.
const ICON: &[u8] = include_bytes!("../assets/icon.ico");

/// The largest PNG image in an `.ico` file (its 256 px one), if it has one.
fn icon_png(ico: &[u8]) -> Option<&[u8]> {
    let word = |at: usize| ico.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let long = |at: usize| ico.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    if word(0)? != 0 || word(2)? != 1 {
        return None;
    }
    (0..usize::from(word(4)?))
        .filter_map(|i| {
            let entry = 6 + 16 * i;
            // A width of 0 is 256.
            let width = match *ico.get(entry)? { 0 => 256, w => usize::from(w) };
            let (size, at) = (long(entry + 8)?, long(entry + 12)?);
            let image = ico.get(at..at.checked_add(size)?)?;
            image.starts_with(b"\x89PNG\r\n\x1a\n").then_some((width, image))
        })
        .max_by_key(|&(width, _)| width)
        .map(|(_, image)| image)
}

/// A work event (boxed `Event`).
const WM_EVENT: u32 = WM_APP;
/// What the background count found (boxed `Counted`).
const WM_COUNTED: u32 = WM_APP + 1;
/// A message from the page (boxed `String`), handled outside WebView2's callback.
const WM_PAGE: u32 = WM_APP + 2;
/// How an import ended (boxed `Imported`).
const WM_IMPORTED: u32 = WM_APP + 3;

type Imported = Result<Option<PathBuf>, String>;
/// Work done on another thread that ends on the window's thread (boxed `Job`).
const WM_JOB: u32 = WM_APP + 4;

type Job = Box<dyn FnOnce() + Send>;

const WIDTH: i32 = 1100;
const HEIGHT: i32 = 680;
const MIN_W: i32 = 860;
const MIN_H: i32 = 560;

#[derive(Clone, Copy, PartialEq)]
enum Busy {
    Idle,
    Preparing,
    Running,
}

struct State {
    cfg: Config,
    engine: Option<PathBuf>,
    busy: Busy,
    phase: String,
    run_after: bool,
    /// (left, known) from `victory warm --count`.
    shaders: Option<(u64, u64)>,
    counting: bool,
    /// The NVIDIA driver's shader cache folder, and its size once measured.
    nvidia: bool,
    dxcache: Option<u64>,
    pc: Pc,
    /// A save being imported (play and prepare wait).
    importing: bool,
    /// The cache being deleted (play and prepare wait).
    clearing: bool,
}

#[derive(Default, Clone)]
struct Pc {
    gpu: String,
    cpu: String,
    vram: u64,
    ram: u64,
    threads: usize,
}

struct Counted {
    shaders: Option<(u64, u64)>,
    dxcache: Option<u64>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static WINDOW: AtomicUsize = AtomicUsize::new(0);
static DPI: AtomicU32 = AtomicU32::new(96);

thread_local! {
    static VIEW: RefCell<Option<(ICoreWebView2Controller, ICoreWebView2)>> = const { RefCell::new(None) };
}

fn state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.as_mut().expect("state"))
}

fn window() -> HWND {
    WINDOW.load(Ordering::Relaxed) as HWND
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn s(v: i32) -> i32 {
    v * DPI.load(Ordering::Relaxed) as i32 / 96
}

/// Whether WebView2 is on this PC (Windows 11 has it; Windows 10 mostly).
fn available() -> bool {
    let mut version = PWSTR::null();
    // SAFETY: a plain query; the string is freed by its guard.
    let ok = unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) }.is_ok();
    let version = CoTaskMemPWSTR::from(version);
    ok && !version.to_string().is_empty()
}

/// Runs the page launcher; false when it cannot (no WebView2): the plain
/// window then.
pub fn main() -> bool {
    // SAFETY: COM for this (the window's) thread.
    unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as _) };
    if !available() {
        return false;
    }
    // SAFETY: a plain query.
    DPI.store(unsafe { GetDpiForSystem() }.max(96), Ordering::Relaxed);
    let mut cfg = Config::load();
    let mut autoplay = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--play" => autoplay = true,
            "--game" => {
                if let Some(folder) = args.next().and_then(|g| settings::game_folder(Path::new(&g))) {
                    cfg.game = Some(folder);
                }
            }
            _ => {}
        }
    }
    let dxcache = dxcache_dir();
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(State {
        cfg,
        engine: settings::engine(),
        busy: Busy::Idle,
        phase: String::new(),
        run_after: false,
        shaders: None,
        counting: false,
        nvidia: dxcache.is_some(),
        dxcache: None,
        pc: pc(),
        importing: false,
        clearing: false,
    });

    // SAFETY: plain Win32 set-up and our window procedure.
    let hwnd = unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide("OptiVicityPage");
        let icon = LoadIconW(instance, std::ptr::without_provenance(1));
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            // The page's own colour while it loads.
            hbrBackground: CreateSolidBrush(0x2e0b1a) as _,
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
            hIconSm: icon,
        };
        RegisterClassExW(&wc);
        // No title bar: the page is the whole window (WM_NCCALCSIZE), so the
        // window is the page's size, and it keeps that one size: no
        // resizing edge, no maximize (`FIXED`). (A caption style stays, for
        // Windows' shadow, rounded corners and minimize animation.)
        let (w, h) = (s(WIDTH), s(HEIGHT));
        let (x, y) = ((GetSystemMetrics(SM_CXSCREEN) - w) / 2, (GetSystemMetrics(SM_CYSCREEN) - h) / 2);
        let title = wide("opti vicity");
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            FIXED,
            x.max(0),
            y.max(0),
            w,
            h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        return false;
    }
    WINDOW.store(hwnd as usize, Ordering::Relaxed);
    // SAFETY: our window: its frame measured again (WM_NCCALCSIZE below).
    unsafe { SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER) };
    // SAFETY: our window; a dark title bar (20) with the page's colour (35).
    unsafe {
        let dark: i32 = 1;
        DwmSetWindowAttribute(hwnd, 20, (&raw const dark).cast(), 4);
        let caption: u32 = 0x2e0b1a;
        DwmSetWindowAttribute(hwnd, 35, (&raw const caption).cast(), 4);
        // Rounded corners (Windows 11, DWMWA_WINDOW_CORNER_PREFERENCE = round):
        // without a title bar Windows no longer rounds the window by itself.
        let round: u32 = 2;
        DwmSetWindowAttribute(hwnd, 33, (&raw const round).cast(), 4);
    }
    if let Err(why) = make_view(hwnd) {
        eprintln!("WebView2: {why:?}");
        // SAFETY: our window; the plain one takes over.
        unsafe { DestroyWindow(hwnd) };
        return false;
    }
    // SAFETY: our window.
    unsafe { ShowWindow(hwnd, SW_SHOW) };
    if autoplay {
        post_page("play".into());
    }
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: the message loop.
    unsafe {
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    true
}

fn make_view(hwnd: HWND) -> webview2_com::Result<()> {
    let data = settings::local_dir().join("webview");
    let _ = std::fs::create_dir_all(&data);
    let data = HSTRING::from(data.as_os_str());
    let (tx, rx) = std::sync::mpsc::channel();
    CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| {
            // SAFETY: the handler outlives the call; the data folder is ours.
            unsafe { CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &data, None, &handler) }
                .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |result, environment| {
            result?;
            let _ = tx.send(environment);
            Ok(())
        }),
    )?;
    let environment: ICoreWebView2Environment = rx
        .recv()
        .ok()
        .flatten()
        .ok_or(webview2_com::Error::WindowsError(windows::core::Error::empty()))?;
    let (tx, rx) = std::sync::mpsc::channel();
    let parent = windows::Win32::Foundation::HWND(hwnd);
    CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| {
            // SAFETY: our window as the parent; the handler outlives the call.
            unsafe { environment.CreateCoreWebView2Controller(parent, &handler) }
                .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |result, controller| {
            result?;
            let _ = tx.send(controller);
            Ok(())
        }),
    )?;
    let controller: ICoreWebView2Controller = rx
        .recv()
        .ok()
        .flatten()
        .ok_or(webview2_com::Error::WindowsError(windows::core::Error::empty()))?;
    // SAFETY: the controller and view just made, on their thread.
    unsafe {
        let view = controller.CoreWebView2()?;
        let options = view.Settings()?;
        options.SetAreDefaultContextMenusEnabled(false)?;
        options.SetAreDevToolsEnabled(cfg!(debug_assertions))?;
        options.SetIsStatusBarEnabled(false)?;
        options.SetIsZoomControlEnabled(false)?;
        let mut token = 0i64;
        view.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    let mut text = PWSTR::null();
                    if args.TryGetWebMessageAsString(&mut text).is_ok() {
                        let mut message = CoTaskMemPWSTR::from(text).to_string();
                        // A file dropped on the page comes as an object beside the text.
                        if message == "savedrop" {
                            let Some(path) = dropped_file(&args) else { return Ok(()) };
                            message = format!("savedrop|{path}");
                        }
                        post_page(message);
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        // The background video is served from its folder, under a host name of
        // its own (it is too large for the page itself; `background_video`);
        // without one, from where `fetch_video` puts it.
        let dir = background_video().map_or_else(
            || {
                let dir = settings::local_dir();
                let _ = std::fs::create_dir_all(&dir);
                dir
            },
            |(dir, _)| dir,
        );
        if let Ok(view3) = view.cast::<ICoreWebView2_3>() {
            let _ = view3.SetVirtualHostNameToFolderMapping(
                &HSTRING::from(ASSET_HOST),
                &HSTRING::from(dir.as_os_str()),
                COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW,
            );
        }
        controller.SetIsVisible(true)?;
        VIEW.with(|v| *v.borrow_mut() = Some((controller, view.clone())));
        fit();
        // (NavigateToString takes a page of up to 2 MB: with a background video
        // the picture is not put in, and without one it goes in only if it
        // fits beside the title picture.)
        let (title, video) = (title(), video_tag());
        // Until the video is fetched (or if it cannot be) the picture shows.
        let picture = if background_video().is_none() { background() } else { String::new() };
        let picture = if PAGE.len() + title.len() + picture.len() < 950_000 { picture } else { String::new() };
        let page = PAGE.replace("{{BG}}", &picture).replace("{{TITLE}}", &title).replace("{{VIDEO}}", &video);
        view.NavigateToString(&HSTRING::from(page))?;
    }
    Ok(())
}

/// The background video (by chzin the creator) when the person has none of
/// their own: fetched once from the project's Google Drive into
/// %LOCALAPPDATA%\opti-vicity ([`fetch_video`]) and played from there, so it
/// does not ship beside the exe. Until then, or without a connection, the
/// page keeps its plain background.
const VIDEO_URL: &str = "https://drive.usercontent.google.com/download?id=1Vyg1fQgq7Xtfugc55kwbkazRLZQM-DNN&export=download&confirm=t";
const VIDEO_NAME: &str = "background-video.mp4";

/// Fetches the background video into %LOCALAPPDATA%\opti-vicity once, if
/// there is none, and then has the page play it. Once per launcher start;
/// a fetch that fails is tried again at the next start.
fn fetch_video() {
    static ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if background_video().is_some() || ONCE.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        let dir = settings::local_dir();
        let part = dir.join("background-video.mp4.part");
        if work::fetch_file(VIDEO_URL, &part).is_err() {
            return;
        }
        // An MP4 ("ftyp" at byte 4) of some size, not a page the host sent instead.
        let mp4 = std::fs::read(&part).ok().is_some_and(|b| b.len() > 1 << 20 && b.get(4..8) == Some(b"ftyp"));
        if !mp4 || std::fs::rename(&part, dir.join(VIDEO_NAME)).is_err() {
            let _ = std::fs::remove_file(&part);
            return;
        }
        post_page("videoready".to_owned());
    });
}

/// The picture in the middle of the page: the person's own title picture
/// (`title.png`/`.webp`/`.jpg` beside the launcher or in
/// %LOCALAPPDATA%\opti-vicity; no picture ships with opti-vicity), else the
/// launcher's icon (the V/ mark), and the opti vicity logo if it cannot be read.
fn title() -> String {
    let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    for dir in beside.into_iter().chain([settings::local_dir()]) {
        for (name, mime) in [("title.png", "image/png"), ("title.webp", "image/webp"), ("title.jpg", "image/jpeg")] {
            // (With the background, under NavigateToString's 2 MB.)
            if let Ok(bytes) = std::fs::read(dir.join(name))
                && bytes.len() < 400_000
            {
                return format!(r#"<img class="art" alt="" src="data:{mime};base64,{}">"#, base64(&bytes));
            }
        }
    }
    icon_png(ICON).map_or_else(
        || LOGO.to_owned(),
        |png| format!(r#"<img class="art icon" alt="opti vicity" src="data:image/png;base64,{}">"#, base64(png)),
    )
}

/// The host name the page reaches the background video under.
const ASSET_HOST: &str = "opti.assets";

/// The background video, playing in a loop behind the page:
/// `background-video.mp4` (or `.webm`) beside the launcher or in
/// %LOCALAPPDATA%\opti-vicity (else the CDN's, [`video_tag`]). Its folder and
/// file name.
fn background_video() -> Option<(PathBuf, String)> {
    let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    beside.into_iter().chain([settings::local_dir()]).find_map(|dir| {
        ["background-video.mp4", "background-video.webm"]
            .into_iter()
            .find(|name| dir.join(name).is_file())
            .map(|name| (dir.clone(), name.to_owned()))
    })
}

/// The video element: the [`background_video`] there is, else none yet
/// ([`fetch_video`] gives it its source when it has fetched one).
fn video_tag() -> String {
    let src = background_video().map_or_else(String::new, |(_, name)| format!(r#" src="https://{ASSET_HOST}/{name}""#));
    format!(r#"<video class="bgv" id="bgv"{src} autoplay muted loop playsinline disablepictureinpicture></video>"#)
}

/// The picture behind the page, as a CSS layer ("url(...) ... ,"), or nothing.
/// The person's own file: no picture ships with opti-vicity.
fn background() -> String {
    let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    let dirs = beside.into_iter().chain([settings::local_dir()]);
    for dir in dirs {
        for (name, mime) in [("background.jpg", "image/jpeg"), ("background.png", "image/png"), ("background.webp", "image/webp")] {
            // (NavigateToString takes up to 2 MB: a picture of about 1.4 MB at most.)
            if let Ok(bytes) = std::fs::read(dir.join(name))
                && bytes.len() < 1_400_000
            {
                return format!("url(data:{mime};base64,{}) center bottom/cover no-repeat,", base64(&bytes));
            }
        }
    }
    String::new()
}

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The view fills the window.
fn fit() {
    let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: our window.
    unsafe { GetClientRect(window(), &mut rect) };
    VIEW.with(|v| {
        if let Some((controller, _)) = v.borrow().as_ref() {
            let bounds = windows::Win32::Foundation::RECT {
                left: rect.left,
                top: rect.top,
                right: rect.right,
                bottom: rect.bottom,
            };
            // SAFETY: the live controller, on its thread.
            let _ = unsafe { controller.SetBounds(bounds) };
        }
    });
}

fn post_page(text: String) {
    let boxed = Box::into_raw(Box::new(text));
    // SAFETY: our window; on failure the text is taken back.
    unsafe {
        if PostMessageW(window(), WM_PAGE, 0, boxed as isize) == 0 {
            drop(Box::from_raw(boxed));
        }
    }
}

fn poster() -> impl Fn(Event) + Send + 'static {
    let hwnd = WINDOW.load(Ordering::Relaxed);
    move |event| {
        let boxed = Box::into_raw(Box::new(event));
        // SAFETY: our window; on failure the event is taken back.
        unsafe {
            if PostMessageW(hwnd as HWND, WM_EVENT, 0, boxed as isize) == 0 {
                drop(Box::from_raw(boxed));
            }
        }
    }
}

/// To the page.
fn send(json: &str) {
    VIEW.with(|v| {
        if let Some((_, view)) = v.borrow().as_ref() {
            // SAFETY: the live view, on its thread.
            let _ = unsafe { view.PostWebMessageAsJson(&HSTRING::from(json)) };
        }
    });
}

pub(crate) fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn send_status(text: &str, tone: &str) {
    send(&format!(r#"{{"t":"status","text":{},"tone":"{tone}"}}"#, esc(text)));
}

fn send_alert(title: &str, text: &str) {
    send(&format!(r#"{{"t":"alert","title":{},"text":{}}}"#, esc(title), esc(text)));
}

fn send_state() {
    let json = state(|st| {
        let cache = settings::cache_dir();
        let game = st.cfg.game.as_ref().map(|g| g.display().to_string()).unwrap_or_default();
        let game_ok = st.cfg.game.as_deref().and_then(settings::game_folder).is_some();
        let busy = match st.busy {
            Busy::Idle if st.importing => "importing",
            Busy::Idle if st.clearing => "clearing",
            Busy::Idle => "idle",
            Busy::Preparing => "preparing",
            Busy::Running => "running",
        };
        let first = !cache.join(r"pipelines\known-pipelines.bin").is_file();
        // The full first preparation still to do (`crate::preload`), and the
        // files the next start reads ahead.
        let first_run = st.engine.as_deref().is_some_and(|e| !crate::preload::first_run_done(e, &cache));
        let preload = st
            .cfg
            .game
            .as_deref()
            .and_then(settings::game_folder)
            .and_then(|g| crate::preload::plan_info(&g))
            .map_or("null".into(), |(bytes, own)| format!(r#"{{"bytes":{bytes},"own":{own}}}"#));
        let shaders = match st.shaders {
            Some((left, known)) => format!(r#"{{"left":{left},"known":{known}}}"#),
            None => "null".into(),
        };
        let c = &st.cfg;
        // What will run: a choice whose files are not there is shown as what runs instead.
        let (upscaler, framegen) = settings::resolved(c);
        format!(
            concat!(
                r#"{{"t":"state","lang":"{}","build":{},"busy":"{}","runAfter":{},"engine":{},"game":{},"gameOk":{},"#,
                r#""cfg":{{"series_x":{},"overlay":{},"small_card":{},"mouse":{},"diagnostic":{},"upscaler":{},"render_scale":{},"framegen":{},"skip_prepare":{}}},"#,
                r#""dlss":{},"fsr":{},"shaders":{},"counting":{},"firstSession":{},"firstRun":{},"preload":{},"noask":{},"nvidia":{},"dxcache":{},"#,
                r#""pc":{{"gpu":{},"cpu":{},"vram":{},"ram":{},"threads":{}}}}}"#
            ),
            if settings::portuguese() { "pt" } else { "en" },
            esc(option_env!("OPTI_BUILD").unwrap_or("dev")),
            busy,
            st.run_after,
            st.engine.is_some(),
            esc(&game),
            game_ok,
            c.series_x,
            c.overlay,
            c.small_card,
            c.mouse,
            c.diagnostic,
            esc(upscaler),
            esc(&c.render_scale),
            esc(&framegen),
            c.skip_prepare,
            settings::streamline_dir().is_some(),
            settings::fidelityfx_dir().is_some(),
            shaders,
            st.counting,
            first,
            first_run,
            preload,
            no_ask(st),
            st.nvidia,
            st.dxcache.map_or("null".into(), |b| b.to_string()),
            esc(&st.pc.gpu),
            esc(&st.pc.cpu),
            st.pc.vram,
            st.pc.ram,
            st.pc.threads,
        )
    });
    send(&json);
}

/// "Don't ask again" for this engine build.
fn no_ask_file() -> PathBuf {
    settings::cache_dir().join("opti-noask.txt")
}

fn no_ask(st: &State) -> bool {
    st.engine.as_deref().is_some_and(|engine| {
        std::fs::read_to_string(no_ask_file()).is_ok_and(|s| s.trim() == settings::engine_stamp(engine))
    })
}

/// Counts the shaders left (and measures the driver's cache) off the
/// window's thread, when nothing else runs.
fn count() {
    let job = state(|st| {
        if st.busy != Busy::Idle || st.counting {
            return None;
        }
        let engine = st.engine.clone()?;
        let game = st.cfg.game.as_deref().and_then(settings::game_folder)?;
        st.counting = true;
        Some((engine, game, st.cfg.clone()))
    });
    let Some((engine, game, cfg)) = job else { return };
    send_state();
    let hwnd = WINDOW.load(Ordering::Relaxed);
    std::thread::spawn(move || {
        let shaders = work::shaders_left(&engine, &game, &cfg, &settings::cache_dir());
        let dxcache = dxcache_dir().map(|d| folder_size(&d));
        let boxed = Box::into_raw(Box::new(Counted { shaders, dxcache }));
        // SAFETY: our window; on failure the result is taken back.
        unsafe {
            if PostMessageW(hwnd as HWND, WM_COUNTED, 0, boxed as isize) == 0 {
                drop(Box::from_raw(boxed));
            }
        }
    });
}

/// RAM in use and what to close, every few seconds (`{"t":"ram",...}`); one
/// watcher for the launcher's life, however often the page reloads.
fn watch_ram() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    let json = crate::ram::sample().json();
    send(&json);
    STARTED.call_once(|| {
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3));
                let json = crate::ram::sample().json();
                on_window(move || send(&json));
            }
        });
    });
}

/// Runs `job` on the window's thread (from any thread).
fn on_window(job: impl FnOnce() + Send + 'static) {
    let boxed: *mut Job = Box::into_raw(Box::new(Box::new(job)));
    let hwnd = WINDOW.load(Ordering::Relaxed);
    // SAFETY: our window; on failure the job is taken back.
    unsafe {
        if PostMessageW(hwnd as HWND, WM_JOB, 0, boxed as isize) == 0 {
            drop(Box::from_raw(boxed));
        }
    }
}

/// How much a clean test deletes (`{"t":"cacheinfo",...}`), measured off the
/// window's thread.
fn cache_info() {
    std::thread::spawn(|| {
        // With the driver's own cache for the engine (`crate::drivercache`).
        let cache = folder_size(&settings::cache_dir()) + crate::drivercache::size();
        let nvidia = dxcache_dir().map(|d| folder_size(&d));
        on_window(move || {
            send(&format!(
                r#"{{"t":"cacheinfo","cache":{cache},"nvidia":{}}}"#,
                nvidia.map_or("null".into(), |b| b.to_string())
            ));
        });
    });
}

/// A clean test: the launcher's cache (translated shaders, prepared
/// pipelines, the list of what the game used, the prepared stamp) deleted,
/// with the driver's own cache for the engine (`crate::drivercache`), and with
/// `nvidia` what can be deleted of NVIDIA's shared shader cache. The saves are
/// elsewhere and untouched.
fn clear_cache(nvidia: bool) {
    state(|st| st.clearing = true);
    send_state();
    std::thread::spawn(move || {
        let cache = settings::cache_dir();
        let before = folder_size(&cache);
        let left_cache = remove_cache(&cache);
        // Kept, empty: a missing folder would take the old launcher's cache over again.
        let _ = std::fs::create_dir_all(&cache);
        let (driver, left_driver) = match dxcache_dir().filter(|_| nvidia) {
            Some(dir) => {
                let size = folder_size(&dir);
                (size, remove_contents(&dir))
            }
            None => (0, 0),
        };
        // The driver's own cache for the engine (Windows' D3DSCache, every card):
        // only the engine's folders, never another program's.
        let (engine_driver, left_engine_driver) = crate::drivercache::remove();
        let freed = (before + driver + engine_driver).saturating_sub(left_cache + left_driver + left_engine_driver);
        on_window(move || {
            state(|st| {
                st.clearing = false;
                st.shaders = None;
                if nvidia {
                    st.dxcache = dxcache_dir().map(|d| folder_size(&d));
                }
            });
            let mut text = format!(
                "{} {:.1} GB.",
                t("Apagado:", "Deleted:"),
                freed as f64 / f64::from(1 << 30)
            );
            text += t(
                "\n\nNa próxima vez que jogar, o jogo carrega tudo do zero, como na primeira vez.",
                "\n\nThe next time you play, the game loads everything from scratch, as the first time.",
            );
            if left_cache + left_driver > 0 {
                text += &format!(
                    "{} {:.1} GB.",
                    t(
                        "\n\nAlguns arquivos estavam em uso (por outro programa) e ficaram:",
                        "\n\nSome files were in use (by another program) and stayed:",
                    ),
                    (left_cache + left_driver) as f64 / f64::from(1 << 30)
                );
            }
            send_alert(t("Cache limpo", "Cache cleared"), &text);
            send_state();
            count();
            cache_info();
        });
    });
}

/// Deletes what is inside `dir` (not `dir` itself), going on past files in
/// use; the bytes that stayed.
/// The book of what the title creates (`pipelines\known-*.bin`): no cache but
/// the game's own code, written while it loads. Prepare reads it to compile
/// every pipeline; without it Prepare has nothing to compile until a session.
const BOOK: [&str; 2] = ["known-shaders.bin", "known-pipelines.bin"];

/// Empties the launcher's cache for a clean test, all but the book ([`BOOK`]).
/// Bytes it could not remove.
fn remove_cache(cache: &Path) -> u64 {
    let pipelines = cache.join("pipelines");
    let keep = std::env::temp_dir().join(format!("opti-book-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&keep);
    for name in BOOK {
        let _ = std::fs::rename(pipelines.join(name), keep.join(name));
    }
    let left = remove_contents(cache);
    let _ = std::fs::create_dir_all(&pipelines);
    for name in BOOK {
        let (from, to) = (keep.join(name), pipelines.join(name));
        if std::fs::rename(&from, &to).is_err() && from.is_file() {
            // Another drive: copied, then let go.
            if std::fs::copy(&from, &to).is_ok() {
                let _ = std::fs::remove_file(&from);
            }
        }
    }
    let _ = std::fs::remove_dir(&keep);
    left
}

fn remove_contents(dir: &Path) -> u64 {
    let mut left = 0;
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let gone = if path.is_dir() {
            std::fs::remove_dir_all(&path).is_ok()
        } else {
            std::fs::remove_file(&path).is_ok()
        };
        if !gone {
            left += if path.is_dir() {
                folder_size(&path)
            } else {
                entry.metadata().map_or(0, |m| m.len())
            };
        }
    }
    left
}

fn dxcache_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"NVIDIA\DXCache");
    dir.is_dir().then_some(dir)
}

fn folder_size(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            match entry.metadata() {
                Ok(m) if m.is_dir() => stack.push(entry.path()),
                Ok(m) => total += m.len(),
                Err(_) => {}
            }
        }
    }
    total
}

fn pc() -> Pc {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1};
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut pc = Pc {
        threads: std::thread::available_parallelism().map_or(0, |n| n.get()),
        ..Pc::default()
    };
    // SAFETY: a filled-in size, then a plain query.
    unsafe {
        let mut mem: MEMORYSTATUSEX = std::mem::zeroed();
        mem.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut mem) != 0 {
            pc.ram = mem.ullTotalPhys;
        }
    }
    // SAFETY: DXGI's adapter list, read only.
    unsafe {
        if let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() {
            let mut i = 0;
            while let Ok(adapter) = factory.EnumAdapters1(i) {
                i += 1;
                let Ok(desc) = adapter.GetDesc1() else { continue };
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                    continue;
                }
                let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
                pc.gpu = String::from_utf16_lossy(&desc.Description[..len]).trim().to_owned();
                pc.vram = desc.DedicatedVideoMemory as u64;
                break;
            }
        }
    }
    pc.cpu = cpu_name();
    pc
}

/// The processor's name, as Windows keeps it.
fn cpu_name() -> String {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let key = wide(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0");
    let value = wide("ProcessorNameString");
    let mut buf = [0u16; 256];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: a plain read into our buffer, its size in bytes.
    let ok = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    } == 0;
    if !ok {
        return String::new();
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len]).trim().to_owned()
}

/// What the page asked.
fn on_page(text: &str) {
    let mut parts = text.split('|');
    let cmd = parts.next().unwrap_or_default();
    let idle = state(|st| st.busy == Busy::Idle && !st.importing && !st.clearing);
    match cmd {
        "ready" => {
            send_state();
            count();
            watch_ram();
            fetch_video();
        }
        // The licence travels inside the exe (no LICENSE file ships beside it).
        "license" => send(&format!(r#"{{"t":"license","text":{}}}"#, esc(include_str!("../../../LICENSE")))),
        "videoready" => send(&format!(r#"{{"t":"video","src":"https://{ASSET_HOST}/{VIDEO_NAME}"}}"#)),
        "play" if idle => go(true, false),
        "prepare" if idle => go(false, true),
        "stop" => {
            if state(|st| st.busy == Busy::Preparing) {
                send_status(t("Parando…", "Stopping…"), "muted");
                std::thread::spawn(work::stop);
            }
        }
        "browse" if idle => browse(),
        "showgame" => show_game(),
        "saves" => send_saves(),
        "saveopen" => open_saves(idle),
        "savebackups" => {
            let dir = backups_dir();
            let _ = std::fs::create_dir_all(&dir);
            open("explorer.exe", &format!("\"{}\"", dir.display()));
        }
        "saveimport" if idle => import_save(),
        "cacheinfo" => cache_info(),
        "cacheclear" if idle => clear_cache(parts.next() == Some("1")),
        "savefresh" if idle => fresh_save(),
        "savedrop" => match parts.next() {
            Some(path) if idle => import_archive(PathBuf::from(path)),
            Some(_) => send_alert(
                t("Agora não", "Not now"),
                t(
                    "O save só pode ser trocado com o jogo fechado e nada sendo preparado.",
                    "The save can only be replaced while the game is closed and nothing is being prepared.",
                ),
            ),
            None => {}
        },
        // The window's buttons are on the page (it has no title bar), and the
        // page moves it: a press on its empty parts. (One fixed size.)
        "win" => {
            let hwnd = window();
            // SAFETY: our window, on its thread.
            unsafe {
                match parts.next().unwrap_or_default() {
                    "min" => {
                        ShowWindow(hwnd, SW_MINIMIZE);
                    }
                    "close" => {
                        PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    }
                    "drag" => {
                        ReleaseCapture();
                        SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
                    }
                    _ => {}
                }
            }
        }
        // Settings > Shaders > Make the seed: this PC's book into seed\ beside
        // the launcher, for a release (`crate::preload::export_seed`).
        "seed" => match crate::preload::export_seed(&settings::cache_dir()) {
            Ok(dir) => {
                send_alert(
                    t("Semente pronta", "Seed ready"),
                    &format!(
                        "{}\n\n{}",
                        dir.display(),
                        t(
                            "Mande esta pasta seed junto com o launcher (ao lado do opti-vicity.exe): quem baixar prepara tudo já na primeira vez, sem jogar uma sessão travando antes. Ela fica fora do repositório (tem shaders do jogo).",
                            "Ship this seed folder with the launcher (beside opti-vicity.exe): whoever downloads it prepares everything on the first run, without a stuttering session first. It stays out of the repository (it holds the game's shaders).",
                        )
                    ),
                );
                open("explorer.exe", &format!("\"{}\"", dir.display()));
            }
            Err(why) => send_alert(t("Não foi possível gerar a semente", "Could not make the seed"), &why),
        },
        "logs" => {
            let logs = work::logs_folder();
            let _ = std::fs::create_dir_all(&logs);
            open("explorer.exe", &format!("\"{}\"", logs.display()));
        }
        "nvcp" => {
            // The Store app (current drivers), else the old program.
            open(
                "explorer.exe",
                r"shell:AppsFolder\NVIDIACorp.NVIDIAControlPanel_56jybvy8sckqj!NVIDIACorp.NVIDIAControlPanel",
            );
        }
        "nvidia" if idle => {
            state(|st| st.busy = Busy::Preparing);
            send_state();
            work::get_nvidia(poster());
        }
        "amd" if idle => {
            state(|st| st.busy = Busy::Preparing);
            send_state();
            work::get_amd(poster());
        }
        "ask" => {
            let ask = parts.next() == Some("1");
            let engine = state(|st| st.engine.clone());
            if ask {
                let _ = std::fs::remove_file(no_ask_file());
            } else if let Some(engine) = engine {
                let _ = std::fs::create_dir_all(settings::cache_dir());
                let _ = std::fs::write(no_ask_file(), settings::engine_stamp(&engine));
            }
            send_state();
        }
        "set" if idle => {
            let (Some(key), Some(value)) = (parts.next(), parts.next()) else { return };
            // Nothing that needs files not fetched yet (their buttons are off too).
            if !settings::can_pick(key, value) {
                send_state();
                return;
            }
            let on = value == "1";
            state(|st| {
                let c = &mut st.cfg;
                match key {
                    "series_x" => c.series_x = on,
                    "overlay" => c.overlay = on,
                    "small_card" => c.small_card = on,
                    "diagnostic" => c.diagnostic = on,
                    "mouse" => c.mouse = value.parse().unwrap_or(1.0),
                    "upscaler" => c.upscaler = value.to_owned(),
                    "render_scale" => c.render_scale = value.to_owned(),
                    "framegen" => c.framegen = value.to_owned(),
                    "skip_prepare" => c.skip_prepare = on,
                    _ => return,
                }
                c.save();
            });
            send_state();
        }
        _ => {}
    }
}

/// Play (`run`) or Prepare (`force` without `run`).
fn go(run: bool, force: bool) {
    let plan = state(|st| {
        let engine = st.engine.clone()?;
        let game = st.cfg.game.as_deref().and_then(settings::game_folder)?;
        st.busy = Busy::Preparing;
        st.phase.clear();
        st.run_after = run;
        Some(Plan { engine, game, cfg: st.cfg.clone(), cache: settings::cache_dir(), force_prepare: force, run })
    });
    let Some(plan) = plan else { return };
    send_state();
    send_status("", "muted");
    send(&format!(r#"{{"t":"phase","text":{}}}"#, esc(t("Verificando…", "Checking…"))));
    work::start(plan, poster());
}

fn on_event(event: Event) {
    match event {
        Event::Phase(phase) => {
            state(|st| st.phase = phase.clone());
            send(&format!(r#"{{"t":"phase","text":{}}}"#, esc(&phase)));
        }
        Event::Progress { done, total } => {
            let phase = state(|st| st.phase.clone());
            send(&format!(r#"{{"t":"progress","done":{done},"total":{total},"phase":{}}}"#, esc(&phase)));
        }
        Event::Prepared { recorded_none } => {
            let run_after = state(|st| {
                st.phase.clear();
                if !st.run_after {
                    st.busy = Busy::Idle;
                }
                st.run_after
            });
            send_state();
            if run_after {
                send_status(t("Iniciando o jogo…", "Starting the game…"), "muted");
            } else {
                send_status(
                    if recorded_none {
                        t(
                            "Shaders traduzidos. A lista de pipelines é gravada na primeira sessão de jogo.",
                            "Shaders translated. The pipeline list is written down in the first game session.",
                        )
                    } else {
                        t("Shaders preparados", "Shaders prepared")
                    },
                    "ok",
                );
                count();
            }
        }
        Event::Started => {
            state(|st| st.busy = Busy::Running);
            send_state();
            send_status(t("Jogo aberto", "Game running"), "ok");
            // SAFETY: our window.
            unsafe { ShowWindow(window(), SW_MINIMIZE) };
        }
        Event::Exited(Some(82), _) => {
            // "Save and restart" in the F1 menu.
            state(|st| {
                st.busy = Busy::Idle;
                let game = st.cfg.game.clone();
                st.cfg = Config::load();
                if st.cfg.game.is_none() {
                    st.cfg.game = game;
                }
            });
            send_status(t("Reiniciando com as novas opções…", "Restarting with the new options…"), "muted");
            go(true, false);
        }
        Event::Exited(code, session) => {
            state(|st| st.busy = Busy::Idle);
            send_state();
            if let Some(dir) = &session {
                open("explorer.exe", &format!("/select,\"{}\"", dir.join("summary.txt").display()));
            }
            match code {
                Some(0) if session.is_some() => send_status(
                    t("O jogo fechou. Diagnóstico salvo (pasta aberta no Explorer).", "The game closed. Diagnostic saved (folder opened in Explorer)."),
                    "ok",
                ),
                Some(0) => send_status(t("O jogo fechou", "The game closed"), "muted"),
                other => send_status(
                    &format!(
                        "{} ({}). {}",
                        t("O jogo fechou com erro", "The game closed with an error"),
                        other.map_or("?".into(), |c| c.to_string()),
                        t("Veja em Logs: game.log", "See Logs: game.log")
                    ),
                    "err",
                ),
            }
            // SAFETY: our window.
            unsafe {
                ShowWindow(window(), SW_RESTORE);
                SetForegroundWindow(window());
            }
            count();
        }
        Event::Failed(why) => {
            state(|st| st.busy = Busy::Idle);
            send_state();
            if work::is_stop(&why) {
                send_status(
                    t("Parado. Da próxima vez continua de onde parou.", "Stopped. Next time it goes on where it stopped."),
                    "muted",
                );
            } else {
                send_status(&format!("{}: {why}", t("Falhou", "Failed")), "err");
            }
            count();
        }
        Event::AmdFetched(result) => {
            state(|st| {
                st.busy = Busy::Idle;
                st.phase.clear();
            });
            send_state();
            match result {
                Ok(()) => send_status(t("AMD FSR instalado. Escolha FSR no Upscaler.", "AMD FSR installed. Pick FSR as the upscaler."), "ok"),
                Err(why) => send_status(&format!("{}: {why}", t("Não consegui baixar o AMD FSR", "Could not get AMD FSR")), "err"),
            }
        }
        Event::NvidiaFetched(result) => {
            state(|st| {
                st.busy = Busy::Idle;
                st.phase.clear();
            });
            send_state();
            match result {
                Ok(()) => send_status(t("Arquivos do DLSS instalados. Escolha DLSS no Upscaler.", "DLSS files installed. Pick DLSS as the upscaler."), "ok"),
                Err(why) => send_status(&format!("{}: {why}", t("Não consegui baixar o DLSS", "Could not get DLSS")), "err"),
            }
        }
        Event::Crashed(report) => {
            send_status(&format!("{}: {}", t("O jogo fechou com erro", "The game closed with an error"), report.short), "err");
            send_alert(t("O jogo fechou com erro", "The game closed with an error"), &report.detail);
        }
        Event::Blocked => {
            send_status(t("O Windows bloqueou o jogo (Controle de Aplicativo Inteligente).", "Windows blocked the game (Smart App Control)."), "err");
            send_alert(
                t("Jogo bloqueado pelo Windows", "Game blocked by Windows"),
                t(
                    "O Windows bloqueou um arquivo que o jogo precisa carregar (erro 4551).\n\n\
                     O opti-vicity converte o executável do jogo numa DLL feita no seu PC, sem assinatura digital, \
                     e o Controle de Aplicativo Inteligente do Windows 11 bloqueia arquivos assim.\n\n\
                     Para jogar, desative-o em: Segurança do Windows > Controle de aplicativos e navegador > \
                     Configurações do Controle de Aplicativo Inteligente > Desativado.\n\n\
                     Atenção: em várias versões do Windows 11, depois de desativado ele só volta reinstalando ou restaurando o Windows.\n\n\
                     Se ele já estiver desativado, o bloqueio vem de uma política da empresa ou da escola (ou do modo S).",
                    "Windows blocked a file the game needs to load (error 4551).\n\n\
                     opti-vicity turns the game's executable into a DLL made on your PC, without a digital signature, \
                     and Windows 11's Smart App Control blocks files like that.\n\n\
                     To play, turn it off in: Windows Security > App & browser control > Smart App Control settings > Off.\n\n\
                     Note: on several Windows 11 versions, once off it only comes back by reinstalling or resetting Windows.\n\n\
                     If it is already off, the block comes from a work or school policy (or S mode).",
                ),
            );
        }
    }
}

fn browse() {
    const BIF_RETURNONLYFSDIRS: u32 = 0x1;
    const BIF_NEWDIALOGSTYLE: u32 = 0x40;
    const BIF_NONEWFOLDERBUTTON: u32 = 0x200;
    let start = state(|st| st.cfg.game.clone()).map(|g| wide(&g.display().to_string()));
    let title = wide(t(
        "Escolha a pasta do jogo (a que tem game_scarlett_master.exe)",
        "Choose the game folder (the one with game_scarlett_master.exe)",
    ));
    let mut name = [0u16; 260];
    // SAFETY: a filled-in description; the returned list is freed below.
    unsafe {
        let mut info: BROWSEINFOW = std::mem::zeroed();
        info.hwndOwner = window();
        info.pszDisplayName = name.as_mut_ptr();
        info.lpszTitle = title.as_ptr();
        info.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_NONEWFOLDERBUTTON;
        info.lpfn = Some(browse_start);
        info.lParam = start.as_ref().map_or(0, |s| s.as_ptr() as isize);
        let list = SHBrowseForFolderW(&info);
        if list.is_null() {
            return;
        }
        let mut path = [0u16; 1024];
        let got = SHGetPathFromIDListW(list, path.as_mut_ptr()) != 0;
        CoTaskMemFree(list as *const c_void);
        if got {
            let len = path.iter().position(|&c| c == 0).unwrap_or(path.len());
            let path = PathBuf::from(String::from_utf16_lossy(&path[..len]));
            state(|st| match settings::game_folder(&path) {
                Some(folder) => {
                    st.cfg.game = Some(folder);
                    st.cfg.save();
                }
                // Kept on screen so the person sees what was wrong.
                None => st.cfg.game = Some(path),
            });
            send_state();
            count();
        }
    }
}

unsafe extern "system" fn browse_start(hwnd: HWND, message: u32, _: LPARAM, data: LPARAM) -> i32 {
    const BFFM_INITIALIZED: u32 = 1;
    const BFFM_SETSELECTIONW: u32 = 0x467;
    if message == BFFM_INITIALIZED && data != 0 {
        // SAFETY: the dialog is up; `data` is our terminated path.
        unsafe { SendMessageW(hwnd, BFFM_SETSELECTIONW, 1, data) };
    }
    0
}

fn open(file: &str, params: &str) {
    let (op, file, params) = (wide("open"), wide(file), wide(params));
    // SAFETY: terminated strings.
    unsafe { ShellExecuteW(window(), op.as_ptr(), file.as_ptr(), params.as_ptr(), std::ptr::null(), SW_SHOWNORMAL) };
}

fn backups_dir() -> PathBuf {
    settings::local_dir().join("save-backups")
}

/// `C:\Users\x\AppData\Local\...` as `%LOCALAPPDATA%\...`, to fit the page.
fn short(path: &Path) -> String {
    let text = path.display().to_string();
    match std::env::var("LOCALAPPDATA") {
        Ok(local) if !local.is_empty() && text.to_lowercase().starts_with(&local.to_lowercase()) => {
            format!("%LOCALAPPDATA%{}", &text[local.len()..])
        }
        _ => text,
    }
}

fn game() -> Option<PathBuf> {
    state(|st| st.cfg.game.as_deref().and_then(settings::game_folder))
}

/// What the save window shows (`{"t":"saves",...}`).
fn send_saves() {
    let importing = state(|st| st.importing);
    let Some(game) = game() else {
        send(r#"{"t":"saves","ok":false}"#);
        return;
    };
    let info = Saves::for_game(&game).info();
    send(&format!(
        r#"{{"t":"saves","ok":true,"folder":{},"last":{},"waiting":{},"backups":{},"importing":{}}}"#,
        esc(&short(&info.folder)),
        info.last,
        info.waiting,
        esc(&short(&backups_dir())),
        importing
    ));
}

/// Opens the save folder (bringing the shared saves over first, while
/// nothing runs).
fn open_saves(idle: bool) {
    let Some(game) = game() else { return };
    let saves = Saves::for_game(&game);
    if idle && let Err(why) = saves.adopt() {
        send_alert(t("Não consegui copiar os saves", "Could not copy the saves"), &why);
        return;
    }
    let folder = saves.folder();
    let _ = std::fs::create_dir_all(&folder);
    open("explorer.exe", &format!("\"{}\"", folder.display()));
    send_saves();
}

/// Asks for an archive, then puts the save in it in place (off the
/// window's thread; `WM_IMPORTED` tells how it went).
fn import_save() {
    if game().is_none() {
        return;
    }
    if let Some(archive) = pick_archive() {
        import_archive(archive);
    }
}

/// `save-backups\<local date and time>`, for what a change moves away.
fn new_backup_dir() -> PathBuf {
    // SAFETY: plain data, filled in by the call.
    let now = unsafe {
        let mut now: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut now);
        now
    };
    backups_dir().join(format!(
        "{:04}-{:02}-{:02} {:02}h{:02}m{:02}s",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    ))
}

/// A new game: the progress goes to a backup, the game's options stay.
fn fresh_save() {
    let Some(game) = game() else { return };
    let backup = new_backup_dir();
    match Saves::for_game(&game).fresh(&backup) {
        Ok(Some(kept)) => send_alert(
            t("Pronto para um jogo novo", "Ready for a new game"),
            &format!(
                "{}{}",
                t(
                    "Na próxima vez que jogar, o jogo começa do início. As opções do jogo foram mantidas.\n\nO save anterior foi guardado em:\n",
                    "The next time you play, the game starts from the beginning. The game's options were kept.\n\nThe previous save was kept in:\n",
                ),
                short(&kept)
            ),
        ),
        Ok(None) => send_alert(
            t("Nenhum save para mover", "No save to move"),
            t("Não há progresso salvo: o jogo já vai começar do início.", "There is no saved progress: the game already starts from the beginning."),
        ),
        Err(why) => send_alert(t("Não foi possível começar do zero", "Could not start over"), &why),
    }
    send_saves();
}

/// Puts the save in `archive` in place (picked, or dropped on the page).
fn import_archive(archive: PathBuf) {
    let Some(game) = game() else { return };
    let backup = new_backup_dir();
    state(|st| st.importing = true);
    send_state();
    send_saves();
    let hwnd = WINDOW.load(Ordering::Relaxed);
    std::thread::spawn(move || {
        let scratch = settings::local_dir().join("save-import");
        let result: Imported = Saves::for_game(&game).import(&archive, &scratch, &backup);
        let boxed = Box::into_raw(Box::new(result));
        // SAFETY: our window; on failure the result is taken back.
        unsafe {
            if PostMessageW(hwnd as HWND, WM_IMPORTED, 0, boxed as isize) == 0 {
                drop(Box::from_raw(boxed));
            }
        }
    });
}

fn imported(result: Imported) {
    state(|st| st.importing = false);
    match result {
        Ok(kept) => {
            let mut text = t(
                "Pronto: o jogo vai abrir com este save.",
                "Done: the game will open with this save.",
            )
            .to_owned();
            if let Some(kept) = kept {
                text += t("\n\nO save que estava aqui foi guardado em:\n", "\n\nThe save that was here was kept in:\n");
                text += &short(&kept);
            }
            send_alert(t("Save importado", "Save imported"), &text);
        }
        Err(why) => send_alert(t("Não foi possível importar", "Could not import"), &why),
    }
    send_state();
    send_saves();
}

/// The path of the first file the page sent with its message
/// (`postMessageWithAdditionalObjects`, from a drop).
fn dropped_file(args: &ICoreWebView2WebMessageReceivedEventArgs) -> Option<String> {
    let args: ICoreWebView2WebMessageReceivedEventArgs2 = args.cast().ok()?;
    // SAFETY: live COM objects from WebView2's callback; the path string is
    // freed by `CoTaskMemPWSTR`.
    unsafe {
        let objects = args.AdditionalObjects().ok()?;
        let mut count = 0;
        objects.Count(&mut count).ok()?;
        if count == 0 {
            return None;
        }
        let file: ICoreWebView2File = objects.GetValueAtIndex(0).ok()?.cast().ok()?;
        let mut path = PWSTR::null();
        file.Path(&mut path).ok()?;
        Some(CoTaskMemPWSTR::from(path).to_string())
    }
}

/// The open-file dialog for a packed save.
fn pick_archive() -> Option<PathBuf> {
    let filter: Vec<u16> = format!(
        "{}\0*.zip;*.rar;*.7z\0{}\0*.*\0\0",
        t("Save compactado (zip, rar, 7z)", "Packed save (zip, rar, 7z)"),
        t("Todos os arquivos", "All files")
    )
    .encode_utf16()
    .collect();
    let title = wide(t("Escolha o save para importar", "Choose the save to import"));
    let mut file = [0u16; 1024];
    // SAFETY: a zeroed description filled in below; the buffers outlive the call.
    unsafe {
        let mut info: OPENFILENAMEW = std::mem::zeroed();
        info.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        info.hwndOwner = window();
        info.lpstrFilter = filter.as_ptr();
        info.nFilterIndex = 1;
        info.lpstrFile = file.as_mut_ptr();
        info.nMaxFile = file.len() as u32;
        info.lpstrTitle = title.as_ptr();
        info.Flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
        if GetOpenFileNameW(&mut info) == 0 {
            return None;
        }
    }
    let len = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    Some(PathBuf::from(String::from_utf16_lossy(&file[..len])))
}

fn show_game() {
    let Some(game) = state(|st| st.cfg.game.clone()) else { return };
    let exe = game.join(settings::TITLE_EXE);
    if exe.is_file() {
        open("explorer.exe", &format!("/select,\"{}\"", exe.display()));
    } else {
        open("explorer.exe", &format!("\"{}\"", game.display()));
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        // The page is the whole window: no title bar, no frame. Maximized,
        // Windows puts the frame past the screen's edge; it is taken back so
        // the page fits the screen.
        WM_NCCALCSIZE if wparam != 0 => {
            // SAFETY: our window; the structure Windows hands us for this message.
            unsafe {
                if IsZoomed(hwnd) != 0 {
                    let params = &mut *(lparam as *mut NCCALCSIZE_PARAMS);
                    let pad = GetSystemMetrics(SM_CXPADDEDBORDER);
                    let (fx, fy) = (GetSystemMetrics(SM_CXFRAME) + pad, GetSystemMetrics(SM_CYFRAME) + pad);
                    let r = &mut params.rgrc[0];
                    r.left += fx;
                    r.right -= fx;
                    r.top += fy;
                    r.bottom -= fy;
                }
            }
            0
        }
        WM_SIZE => {
            fit();
            0
        }
        WM_GETMINMAXINFO => {
            // SAFETY: the structure Windows hands us for this message.
            let info = unsafe { &mut *(lparam as *mut MINMAXINFO) };
            info.ptMinTrackSize.x = s(MIN_W);
            info.ptMinTrackSize.y = s(MIN_H);
            0
        }
        WM_EVENT => {
            // SAFETY: boxed by `poster` for this message.
            let event = unsafe { Box::from_raw(lparam as *mut Event) };
            on_event(*event);
            0
        }
        WM_COUNTED => {
            // SAFETY: boxed by `count` for this message.
            let counted = unsafe { Box::from_raw(lparam as *mut Counted) };
            state(|st| {
                st.counting = false;
                st.shaders = counted.shaders;
                if counted.dxcache.is_some() {
                    st.dxcache = counted.dxcache;
                }
            });
            send_state();
            0
        }
        WM_JOB => {
            // SAFETY: boxed by `on_window` for this message.
            let job = unsafe { Box::from_raw(lparam as *mut Job) };
            job();
            0
        }
        WM_IMPORTED => {
            // SAFETY: boxed by `import_save` for this message.
            let result = unsafe { Box::from_raw(lparam as *mut Imported) };
            imported(*result);
            0
        }
        WM_PAGE => {
            // SAFETY: boxed by `post_page` for this message.
            let text = unsafe { Box::from_raw(lparam as *mut String) };
            on_page(&text);
            0
        }
        WM_DESTROY => {
            VIEW.with(|v| {
                if let Some((controller, _)) = v.borrow_mut().take() {
                    // SAFETY: the live controller, closed once.
                    let _ = unsafe { controller.Close() };
                }
            });
            // SAFETY: ends the message loop.
            unsafe { PostQuitMessage(0) };
            0
        }
        // SAFETY: everything else as Windows does it.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_gives_its_256_px_png() {
        let png = icon_png(ICON).expect("a PNG in the icon");
        assert!(png.starts_with(b"\x89PNG"));
        // The PNG header's width: 256.
        assert_eq!(u32::from_be_bytes([png[16], png[17], png[18], png[19]]), 256);
        assert_eq!(icon_png(b"not an icon"), None);
    }

    #[test]
    fn a_clean_test_empties_the_folder_and_keeps_it() {
        let dir = std::env::temp_dir().join(format!("opti-clean-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(r"pipelines\deep")).unwrap();
        std::fs::write(dir.join(r"pipelines\deep\a.bin"), b"abc").unwrap();
        std::fs::write(dir.join("stamp.txt"), b"x").unwrap();
        assert_eq!(remove_contents(&dir), 0);
        assert!(dir.is_dir());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_clean_test_keeps_the_book_of_pipelines() {
        let dir = std::env::temp_dir().join(format!("opti-clean-book-{}", std::process::id()));
        let pipelines = dir.join("pipelines");
        std::fs::create_dir_all(dir.join("shaders")).unwrap();
        std::fs::create_dir_all(&pipelines).unwrap();
        for name in BOOK.iter().chain(&["host-pipelines.bin", "warm-done.txt"]) {
            std::fs::write(pipelines.join(name), name.as_bytes()).unwrap();
        }
        std::fs::write(dir.join(r"shaders\x.dxil"), b"x").unwrap();
        assert_eq!(remove_cache(&dir), 0);
        let mut left: Vec<String> = std::fs::read_dir(&pipelines)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["known-pipelines.bin", "known-shaders.bin"]);
        assert_eq!(std::fs::read(pipelines.join("known-shaders.bin")).unwrap(), b"known-shaders.bin");
        assert!(!dir.join("shaders").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn json_strings_are_escaped() {
        assert_eq!(esc(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(esc("x\ny"), r#""x\ny""#);
    }
}
