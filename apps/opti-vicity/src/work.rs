//! The launcher's work off the window's thread: shaders and pipelines made
//! ahead (with progress from the engine's `progress <n> of <total>` lines,
//! `VICTORY_PROGRESS=1`), then the game itself. Everything it learns goes to
//! the window as [`Event`]s.

use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::settings::{self, Config, t};

/// No console window for the engine (its children share the hidden one).
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// The preparing steps run below normal priority (their own processes for
/// each pipeline inherit it): they still take every core no one else wants,
/// but the launcher's page and its background video keep theirs, so the
/// window stays smooth while the shaders are made.
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;

pub enum Event {
    /// The current step, shown above the bar.
    Phase(String),
    /// Progress in the current step; `total` 0 is "no total known".
    Progress {
        done: u64,
        total: u64,
    },
    /// Preparing ended (`run` false), or the game is starting.
    Prepared {
        recorded_none: bool,
    },
    Started,
    /// The game closed (its exit code), and the diagnostic session folder if one was kept.
    Exited(Option<i32>, Option<PathBuf>),
    Failed(String),
    /// Windows refused to load a file the engine makes from the game's exe:
    /// Smart App Control or another application-control policy (the log
    /// says so; shown after `Exited`).
    Blocked,
    /// The game closed with an error: why, as its log tells (shown after `Exited`).
    Crashed(crate::crash::Report),
    /// The NVIDIA files were fetched (or why not).
    NvidiaFetched(Result<(), String>),
    /// AMD's FidelityFX files were fetched (or why not).
    AmdFetched(Result<(), String>),
}

/// What one press of Play (or Prepare) asks for.
pub struct Plan {
    pub engine: PathBuf,
    pub game: PathBuf,
    pub cfg: Config,
    pub cache: PathBuf,
    /// Make shaders and pipelines ahead even when this build already has them.
    pub force_prepare: bool,
    /// Start the game afterwards.
    pub run: bool,
}

/// Runs `plan` on a thread of its own; `post` delivers each event to the window.
pub fn start(plan: Plan, post: impl Fn(Event) + Send + 'static) {
    STOPPED.store(false, Ordering::Relaxed);
    std::thread::spawn(move || {
        let _ = std::fs::create_dir_all(settings::logs_dir());
        let mut recorded_none = false;
        // The driver's cache folders the engine writes in this flow are written
        // down when it ends, for a clean test to delete (`crate::drivercache`).
        let _driver = crate::drivercache::Watch::new();
        // The first run for this engine is always the full preparation
        // (`crate::preload`), from the release's seed book if the cache has none.
        let first = !crate::preload::first_run_done(&plan.engine, &plan.cache);
        if first {
            crate::preload::seed_book(&plan.cache);
        }
        // The first run for this engine (a new engine, or the first-run mark
        // deleted with the cache by a clean test; the book is not looked at):
        // the world is loaded once behind a black screen first ([`prime`]), so
        // that the list of what it draws with is written again and the book
        // has whatever it lacked, and the game starts already prepared.
        // The player chose to play unprepared (`skip_prepare`): no black-screen
        // load and no pipelines made ahead; the shaders are still translated, and
        // nothing is marked done, so turning it off prepares as before.
        let skip = plan.cfg.skip_prepare && plan.run && !plan.force_prepare;
        if first && plan.run && !skip {
            let ended = prime(&plan, &post);
            if STOPPED.load(Ordering::Relaxed) {
                post(Event::Failed(STOPPED_TEXT.into()));
                return;
            }
            // The player closed it before the end: nothing more this time (the
            // first run stays to do, so the next Play loads the world again).
            if let Primed::Closed(code) = ended {
                post(Event::Exited(code, None));
                return;
            }
        }
        // A session wrote pipelines never compiled (new areas, missions):
        // only those are compiled before the game starts (`warm` keeps what
        // it made, `warm-done.txt`), so they do not stall it either.
        let grown = !first && !crate::preload::book_prepared(&plan.cache);
        if first || grown || plan.force_prepare || !settings::prepared(&plan.engine, &plan.cache) {
            match prepare(&plan, first, grown, skip, &post) {
                Ok(none) => recorded_none = none,
                Err(why) => {
                    post(Event::Failed(why));
                    return;
                }
            }
        }
        post(Event::Prepared { recorded_none });
        if plan.run {
            crate::preload::warm_files(&plan.game, &plan.cache, &post);
            if STOPPED.load(Ordering::Relaxed) {
                post(Event::Failed(STOPPED_TEXT.into()));
                return;
            }
            run(&plan, &post);
        }
    });
}

