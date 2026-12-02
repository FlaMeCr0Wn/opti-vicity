//! What the launcher remembers, where things are, and the settings the game
//! runs with (Yaekai's `scripts/play-3070.ps1` set, with the changes the README lists).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The title's executable in a dump's folder.
pub const TITLE_EXE: &str = "game_scarlett_master.exe";

/// The user interface in Portuguese (the system's language) or English.
pub fn portuguese() -> bool {
    static PT: OnceLock<bool> = OnceLock::new();
    *PT.get_or_init(|| {
        // SAFETY: a plain query.
        let lang = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
        lang & 0x3ff == 0x16
    })
}

/// `pt` in Portuguese, else `en`.
pub fn t(pt: &'static str, en: &'static str) -> &'static str {
    if portuguese() { pt } else { en }
}

/// The launcher's settings, kept in `%LOCALAPPDATA%\opti-vicity\launcher.ini`.
#[derive(Clone, Debug)]
pub struct Config {
    pub game: Option<PathBuf>,
    pub series_x: bool,
    pub overlay: bool,
    /// The overlay's look: "panel" (the box at the top-left), "bar" (one line
    /// across the top, the frame rate large at its left; `VICTORY_OVERLAY_STYLE=bar`)
    /// or "detailed" (the box with what the frame costs; `=detailed`). Picked in
    /// the game's F1 menu, which writes it here.
    pub overlay_style: String,
    /// An 8 GB card: the top texture level is dropped (`VICTORY_TEXTURE_MIP_DROP=1`).
    pub small_card: bool,
    /// Mouse look speed (`VICTORY_MOUSE`; 0 = the mouse is left alone).
    pub mouse: f32,
    /// Diagnostic mode: the detailed log, every long frame, and a sample a
    /// second of memory and disk, with F8 marking the hitches felt
    /// (`logs\diag\<date_time>\`).
    pub diagnostic: bool,
    /// Who upscales: "game" (the console FSR, 1280x720 in only), "fsr" (AMD FSR 3.1 for PC) or
    /// "dlss" (NVIDIA DLSS, RTX cards, with NVIDIA's files the launcher fetches).
    pub upscaler: String,
    /// The scene's size against the picture's: quality, balanced, performance,
    /// ultraperformance (native stops the title).
    pub render_scale: String,
    /// Frame generation: "0" (off), "amd" (AMD FSR 3, 2x) or "2" to "6" (DLSS, RTX 40 and later).
    pub framegen: String,
    /// (No switch on screen; on by default since the WIP after d793db2, where it
    /// took most of the hitches away) The title's GPU view kept unmapped until
    /// touched (`VICTORY_LAZY_GPU_VIEW=1`); `lazy_gpu_view=0` turns it off.
    pub lazy_gpu_view: bool,
    /// Play without preparing the pipelines first (the ~83k the game was seen
    /// creating, and the black-screen first load): each is compiled in play
    /// the first time it is drawn with. The shaders are still translated.
    pub skip_prepare: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            game: None,
            series_x: false,
            overlay: true,
            overlay_style: "panel".into(),
            small_card: false,
            mouse: 1.0,
            diagnostic: false,
            upscaler: "game".into(),
            render_scale: "quality".into(),
            framegen: "0".into(),
            lazy_gpu_view: true,
            skip_prepare: false,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let mut cfg = Self::default();
        let Ok(text) = std::fs::read_to_string(config_file()) else {
            return cfg;
        };
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            let on = value == "1";
            match key {
                "game" if !value.is_empty() => cfg.game = Some(PathBuf::from(value)),
                "series_x" => cfg.series_x = on,
                "overlay" => cfg.overlay = on,
                "overlay_style" if !value.is_empty() => cfg.overlay_style = value.to_ascii_lowercase(),
                "small_card" => cfg.small_card = on,
                "mouse" => cfg.mouse = value.parse().unwrap_or(1.0),
                "diagnostic" => cfg.diagnostic = on,
                "upscaler" if !value.is_empty() => cfg.upscaler = value.to_ascii_lowercase(),
                "render_scale" if !value.is_empty() => cfg.render_scale = value.to_ascii_lowercase(),
                "framegen" if !value.is_empty() => cfg.framegen = value.to_ascii_lowercase(),
                "lazy_gpu_view" => cfg.lazy_gpu_view = on,
                "skip_prepare" => cfg.skip_prepare = on,
                _ => {}
            }
        }
        cfg
    }

    pub fn save(&self) {
        let game = self
            .game
            .as_ref()
            .map(|g| g.display().to_string())
            .unwrap_or_default();
        let text = format!(
            "game={game}\nseries_x={}\noverlay={}\noverlay_style={}\nsmall_card={}\nmouse={}\ndiagnostic={}\nupscaler={}\nrender_scale={}\nframegen={}\nlazy_gpu_view={}\nskip_prepare={}\n",
            u8::from(self.series_x),
            u8::from(self.overlay),
            self.overlay_style,
            u8::from(self.small_card),
            self.mouse,
            u8::from(self.diagnostic),
            self.upscaler,
            self.render_scale,
            self.framegen,
            u8::from(self.lazy_gpu_view),
            u8::from(self.skip_prepare)
        );
        let _ = std::fs::create_dir_all(local_dir());
        let _ = std::fs::write(config_file(), text);
    }
}

