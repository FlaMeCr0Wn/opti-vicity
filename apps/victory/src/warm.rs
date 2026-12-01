//! `victory warm`: host pipelines made ahead of a run (`known_pipelines`), in
//! processes of their own: a compiler that crashes or hangs costs one pipeline.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use victory_hle::known_pipelines as known;

/// Pipelines a process makes before another takes its place: the compiler's
/// and the translations' memory goes with it. It was 40: some 2100 process
/// starts (a device made, translations read) for a full Prepare of 84k.
/// `VICTORY_WARM_AT_ONCE` sets it for a test.
const AT_ONCE: usize = 150;

/// [`AT_ONCE`], or `VICTORY_WARM_AT_ONCE`.
fn at_once() -> usize {
    switch("VICTORY_WARM_AT_ONCE").unwrap_or(AT_ONCE)
}

/// A whole number of 1 or more from the switch `name`.
fn switch(name: &str) -> Option<usize> {
    std::env::var(name).ok()?.trim().parse::<usize>().ok().filter(|&n| n > 0)
}
/// A pipeline that takes longer is taken for one the compiler hangs on.
const LONGEST: Duration = Duration::from_secs(180);

/// As the runs count one that takes long.
const SLOW_MS: f64 = 1000.0;

/// "progress <made> of <to make>" lines for a front end (`VICTORY_PROGRESS=1`).
static PROGRESS: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var_os("VICTORY_PROGRESS").is_some_and(|v| v == "1"));

fn folder() -> Result<PathBuf> {
    let cfg = victory_core::Config::load()?;
    let dir = cfg.cache_subdir("shaders")?.with_file_name("pipelines");
    // (A clean cache has no such folder yet: "os error 3" further on.)
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn run(
    jobs: Option<usize>,
    limit: Option<usize>,
    again: bool,
    used: bool,
    count: bool,
    these: Option<String>,
    check_places: bool,
) -> Result<()> {
    let dir = folder()?;
    if check_places {
        return places_check(&dir);
    }
    if let Some(these) = these {
        return make(&dir, &these);
    }
    let began = Instant::now();
    victory_hle::known_pipelines::use_translations(dir.with_file_name("shaders"));
    let fingerprint = known::fingerprint();
    // Whether pipelines with static samplers go into the pack too; asked
    // of a process of its own, whose device is made as a `--these` one's.
    let list = places();
    let placed = list.is_some();
    // What a pipeline was made under: with places, every pipeline is made
    // once more (those the pack has come from it, the others are compiled),
    // and again for a list begun anew (its names are others).
    let tag = match &list {
        Some(list) => format!("{fingerprint}-placed-{list}"),
        None => fingerprint.clone(),
    };
    // Parts a stopped Prepare left: into the pack before anything else.
    if !count {
        merge(&dir, &fingerprint);
    }
    let done_file = dir.join("warm-done.txt");
    let bad_file = dir.join("warm-bad.txt");
    let keys = known::keys(&dir);
    let listed = std::fs::read_to_string(&done_file).unwrap_or_default();
    let mut done: HashSet<&str> = HashSet::new();
    for line in listed.lines() {
        if let Some((of, key)) = line.split_once(' ')
            && of == tag
        {
            done.insert(key);
        }
    }
    let bad = std::fs::read_to_string(&bad_file).unwrap_or_default();
    let bad: HashSet<&str> = bad.lines().filter_map(|l| l.split(' ').next()).collect();
    let early = std::fs::read_to_string(dir.join("early-pipelines.txt")).unwrap_or_default();
    let early: HashSet<&str> = early.lines().collect();
    // Those earlier runs drew with first, the others in no order (by key).
    let mut all: Vec<usize> = (0..keys.len())
        .filter(|&n| {
            let key = keys[n].as_str();
            (again || !done.contains(key)) && !bad.contains(key) && (!used || early.contains(key))
        })
        .collect();
    all.sort_by_key(|&n| (!early.contains(keys[n].as_str()), &keys[n]));
    all.truncate(limit.unwrap_or(usize::MAX));
    if count {
        // For a front end (Neptune's `--count`): left to make of all known.
        println!("left {} of {}", all.len(), keys.len());
        return Ok(());
    }
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let jobs = switch("VICTORY_WARM_JOBS").or(jobs).unwrap_or(cores * 2 / 3).max(1);
    println!(
        "{} pipelines known, {} made before ({tag}), {} bad; {} to make, {jobs} processes, {} pipelines each before a new one",
        keys.len(),
        done.len(),
        bad.len(),
        all.len(),
        at_once()
    );
    if *PROGRESS {
        println!("progress 0 of {}", all.len());
    }
    let total = AtomicUsize::new(all.len());
    let state = Mutex::new((Vec::<f64>::new(), 0usize, 0usize));
    let done_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&done_file)?);
    // (Read back by the runs: these are made beside the others, not before.)
    let slow_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(dir.join("slow-pipelines.txt"))?);
    let bad_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&bad_file)?);
    // Pipelines with a static sampler the list did not have when their
    // process began: not kept, and made again once the list has it.
    let unlisted = Mutex::new(Vec::<usize>::new());
    let pass = |these: &[usize], last: bool| {
        let chunks: Vec<&[usize]> = these.chunks(at_once()).collect();
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..jobs.min(chunks.len()) {
                s.spawn(|| {
                    while let Some(&chunk) = chunks.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let mut rest = chunk;
                        while !rest.is_empty() {
                            let (made, ended) = child(rest, placed, |n, m| {
                                if m.ms >= SLOW_MS {
                                    let _ = writeln!(lock(&slow_out), "\n{} {:.0}", keys[n], m.ms);
                                }
                                let mut state = lock(&state);
                                state.0.push(m.ms);
                                state.1 += usize::from(!m.there);
                                let count = state.0.len();
                                let total = total.load(Ordering::Relaxed);
                                if count.is_multiple_of(1000) {
                                    println!("{count} of {total}, {:.0} s", began.elapsed().as_secs_f64());
                                }
                                // For a front end's progress bar (`VICTORY_PROGRESS=1`).
                                if count.is_multiple_of(10) && *PROGRESS {
                                    println!("progress {count} of {total}");
                                }
                                drop(state);
                                if placed && m.unlisted && !last {
                                    lock(&unlisted).push(n);
                                } else {
                                    let _ = writeln!(lock(&done_out), "{tag} {}", keys[n]);
                                }
                            });
                            rest = &rest[made.min(rest.len())..];
                            match (ended, rest.split_first()) {
                                (Some(why), Some((&n, after))) => {
                                    // The one it was at.
                                    println!("pipeline {n} {}: {why}", keys[n]);
                                    let _ = writeln!(lock(&bad_out), "{} {why}", keys[n]);
                                    lock(&state).2 += 1;
                                    rest = after;
                                }
                                _ => break,
                            }
                        }
                    }
                });
            }
        });
    };
    pass(&all, false);
    let mut again_now = std::mem::take(&mut *lock(&unlisted));
    if !again_now.is_empty() {
        // The processes wrote their samplers to the list: made once more,
        // by processes that make them at their places from the start.
        again_now.sort_unstable();
        again_now.dedup();
        println!(
            "{} pipelines had a static sampler the list did not have yet: made again with the list grown",
            again_now.len()
        );
        total.fetch_add(again_now.len(), Ordering::Relaxed);
        pass(&again_now, true);
    }
    let (mut times, refused, crashed) = state.into_inner().unwrap_or_else(|e| e.into_inner());
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times.get((times.len() as f64 * q) as usize).copied().unwrap_or(0.0);
    println!(
        "{} made in {:.0} s ({refused} have no host pipeline, {crashed} ended their process); ms each: median {:.1}, p90 {:.1}, p99 {:.1}, most {:.0}, sum {:.0} s",
        times.len(),
        began.elapsed().as_secs_f64(),
        at(0.5),
        at(0.9),
        at(0.99),
        times.last().copied().unwrap_or(0.0),
        times.iter().sum::<f64>() / 1e3
    );
    merge(&dir, &fingerprint);
    Ok(())
}