/// The engine with the game's environment: inherited `VICTORY_*` variables
/// are dropped (except where saves go, `VICTORY_DATA_DIR`), the launcher's set put in.
fn engine(plan: &Plan) -> Command {
    engine_command(&plan.engine, &plan.game, &plan.cfg, &plan.cache)
}

fn engine_command(engine: &Path, game: &Path, cfg: &Config, cache: &Path) -> Command {
    let mut cmd = Command::new(engine);
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if name.starts_with("VICTORY_") && name != "VICTORY_DATA_DIR" {
            cmd.env_remove(&key);
        }
    }
    cmd.envs(settings::environment(cfg, game, cache));
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// Free RAM each compiling process of a full Prepare is given: they were
/// measured at 0.1-0.4 GB each, and the driver's compiler takes more at times
/// (Neptune saw 16 at once run the driver out of memory).
const RAM_PER_JOB: u64 = 3 << 29;

/// How many processes a full Prepare compiles in: half the logical cores, as far as the free RAM goes,
/// and two at least. Every core but two (eb09b0c, CPU at ~90%) froze some
/// PCs: idle priority does not hold back the driver's compiler threads, the
/// memory or the disk. `VICTORY_WARM_JOBS` in `test-env.txt` sets it for a test.
fn prepare_jobs(threads: usize, free_ram: u64) -> usize {
    let by_ram = usize::try_from(free_ram / RAM_PER_JOB).unwrap_or(usize::MAX);
    (threads / 2).min(by_ram).max(2)
}

/// Shaders translated, then the pipelines the game was seen using compiled.
/// Ok(true): there were no pipelines written down yet (a first session).
fn prepare(plan: &Plan, first: bool, grown: bool, skip: bool, post: &impl Fn(Event)) -> Result<bool, String> {
    let _ = std::fs::create_dir_all(&plan.cache);
    let log_path = settings::logs_dir().join("prepare.log");
    let log =
        std::fs::File::create(&log_path).map_err(|e| format!("{}: {e}", log_path.display()))?;
    let mut ok = true;
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let rpf = plan.game.join("shaders.rpf");
    if rpf.is_file() {
        post(Event::Phase(
            t(
                "Traduzindo os shaders do jogo",
                "Translating the game's shaders",
            )
            .into(),
        ));
        // Three quarters of the cores: the translator is our own work, below
        // normal priority, with no driver compiler or large memory behind it
        // (half, in background mode, took far longer).
        let jobs = (threads * 3 / 4).max(2).to_string();
        ok &= step(plan, &[rpf.as_os_str(), "--jobs".as_ref(), jobs.as_ref()], "shaders", &log, post)?;
    }
    // Both halves of the book: the pipelines name their shaders by hash, and
    // without the shaders' file `warm` makes none and says nothing is wrong.
    let book = plan.cache.join("pipelines");
    let recorded_none = !(book.join("known-pipelines.bin").is_file() && book.join("known-shaders.bin").is_file());
    if !recorded_none && !skip {
        // Play: only the pipelines earlier runs drew with (a minute or two).
        // The Prepare button: every pipeline the game was seen creating, as
        // Neptune's "Warm shaders" does (~84k, 20-60 min once, into the
        // driver's cache; `warm-done.txt` lets a stopped one go on). Those
        // never drawn yet are what made the 0.5-2 s waits on first visits.
        // The first run always (`crate::preload`).
        let full = first || grown || plan.force_prepare && !plan.run;
        let jobs = prepare_jobs(threads, crate::ram::sample().avail).to_string();
        let args: Vec<&std::ffi::OsStr> = if full {
            vec!["--jobs".as_ref(), jobs.as_ref()]
        } else {
            vec!["--used".as_ref()]
        };
        post(Event::Phase(
            if first {
                t(
                    "Preparando todos os shaders",
                    "Preparing every shader",
                )
            } else if grown && !plan.force_prepare {
                t("Preparando os shaders novos", "Preparing the new shaders")
            } else if full {
                // Short, above Play; the page adds the disk it takes and puts
                // the count inside the bar. (If stopped, it goes on where it
                // stopped: `warm-done.txt`.)
                t("Preparando todos os shaders · uma vez, 20-60 min", "Preparing every shader · once, 20-60 min")
            } else {
                t("Compilando os pipelines", "Compiling the pipelines")
            }
            .into(),
        ));
        ok &= step(plan, &args, "warm", &log, post)?;
    }
    // A step the driver ended making a pipeline: that pipeline's programs
    // are left out from the next start on (the next preparation goes past it).
    if !ok {
        let said = log_tail(&log_path);
        let new = settings::remember_left_out(&plan.cache, &crate::crash::left_out_programs(&said));
        if !new.is_empty() {
            post(Event::Phase(format!(
                "{} {}",
                t("Programa deixado de fora (travou o driver):", "Program left out (it stopped the driver):"),
                new.join(", ")
            )));
        }
    }
    // Written only when everything is there: after a first session (nothing
    // written down yet) the next start makes its pipelines ahead.
    if ok && !recorded_none && !skip {
        let _ = std::fs::write(
            settings::stamp_file(&plan.cache),
            settings::engine_stamp(&plan.engine),
        );
        // A full preparation of a real book: the first run is done. (With
        // no book yet, the next start does it, after the first session wrote one.)
        if first || grown || plan.force_prepare && !plan.run {
            crate::preload::mark_first_run(&plan.engine, &plan.cache);
            crate::preload::mark_book(&plan.cache);
        }
    }
    Ok(recorded_none && !skip)
}