/// `%LOCALAPPDATA%\opti-vicity`: settings, cache and logs.
pub fn local_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("opti-vicity")
}

pub fn config_file() -> PathBuf {
    local_dir().join("launcher.ini")
}

pub fn logs_dir() -> PathBuf {
    local_dir().join("logs")
}

/// Translated shaders and compiled pipelines. The first time, the cache of
/// the earlier `play-unificado.ps1` launcher (opti-vicity before this launcher) is taken over (same build, same
/// translations).
pub fn cache_dir() -> PathBuf {
    let cache = local_dir().join("cache");
    if !cache.exists()
        && let Some(old) = std::env::var_os("LOCALAPPDATA")
            .map(|l| PathBuf::from(l).join(r"victory\cache-unificado"))
        && old.is_dir()
    {
        let _ = std::fs::create_dir_all(local_dir());
        let _ = std::fs::rename(&old, &cache);
    }
    cache
}

/// The engine: this exe itself (it runs the engine when given an engine
/// command; `main::engine_command`). `VICTORY_ENGINE` names another
/// (a `victory.exe` under test).
pub fn engine() -> Option<PathBuf> {
    if let Some(other) = std::env::var_os("VICTORY_ENGINE").map(PathBuf::from)
        && other.is_file()
    {
        return Some(other);
    }
    std::env::current_exe().ok()
}

/// A dump's folder from a dropped or picked path: the folder itself, or the
/// folder of its `game_scarlett_master.exe`.
pub fn game_folder(path: &Path) -> Option<PathBuf> {
    let folder = if path.is_file() {
        path.parent()?.to_path_buf()
    } else {
        path.to_path_buf()
    };
    folder.join(TITLE_EXE).is_file().then_some(folder)
}

/// What the cache says about this engine build: shaders and pipelines made
/// ahead for it. The engine's own key for that (`victory prepare-key`: the
/// shader translator and how pipelines are made), so a build that changes
/// neither (the overlay, a counter, a fix elsewhere) keeps the first-load
/// session and the Prepare already done. Each build of the engine used to run
/// both again, because the mark was the file's size and date. An engine too
/// old to answer is marked by its size and date, as before.
pub fn engine_stamp(engine: &Path) -> String {
    let meta = std::fs::metadata(engine).ok();
    let len = meta.as_ref().map_or(0, |m| m.len());
    let modified = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    match prepare_key(engine, len, modified) {
        Some(key) => format!("key:{key}:{PREPARED_FOR}"),
        None => format!("{len}:{modified}:{PREPARED_FOR}"),
    }
}

/// The engine's `prepare-key`, asked once per engine file (by its path, size
/// and date) while the launcher runs.
fn prepare_key(engine: &Path, len: u64, modified: u128) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static ASKED: Mutex<Option<HashMap<(PathBuf, u64, u128), Option<String>>>> = Mutex::new(None);
    let at = (engine.to_path_buf(), len, modified);
    if let Some(known) = ASKED.lock().ok()?.get_or_insert_with(HashMap::new).get(&at) {
        return known.clone();
    }
    let key = ask_prepare_key(engine);
    if let Ok(mut asked) = ASKED.lock() {
        asked.get_or_insert_with(HashMap::new).insert(at, key.clone());
    }
    key
}

