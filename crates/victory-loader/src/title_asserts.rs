//! Debug assertions left in the title that end the run on PC, made `nop`s at load (always, not a
//! switch; `VICTORY_TITLE_ASSERTS=0` leaves them).
//!
//! An assertion is an `int3`: on the console it does nothing, on PC it raises 0x80000003 and the
//! run ends there. Each site's bytes are compared first; another build of the title is left alone.

/// A place in the image: its offset, what it is, the bytes there, and the offset (in those bytes)
/// of the `int3` to make a `nop`.
pub struct Site {
    pub at: usize,
    pub what: &'static str,
    pub bytes: &'static [u8],
    pub int3: usize,
}

/// game_scarlett_master.exe 1.0.2.1. +0x4dcbc9d, between a `jmp` back and a `jmp` to the
/// function's common exit: it fired in play (RX 7600 on Windows 10: 0x80000003 at
/// image+0x4dcbc9d, every time). Made a `nop`, it falls through to that exit. Found by
/// eikkapine/victory-amd (ecd57c1).
pub const SITES: [Site; 1] = [Site {
    at: 0x4dcbc97,
    what: "debug assertion (int3) before the common exit",
    // mov eax, [rsp+2Ch] ; jmp ; int3 ; jmp exit
    bytes: &[0x8b, 0x44, 0x24, 0x2c, 0xeb, 0xe3, 0xcc, 0xeb, 0xea],
    int3: 6,
}];

/// What became of a site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Patched {
    Done,
    /// Its bytes are not the ones expected: left alone.
    Differs,
    Failed(&'static str),
}

/// Whether `there` (the image's bytes at `site`) is the site, and so may be patched.
pub fn matches(site: &Site, there: &[u8]) -> bool {
    there == site.bytes && site.bytes.get(site.int3) == Some(&0xcc)
}

/// Makes each of [`SITES`] a `nop` in the image of `size` bytes at `base`, unless
/// `VICTORY_TITLE_ASSERTS=0`. A line each in the log.
///
/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize) {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if std::env::var_os("VICTORY_TITLE_ASSERTS").is_some_and(|v| v == "0") {
        tracing::info!("title assertions left as they are (VICTORY_TITLE_ASSERTS=0)");
        return;
    }
    for site in &SITES {
        let done = (|| {
            if site.at.checked_add(site.bytes.len()).is_none_or(|end| end > size) {
                return Patched::Failed("outside the image");
            }
            // SAFETY: inside the mapped image (checked above).
            let there = unsafe { std::slice::from_raw_parts((base + site.at) as *const u8, site.bytes.len()) };
            if !matches(site, there) {
                return Patched::Differs;
            }
            let at = base + site.at + site.int3;
            let mut old = 0;
            // SAFETY: one byte of the image, made writable for this and put back; nothing runs it yet.
            unsafe {
                if VirtualProtect(at as *const _, 1, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                    return Patched::Failed("Windows would not make it writable");
                }
                *(at as *mut u8) = 0x90;
                VirtualProtect(at as *const _, 1, old, &mut old);
                FlushInstructionCache(GetCurrentProcess(), at as *const _, 1);
            }
            Patched::Done
        })();
        let offset = format_args!("{:#x}", site.at + site.int3);
        match done {
            Patched::Done => tracing::info!(site = %offset, what = site.what, "title assertion made a nop"),
            Patched::Differs => tracing::warn!(site = %offset, "title assertion not patched: the bytes there are not the ones expected (another build?)"),
            Patched::Failed(why) => tracing::warn!(site = %offset, why, "title assertion not patched"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_site_is_its_bytes_with_an_int3() {
        let site = &SITES[0];
        assert!(matches(site, site.bytes));
        let mut other = site.bytes.to_vec();
        other[site.int3] = 0x90;
        assert!(!matches(site, &other), "already patched (or another build): left alone");
        assert!(!matches(site, &site.bytes[1..]));
    }
}