/// One engine command with its progress lines read; the rest goes to the log.
fn step(
    plan: &Plan,
    args: &[&std::ffi::OsStr],
    command: &str,
    log: &std::fs::File,
    post: &impl Fn(Event),
) -> Result<bool, String> {
    let mut cmd = engine(plan);
    cmd.arg(command).args(args).env("VICTORY_PROGRESS", "1");
    cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    cmd.stdout(Stdio::piped());
    cmd.stderr(log.try_clone().map(Stdio::from).unwrap_or(Stdio::null()));
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("{}: {e}", plan.engine.display()))?;
    STEP_PID.store(child.id(), Ordering::Relaxed);
    if STOPPED.load(Ordering::Relaxed) {
        // Stop came between two steps.
        let _ = child.kill();
    }
    post(Event::Progress { done: 0, total: 0 });
    if let Some(out) = child.stdout.take() {
        let mut log = log.try_clone().ok();
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if let Some((done, total)) = progress(&line) {
                post(Event::Progress { done, total });
            } else if let Some(log) = log.as_mut() {
                let _ = writeln!(log, "{line}");
            }
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    STEP_PID.store(0, Ordering::Relaxed);
    if STOPPED.load(Ordering::Relaxed) {
        return Err(STOPPED_TEXT.into());
    }
    Ok(status.success())
}

/// The engine process of the current preparing step (0: none).
static STEP_PID: AtomicU32 = AtomicU32::new(0);
/// Stop was pressed: the steps end, and the next preparation goes on where
/// this one was (`warm-done.txt`).
static STOPPED: AtomicBool = AtomicBool::new(false);
const STOPPED_TEXT: &str = "stopped";

/// Whether Stop was pressed during this work.
pub fn stopped() -> bool {
    STOPPED.load(Ordering::Relaxed)
}

/// Whether a failure is the person's own Stop.
pub fn is_stop(why: &str) -> bool {
    why == STOPPED_TEXT
}