fn ask_prepare_key(engine: &Path) -> Option<String> {
    if !engine.is_file() {
        return None;
    }
    let mut cmd = std::process::Command::new(engine);
    cmd.arg("prepare-key").stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().ok().filter(|o| o.status.success())?;
    parse_prepare_key(&String::from_utf8_lossy(&out.stdout))
}

/// The key in the engine's answer: its last line, 32 hex digits.
fn parse_prepare_key(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).rfind(|l| !l.is_empty())?;
    (line.len() == 32 && line.bytes().all(|b| b.is_ascii_hexdigit())).then(|| line.to_ascii_lowercase())
}

/// Settings that change the translations (and so the pipelines): a new value
/// here has the next Play prepare again, as a new engine does.
const PREPARED_FOR: &str = "a4";

pub fn stamp_file(cache: &Path) -> PathBuf {
    cache.join("opti-prepared.txt")
}

/// The programs a driver ended the game making (one 16-digit hash a line):
/// the engine leaves them out (`VICTORY_LEAVE_OUT`). Deleting the file
/// brings them back.
pub fn left_out_file(cache: &Path) -> PathBuf {
    cache.join("leave-out.txt")
}

fn left_out(cache: &Path) -> Vec<String> {
    std::fs::read_to_string(left_out_file(cache))
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_ascii_lowercase())
        .filter(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .collect()
}

/// Adds `hashes` to [`left_out_file`]; the ones that were not there yet.
pub fn remember_left_out(cache: &Path, hashes: &[String]) -> Vec<String> {
    let mut all = left_out(cache);
    let new: Vec<String> = hashes.iter().filter(|h| !all.contains(h)).cloned().collect();
    if !new.is_empty() {
        all.extend(new.iter().cloned());
        let _ = std::fs::create_dir_all(cache);
        let _ = std::fs::write(left_out_file(cache), all.join("\n") + "\n");
    }
    new
}

pub fn prepared(engine: &Path, cache: &Path) -> bool {
    std::fs::read_to_string(stamp_file(cache)).is_ok_and(|s| s.trim() == engine_stamp(engine))
}

