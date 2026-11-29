//! The RAM in use before a run, and the programs holding the most of it.
//!
//! The game reaches about 22-24 GB at its peak, so a PC that starts with
//! much of its RAM taken hitches and pages from the first minutes. The page
//! shows how much is in use and, when too little is left, which programs to
//! close (`{"t":"ram",...}`).

use std::collections::HashMap;

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::ProcessStatus::{
    EnumProcesses, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};

const GIB: u64 = 1024 * 1024 * 1024;
/// Programs below this are not worth naming.
const NAMED_FROM: u64 = 256 * 1024 * 1024;
/// How many programs the warning names.
const NAMED: usize = 3;

/// Windows itself, drivers and us: closing these frees nothing or breaks the PC.
const KEPT: &[&str] = &[
    "system",
    "registry",
    "memory compression",
    "secure system",
    "idle",
    "smss",
    "csrss",
    "wininit",
    "winlogon",
    "services",
    "lsass",
    "lsaiso",
    "svchost",
    "dwm",
    "explorer",
    "fontdrvhost",
    "sihost",
    "ctfmon",
    "taskhostw",
    "runtimebroker",
    "searchhost",
    "searchindexer",
    "startmenuexperiencehost",
    "shellexperiencehost",
    "textinputhost",
    "applicationframehost",
    "systemsettings",
    "widgets",
    "widgetservice",
    "lockapp",
    "audiodg",
    "spoolsv",
    "msmpeng",
    "nissrv",
    "mpdefendercoreservice",
    "securityhealthservice",
    "smartscreen",
    "dllhost",
    "conhost",
    "wudfhost",
    "dashost",
    "wmiprvse",
    "nvcontainer",
    "nvdisplay.container",
    "amdrsserv",
    "atieclxx",
    "atiesrxx",
    "opti-vicity",
    "msedgewebview2",
];

/// What the page is told.
#[derive(Debug, Clone, PartialEq)]
pub struct Ram {
    pub total: u64,
    pub avail: u64,
    /// The heaviest programs one can close, by name, heaviest first.
    pub top: Vec<(String, u64)>,
}

impl Ram {
    /// Free RAM wanted before a run: 20 GB, or 5/8 of a smaller PC's RAM.
    pub fn wanted(&self) -> u64 {
        (20 * GIB).min(self.total / 8 * 5)
    }

    pub fn warn(&self) -> bool {
        self.total > 0 && self.avail < self.wanted()
    }

    pub fn json(&self) -> String {
        let top: Vec<String> = self
            .top
            .iter()
            .map(|(name, bytes)| format!("[{},{bytes}]", crate::web::esc(name)))
            .collect();
        format!(
            r#"{{"t":"ram","total":{},"avail":{},"wanted":{},"warn":{},"top":[{}]}}"#,
            self.total,
            self.avail,
            self.wanted(),
            self.warn(),
            top.join(",")
        )
    }
}

/// Sums programs by name (Chrome is many processes), drops Windows' own and
/// the small ones, heaviest first.
pub fn heaviest(seen: impl IntoIterator<Item = (String, u64)>) -> Vec<(String, u64)> {
    let mut by: HashMap<String, (String, u64)> = HashMap::new();
    for (name, bytes) in seen {
        let key = name.to_lowercase();
        if KEPT.contains(&key.as_str()) {
            continue;
        }
        by.entry(key).or_insert_with(|| (name, 0)).1 += bytes;
    }
    let mut top: Vec<(String, u64)> = by.into_values().filter(|(_, b)| *b >= NAMED_FROM).collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    top.truncate(NAMED);
    top
}

/// Now.
pub fn sample() -> Ram {
    let mut ram = Ram { total: 0, avail: 0, top: Vec::new() };
    // SAFETY: a filled-in size, then a plain query.
    unsafe {
        let mut mem: MEMORYSTATUSEX = std::mem::zeroed();
        mem.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut mem) != 0 {
            ram.total = mem.ullTotalPhys;
            ram.avail = mem.ullAvailPhys;
        }
    }
    if ram.warn() {
        ram.top = heaviest(processes());
    }
    ram
}

/// Every process we may look at: its file name without `.exe`, and the RAM
/// closing it would give back (its private bytes that are in RAM, at most).
fn processes() -> Vec<(String, u64)> {
    let mut ids = vec![0u32; 4096];
    let mut got = 0u32;
    // SAFETY: a buffer of the size given.
    let ok = unsafe { EnumProcesses(ids.as_mut_ptr(), (ids.len() * 4) as u32, &mut got) };
    if ok == 0 {
        return Vec::new();
    }
    ids.truncate(got as usize / 4);
    let mut seen = Vec::with_capacity(ids.len());
    for pid in ids {
        if pid == 0 || pid == std::process::id() {
            continue;
        }
        // SAFETY: a query handle, closed below.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            continue;
        }
        let mut path = [0u16; 520];
        let mut len = path.len() as u32;
        let mut counters: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
        counters.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        // SAFETY: our handle and buffers of the sizes given.
        let (named, measured) = unsafe {
            (
                QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, path.as_mut_ptr(), &mut len),
                GetProcessMemoryInfo(
                    process,
                    (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
                    counters.cb,
                ),
            )
        };
        // SAFETY: opened above.
        unsafe { CloseHandle(process) };
        if named == 0 || measured == 0 {
            continue;
        }
        let path = String::from_utf16_lossy(&path[..len as usize]);
        let file = path.rsplit(['\\', '/']).next().unwrap_or(&path);
        let name = file
            .strip_suffix(".exe")
            .or_else(|| file.strip_suffix(".EXE"))
            .unwrap_or(file)
            .to_string();
        let bytes = (counters.WorkingSetSize as u64).min(counters.PrivateUsage as u64);
        seen.push((name, bytes));
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    #[test]
    fn programs_are_summed_by_name_and_windows_is_left_out() {
        let top = heaviest([
            ("chrome".to_string(), 900 * MB),
            ("Chrome".to_string(), 700 * MB),
            ("svchost".to_string(), 4000 * MB),
            ("Discord".to_string(), 400 * MB),
            ("tiny".to_string(), 100 * MB),
            ("Code".to_string(), 1200 * MB),
            ("steam".to_string(), 300 * MB),
        ]);
        assert_eq!(
            top,
            vec![
                ("chrome".to_string(), 1600 * MB),
                ("Code".to_string(), 1200 * MB),
                ("Discord".to_string(), 400 * MB),
            ]
        );
    }

    #[test]
    fn the_warning_wants_20_gb_free_or_less_on_a_small_pc() {
        let ram = |total: u64, avail: u64| Ram { total: total * GIB, avail: avail * GIB, top: Vec::new() };
        assert!(!ram(32, 24).warn());
        assert!(ram(32, 16).warn());
        assert_eq!(ram(16, 0).wanted(), 10 * GIB);
        assert!(!ram(16, 11).warn());
        assert!(!ram(0, 0).warn());
        let json = Ram { top: vec![("chrome".into(), 5)], ..ram(32, 16) }.json();
        assert!(json.starts_with(r#"{"t":"ram","total":34359738368,"avail":17179869184,"#));
        assert!(json.ends_with(r#""warn":true,"top":[["chrome",5]]}"#));
    }

    #[test]
    fn a_sample_reads_this_pc() {
        let ram = sample();
        assert!(ram.total > 0 && ram.avail <= ram.total);
        // The process walk works here too, whatever the warning says.
        assert!(!processes().is_empty());
    }
}