/// Ends the preparing step with every process it started (`warm` makes
/// pipelines in processes of its own).
pub fn stop() {
    STOPPED.store(true, Ordering::Relaxed);
    let pid = STEP_PID.load(Ordering::Relaxed);
    if pid != 0 {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// How many of the pipelines the game was seen creating are still to make
/// for this engine and these settings, and how many there are: (left, known).
/// None before a first session (nothing written down) or when the engine
/// cannot say.
pub fn shaders_left(engine: &Path, game: &Path, cfg: &Config, cache: &Path) -> Option<(u64, u64)> {
    if !cache.join(r"pipelines\known-pipelines.bin").is_file() {
        return None;
    }
    let out = engine_command(engine, game, cfg, cache)
        .args(["warm", "--count"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find_map(|l| l.strip_prefix("left "))?;
    let (left, known) = line.split_once(" of ")?;
    Some((left.trim().parse().ok()?, known.trim().parse().ok()?))
}

/// "progress 123 of 456".
fn progress(line: &str) -> Option<(u64, u64)> {
    let rest = line.strip_prefix("progress ")?;
    let (done, total) = rest.split_once(" of ")?;
    Some((done.trim().parse().ok()?, total.trim().parse().ok()?))
}

/// The engine's exit code at the end of the first-load session
/// (`victory_gpu::prime`): the world loaded and the session went quiet.
const PRIME_DONE: i32 = 83;

/// How the first-load session ended.
enum Primed {
    /// By itself (or it could not start): the first run goes on.
    Done,
    /// The player closed the game first: the first run stops here.
    Closed(Option<i32>),
}

/// The first-load session, before the first run's preparation: the game is
/// started once with `VICTORY_PRIME=1`. The player passes the start screens
/// and loads the save (a banner says so); once the world is there the engine
/// takes over: a black screen with the progress over it, no sound, no
/// keyboard, mouse or controller, and it ends itself once nothing new has
/// come for a while. Its saves are a copy ([`crate::saves::Saves::copy_into`]),
/// so an autosave never reaches the real ones; its pipelines and the book
/// of what it drew stay in the cache for the preparation after it. (Draws wait for
/// pipelines as in play: the player sees the start screens.) The first
/// run goes on if it ended by itself or could not start; if the player closed
/// the game first, it stops there and the next Play loads the world again.
fn prime(plan: &Plan, post: &impl Fn(Event)) -> Primed {
    post(Event::Phase(
        t(
            "Carregando o mundo uma vez para preparar o jogo · entre no jogo",
            "Loading the world once to prepare the game · enter the game",
        )
        .into(),
    ));
    post(Event::Progress { done: 0, total: 0 });
    let saves = crate::saves::Saves::for_game(&plan.game);
    let data = settings::local_dir().join("prime-data");
    if let Err(why) = saves.adopt().and_then(|_| saves.copy_into(&data)) {
        post(Event::Phase(format!("{} {why}", t("Primeira carregada pulada:", "First load skipped:"))));
        return Primed::Done;
    }
    let log_path = settings::logs_dir().join("prime.log");
    let mut cmd = engine(plan);
    cmd.env("VICTORY_PRIME", "1")
        .env("VICTORY_DATA_DIR", &data)
        .arg("run")
        .arg(plan.game.join(settings::TITLE_EXE))
        .arg("--execute")
        .args(["--console", if plan.cfg.series_x { "series-x" } else { "series-s" }]);
    match std::fs::File::create(&log_path) {
        Ok(log) => {
            cmd.stdout(log.try_clone().map(Stdio::from).unwrap_or(Stdio::null()));
            cmd.stderr(Stdio::from(log));
        }
        Err(_) => {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            post(Event::Phase(format!("{} {e}", t("Primeira carregada pulada:", "First load skipped:"))));
            return Primed::Done;
        }
    };
    // Stop ends it as it ends a preparing step.
    STEP_PID.store(child.id(), Ordering::Relaxed);
    let code = child.wait().ok().and_then(|s| s.code());
    STEP_PID.store(0, Ordering::Relaxed);
    let _ = std::fs::remove_dir_all(&data);
    if STOPPED.load(Ordering::Relaxed) || code == Some(PRIME_DONE) {
        return Primed::Done;
    }
    Primed::Closed(code)
}

fn run(plan: &Plan, post: &impl Fn(Event)) {
    // The saves of the shared data folder come here the first time.
    if let Err(why) = crate::saves::Saves::for_game(&plan.game).adopt() {
        post(Event::Failed(format!("{} {why}", settings::t("Não consegui copiar os saves:", "Could not copy the saves:"))));
        return;
    }
    // Diagnostic mode: everything of this session in a folder of its own.
    let session = if plan.cfg.diagnostic {
        match crate::diag::new_session() {
            Ok(dir) => {
                crate::diag::write_settings(
                    &dir,
                    &settings::environment(&plan.cfg, &plan.game, &plan.cache),
                );
                Some(dir)
            }
            Err(e) => {
                post(Event::Failed(format!("diag: {e}")));
                return;
            }
        }
    } else {
        None
    };
    let log_path = session.as_ref().map_or_else(
        || settings::logs_dir().join("game.log"),
        |d| d.join("game.log"),
    );
    let mut cmd = engine(plan);
    // The reads of this session, for the next start's preload
    // (`crate::preload::learn`), while there is no plan yet.
    let trace = crate::preload::wants_trace(&plan.game).then(crate::preload::trace_file);
    if let Some(trace) = &trace {
        cmd.env("VICTORY_DSTORAGE_LOG", trace);
    }
    cmd.arg("run")
        .arg(plan.game.join(settings::TITLE_EXE))
        .arg("--execute");
    cmd.args([
        "--console",
        if plan.cfg.series_x {
            "series-x"
        } else {
            "series-s"
        },
    ]);
    match std::fs::File::create(&log_path) {
        Ok(log) => {
            cmd.stdout(log.try_clone().map(Stdio::from).unwrap_or(Stdio::null()));
            cmd.stderr(Stdio::from(log));
        }
        Err(_) => {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            post(Event::Failed(format!("{}: {e}", plan.engine.display())));
            return;
        }
    };
    post(Event::Started);
    let sampler = session.clone().map(|dir| {
        let pid = child.id();
        std::thread::spawn(move || crate::diag::sample(&dir, pid))
    });
    let code = child.wait().ok().and_then(|s| s.code());
    if let Some(trace) = &trace {
        crate::preload::learn(&plan.game, trace);
    }
    if let (Some(dir), Some(sampler)) = (&session, sampler)
        && let Ok(seen) = sampler.join()
    {
        crate::diag::summarize(dir, &seen);
    }
    post(Event::Exited(code, session));
    if code != Some(0) && code != Some(82) {
        let log = log_tail(&log_path);
        if blocked_by_app_control(&log) {
            post(Event::Blocked);
        } else {
            let report = crate::crash::explain(&log, code, settings::portuguese());
            settings::remember_left_out(&plan.cache, &report.leave_out);
            post(Event::Crashed(report));
        }
    }
}

/// The last MiB of the game log (the error is near the run's end; the
/// memory warnings may be earlier).
fn log_tail(path: &std::path::Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map_or(0, |m| m.len());
    let _ = file.seek(SeekFrom::Start(len.saturating_sub(1024 * 1024)));
    let mut bytes = Vec::new();
    let _ = file.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Whether the log says Windows' application control refused a file:
/// ERROR_SYSTEM_INTEGRITY_POLICY_VIOLATION (4551), or one of Smart App
/// Control's reputation refusals (4556 to 4559). The loader turns the game's
/// exe into an unsigned DLL in the cache and loads it; with Smart App
/// Control on, Windows refuses it ("os error 4551").
fn blocked_by_app_control(log: &str) -> bool {
    [4551, 4556, 4557, 4558, 4559]
        .iter()
        .any(|code| log.contains(&format!("(os error {code})")))
}

/// Where a game log is, for the window's Logs button.
pub fn logs_folder() -> PathBuf {
    settings::logs_dir()
}

#[cfg(test)]
mod tests {
    #[test]
    fn application_control_refusals_are_seen() {
        let line = "Error: LoadLibraryExW(C:\\x\\victory-image-b99f876b74d4a77f.dll) failed: Uma política de \
                    Controle de Aplicativo bloqueou este arquivo. (os error 4551)";
        assert!(super::blocked_by_app_control(line));
        assert!(super::blocked_by_app_control("... (os error 4558)\n"));
        assert!(!super::blocked_by_app_control(
            "failed: Access is denied. (os error 5)"
        ));
        assert!(!super::blocked_by_app_control("(os error 45510)"));
    }

    #[test]
    fn progress_lines_parse() {
        assert_eq!(super::progress("progress 100 of 25889"), Some((100, 25889)));
        assert_eq!(super::progress("1000 of 2047, 63 s"), None);
        assert_eq!(super::progress("progress x of 3"), None);
    }
}

/// NVIDIA's Streamline SDK release whose DLSS files are fetched.
const STREAMLINE_TAG: &str = "v2.14.16";
/// What the game loads: Streamline's interposer and plugins, DLSS and the frame generation model.
const NVIDIA_DLLS: [&str; 8] = [
    "sl.interposer.dll",
    "sl.common.dll",
    "sl.dlss.dll",
    "sl.dlss_g.dll",
    "sl.reflex.dll",
    "sl.pcl.dll",
    "nvngx_dlss.dll",
    "nvngx_dlssg.dll",
];

/// Fetches NVIDIA's Streamline SDK from NVIDIA's own GitHub release with
/// Windows' `curl.exe`, takes the DLSS files and their licences out with
/// Windows' `tar.exe`, and keeps them in `nvidia-sdk\Streamline\bin\x64`
/// beside the launcher (where `settings::streamline_dir` looks). They are
/// NVIDIA's, under NVIDIA's licences, so opti-vicity does not ship them.
/// (Done here rather than by a script: a download script in the package made
/// Defender's machine-learning model call the zip a trojan.)
pub fn get_nvidia(post: impl Fn(Event) + Send + 'static) {
    std::thread::spawn(move || post(Event::NvidiaFetched(fetch_nvidia(&post))));
}

fn system_tool(name: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    root.join("System32").join(name)
}

fn quiet(cmd: &mut Command) -> Result<String, String> {
    let out = cmd
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// Fetches `url` into `part` with Windows' `curl.exe`, the bar showing
/// `before` plus what has come of `total` bytes (`(before, total)`, in MB on the bar).
fn download(url: &str, part: &Path, (before, total): (u64, u64), post: &impl Fn(Event)) -> Result<(), String> {
    let mut child = Command::new(system_tool("curl.exe"))
        .args(["--location", "--fail", "--silent", "--show-error", "--output"])
        .arg(part)
        .arg(url)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("curl.exe: {e}"))?;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        let done = before + std::fs::metadata(part).map_or(0, |m| m.len());
        post(Event::Progress { done: done >> 20, total: total >> 20 });
        std::thread::sleep(std::time::Duration::from_millis(500));
    };
    if !status.success() {
        let mut why = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut e, &mut why);
        }
        let _ = std::fs::remove_file(part);
        return Err(format!("download: {}", why.trim()));
    }
    Ok(())
}

/// Fetches `url` into `part` with Windows' `curl.exe`, quietly (no bar).
pub fn fetch_file(url: &str, part: &Path) -> Result<(), String> {
    download(url, part, (0, 0), &|_| {})
}

/// AMD's FidelityFX SDK release whose signed DLLs are fetched: the ones
/// opti-vicity is tested with. Its upscaler holds FSR 3.1 and FSR 4 (FSR 4
/// only on Radeon RX 9000 cards; the others get FSR 3.1).
const FIDELITYFX_TAG: &str = "v2.4.0";
/// What the engine loads from `fidelityfx\`, with each file's size and SHA-256 in that release.
const AMD_DLLS: [(&str, u64, &str); 3] = [
    ("amd_fidelityfx_loader_dx12.dll", 39_184, "e2191d3c0828be45eb8affd4e3ec0378f2293adc345b772a7170edcf3b021ecb"),
    ("amd_fidelityfx_upscaler_dx12.dll", 57_664_272, "aad4fccccb29084a655f9a4f9f613bd22c8c03fb4a0f8840148cc6543b4ccace"),
    ("amd_fidelityfx_framegeneration_dx12.dll", 29_679_376, "e6843252f58b0341a0d80f6a20bc0d840643ee95bc48c22cac08745344577bb6"),
];

/// Fetches AMD's FidelityFX DLLs (its upscaler and frame generation, MIT) from
/// AMD's own GitHub, as [`get_nvidia`] does NVIDIA's: they no longer ship with
/// opti-vicity (about 87 MB). Kept in `fidelityfx\` beside the launcher, where
/// `settings::fidelityfx_dir` looks, with AMD's licence.
pub fn get_amd(post: impl Fn(Event) + Send + 'static) {
    std::thread::spawn(move || post(Event::AmdFetched(fetch_amd(&post))));
}

/// The SHA-256 of `path` as lowercase hex, by Windows' `certutil.exe`.
fn sha256(path: &Path) -> Result<String, String> {
    let out = quiet(Command::new(system_tool("certutil.exe")).arg("-hashfile").arg(path).arg("SHA256"))?;
    sha256_of_certutil(&out).ok_or_else(|| format!("certutil: {}", out.trim()))
}

/// The hash in `certutil -hashfile` output: its second line (older Windows put spaces in it).
fn sha256_of_certutil(out: &str) -> Option<String> {
    let hex: String = out.lines().nth(1)?.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    (hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit())).then_some(hex)
}

fn fetch_amd(post: &impl Fn(Event)) -> Result<(), String> {
    let base = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.to_path_buf()))
        .ok_or("no launcher folder")?;
    let into = base.join("fidelityfx");
    std::fs::create_dir_all(&into).map_err(|e| e.to_string())?;
    post(Event::Phase(t("Baixando o AMD FSR do GitHub da AMD", "Getting AMD FSR from AMD's GitHub").to_owned()));
    post(Event::Progress { done: 0, total: 0 });
    let raw = |file: &str| format!("https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/raw/{FIDELITYFX_TAG}/{file}");
    let total: u64 = AMD_DLLS.iter().map(|&(_, size, _)| size).sum();
    let mut before = 0;
    for (name, size, hash) in AMD_DLLS {
        let file = into.join(name);
        let good = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.len() == size) && sha256(p).is_ok_and(|h| h == hash);
        if !good(&file) {
            let part = into.join(format!("{name}.part"));
            download(&raw(&format!("Kits/FidelityFX/signedbin/{name}")), &part, (before, total), post)?;
            if !good(&part) {
                let _ = std::fs::remove_file(&part);
                return Err(format!("{name}: {}", t("o arquivo baixado não é o esperado", "the file fetched is not the one expected")));
            }
            std::fs::rename(&part, &file).map_err(|e| e.to_string())?;
        }
        before += size;
    }
    // AMD's licence beside them (MIT); the DLLs are there even if it fails.
    let licence = into.join("license.md");
    if !licence.is_file() {
        let _ = download(&raw("Kits/FidelityFX/docs/license.md"), &licence, (total, total), post);
    }
    Ok(())
}