/// The environment the engine runs with: Yaekai's play-3070 set with full
/// textures (or MipDrop 1 on 8 GB cards), the first-run fixes and the
/// launcher's choices.
pub fn environment(cfg: &Config, game: &Path, cache: &Path) -> Vec<(String, String)> {
    let mut set: Vec<(String, String)> = vec![
        ("VICTORY_GAME_DIR".into(), game.display().to_string()),
        ("VICTORY_CACHE_DIR".into(), cache.display().to_string()),
        // The launcher's own data folder: saves no other engine build writes.
        ("VICTORY_DATA_DIR".into(), crate::saves::data_dir().display().to_string()),
    ];
    let fixed: &[(&str, &str)] = &[
        ("VICTORY_LOG", "warn"),
        ("VICTORY_PIPELINE_BOOK", "1"),
        ("VICTORY_FRAME_INTERVAL_MS", "16.667"),
        ("VICTORY_DYNAMIC_SLOTS", "524288"),
        ("VICTORY_MAX_PRELUDES", "32"),
        ("VICTORY_CARD_BUFFERS_MB", "1024"),
        ("VICTORY_CARD_WINDOWS_MB", "512"),
        ("VICTORY_TEXTURE_ROOM_PERCENT", "94"),
        ("VICTORY_PAGE_POOL", "1"),
        ("VICTORY_STAGING_PACK", "1"),
        ("VICTORY_LEVELS_ON_DEMAND", "0"),
        ("VICTORY_WAIT_RESIDENT", "0"),
        ("VICTORY_JOIN_COPIES", "0"),
        ("VICTORY_REFRESH_ONCE", "1"),
        ("VICTORY_CARD_REHASH_RUNS", "1"),
        ("VICTORY_BACK_OWN_VIEW", "1"),
        ("VICTORY_WIDE_MERGE", "1"),
        ("VICTORY_MIRROR_FAST", "1"),
        ("VICTORY_ASYNC_SUBMIT", "1"),
        // The title's list calls are written down and translated by threads
        // of ours. Measured 2026-11-27 (bench save, two runs each, 5800X3D):
        // median 66 and 67 ms without, 54 and 57 ms with; P90 86 to 66.
        ("VICTORY_THIN", "1"),
        ("VICTORY_QUEUE2", "1"),
        ("VICTORY_INDIRECT_WINDOW", "1"),
        ("VICTORY_TEXTURE_NO_WAIT", "1"),
        ("VICTORY_COPY_PLAIN", "1"),
        ("VICTORY_WIDE_TEXTURES", "1"),
        ("VICTORY_INDIRECT_GATHER", "1"),
        ("VICTORY_LATE_WAIT_LISTS", "1024"),
        ("VICTORY_CARD_FILLS_BATCH", "0"),
        ("VICTORY_GATHER_DISPATCH", "0"),
        ("VICTORY_RELAY", "2"),
        ("VICTORY_WIDE_BACK", "1"),
        ("VICTORY_RELAY_COPY", "1"),
        ("VICTORY_CARD_STEPS", "2"),
        ("VICTORY_INDIRECT_BATCH", "2"),
        ("VICTORY_MAP_THREADS", "1"),
        ("VICTORY_CARD_AWAKE", "0"),
        ("VICTORY_SHOW_AFTER", "1"),
        ("VICTORY_JOIN_PARTS", "8"),
        ("VICTORY_UPLOAD_AHEAD", "1"),
        ("VICTORY_CARD_BUFFERS_MIN_KB", "64"),
        ("VICTORY_FILL_TITLE", "1"),
        ("VICTORY_PARTIAL_DELTA", "1"),
        ("VICTORY_BAKE_DELTA", "1"),
        ("VICTORY_MAP_LOCK_FINE", "1"),
        ("VICTORY_POOL_CAP", "1"),
        ("VICTORY_TABLE_MEMO", "1"),
        ("VICTORY_LIST_ALIAS_EXACT", "1"),
        ("VICTORY_LIST_HOLD", "1"),
        ("VICTORY_EARLY_TEXTURES_MS", "40"),
        // The title's character/decoration bake waits up to 10 s for its textures.
        ("VICTORY_BAKE_TEXTURES_MS", "10000"),
        ("VICTORY_HEAP_PASS_MAX", "0"),
        ("VICTORY_HEAP_CHANGED_MAX", "0"),
        // The last four are the title's motion blur, its first pass (the
        // downsample, four variants), so the later passes find no movement
        // and blur nothing: the blur is by one frame's movement, so below
        // the console's 30 fps its smears grow and its tiles show as blocks
        // of an older picture on camera turns. voidopcode/vilocity a0aa988,
        // as Leonida Continued (ProjectLeonida/mandy) leaves it out.
        (
            "VICTORY_SKIP_PIPELINES",
            "02384a60fda6f2d0,731a39171b568298,51e19585b4753814,aaabcd7a8ec90db8,9f3ecb8d133084bf,2a00e6082220d9a5",
        ),
        ("VICTORY_WC_NO_BACK", "1"),
        ("VICTORY_WC_NO_BACK_MIN_KB", "1024"),
        ("VICTORY_SYNC_IN_PLACE", "1"),
        ("VICTORY_SPANS_QUICK", "1"),
        ("VICTORY_SYNC_FINE", "1"),
        ("VICTORY_HEAP_SYNC_FIRST", "1"),
        // No ray tracing: the stand-in ambient light.
        ("VICTORY_AMBIENT", "0.8"),
        ("VICTORY_AMBIENT_AIR", "1.5"),
        ("VICTORY_AMBIENT_SPECULAR", "1"),
        // Wait up to 0.5 s for a pipeline still compiling, then drop its draws until it is made
        // (as Skunk does). 2 s froze the game after skipped cutscenes; with the prepared pack
        // few pipelines are missing, so dropped draws are rare.
        ("VICTORY_PIPELINE_WAIT_MS", "500"),
        // VICTORY_LIBRARY_STATIC_SAMPLERS is left unset: pipelines with static
        // samplers come from the library by the places of their samplers,
        // checked on the card every run (`victory_gpu::pipeline::places`).
        // Their plain names (=1) gave posterized light with halos
        // (2026-11-29); =0 makes them every session, as before.
        // One interpolation mode per signature register (the notes' A4): 45
        // programs failed DXIL validation without it (foliage, colours, face
        // light), and texture reuploads went 54 -> 34 with no fps cost. The
        // translator keys its cache on it, so turning it on translates again.
        ("VICTORY_ONE_MODE_PER_REGISTER", "1"),
        // Ported from Skunk (GPL-3.0), set as Skunk runs them. Turned on together after one
        // test on the same build (2026-12-01): heavy scenes (6-10k draws) about 10% faster,
        // the texture brake on 3% of the time instead of 6%, the game's peak 23.4 GB
        // instead of 25.7, one frame over 1 s instead of three.
        // Helper threads take the list burying and the landed lists' reset off the
        // submitting thread.
        ("VICTORY_BURY_THREAD", "1"),
        ("VICTORY_LAND_HELPER", "1"),
        // How the streaming answers a short memory: the pressure mode always on, its cuts
        // by the card's room, one out-of-memory shrinking uploads instead of stopping them,
        // and the lean room for render targets (cards of 8 GB or less only).
        ("VICTORY_HOST_PRESSURE", "on"),
        ("VICTORY_PRESSURE_BY_CARD", "1"),
        ("VICTORY_OOM_SOFT", "1"),
        ("VICTORY_STREAM_RESERVE", "1"),
        // Uploads ahead by the PC's free memory; DirectStorage's workers below the frame's
        // threads (no boost while reads pile up, as Skunk).
        ("VICTORY_AHEAD_WIDE", "1"),
        ("VICTORY_DSTORAGE_PRIORITY", "-1"),
        // The view tables: placed views kept as normal ones, at most 2^20 views without an
        // owner (kept for the run they grew to 16.7 GB in 70 minutes), buffer reads where
        // the copy put them.
        ("VICTORY_PLACED_NORMAL", "1"),
        ("VICTORY_OWNERLESS_VIEWS", "1048576"),
        ("VICTORY_PLACED_READS", "1"),
        // Texture streaming, as tested 2026-12-01 (same route, 20 min, 32 GB, RTX 3080 Ti):
        // what the cuts show while textures arrive (from Skunk), and slots waiting for their
        // memory looked at every second instead of every 256 frames (from ReVIctory). Slots
        // waiting: median ~2,700 -> 216; fps in play 15.0 -> 18.4; frames over 100 ms 30 -> 9
        // a minute.
        ("VICTORY_TEXTURE_LANDED", "1"),
        ("VICTORY_TEXTURE_MINLOD", "1"),
        ("VICTORY_PARTIAL_RECHECK_FRAMES", "8"),
        ("VICTORY_TEXTURE_LOOK_MS", "1000"),
        // Views leave GPU-read-only title memory out of what shaders write (from SandBar, +16%
        // fps there). On here for testers on other cards: no clear gain on this PC, where the
        // wait it removes was already rare, and no loss at the same memory use.
        ("VICTORY_GPU_RO_SKIP", "1"),
    ];
    set.extend(fixed.iter().map(|&(k, v)| (k.to_owned(), v.to_owned())));
    let total = crate::ram::sample().total;
    set.push(("VICTORY_POOL_DISCARD".into(), if pool_discard(total) { "1" } else { "0" }.into()));
    // The soft RAM caps on texture uploads (64/128 MiB a frame under pressure) kept textures
    // late on 32 GB; below 24 GB they stay, as the discard does. The critical cap stays always.
    if !pool_discard(total) {
        set.push(("VICTORY_TEXTURE_RAM_CAPS".into(), "0".into()));
    }
    // AMD cards: the screen probes' ray activation left out, as before 3de2cbc and as the
    // RX 7900 XTX fork (gleaf-6/VIctory-7900XTX-) runs without the structure builder. With
    // it, three testers on Radeon RX 9060/9070 had the ground pitch black wherever it lies
    // in shadow (29e7ba2, 2026-12-01); NVIDIA cards were fine. Set by the launcher, not the
    // engine, so that the prepared pipelines' key stays the same.
    if first_card_is_amd() {
        set.push(("VICTORY_ACTIVATE_RAYS".into(), "0".into()));
    }
    set.push((
        "VICTORY_TEXTURE_MIP_DROP".into(),
        if cfg.small_card { "1" } else { "0" }.into(),
    ));
    set.push(("VICTORY_MOUSE".into(), format!("{}", cfg.mouse)));
    if !cfg.overlay {
        set.push(("VICTORY_OVERLAY".into(), "0".into()));
    }
    if matches!(cfg.overlay_style.as_str(), "bar" | "detailed") {
        set.push(("VICTORY_OVERLAY_STYLE".into(), cfg.overlay_style.clone()));
    }
    set.extend(upscaling(cfg));
    // The F1 menu writes its choices into the launcher's settings, and "save
    // and restart" ends the game with code 82 for the launcher to start it again.
    set.push(("VICTORY_MENU_FILE".into(), config_file().display().to_string()));
    set.push(("VICTORY_MENU_RESTART".into(), "1".into()));
    // VICTORY_THIN's threads: about one per physical core, 4 to 8.
    let logical = std::thread::available_parallelism().map_or(8, |n| n.get());
    set.push(("VICTORY_THIN_THREADS".into(), (logical / 2).clamp(4, 8).to_string()));
    let left_out = left_out(cache);
    if !left_out.is_empty() {
        set.push(("VICTORY_LEAVE_OUT".into(), left_out.join(",")));
    }
    if cfg.lazy_gpu_view {
        set.push(("VICTORY_LAZY_GPU_VIEW".into(), "1".into()));
    }
    if cfg.diagnostic {
        // The detailed log, a line for every long frame with what it was
        // made of, and where the threads wait when no frame comes for 5 s;
        // and the title's page mapping calls (streaming) every 5 s, with the
        // system calls in them over 5 ms: walking the map, long frames spend
        // 60-170 ms in them. And the DirectStorage batches every 5 s: how
        // long the title waited on them and where their time went (reads,
        // BCPack, page writes slept on while commit was short).
        for (key, value) in [
            ("VICTORY_LOG", "info"),
            ("VICTORY_FRAME_LOG", "1"),
            ("VICTORY_HANG_WATCH_S", "5"),
            ("VICTORY_REMAP_METER", "1"),
            ("VICTORY_DSTORAGE_METER", "1"),
        ] {
            set.retain(|(k, _)| k != key);
            set.push((key.into(), value.into()));
        }
    }
    // Inherited VICTORY_* variables never reach the engine (`work::engine`),
    // so an engine switch under measurement goes in [`test_env_file`].
    for (key, value) in test_environment() {
        set.retain(|(k, _)| *k != key);
        set.push((key, value));
    }
    set
}

