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
//!    streaming log (`VICTORY_DSTORAGE_LOG`); after it, everything the game
//!    read (the loading, then the world streaming in while walking and
//!    driving) is merged into the plan of the earlier sessions, in the order
//!    it was needed ([`learn`]). Before each start the plan is read once in
//!    that order ([`warm_files`]): the cache's own files first, then the
//!    game's, as far as free RAM goes (up to 8 GB), so Windows has them in
//!    its file cache and the game streams from memory instead of the disk.
//!    The more one plays, the more of the map is covered. A release can
//!    carry a plan too (`seed\preload.tsv`).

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
    ram.avail.saturating_sub(ram.wanted()).clamp(256 * MIB, 8192 * MIB)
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

/// Reads the cache's own files ([`cache_files`]), then the plan's ranges,
/// once, within the budget and a minute. Posts its progress.
pub fn warm_files(game: &Path, cache: &Path, post: &impl Fn(Event)) {
    let Ok(game) = game.canonicalize() else { return };
    let mut ranges: Vec<(PathBuf, u64, u64)> = cache_files(cache);
    let plan = plan_to_read(&game);
    let text = plan.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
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
    let deadline = started + std::time::Duration::from_secs(90);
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
        format!(
            "plan={} bytes={done} of {total} budget={budget} ms={}\n",
            plan.as_ref().map_or("none".into(), |p| p.display().to_string()),
            started.elapsed().as_millis()
        ),
    );
}

/// Whether this session's reads are written down: every session, so the
/// plan grows with the places played (~0.3 GB of log an hour, deleted after).
pub fn wants_trace(_game: &Path) -> bool {
    true
}

/// What the book holds now (its two files' sizes): a book that grew since
/// the last preparation has pipelines never compiled, which the next Play
/// compiles first ([`book_prepared`]).
fn book_stamp(cache: &Path) -> String {
    let book = cache.join("pipelines");
    BOOK.iter().map(|n| std::fs::metadata(book.join(n)).map_or(0, |m| m.len()).to_string()).collect::<Vec<_>>().join(":")
}

fn book_file(cache: &Path) -> PathBuf {
    cache.join("opti-book-prepared.txt")
}

/// Whether every pipeline the book holds was prepared (no session wrote new
/// ones since). True when there is no book: nothing to prepare.
pub fn book_prepared(cache: &Path) -> bool {
    !cache.join(r"pipelines\known-pipelines.bin").is_file()
        || std::fs::read_to_string(book_file(cache)).is_ok_and(|s| s.trim() == book_stamp(cache))
}

pub fn mark_book(cache: &Path) {
    let _ = std::fs::write(book_file(cache), book_stamp(cache));
}

/// Copies this PC's book into `seed\` beside the launcher, for a release
/// (Settings > Shaders > Make the seed). The folder it went to.
pub fn export_seed(cache: &Path) -> Result<PathBuf, String> {
    let book = cache.join("pipelines");
    if !BOOK.iter().all(|n| book.join(n).is_file()) {
        return Err(settings::t(
            "Ainda não há lista de shaders: jogue uma sessão longa primeiro (cidade, carro, missões).",
            "There is no shader list yet: play a long session first (the city, a car, missions).",
        )
        .into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let seed = exe.parent().ok_or("no folder")?.join("seed");
    std::fs::create_dir_all(&seed).map_err(|e| format!("{}: {e}", seed.display()))?;
    for name in BOOK {
        std::fs::copy(book.join(name), seed.join(name)).map_err(|e| format!("{name}: {e}"))?;
    }
    // The plan of the files read at the start too, when there is one.
    if let Some(plan) = std::fs::read_dir(settings::local_dir())
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("preload-")) && p.extension().is_some_and(|x| x == "tsv"))
    {
        let _ = std::fs::copy(plan, seed.join("preload.tsv"));
    }
    Ok(seed)
}