/// Whether the `--these` processes keep pipelines with static samplers in
/// the pack: a process of their kind checks its places against the runs'
/// (`known::check_places`). The list's name if so.
fn places() -> Option<String> {
    let out = std::env::current_exe().and_then(|exe| {
        use std::os::windows::process::CommandExt;
        const IDLE_PRIORITY_CLASS: u32 = 0x40;
        Command::new(exe)
            .args(["warm", "--check-places"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(IDLE_PRIORITY_CLASS)
            .output()
    });
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let line = text
        .lines()
        .find(|l| l.starts_with("places "))
        .unwrap_or("places not checked: the process said nothing");
    println!("static sampler {line}");
    places_list(line)
}

/// The list's name in a line of [`places_check`] that says the places are
/// the runs' (or, "same 0", that it stored the probes the runs check
/// against: no runs' library was there yet).
fn places_list(line: &str) -> Option<String> {
    let rest = line.strip_prefix("places same ")?;
    let list = rest.split_once(" list ")?.1.split(':').next()?.trim();
    (!list.is_empty() && list.bytes().all(|b| b.is_ascii_hexdigit())).then(|| list.to_owned())
}

/// What the `--check-places` process does: one line for [`places`].
fn places_check(dir: &Path) -> Result<()> {
    let cfg = victory_core::Config::load()?;
    victory_hle::known_pipelines::use_translations(cfg.cache_subdir("shaders")?);
    match known::check_places(dir) {
        // No place the same: there was no runs' library, or none with this
        // list's probes, and this process stored the probes the runs check against (`places::check_prepared`).
        Ok((0, new, list)) => println!(
            "places same 0 new {new} list {list}: no runs' library with this list's probes yet, Prepare stored {new} probe pipelines for the runs to check against; pipelines with static samplers go into the pack"
        ),
        Ok((same, new, list)) => {
            println!("places same {same} new {new} list {list}: pipelines with static samplers go into the pack")
        }
        Err(why) => println!("places not used ({why}): pipelines with static samplers are made, not kept"),
    }
    let _ = std::io::stdout().flush();
    std::process::exit(0)
}

/// Joins the parts the processes kept into the pack of prepared pipelines,
/// and says how large it is ("pack <pipelines> <bytes>", for a front end).
fn merge(dir: &Path, fingerprint: &str) {
    match known::merge_pack(dir, fingerprint) {
        Ok(m) => println!("pack {} {} (joined {} now)", m.pipelines, m.bytes, m.added),
        Err(e) => println!("pack not joined: {e}"),
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Has a process make `these` (keeping those with static samplers when
/// `placed`: [`places`]); how many it made, and how it ended if not well.
fn child(these: &[usize], placed: bool, mut each: impl FnMut(usize, known::Made)) -> (usize, Option<String>) {
    let list: Vec<String> = these.iter().map(usize::to_string).collect();
    let spawned = std::env::current_exe().and_then(|exe| {
        use std::os::windows::process::CommandExt;
        const IDLE_PRIORITY_CLASS: u32 = 0x40;
        Command::new(exe)
            .args(["warm", "--these", &list.join(",")])
            .env("VICTORY_PLACES_CHECKED", if placed { "1" } else { "0" })
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(IDLE_PRIORITY_CLASS)
            .spawn()
    });
    let Ok(mut process) = spawned else { return (these.len(), None) };
    let Some(out) = process.stdout.take() else { return (these.len(), None) };
    let process = Mutex::new(process);
    let (heard, over) = (Mutex::new(Instant::now()), AtomicBool::new(false));
    let hung = AtomicBool::new(false);
    let mut made = 0;
    std::thread::scope(|s| {
        s.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(500));
                if lock(&heard).elapsed() > LONGEST {
                    hung.store(true, Ordering::Relaxed);
                    let _ = lock(&process).kill();
                    return;
                }
            }
        });
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            *lock(&heard) = Instant::now();
            let mut words = line.split(' ');
            if words.next() == Some("made")
                && let (Some(n), Some(ms), Some(there)) = (words.next(), words.next(), words.next())
                && let (Ok(n), Ok(ms)) = (n.parse(), ms.parse())
            {
                made += 1;
                let unlisted = words.next() == Some("1");
                each(n, known::Made { ms, there: there == "1", unlisted });
            }
        }
        over.store(true, Ordering::Relaxed);
    });
    let status = lock(&process).wait();
    let well = status.as_ref().is_ok_and(|s| s.success());
    if well {
        return (these.len(), None);
    }
    let why = if hung.load(Ordering::Relaxed) {
        format!("hung for {} s", LONGEST.as_secs())
    } else {
        status.map_or_else(|e| e.to_string(), |s| format!("{s}"))
    };
    (made, Some(why))
}

