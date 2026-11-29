//! The first run and the preload: what makes the game hold still from the
//! first minute.
//!
//! 1. **The first run is a full preparation, always.** Until it has been done
//!    once for this engine ([`first_run_done`]), Play (and Prepare) translate
//!    the shaders and compile *every* pipeline the book knows (`warm`
//!    without `--used`), not only those earlier sessions drew with. The
//!    0.5-2 s stalls of first visits come from the ones never compiled.
//! 2. **A seed book.** A first run has no book yet (`known-*.bin` are
//!    written by game sessions), so there would be nothing to compile and
//!    the first session would stall everywhere. A release can carry the
//!    book of the developer's own sessions in `seed\` beside the launcher
//!    (`seed\known-pipelines.bin` and `seed\known-shaders.bin`, from
//!    `%LOCALAPPDATA%\opti-vicity\cache\pipelines`): it is copied into the
//!    cache when the cache has none ([`seed_book`]). The book names console
//!    shaders by their hashes, so it is the same for every PC with the same
//!    game build; the compiled pipelines are not shipped (they belong to a
//!    driver), only the list of what to compile.
//! 3. **The game's files in RAM.** Each session writes the engine's
//!    streaming log (`VICTORY_DSTORAGE_LOG`); after it, the ranges the game
//!    read in its first minutes are kept as a plan ([`learn`]). Before the
//!    next start they are read once ([`warm_files`]), so Windows keeps them
//!    in its file cache and the loading and the first area do not wait on
//!    the disk. The amount follows the free RAM: the game itself needs most
//!    of it. A release can carry a plan too (`seed\preload.tsv`).

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::settings::{self, t};
use crate::work::Event;

/// Where a release's seeds are: `seed\` beside the launcher.
fn seed_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.join("seed");
    dir.is_dir().then_some(dir)
}

const BOOK: [&str; 2] = ["known-pipelines.bin", "known-shaders.bin"];

/// Copies the release's book into an empty cache. True if it did.
pub fn seed_book(cache: &Path) -> bool {
    let Some(seed) = seed_dir() else { return false };
    let book = cache.join("pipelines");
    if BOOK.iter().any(|name| book.join(name).is_file()) || !BOOK.iter().all(|name| seed.join(name).is_file()) {
        return false;
    }
    if std::fs::create_dir_all(&book).is_err() {
        return false;
    }
    BOOK.iter().all(|name| std::fs::copy(seed.join(name), book.join(name)).is_ok())
}

fn first_run_file(cache: &Path) -> PathBuf {
    cache.join("opti-first-run.txt")
}

/// Whether the full first preparation was done for this engine build.
pub fn first_run_done(engine: &Path, cache: &Path) -> bool {
    std::fs::read_to_string(first_run_file(cache)).is_ok_and(|s| s.trim() == settings::engine_stamp(engine))
}

pub fn mark_first_run(engine: &Path, cache: &Path) {
    let _ = std::fs::write(first_run_file(cache), settings::engine_stamp(engine));
}

/// The plan for this game build (by the size of its executable: the same
/// dump on another PC has another date but the same size).
fn plan_file(game: &Path) -> PathBuf {
    let size = std::fs::metadata(game.join(settings::TITLE_EXE)).map_or(0, |m| m.len());
    settings::local_dir().join(format!("preload-{size}.tsv"))
}

/// The plan to read: learned here, else the release's.
fn plan_to_read(game: &Path) -> Option<PathBuf> {
    let own = plan_file(game);
    if own.is_file() {
        return Some(own);
    }
    seed_dir().map(|d| d.join("preload.tsv")).filter(|p| p.is_file())
}

/// For the page: the bytes the plan for this game would read, and whether
/// it was learned on this PC (else it came with the release).
pub fn plan_info(game: &Path) -> Option<(u64, bool)> {
    let plan = plan_to_read(game)?;
    let own = plan == plan_file(game);
    let text = std::fs::read_to_string(plan).ok()?;
    let bytes = text.lines().skip(1).filter_map(|l| l.split('\t').nth(2)?.parse::<u64>().ok()).sum();
    Some((bytes, own))
}

/// How much to read ahead: what is free beyond what the game wants, at most
/// 3 GiB, at least 256 MiB (on a PC short of RAM the cache would be thrown
/// out again before the game reads it).
fn budget() -> u64 {
    const MIB: u64 = 1 << 20;
    let ram = crate::ram::sample();
    if ram.total == 0 {
        return 512 * MIB;
    }
    ram.avail.saturating_sub(ram.wanted()).clamp(256 * MIB, 3072 * MIB)
}