fn fetch_nvidia(post: &impl Fn(Event)) -> Result<(), String> {
    let base = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.to_path_buf()))
        .ok_or("no launcher folder")?;
    let sdk = base.join("nvidia-sdk");
    let into = sdk.join(r"Streamline\bin\x64");
    std::fs::create_dir_all(&into).map_err(|e| e.to_string())?;
    let url = format!(
        "https://github.com/NVIDIA-RTX/Streamline/releases/download/{STREAMLINE_TAG}/streamline-sdk-{STREAMLINE_TAG}.zip"
    );
    let zip = sdk.join(format!("streamline-sdk-{STREAMLINE_TAG}.zip"));
    let part = sdk.join("download.part");
    post(Event::Phase(t("Baixando os arquivos do DLSS da NVIDIA", "Getting the DLSS files from NVIDIA").to_owned()));
    post(Event::Progress { done: 0, total: 0 });
    let curl = system_tool("curl.exe");
    // The size, for the bar (the last Content-Length after the redirects).
    let total = quiet(Command::new(&curl).args(["--location", "--silent", "--head", &url]))
        .ok()
        .and_then(|h| {
            h.lines()
                .filter_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().to_owned()))
                .filter_map(|v| v.parse::<u64>().ok())
                .next_back()
        })
        .unwrap_or(0);
    if !zip.is_file() {
        download(&url, &part, (0, total), post)?;
        std::fs::rename(&part, &zip).map_err(|e| e.to_string())?;
    }
    post(Event::Phase(t("Extraindo os arquivos do DLSS", "Unpacking the DLSS files").to_owned()));
    post(Event::Progress { done: 0, total: 0 });
    let unpacked = sdk.join("unpacked");
    let _ = std::fs::remove_dir_all(&unpacked);
    std::fs::create_dir_all(&unpacked).map_err(|e| e.to_string())?;
    quiet(
        Command::new(system_tool("tar.exe"))
            .arg("-xf")
            .arg(&zip)
            .arg("-C")
            .arg(&unpacked)
            .args(["--include", "*bin/x64/*", "--include", "*license*"]),
    )
    .map_err(|e| format!("tar.exe: {e}"))?;
    take_nvidia_files(&unpacked, &sdk.join("Streamline"))?;
    let _ = std::fs::remove_dir_all(&unpacked);
    let missing: Vec<&str> = NVIDIA_DLLS.iter().copied().filter(|d| !into.join(d).is_file()).collect();
    if !missing.is_empty() {
        return Err(format!("{} {}", t("faltando no pacote da NVIDIA:", "missing from NVIDIA's package:"), missing.join(", ")));
    }
    let _ = std::fs::remove_file(&zip);
    Ok(())
}