/// `%LOCALAPPDATA%\opti-vicity\test-env.txt`: engine switches being measured,
/// one `VICTORY_NAME=value` a line (`#` starts a note), put in after the
/// launcher's own. Deleting the file ends the test.
pub fn test_env_file() -> PathBuf {
    local_dir().join("test-env.txt")
}

fn test_environment() -> Vec<(String, String)> {
    parse_test_environment(&std::fs::read_to_string(test_env_file()).unwrap_or_default())
}

fn parse_test_environment(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .filter(|(k, _)| {
            k.starts_with("VICTORY_")
                && k.len() > "VICTORY_".len()
                && k.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        })
        .collect()
}

/// The folders a release or a build keeps beside the launcher: the launcher's
/// own, the engine's and a few above (a build in `target\release`).
fn near() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        dirs.extend(dir.ancestors().take(4).map(Path::to_path_buf));
        dirs.push(dir.join("bin"));
    }
    dirs
}

/// AMD's FidelityFX for PC (MIT, in `fidelityfx\`, fetched by the launcher's
/// button, `work::get_amd`): its upscaler (FSR 3.1, and FSR 4 on RX 9000) and frame generation.
pub fn fidelityfx_dir() -> Option<PathBuf> {
    near()
        .into_iter()
        .map(|d| d.join("fidelityfx"))
        .find(|d| d.join("amd_fidelityfx_upscaler_dx12.dll").is_file() && d.join("amd_fidelityfx_loader_dx12.dll").is_file())
}