/// The cache's own files the game reads first thing (the pipeline pack the
/// driver's blobs are in, the pipeline library, the book), whole, ahead of
/// the game's files: the start does not wait on the disk for them either.
fn cache_files(cache: &Path) -> Vec<(PathBuf, u64, u64)> {
    let dir = cache.join("pipelines");
    ["pipeline-pack.bin", "host-pipelines.bin", "known-pipelines.bin", "known-shaders.bin"]
        .iter()
        .map(|n| dir.join(n))
        .filter_map(|p| std::fs::metadata(&p).ok().map(|m| (p, 0, m.len())))
        .filter(|f| f.2 > 0)
        .collect()
}

/// Where a session's streaming log goes.
pub fn trace_file() -> PathBuf {
    settings::logs_dir().join(format!("streaming-{}.tsv", std::process::id()))
}

/// The most a plan holds.
const PLAN_CAP: u64 = 8 << 30;

/// What a session read, from the loading to the last minute it was played
/// (walking, driving: the world streaming in), merged into the plan the
/// earlier sessions made, in the order the game needed it: the next starts
/// read it ahead in that order, as far as free RAM goes ([`warm_files`]).
/// The log is deleted (it can be large). A session with too few reads
/// leaves the plan as it was.
pub fn learn(game: &Path, trace: &Path) {
    if let Ok(file) = std::fs::File::open(trace) {
        let target = plan_file(game);
        let before = std::fs::read_to_string(&target).unwrap_or_default();
        let plan = learn_ranges(BufReader::new(file), &before, PLAN_CAP);
        if !plan.is_empty() {
            let temporary = target.with_extension(format!("{}.tmp", std::process::id()));
            if std::fs::write(&temporary, plan).is_ok() {
                let _ = std::fs::rename(&temporary, &target);
            }
        }
    }
    let _ = std::fs::remove_file(trace);
}