/// A game path from the streaming log: the title's `G:\...` or a host path
/// inside the game folder.
fn in_game(game: &Path, name: &str) -> Option<PathBuf> {
    let path = match name.get(..3) {
        Some(prefix) if prefix.eq_ignore_ascii_case(r"G:\") => game.join(&name[3..]),
        _ => PathBuf::from(name),
    };
    let path = path.canonicalize().ok()?;
    path.starts_with(game).then_some(path)
}

/// Reads the plan's ranges once, largest share first, within the budget and
/// a minute. Posts its progress.
pub fn warm_files(game: &Path, post: &impl Fn(Event)) {
    let Some(plan) = plan_to_read(game) else { return };
    let Ok(game) = game.canonicalize() else { return };
    let Ok(text) = std::fs::read_to_string(&plan) else { return };
    let mut ranges: Vec<(PathBuf, u64, u64)> = Vec::new();
    for line in text.lines().skip(1) {
        let mut cols = line.split('\t');
        let (Some(name), Some(offset), Some(size)) = (cols.next(), cols.next(), cols.next()) else { continue };
        let (Ok(offset), Ok(size)) = (offset.parse::<u64>(), size.parse::<u64>()) else { continue };
        if let Some(path) = in_game(&game, name) {
            ranges.push((path, offset, size));
        }
    }
    let budget = budget();
    let total: u64 = ranges.iter().map(|r| r.2).sum::<u64>().min(budget);
    if total == 0 {
        return;
    }
    post(Event::Phase(t("Carregando os arquivos do jogo na memória", "Loading the game's files into memory").into()));
    let started = std::time::Instant::now();
    let deadline = started + std::time::Duration::from_secs(60);
    let mut buffer = vec![0u8; 1 << 20];
    let mut done = 0u64;
    let mut open: Option<(PathBuf, std::fs::File)> = None;
    'all: for (path, offset, size) in ranges {
        if open.as_ref().is_none_or(|(p, _)| *p != path) {
            open = std::fs::File::open(&path).ok().map(|f| (path.clone(), f));
        }
        let Some((_, file)) = open.as_mut() else { continue };
        if file.seek(SeekFrom::Start(offset)).is_err() {
            continue;
        }
        let mut left = size;
        while left > 0 {
            if done >= total || std::time::Instant::now() >= deadline || crate::work::stopped() {
                break 'all;
            }
            let n = left.min(buffer.len() as u64).min(total - done) as usize;
            match file.read(&mut buffer[..n]) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    done += read as u64;
                    left -= read as u64;
                }
            }
            post(Event::Progress { done: done >> 20, total: total >> 20 });
        }
    }
    let _ = std::fs::write(
        settings::logs_dir().join("preload.log"),
        format!("plan={} bytes={done} of {total} budget={budget} ms={}\n", plan.display(), started.elapsed().as_millis()),
    );
}

/// Whether this session's reads are written down: only while there is no
/// plan of this PC's own (the log grows with the session, ~0.3 GB an hour).
pub fn wants_trace(game: &Path) -> bool {
    !plan_file(game).is_file()
}

/// Where a session's streaming log goes.
pub fn trace_file() -> PathBuf {
    settings::logs_dir().join(format!("streaming-{}.tsv", std::process::id()))
}

/// What a session read in its first minutes (from the start of loading),
/// merged into ranges, kept as the next start's plan; the log is deleted
/// (it can be large). Kept only if it is a real session (enough reads).
pub fn learn(game: &Path, trace: &Path) {
    if let Ok(file) = std::fs::File::open(trace) {
        let plan = learn_ranges(BufReader::new(file), 4 * 60 * 1000, 3 << 30);
        if !plan.is_empty() {
            let target = plan_file(game);
            let temporary = target.with_extension(format!("{}.tmp", std::process::id()));
            if std::fs::write(&temporary, plan).is_ok() {
                let _ = std::fs::rename(&temporary, &target);
            }
        }
    }
    let _ = std::fs::remove_file(trace);
}