/// NVIDIA's Streamline with DLSS (`nvidia-sdk\Streamline\bin\x64`, fetched by
/// the launcher's button, `work::get_nvidia`: NVIDIA's licence, never shipped).
pub fn streamline_dir() -> Option<PathBuf> {
    near()
        .into_iter()
        .map(|d| d.join(r"nvidia-sdk\Streamline\bin\x64"))
        .find(|d| d.join("sl.interposer.dll").is_file() && d.join("nvngx_dlss.dll").is_file())
}

/// Whether the setting `key` may be set to `value`: AMD FSR (as the upscaler
/// or its frame generation) only once its files are fetched, DLSS likewise.
pub fn can_pick(key: &str, value: &str) -> bool {
    pickable(key, value, fidelityfx_dir().is_some(), streamline_dir().is_some())
}

fn pickable(key: &str, value: &str, fsr: bool, dlss: bool) -> bool {
    match (key, value) {
        ("upscaler", "fsr") | ("framegen", "amd") => fsr,
        ("upscaler", "dlss") | ("framegen", "2" | "3" | "4" | "5" | "6") => dlss,
        _ => true,
    }
}

/// What runs from the launcher's choices, once what is missing is left out:
/// the upscaler ("game", "fsr" or "dlss") and frame generation ("0", "amd", "2".."6").
/// AMD's frame generation is fed by AMD's upscaler; DLSS's goes with DLSS or the game's.
pub fn resolved(cfg: &Config) -> (&'static str, String) {
    let fsr = fidelityfx_dir().is_some();
    let nvidia = streamline_dir().is_some();
    let dlss_fg = matches!(cfg.framegen.as_str(), "2" | "3" | "4" | "5" | "6");
    let mut upscaler = match cfg.upscaler.as_str() {
        "fsr" => "fsr",
        "dlss" => "dlss",
        _ => "game",
    };
    if cfg.framegen == "amd" {
        upscaler = "fsr";
    } else if dlss_fg && upscaler == "fsr" {
        upscaler = "dlss";
    }
    if upscaler == "dlss" && !nvidia {
        upscaler = if fsr { "fsr" } else { "game" };
    }
    if upscaler == "fsr" && !fsr {
        upscaler = "game";
    }
    let framegen = match cfg.framegen.as_str() {
        "amd" if upscaler == "fsr" => "amd".to_owned(),
        x if dlss_fg && nvidia && upscaler != "fsr" => x.to_owned(),
        _ => "0".to_owned(),
    };
    (upscaler, framegen)
}

