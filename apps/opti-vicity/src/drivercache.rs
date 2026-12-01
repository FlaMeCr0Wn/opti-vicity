//! The graphics driver's own shader cache for the engine: Windows' D3D shader
//! cache (`%LOCALAPPDATA%\D3DSCache`), where the NVIDIA driver (and some AMD
//! ones) keep what they compiled for DirectX 12, not `NVIDIA\DXCache`. It
//! holds one folder per program, named by a hash of the program's path that
//! cannot be worked out here; the engine's grew to 16 GB after a full Prepare.
//!
//! So the folders that change while the engine runs are written down
//! (`driver-caches.txt` beside the cache folder), and a clean test deletes
//! those, and no other program's.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::SystemTime;

use crate::settings;

/// A folder smaller than this after a run is not taken for the engine's (a
/// program running at the same time with a small cache of its own).
const SMALLEST: u64 = 32 << 20;

fn root() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("D3DSCache");
    dir.is_dir().then_some(dir)
}

fn list_file() -> PathBuf {
    settings::local_dir().join("driver-caches.txt")
}

/// Each cache folder's newest file time and size in all.
type Folders = HashMap<OsString, (SystemTime, u64)>;

fn folders() -> Folders {
    let Some(root) = root() else { return Folders::new() };
    let mut out = Folders::new();
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let (mut newest, mut size) = (SystemTime::UNIX_EPOCH, 0);
        for file in std::fs::read_dir(entry.path()).into_iter().flatten().flatten() {
            if let Ok(m) = file.metadata() {
                size += m.len();
                newest = newest.max(m.modified().unwrap_or(SystemTime::UNIX_EPOCH));
            }
        }
        out.insert(entry.file_name(), (newest, size));
    }
    out
}

/// The folders that are new or were written since `before`, and large enough.
fn changed(before: &Folders, after: &Folders) -> Vec<OsString> {
    let mut out: Vec<OsString> = after
        .iter()
        .filter(|(name, (newest, size))| {
            *size >= SMALLEST && before.get(*name).is_none_or(|(was, _)| newest > was)
        })
        .map(|(name, _)| name.clone())
        .collect();
    out.sort();
    out
}

fn noted() -> Vec<String> {
    std::fs::read_to_string(list_file())
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.contains(['\\', '/', '.']))
        .map(str::to_owned)
        .collect()
}

fn write_noted(names: &[String]) {
    let _ = std::fs::create_dir_all(settings::local_dir());
    let _ = std::fs::write(list_file(), names.iter().map(|n| format!("{n}\n")).collect::<String>());
}

/// Watches the driver's cache while the engine runs: made before the first
/// engine process of a Play or Prepare, it writes down on drop the folders
/// that changed meanwhile.
pub struct Watch(Folders);

impl Watch {
    pub fn new() -> Self {
        Self(folders())
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut names = noted();
        for name in changed(&self.0, &folders()) {
            let name = name.to_string_lossy().into_owned();
            if !names.contains(&name) {
                names.push(name);
            }
        }
        write_noted(&names);
    }
}

/// The engine's folders in the driver's cache that are still there.
fn present() -> Vec<PathBuf> {
    let Some(root) = root() else { return Vec::new() };
    noted().into_iter().map(|n| root.join(n)).filter(|p| p.is_dir()).collect()
}

/// How much the engine's folders in the driver's cache take.
pub fn size() -> u64 {
    present().iter().flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten()).filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum()
}

/// Deletes the engine's folders in the driver's cache (for a clean test):
/// (bytes there before, bytes left: files the driver holds open). The folders
/// left stay written down.
pub fn remove() -> (u64, u64) {
    let before = size();
    let kept: Vec<String> = present()
        .into_iter()
        .filter(|dir| std::fs::remove_dir_all(dir).is_err())
        .filter_map(|dir| dir.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    write_noted(&kept);
    (before, size())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn only_folders_written_meanwhile_and_large_enough_are_taken() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let t1 = t0 + Duration::from_secs(60);
        let big = 100 << 20;
        let before: Folders = [("game".into(), (t0, big)), ("engine".into(), (t0, big)), ("other".into(), (t0, 1 << 20))].into();
        let after: Folders = [
            // Another program's, untouched.
            ("game".into(), (t0, big)),
            // The engine's, written during the run.
            ("engine".into(), (t1, big + 1)),
            // New, the engine's after a clean test.
            ("fresh".into(), (t1, big)),
            // Written, but small: another program's.
            ("other".into(), (t1, 2 << 20)),
        ]
        .into();
        assert_eq!(changed(&before, &after), vec![OsString::from("engine"), OsString::from("fresh")]);
    }
}