/// What such a process does.
fn make(dir: &Path, these: &str) -> Result<()> {
    let these: Vec<usize> = these.split(',').map(|n| n.parse().context("--these")).collect::<Result<_>>()?;
    let cfg = victory_core::Config::load()?;
    victory_hle::known_pipelines::use_translations(cfg.cache_subdir("shaders")?);
    // The parent checked this kind of process's static sampler places (`places`).
    let placed = std::env::var_os("VICTORY_PLACES_CHECKED").is_some_and(|v| v == "1");
    let mut out = std::io::stdout();
    known::make(dir, &these, placed, |n, came| {
        let told = match came {
            None => writeln!(out, "at {n}"),
            Some(m) => writeln!(out, "made {n} {:.2} {} {}", m.ms, u8::from(m.there), u8::from(m.unlisted)),
        };
        if told.and_then(|()| out.flush()).is_err() {
            // Whoever asked is gone.
            std::process::exit(1);
        }
    });
    // Without what a run's end does (nothing to save, the host's threads).
    let _ = out.flush();
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use super::places_list;

    #[test]
    fn the_list_name_comes_only_from_a_line_that_says_same() {
        assert_eq!(
            places_list("places same 27 new 2 list 8cb5a28b9d3481ce: pipelines with static samplers go into the pack").as_deref(),
            Some("8cb5a28b9d3481ce")
        );
        assert_eq!(places_list("places not used (3 places differ from the runs' (first 0)): pipelines with static samplers are made, not kept"), None);
        assert_eq!(
            places_list("places same 0 new 39 list 8cb5a28b9d3481ce: no runs' library yet, Prepare stored 39 probe pipelines for the runs to check against; pipelines with static samplers go into the pack").as_deref(),
            Some("8cb5a28b9d3481ce")
        );
        assert_eq!(places_list("places not used (no runs' library yet, and the probe pipelines could not be written: the library's file changed meanwhile): pipelines with static samplers are made, not kept"), None);
        assert_eq!(places_list("places not checked: the process said nothing"), None);
        assert_eq!(places_list("places same 1 new 0 list x1: no"), None);
    }
}