/// The upscaling and frame generation switches. A frame generation that is
/// there but off is still made ready (AMD's with FSR, DLSS's with DLSS), for the
/// F1 menu to turn it on while the game runs.
fn upscaling(cfg: &Config) -> Vec<(String, String)> {
    let (upscaler, framegen) = resolved(cfg);
    let mut set: Vec<(String, String)> = Vec::new();
    let mut put = |k: &str, v: String| set.push((k.to_owned(), v));
    let scale = match cfg.render_scale.as_str() {
        s @ ("quality" | "balanced" | "performance" | "ultraperformance") => s,
        // Native (and DLAA) stops the title: see `render_scale::Mode::Native`.
        _ => "quality",
    };
    let dlss_fg = framegen != "0" && framegen != "amd";
    // What the F1 menu may offer: only the upscalers whose files are there.
    let mut offered = vec!["game"];
    offered.extend(fidelityfx_dir().map(|_| "fsr"));
    offered.extend(streamline_dir().map(|_| "dlss"));
    put("VICTORY_UPSCALERS", offered.join(","));
    match upscaler {
        "fsr" => {
            if let Some(dir) = fidelityfx_dir() {
                put("VICTORY_FIDELITYFX_DIR", dir.display().to_string());
            }
            put("VICTORY_RENDER_SCALE", scale.into());
            put("VICTORY_FRAMEGEN", "amd".into());
            put("VICTORY_FRAMEGEN_START", if framegen == "amd" { "1" } else { "0" }.into());
        }
        "dlss" => {
            put("VICTORY_DLSS", "1".into());
            put("VICTORY_DLSS_MODE", scale.into());
            // Where DLSS does not start after all (no RTX card): AMD's, at the same scale.
            if let Some(dir) = fidelityfx_dir() {
                put("VICTORY_FIDELITYFX_DIR", dir.display().to_string());
                put("VICTORY_RENDER_SCALE", scale.into());
            }
        }
        _ => {}
    }
    if upscaler == "dlss" || dlss_fg {
        if let Some(dir) = streamline_dir() {
            put("VICTORY_STREAMLINE_DIR", dir.display().to_string());
        }
        put("VICTORY_FRAMEGEN", "dlss".into());
        put("VICTORY_FRAMEGEN_X", if dlss_fg { framegen.clone() } else { "0".into() });
    }
    set
}