/// The plan `before` (its lines first, in their order) and every read of
/// this session after it (by when it ended), merged per file into ranges
/// (gaps under 64 KiB joined; a range takes the earliest place of what went
/// into it), in that order, at most `cap` bytes: what the game needs first
/// is read first. Empty when the session read too little to learn from.
fn learn_ranges(trace: impl BufRead, before: &str, cap: u64) -> String {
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
                    if reads.len() >= 4_000_000 {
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
    reads.sort_by_key(|r| r.0);
    // (start, end, place) by file; the earlier plan's places come first.
    let mut by_file = BTreeMap::<String, Vec<(u64, u64, usize)>>::new();
    let mut place = 0usize;
    for line in before.lines().skip(1) {
        let mut cols = line.split('\t');
        if let (Some(name), Some(Ok(start)), Some(Ok(size))) =
            (cols.next(), cols.next().map(str::parse::<u64>), cols.next().map(str::parse::<u64>))
        {
            by_file.entry(name.to_owned()).or_default().push((start, start.saturating_add(size), place));
            place += 1;
        }
    }
    for (_, name, start, end) in reads {
        by_file.entry(name).or_default().push((start, end, place));
        place += 1;
    }
    let mut ranges: Vec<(usize, String, u64, u64)> = Vec::new();
    for (name, mut spans) in by_file {
        spans.sort_unstable();
        let mut merged: Vec<(u64, u64, usize)> = Vec::new();
        for (start, end, at) in spans {
            match merged.last_mut() {
                Some(last) if start <= last.1.saturating_add(64 * 1024) => {
                    last.1 = last.1.max(end);
                    last.2 = last.2.min(at);
                }
                _ => merged.push((start, end, at)),
            }
        }
        ranges.extend(merged.into_iter().map(|(a, b, at)| (at, name.clone(), a, b - a)));
    }
    ranges.sort_unstable_by_key(|r| r.0);
    let mut left = cap;
    ranges.retain(|r| {
        if r.3 > left {
            return false;
        }
        left -= r.3;
        true
    });
    if ranges.is_empty() {
        return String::new();
    }
    let mut out = String::from("file\toffset\tbytes\n");
    for (_, name, start, size) in ranges {
        use std::fmt::Write;
        let _ = writeln!(out, "{name}\t{start}\t{size}");
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_whole_session_becomes_merged_ranges_in_the_order_needed() {
        let mut log = String::from("F\ta\tG:\\textures.rpf\nF\tb\tG:\\levels.rpf\n");
        for i in 0..1200u64 {
            // Two runs in textures (joined across a 4 KiB gap), one in levels, then a late read far away.
            let (id, offset) = if i < 1000 { ("a", i * 8192) } else { ("b", (i - 1000) * 4096) };
            log += &format!("R\t0\t{i}\t{id}\t{offset}\t4096\t4096\t0\t0\t0\t0\t{}\t0\n", 1000 + i);
        }
        log += "R\t0\t9\ta\t999999999\t4096\t4096\t0\t0\t0\t0\t999999999\t0\n";
        let plan = super::learn_ranges(log.as_bytes(), "", u64::MAX);
        let lines: Vec<&str> = plan.lines().collect();
        assert_eq!(
            lines,
            [
                "file\toffset\tbytes",
                "G:\\textures.rpf\t0\t8187904",
                "G:\\levels.rpf\t0\t819200",
                "G:\\textures.rpf\t999999999\t4096"
            ],
            "{plan}"
        );
    }

    #[test]
    fn a_session_adds_to_the_earlier_plan_after_it() {
        let before = "file\toffset\tbytes\nG:\\old.rpf\t0\t1000\nG:\\x.rpf\t0\t4096\n";
        let mut log = String::from("F\ta\tG:\\x.rpf\n");
        for i in 0..1000u64 {
            log += &format!("R\t0\t{i}\ta\t{}\t4096\t4096\t0\t0\t0\t0\t{i}\t0\n", (i + 1) * (1 << 20));
        }
        let plan = super::learn_ranges(log.as_bytes(), before, u64::MAX);
        let lines: Vec<&str> = plan.lines().collect();
        // What the earlier sessions needed stays first; x.rpf at 0 merged with nothing new.
        assert_eq!(lines[1], "G:\\old.rpf\t0\t1000", "{plan}");
        assert_eq!(lines[2], "G:\\x.rpf\t0\t4096", "{plan}");
        assert_eq!(lines[3], "G:\\x.rpf\t1048576\t4096", "{plan}");
        assert_eq!(lines.len(), 1003, "{plan}");
    }

    #[test]
    fn a_book_that_grew_is_prepared_again() {
        let cache = std::env::temp_dir().join(format!("opti-book-test-{}", std::process::id()));
        let book = cache.join("pipelines");
        std::fs::create_dir_all(&book).unwrap();
        // No book: nothing to prepare.
        assert!(super::book_prepared(&cache));
        std::fs::write(book.join("known-pipelines.bin"), b"ab").unwrap();
        std::fs::write(book.join("known-shaders.bin"), b"cd").unwrap();
        assert!(!super::book_prepared(&cache));
        super::mark_book(&cache);
        assert!(super::book_prepared(&cache));
        // A session wrote one more pipeline.
        std::fs::write(book.join("known-pipelines.bin"), b"abc").unwrap();
        assert!(!super::book_prepared(&cache));
        let _ = std::fs::remove_dir_all(&cache);
    }

    #[test]
    fn too_few_reads_are_no_plan() {
        let log = "F\ta\tG:\\x.rpf\nR\t0\t1\ta\t0\t4096\t4096\t0\t0\t0\t0\t5\t0\n";
        assert!(super::learn_ranges(log.as_bytes(), "", u64::MAX).is_empty());
    }

    #[test]
    fn the_cap_keeps_what_is_needed_first() {
        let mut log = String::from("F\ta\tG:\\x.rpf\n");
        for i in 0..1000u64 {
            let size = if i == 999 { 1 << 20 } else { 4096 };
            log += &format!("R\t0\t{i}\ta\t{}\t{size}\t{size}\t0\t0\t0\t0\t{i}\t0\n", i * (2 << 20));
        }
        // Room for the first two only: the big late one stays out.
        let plan = super::learn_ranges(log.as_bytes(), "", 8192);
        assert_eq!(plan.lines().count(), 3, "{plan}");
        assert!(plan.contains("G:\\x.rpf\t0\t4096") && plan.contains("G:\\x.rpf\t2097152\t4096"), "{plan}");
    }
}