/// The ranges of the reads done within `window` ms of the first, merged
/// (gaps under 64 KiB joined), at most `cap` bytes, the largest kept, in
/// file and offset order (fewer seeks).
fn learn_ranges(trace: impl BufRead, window: u64, cap: u64) -> String {
    use std::collections::{BTreeMap, HashMap};
    let mut files: HashMap<String, String> = HashMap::new();
    let mut reads: Vec<(u64, String, u64, u64)> = Vec::new();
    for line in trace.lines().map_while(Result::ok) {
        let cols: Vec<&str> = line.split('\t').collect();
        match cols.as_slice() {
            ["F", id, name] => {
                files.insert((*id).to_owned(), (*name).to_owned());
            }
            ["R", _, _, id, offset, size, _, _, _, _, _, ended, result] if *result == "0" => {
                if let (Some(name), Ok(start), Ok(size), Ok(at)) =
                    (files.get(*id), offset.parse::<u64>(), size.parse::<u64>(), ended.parse::<u64>())
                    && size != 0
                {
                    reads.push((at, name.clone(), start, start.saturating_add(size)));
                    if reads.len() >= 2_000_000 {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    if reads.len() < 1000 {
        return String::new();
    }
    let first = reads.iter().map(|r| r.0).min().unwrap_or(0);
    let mut by_file = BTreeMap::<String, Vec<(u64, u64)>>::new();
    for (at, name, start, end) in reads {
        if at - first <= window {
            by_file.entry(name).or_default().push((start, end));
        }
    }
    let mut ranges: Vec<(String, u64, u64)> = Vec::new();
    for (name, mut spans) in by_file {
        spans.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for (start, end) in spans {
            match merged.last_mut() {
                Some(last) if start <= last.1.saturating_add(64 * 1024) => last.1 = last.1.max(end),
                _ => merged.push((start, end)),
            }
        }
        ranges.extend(merged.into_iter().map(|(a, b)| (name.clone(), a, b - a)));
    }
    ranges.sort_unstable_by_key(|r| std::cmp::Reverse(r.2));
    let mut left = cap;
    ranges.retain(|r| {
        if r.2 > left {
            return false;
        }
        left -= r.2;
        true
    });
    if ranges.is_empty() {
        return String::new();
    }
    ranges.sort_unstable();
    let mut out = String::from("file\toffset\tbytes\n");
    for (name, start, size) in ranges {
        use std::fmt::Write;
        let _ = writeln!(out, "{name}\t{start}\t{size}");
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_session_becomes_merged_ranges_within_the_window() {
        let mut log = String::from("F\ta\tG:\\textures.rpf\nF\tb\tG:\\levels.rpf\n");
        for i in 0..1200u64 {
            // Two runs in textures (joined across a 4 KiB gap), one in levels, then a late read left out.
            let (id, offset) = if i < 1000 { ("a", i * 8192) } else { ("b", (i - 1000) * 4096) };
            log += &format!("R\t0\t{i}\t{id}\t{offset}\t4096\t4096\t0\t0\t0\t0\t{}\t0\n", 1000 + i);
        }
        log += "R\t0\t9\ta\t999999999\t4096\t4096\t0\t0\t0\t0\t999999999\t0\n";
        let plan = super::learn_ranges(log.as_bytes(), 60_000, u64::MAX);
        let lines: Vec<&str> = plan.lines().collect();
        assert_eq!(lines[0], "file\toffset\tbytes");
        assert!(lines.contains(&"G:\\levels.rpf\t0\t819200"), "{plan}");
        assert!(lines.contains(&"G:\\textures.rpf\t0\t8187904"), "{plan}");
        assert_eq!(lines.len(), 3, "{plan}");
    }

    #[test]
    fn too_few_reads_are_no_plan() {
        let log = "F\ta\tG:\\x.rpf\nR\t0\t1\ta\t0\t4096\t4096\t0\t0\t0\t0\t5\t0\n";
        assert!(super::learn_ranges(log.as_bytes(), 60_000, u64::MAX).is_empty());
    }

    #[test]
    fn the_cap_keeps_the_largest() {
        let mut log = String::from("F\ta\tG:\\x.rpf\n");
        for i in 0..1000u64 {
            let size = if i == 0 { 1 << 20 } else { 4096 };
            log += &format!("R\t0\t{i}\ta\t{}\t{size}\t{size}\t0\t0\t0\t0\t{i}\t0\n", i * (2 << 20));
        }
        let plan = super::learn_ranges(log.as_bytes(), 60_000, 1 << 20);
        assert_eq!(plan.lines().count(), 2, "{plan}");
        assert!(plan.contains("\t0\t1048576"), "{plan}");
    }
}