/// Whether the first hardware graphics adapter, the one the engine runs on, is AMD's.
fn first_card_is_amd() -> bool {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1};
    // SAFETY: DXGI's adapter list, read only.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return false;
        };
        let mut i = 0;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            i += 1;
            let Ok(desc) = adapter.GetDesc1() else { continue };
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            return desc.VendorId == 0x1002;
        }
    }
    false
}

/// Whether the engine gives back the title's dead pool pages
/// (`VICTORY_POOL_DISCARD`) on a PC with `total` bytes of RAM: only below
/// 24 GB (a 16 GB PC). It resets and unlocks them while free RAM is under
/// 4 GB, so Windows drops them instead of paging the game out; but it holds
/// the page table's lock meanwhile, and at cutscene cuts the title's new
/// maps waited on it (2026-11-30). A 32 GB PC seldom pages, so there the
/// waits are all cost. It frees RAM, not commit: no help against running
/// out of commit. 0 (RAM not read): on, the safe side.
fn pool_discard(total: u64) -> bool {
    total < 24 << 30
}

#[cfg(test)]
mod tests {
    use super::{parse_prepare_key, parse_test_environment, pickable, pool_discard};

    #[test]
    fn only_what_is_fetched_can_be_picked() {
        // Nothing fetched: the game's upscaler, no frame generation.
        assert!(pickable("upscaler", "game", false, false));
        assert!(!pickable("upscaler", "fsr", false, false));
        assert!(!pickable("upscaler", "dlss", false, false));
        assert!(!pickable("framegen", "amd", false, false));
        assert!(!pickable("framegen", "2", false, false));
        assert!(pickable("framegen", "0", false, false));
        // AMD's only.
        assert!(pickable("upscaler", "fsr", true, false) && pickable("framegen", "amd", true, false));
        assert!(!pickable("upscaler", "dlss", true, false) && !pickable("framegen", "4", true, false));
        // NVIDIA's only.
        assert!(pickable("upscaler", "dlss", false, true) && pickable("framegen", "6", false, true));
        assert!(!pickable("upscaler", "fsr", false, true));
        // Other settings are never held back.
        assert!(pickable("render_scale", "performance", false, false));
    }

    #[test]
    fn pool_pages_are_given_back_only_on_a_small_pc() {
        const GIB: u64 = 1 << 30;
        // What Windows reports of 16 and 32 GB (less what the firmware keeps).
        assert!(pool_discard(15_900 << 20));
        assert!(!pool_discard(31_900 << 20));
        assert!(!pool_discard(64 * GIB));
        assert!(pool_discard(0));
    }

    #[test]
    fn prepare_key_is_the_last_line_of_32_hex_digits() {
        let key = "0123456789abcdef0123456789ABCDEF";
        assert_eq!(parse_prepare_key(&format!("a log line\n{key}\n")).as_deref(), Some(key.to_ascii_lowercase().as_str()));
        assert_eq!(parse_prepare_key("error: unrecognized subcommand"), None);
        assert_eq!(parse_prepare_key(""), None);
        assert_eq!(parse_prepare_key("0123"), None);
    }

    #[test]
    fn test_environment_takes_only_engine_switches() {
        let text = "# ReBAR\nVICTORY_WC_BAR = 1\n\nPATH=x\nVICTORY_=1\nvictory_low=1\nVICTORY_SEND_BAR=0 # off\nno equals\n";
        assert_eq!(
            parse_test_environment(text),
            [("VICTORY_WC_BAR".to_owned(), "1".to_owned()), ("VICTORY_SEND_BAR".to_owned(), "0".to_owned())]
        );
    }
}