/// From NVIDIA's unpacked SDK under `unpacked`: the release's own `bin\x64` files the game
/// loads and their licences into `streamline\bin\x64` (not the development builds), and the
/// SDK's top `license.txt` into `streamline`.
fn take_nvidia_files(unpacked: &std::path::Path, streamline: &std::path::Path) -> Result<(), String> {
    let into = streamline.join(r"bin\x64");
    std::fs::create_dir_all(&into).map_err(|e| e.to_string())?;
    let mut stack = vec![unpacked.to_path_buf()];
    while let Some(dir) = stack.pop() {
        // Where it lies in the SDK (the folders above it are the person's own).
        let inside = dir.strip_prefix(unpacked).unwrap_or(&dir).to_path_buf();
        for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if path.is_dir() {
                if name != "development" {
                    stack.push(path);
                }
                continue;
            }
            if inside.ends_with(r"bin\x64") {
                if NVIDIA_DLLS.iter().any(|d| d.eq_ignore_ascii_case(&name)) || name.contains("license") {
                    std::fs::copy(&path, into.join(entry.file_name())).map_err(|e| e.to_string())?;
                }
            } else if name == "license.txt" && inside.components().count() <= 1 {
                std::fs::copy(&path, streamline.join("license.txt")).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod nvidia_tests {
    use super::*;

    #[test]
    fn prepare_takes_half_the_cores_as_far_as_the_ram_goes() {
        const GB: u64 = 1 << 30;
        // 16 threads, 22 GB free: 8.
        assert_eq!(prepare_jobs(16, 22 * GB), 8);
        assert_eq!(prepare_jobs(8, 22 * GB), 4);
        // 16 threads, 6 GB free: 4.
        assert_eq!(prepare_jobs(16, 6 * GB), 4);
        // Little of either: two all the same.
        assert_eq!(prepare_jobs(4, GB), 2);
        assert_eq!(prepare_jobs(2, 64 * GB), 2);
    }

    #[test]
    fn certutil_hash_is_read_with_or_without_spaces() {
        let hash = "aad4fccccb29084a655f9a4f9f613bd22c8c03fb4a0f8840148cc6543b4ccace";
        let new = format!("SHA256 hash of x.dll:
{hash}
CertUtil: -hashfile command completed successfully.
");
        assert_eq!(sha256_of_certutil(&new).as_deref(), Some(hash));
        let spaced: String = hash.as_bytes().chunks(2).map(|p| std::str::from_utf8(p).unwrap().to_ascii_uppercase()).collect::<Vec<_>>().join(" ");
        assert_eq!(sha256_of_certutil(&format!("SHA256 hash of file x.dll:
{spaced}
CertUtil: ok
")).as_deref(), Some(hash));
        assert_eq!(sha256_of_certutil("CertUtil: -hashfile command FAILED: 0x80070002
"), None);
    }

    #[test]
    fn nvidia_files_are_taken_from_the_release_folder_only() {
        let root = std::env::temp_dir().join(format!("opti-vicity-sl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // A folder of the person's own named like the SDK's ("bin") above it.
        let unpacked = root.join(r"bin\unpacked");
        let top = unpacked.join("streamline-sdk-v2.14.16");
        std::fs::create_dir_all(top.join(r"bin\x64\development")).unwrap();
        for dll in NVIDIA_DLLS.iter().chain(&["nvngx_dlss.license.txt", "other.dll"]) {
            std::fs::write(top.join(r"bin\x64").join(dll), "release").unwrap();
            std::fs::write(top.join(r"bin\x64\development").join(dll), "development").unwrap();
        }
        std::fs::write(top.join("license.txt"), "licence").unwrap();
        let streamline = root.join(r"nvidia-sdk\Streamline");
        take_nvidia_files(&unpacked, &streamline).unwrap();
        for dll in NVIDIA_DLLS.iter().chain(&["nvngx_dlss.license.txt"]) {
            assert_eq!(std::fs::read_to_string(streamline.join(r"bin\x64").join(dll)).unwrap(), "release");
        }
        assert!(!streamline.join(r"bin\x64\other.dll").exists());
        assert_eq!(std::fs::read_to_string(streamline.join("license.txt")).unwrap(), "licence");
        let _ = std::fs::remove_dir_all(&root);
    }
}
