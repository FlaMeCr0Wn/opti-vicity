//! The game's saves, in the launcher's own data folder
//! (`%LOCALAPPDATA%\opti-vicity\data`), not in `%LOCALAPPDATA%\victory\data`
//! where every other build of the engine writes: another build can never
//! write over them, and the launcher knows exactly where they are.
//!
//! The engine keeps them at `<data>\<title id>\saves\<user>\<configuration>\`,
//! one folder per container (see victory-hle's xgamesave). The first time,
//! the saves (and the title's storage, its settings) in the shared folder
//! are copied here; that folder is only read, never changed.
//!
//! A save from someone else comes as an archive (zip, rar or 7z, opened
//! with the `tar.exe` Windows has). It may hold any level of that tree:
//! the configuration folder is found inside, and the one here is moved to
//! a backup before it is replaced.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::settings;

/// The engine's only user (victory-hle's `xuser::XUID`, as a folder name).
const USER: &str = "0009000000000001";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Where the engine keeps its data when the launcher starts it (a
/// `VICTORY_DATA_DIR` set by the person wins).
pub fn data_dir() -> PathBuf {
    chosen_data_dir().unwrap_or_else(|| settings::local_dir().join("data"))
}

fn chosen_data_dir() -> Option<PathBuf> {
    std::env::var_os("VICTORY_DATA_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// The data folder all engine builds share by default.
fn shared_data_dir() -> Option<PathBuf> {
    if chosen_data_dir().is_some() {
        return None; // the person chose; nothing to bring over
    }
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"victory\data"))
}

/// The title id as the engine names its folder (`{:08X}`; zero without a
/// manifest).
pub fn title_id(game: &Path) -> String {
    std::fs::read_to_string(game.join("MicrosoftGame.config"))
        .ok()
        .and_then(|text| {
            let start = text.find("<TitleId>")? + "<TitleId>".len();
            let end = start + text[start..].find('<')?;
            u32::from_str_radix(text[start..end].trim(), 16).ok()
        })
        .map_or_else(|| "00000000".into(), |id| format!("{id:08X}"))
}

pub struct Saves {
    data: PathBuf,
    shared: Option<PathBuf>,
    title: String,
}

/// What the save window shows.
pub struct Info {
    /// The folder with the containers.
    pub folder: PathBuf,
    /// Last change to a save, milliseconds since 1970 (0: none yet).
    pub last: u64,
    /// The shared folder's saves, not copied here yet (they will be the
    /// first time the game starts, or the folder is opened).
    pub waiting: bool,
}

impl Saves {
    pub fn for_game(game: &Path) -> Saves {
        Saves::at(data_dir(), shared_data_dir(), title_id(game))
    }

    fn at(data: PathBuf, shared: Option<PathBuf>, title: String) -> Saves {
        Saves { data, shared, title }
    }

    fn user_dir(data: &Path, title: &str) -> PathBuf {
        data.join(title).join("saves").join(USER)
    }

    /// The configuration folder's name: the one already there (here, then
    /// in the shared folder), else the one the engine makes for this title.
    fn configuration(&self) -> String {
        let mut places = vec![Saves::user_dir(&self.data, &self.title)];
        places.extend(self.shared.iter().map(|s| Saves::user_dir(s, &self.title)));
        places
            .iter()
            .find_map(|dir| {
                let mut names: Vec<String> = std::fs::read_dir(dir)
                    .ok()?
                    .flatten()
                    .filter(|e| e.path().is_dir())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect();
                names.sort();
                names.into_iter().next()
            })
            .unwrap_or_else(|| format!("00000000-0000-0000-0000-0000{}", self.title.to_lowercase()))
    }

    /// The folder with the containers.
    pub fn folder(&self) -> PathBuf {
        Saves::user_dir(&self.data, &self.title).join(self.configuration())
    }

    fn waiting(&self) -> Option<PathBuf> {
        let old = self.shared.as_ref()?.join(&self.title);
        (!self.data.join(&self.title).exists() && old.join("saves").is_dir()).then_some(old)
    }

    pub fn info(&self) -> Info {
        let waiting = self.waiting();
        let folder = self.folder();
        let looked = match &waiting {
            Some(old) => old.join("saves"),
            None => folder.clone(),
        };
        Info { folder, last: newest(&looked), waiting: waiting.is_some() }
    }

    /// Copies the shared folder's saves and storage here, once (while this
    /// title has no folder here). Staged then renamed, so a copy cut short
    /// is never taken for the saves. Ok(true): copied now.
    pub fn adopt(&self) -> Result<bool, String> {
        let Some(old) = self.waiting() else { return Ok(false) };
        let staged = self.data.join(format!("{}.copying", self.title));
        let _ = std::fs::remove_dir_all(&staged);
        for part in ["saves", "storage"] {
            let from = old.join(part);
            if from.is_dir() {
                copy_dir(&from, &staged.join(part)).map_err(|e| format!("{}: {e}", from.display()))?;
            }
        }
        std::fs::rename(&staged, self.data.join(&self.title)).map_err(|e| e.to_string())?;
        Ok(true)
    }

    /// A copy of this title's saves and storage in the data folder `to`
    /// (emptied first), for the first-load session (`crate::work`), which
    /// loads the world from it: whatever that session writes (an autosave,
    /// settings) lands in the copy, and the saves here are only read.
    pub fn copy_into(&self, to: &Path) -> Result<(), String> {
        let _ = std::fs::remove_dir_all(to);
        let here = self.data.join(&self.title);
        for part in ["saves", "storage"] {
            let from = here.join(part);
            if from.is_dir() {
                copy_dir(&from, &to.join(&self.title).join(part)).map_err(|e| format!("{}: {e}", from.display()))?;
            }
        }
        std::fs::create_dir_all(to).map_err(|e| e.to_string())
    }

    /// Puts the save in `archive` in place of the one here, which is moved
    /// into `backup` (a new folder) first. `scratch` is emptied and used
    /// to open the archive. Ok(Some(backup)) when there was one to keep.
    pub fn import(&self, archive: &Path, scratch: &Path, backup: &Path) -> Result<Option<PathBuf>, String> {
        self.adopt()?;
        let _ = std::fs::remove_dir_all(scratch);
        std::fs::create_dir_all(scratch).map_err(|e| e.to_string())?;
        let result = self.import_from(archive, scratch, backup);
        let _ = std::fs::remove_dir_all(scratch);
        result
    }

    fn import_from(&self, archive: &Path, scratch: &Path, backup: &Path) -> Result<Option<PathBuf>, String> {
        extract(archive, scratch)?;
        let found = find_configuration(scratch).ok_or_else(|| {
            settings::t(
                "Não achei um save do jogo dentro deste arquivo.",
                "There is no save of this game in that archive.",
            )
            .to_owned()
        })?;
        let target = self.folder();
        let kept = if target.exists() {
            std::fs::create_dir_all(backup).map_err(|e| e.to_string())?;
            let to = backup.join(target.file_name().unwrap_or_default());
            std::fs::rename(&target, &to).map_err(|e| e.to_string())?;
            Some(to)
        } else {
            std::fs::create_dir_all(target.parent().unwrap_or(&target)).map_err(|e| e.to_string())?;
            None
        };
        let placed = std::fs::rename(&found, &target)
            .or_else(|_| copy_dir(&found, &target))
            .map_err(|e| e.to_string());
        if let Err(why) = placed {
            // The save that was here goes back.
            let _ = std::fs::remove_dir_all(&target);
            if let Some(kept) = &kept {
                let _ = std::fs::rename(kept, &target);
            }
            return Err(why);
        }
        Ok(kept.map(|_| backup.to_path_buf()))
    }
}

impl Saves {
    /// A new game: every container but the game's options
    /// (`SettingsProfile…`) is moved into `backup` (a new folder), so the
    /// game starts from the beginning with the same controls, sound and
    /// picture. Ok(Some(backup)) when there was anything to move.
    pub fn fresh(&self, backup: &Path) -> Result<Option<PathBuf>, String> {
        self.adopt()?; // else the shared saves would come back on the next start
        let folder = self.folder();
        let moving: Vec<PathBuf> = std::fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir() && !keeps_on_fresh(&e.file_name().to_string_lossy()))
            .map(|e| e.path())
            .collect();
        if moving.is_empty() {
            return Ok(None);
        }
        let to = backup.join(folder.file_name().unwrap_or_default());
        std::fs::create_dir_all(&to).map_err(|e| e.to_string())?;
        for dir in moving {
            std::fs::rename(&dir, to.join(dir.file_name().unwrap_or_default())).map_err(|e| e.to_string())?;
        }
        Ok(Some(backup.to_path_buf()))
    }
}

/// The game's options, kept by a new game.
fn keeps_on_fresh(folder: &str) -> bool {
    folder.starts_with("SettingsProfile")
}

/// Opens `archive` into `into` with Windows' own tar (libarchive: zip,
/// rar, 7z, tar).
fn extract(archive: &Path, into: &Path) -> Result<(), String> {
    let tar = std::env::var_os("SystemRoot")
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
        .join(r"System32\tar.exe");
    let out = Command::new(tar)
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(into)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(format!("{} {why}", settings::t("Não consegui abrir o arquivo.", "Could not open the archive.")))
    }
}

/// A container folder: `name~hash` with a committed version, or the old
/// layout (blob files and `.display`).
fn is_container(dir: &Path) -> bool {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    if name.contains('~') {
        return std::fs::read_dir(dir).into_iter().flatten().flatten().any(|v| {
            let n = v.file_name().to_string_lossy().into_owned();
            n.starts_with('v') && n[1..].parse::<u32>().is_ok() && v.path().join("manifest").is_file()
        });
    }
    dir.join(".display").is_file()
}

/// The shallowest folder under `root` (itself included) holding containers.
fn find_configuration(root: &Path) -> Option<PathBuf> {
    let mut level = vec![root.to_path_buf()];
    for _ in 0..8 {
        let mut next = Vec::new();
        for dir in level {
            let subdirs: Vec<PathBuf> = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            if subdirs.iter().any(|d| is_container(d)) {
                return Some(dir);
            }
            next.extend(subdirs);
        }
        next.sort();
        level = next;
    }
    None
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// The newest change to a file under `dir`, in milliseconds since 1970.
fn newest(dir: &Path) -> u64 {
    let mut best = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Some(ms) = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            {
                best = best.max(ms.as_millis() as u64);
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCID: &str = "00000000-0000-0000-0000-00007952987a";

    struct Temp(PathBuf);
    impl Temp {
        fn new(what: &str) -> Temp {
            let dir = std::env::temp_dir().join(format!("opti-saves-{what}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Temp(dir)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A configuration folder with one container holding `data`.
    fn save(config: &Path, data: &str) {
        let v = config.join("Player~333dc56ddffd8ea0").join("v3");
        std::fs::create_dir_all(&v).unwrap();
        std::fs::write(v.join("manifest"), b"m").unwrap();
        std::fs::write(v.join("0"), data).unwrap();
    }

    fn read(config: &Path) -> String {
        std::fs::read_to_string(config.join(r"Player~333dc56ddffd8ea0\v3\0")).unwrap()
    }

    /// The first-load session's copy holds the saves; writing to it leaves
    /// the saves here as they were.
    #[test]
    fn the_first_load_copy_is_apart_from_the_saves() {
        let temp = Temp::new("prime");
        let ours = temp.0.join("data");
        let config = ours.join(r"7952987A\saves").join(USER).join(SCID);
        save(&config, "mine");
        let saves = Saves::at(ours.clone(), None, "7952987A".into());
        let copy = temp.0.join("prime");
        std::fs::create_dir_all(copy.join("old")).unwrap();
        saves.copy_into(&copy).unwrap();
        assert!(!copy.join("old").exists(), "emptied first");
        let copied = copy.join(r"7952987A\saves").join(USER).join(SCID);
        assert_eq!(read(&copied), "mine");
        save(&copied, "autosave");
        assert_eq!(read(&config), "mine");
    }

    fn zip(of: &Path, name: &str, out: &Path) {
        let ok = Command::new(r"C:\Windows\System32\tar.exe")
            .arg("-a")
            .arg("-cf")
            .arg(out)
            .arg("-C")
            .arg(of)
            .arg(name)
            .status()
            .unwrap()
            .success();
        assert!(ok);
    }

    #[test]
    fn the_shared_saves_are_copied_once_and_left_as_they_were() {
        let t = Temp::new("adopt");
        let (ours, shared) = (t.0.join("ours"), t.0.join("shared"));
        let old = shared.join(r"7952987A\saves").join(USER).join(SCID);
        save(&old, "old");
        std::fs::create_dir_all(shared.join(r"7952987A\storage\settings")).unwrap();
        let saves = Saves::at(ours.clone(), Some(shared.clone()), "7952987A".into());
        assert!(saves.info().waiting);
        assert_eq!(saves.folder(), ours.join(r"7952987A\saves").join(USER).join(SCID));
        assert!(saves.adopt().unwrap());
        assert_eq!(read(&saves.folder()), "old");
        assert!(ours.join(r"7952987A\storage\settings").is_dir());
        assert!(!ours.join("7952987A.copying").exists());
        // Here they go on by themselves; the shared copy is not touched again.
        save(&saves.folder(), "new");
        assert!(!saves.adopt().unwrap());
        assert_eq!(read(&old), "old");
        assert!(!saves.info().waiting);
    }

    #[test]
    fn any_level_of_the_tree_is_found_in_an_archive() {
        let t = Temp::new("levels");
        let tree = t.0.join("tree");
        let config = tree.join(r"saves").join(USER).join(SCID);
        save(&config, "x");
        for (inside, name) in [
            (tree.clone(), "saves"),
            (tree.join("saves"), USER),
            (tree.join("saves").join(USER), SCID),
            (config.clone(), "Player~333dc56ddffd8ea0"),
        ] {
            let archive = t.0.join(format!("{name}.zip"));
            zip(&inside, name, &archive);
            let open = t.0.join("open");
            let _ = std::fs::remove_dir_all(&open);
            std::fs::create_dir_all(&open).unwrap();
            extract(&archive, &open).unwrap();
            let found = find_configuration(&open).unwrap_or_else(|| panic!("{name}: not found"));
            assert_eq!(read(&found), "x", "{name}");
        }
        assert!(find_configuration(&tree.join("nothing")).is_none());
    }

    #[test]
    fn an_import_keeps_the_save_it_replaces() {
        let t = Temp::new("import");
        let ours = t.0.join("ours");
        let saves = Saves::at(ours.clone(), None, "7952987A".into());
        save(&saves.folder(), "mine");
        let theirs = t.0.join("theirs").join("SomeName");
        save(&theirs, "theirs");
        let archive = t.0.join("theirs.zip");
        zip(&t.0.join("theirs"), "SomeName", &archive);
        let backup = t.0.join(r"backups\1");
        let kept = saves.import(&archive, &t.0.join("scratch"), &backup).unwrap();
        assert_eq!(kept.as_deref(), Some(backup.as_path()));
        assert_eq!(read(&saves.folder()), "theirs");
        assert_eq!(saves.folder().file_name().unwrap(), SCID);
        assert_eq!(read(&backup.join(SCID)), "mine");
        assert!(!t.0.join("scratch").exists());
    }

    #[test]
    fn an_archive_without_a_save_changes_nothing() {
        let t = Temp::new("empty");
        let saves = Saves::at(t.0.join("ours"), None, "7952987A".into());
        save(&saves.folder(), "mine");
        std::fs::create_dir_all(t.0.join(r"junk\a")).unwrap();
        std::fs::write(t.0.join(r"junk\a\readme.txt"), b"hi").unwrap();
        let archive = t.0.join("junk.zip");
        zip(&t.0.join("junk"), "a", &archive);
        assert!(saves.import(&archive, &t.0.join("scratch"), &t.0.join("b")).is_err());
        assert_eq!(read(&saves.folder()), "mine");
        assert!(!t.0.join("b").exists());
    }

    #[test]
    fn a_new_game_moves_the_progress_away_and_keeps_the_options() {
        let t = Temp::new("fresh");
        let (ours, shared) = (t.0.join("ours"), t.0.join("shared"));
        let old = shared.join(r"7952987A\saves").join(USER).join(SCID);
        save(&old, "progress");
        let options = old.join("SettingsProfileSettings~0b4e25fca06268d0").join("v2");
        std::fs::create_dir_all(&options).unwrap();
        std::fs::write(options.join("manifest"), b"m").unwrap();
        let saves = Saves::at(ours, Some(shared), "7952987A".into());
        let backup = t.0.join(r"backups\1");
        // The shared saves come over first, so they do not return later.
        assert_eq!(saves.fresh(&backup).unwrap().as_deref(), Some(backup.as_path()));
        assert!(!saves.info().waiting);
        assert_eq!(read(&backup.join(SCID)), "progress");
        assert!(saves.folder().join(r"SettingsProfileSettings~0b4e25fca06268d0\v2\manifest").is_file());
        assert!(!saves.folder().join("Player~333dc56ddffd8ea0").exists());
        assert_eq!(read(&old), "progress");
        // Nothing left to move: no new backup.
        assert_eq!(saves.fresh(&t.0.join(r"backups\2")).unwrap(), None);
        assert!(!t.0.join(r"backups\2").exists());
    }

    #[test]
    fn the_title_id_reads_like_the_engine_names_it() {
        let t = Temp::new("title");
        std::fs::write(t.0.join("MicrosoftGame.config"), "<Game><TitleId> 7952987a </TitleId></Game>").unwrap();
        assert_eq!(title_id(&t.0), "7952987A");
        assert_eq!(title_id(&t.0.join("none")), "00000000");
    }
}
