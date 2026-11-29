//! (`VICTORY_LAZY_GPU_VIEW=1`, off by default) The title's GPU view of its
//! pool pages (`CopyPageMappingsBatchX`, the runtime's `map_alias`) is kept
//! as a page table and mapped on the host only when something touches it.
//!
//! On the console a mapping copy is an edit of the GPU's page table; here
//! each page was an unmap and a map of a view, 40-150 us apiece under load
//! (run 221144: 62 s of 156 s of mapping calls, and most of the CPU view's
//! 37 s waiting for the page table behind them). Title CPU code never reads
//! the GPU view (ledger F3), so the runtime (`victory-hle` `xmem.rs`)
//! notes such views as usual (records, guards, textures to refresh) but
//! leaves them unmapped: a placeholder of their own, the 64 KiB blocks
//! marked here.
//!
//! What touches them makes them real first. A plain read or write faults,
//! and the runtime's fault handler maps the view and lets it go on. Reads
//! and checks through the kernel do not fault (they see a page that is not
//! there): those call [`real`] before they ask, which is cheap while no
//! block of the range is marked. Each making counts by cause, so a run says
//! which readers still pay for the views.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

/// 64 KiB blocks of title memory shown by a view not mapped on the host yet.
static LAZY: crate::watch::Bits = crate::watch::Bits::new();
/// Blocks marked now (a cheap first look).
static MARKED: AtomicU64 = AtomicU64::new(0);
const BLOCK: usize = 64 << 10;

/// The runtime's maker: maps every not-yet-mapped view over `[at, at + len)`.
static MAKER: AtomicUsize = AtomicUsize::new(0);

/// Why a view was made real.
#[derive(Clone, Copy)]
pub enum Cause {
    /// A plain read or write faulted on it.
    Fault = 0,
    /// A read through the kernel (`crate::host::copy_mapped`, `read_into`).
    KernelRead = 1,
    /// Whether it is there (`QueryWorkingSetEx`, `VirtualQuery`).
    Query = 2,
    /// A guard or protection change.
    Protect = 3,
    /// The runtime itself (a view of it mapped as a whole, a CPU-view call).
    Runtime = 4,
}

/// Views made real since the last line, by [`Cause`]: count and pages.
static MADE: [[AtomicU64; 2]; 5] = [const { [const { AtomicU64::new(0) }; 2] }; 5];

/// The runtime registers its maker (once the switch is on).
pub fn set_maker(f: fn(usize, usize, Cause) -> usize) {
    MAKER.store(f as usize, Relaxed);
}

/// `[at, at + len)` is shown by views not mapped on the host.
pub fn mark(at: usize, len: usize) {
    for block in at / BLOCK..at.saturating_add(len).div_ceil(BLOCK) {
        if !LAZY.any(block, block + 1) {
            LAZY.set(block);
            MARKED.fetch_add(1, Relaxed);
        }
    }
}

/// `[at, at + len)` is mapped on the host now, or shows nothing.
pub fn unmark(at: usize, len: usize) {
    for block in at / BLOCK..at.saturating_add(len).div_ceil(BLOCK) {
        if LAZY.take(block) {
            MARKED.fetch_sub(1, Relaxed);
        }
    }
}

/// Whether a block of `[at, at + len)` is marked.
pub fn any(at: usize, len: usize) -> bool {
    MARKED.load(Relaxed) != 0 && len != 0 && LAZY.any(at / BLOCK, at.saturating_add(len).div_ceil(BLOCK))
}

/// Makes the views over `[at, at + len)` real before a look at the memory
/// that does not fault (through the kernel); nothing while none is marked.
pub fn real(at: usize, len: usize, cause: Cause) {
    if !any(at, len) {
        return;
    }
    let f = MAKER.load(Relaxed);
    if f == 0 {
        return;
    }
    // SAFETY: only `set_maker` stores here, a function of that type.
    let f: fn(usize, usize, Cause) -> usize = unsafe { std::mem::transmute(f) };
    f(at, len, cause);
}

/// The runtime's guard keeper: guards (or lets go of) the 64 KiB block at
/// `at` if a view not mapped yet shows it, and says whether it did.
static GUARDER: AtomicUsize = AtomicUsize::new(0);
/// The runtime's copier: copies `n` bytes between title memory at `at`
/// (within one block) and `buffer` through its own view of the pages, if a
/// view not mapped yet shows them; whether it did.
static COPIER: AtomicUsize = AtomicUsize::new(0);

/// Guards kept on blocks not mapped and reads through the runtime's view,
/// since the last line: blocks guarded, let go; reads, bytes.
static KEPT: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub fn set_guarder(f: fn(usize, bool) -> bool) {
    GUARDER.store(f as usize, Relaxed);
}

pub fn set_copier(f: fn(usize, *mut u8, usize, bool) -> bool) {
    COPIER.store(f as usize, Relaxed);
}

/// Guards (`on`) or lets go of the block at `at` if no view is mapped
/// there yet: nothing can write it unseen (a write faults, and the view
/// made then is read-only while the guard stands). False: the block is a
/// view on the host (or none), to be protected as before.
pub fn guard(at: usize, on: bool) -> bool {
    if !any(at, 1) {
        return false;
    }
    let f = GUARDER.load(Relaxed);
    if f == 0 {
        return false;
    }
    // SAFETY: only `set_guarder` stores here, a function of that type.
    let f: fn(usize, bool) -> bool = unsafe { std::mem::transmute(f) };
    let done = f(at, on);
    if done {
        KEPT[usize::from(!on)].fetch_add(1, Relaxed);
    }
    done
}

/// Reads (or, `write`, writes) `[at, at + len)` of title memory to (from)
/// `buffer`: the blocks no view is mapped at yet through the runtime's own
/// view of their pages, the rest by `host(offset, n)`. Whether all went.
pub fn through(at: usize, buffer: *mut u8, len: usize, write: bool, mut host: impl FnMut(usize, usize) -> bool) -> bool {
    let f = COPIER.load(Relaxed);
    if f == 0 || !any(at, len) {
        return host(0, len);
    }
    // SAFETY: only `set_copier` stores here, a function of that type.
    let f: fn(usize, *mut u8, usize, bool) -> bool = unsafe { std::mem::transmute(f) };
    let end = at + len;
    let mut ok = true;
    // A run of blocks for the host, from this offset.
    let mut run: Option<usize> = None;
    let mut p = at;
    while p < end {
        let n = ((p / BLOCK + 1) * BLOCK).min(end) - p;
        let off = p - at;
        // SAFETY: inside the caller's buffer of `len` bytes.
        if any(p, n) && f(p, unsafe { buffer.add(off) }, n, write) {
            if let Some(from) = run.take() {
                ok &= host(from, off - from);
            }
            KEPT[2].fetch_add(1, Relaxed);
            KEPT[3].fetch_add(n as u64, Relaxed);
        } else if run.is_none() {
            run = Some(off);
        }
        p += n;
    }
    if let Some(from) = run {
        ok &= host(from, len - from);
    }
    ok
}

/// The runtime's resolver: our own address of the byte of title memory at
/// `at` if a view not mapped yet shows it (its window of the section), else 0.
static RESOLVER: AtomicUsize = AtomicUsize::new(0);

pub fn set_resolver(f: fn(usize) -> usize) {
    RESOLVER.store(f as usize, Relaxed);
}

/// Reads since the last line made in place through our view: pieces, bytes.
static IN_PLACE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Calls `f` with `[at, at + len)` of title memory piece after piece, read
/// where it lies: blocks no view is mapped at yet through our view of their
/// pages, the rest at the title's own addresses (the caller vouches they
/// are mapped, and holds `crate::watch::title_memory_reading`, so that
/// neither changes). No copy is made.
pub fn pieces(at: usize, len: usize, mut f: impl FnMut(&[u8])) {
    let r = RESOLVER.load(Relaxed);
    // SAFETY: only `set_resolver` stores here, a function of that type.
    let resolve: Option<fn(usize) -> usize> = (r != 0).then(|| unsafe { std::mem::transmute(r) });
    let end = at + len;
    // The start of a run at the title's addresses.
    let mut run: Option<usize> = None;
    let mut p = at;
    while p < end {
        let n = ((p / BLOCK + 1) * BLOCK).min(end) - p;
        let ours = match resolve {
            Some(resolve) if any(p, n) => resolve(p),
            _ => 0,
        };
        if ours != 0 {
            if let Some(from) = run.take() {
                // SAFETY: mapped title memory, as the caller vouches.
                f(unsafe { std::slice::from_raw_parts(from as *const u8, p - from) });
            }
            IN_PLACE[0].fetch_add(1, Relaxed);
            IN_PLACE[1].fetch_add(n as u64, Relaxed);
            // SAFETY: committed pages of the runtime's view of the section,
            // which outlives the title's views of them.
            f(unsafe { std::slice::from_raw_parts(ours as *const u8, n) });
        } else if run.is_none() {
            run = Some(p);
        }
        p += n;
    }
    if let Some(from) = run {
        // SAFETY: as above.
        f(unsafe { std::slice::from_raw_parts(from as *const u8, end - from) });
    }
}

/// The runtime made `pages` pages of views real for `cause`.
pub fn made(cause: Cause, pages: usize) {
    let m = &MADE[cause as usize];
    m[0].fetch_add(1, Relaxed);
    m[1].fetch_add(pages as u64, Relaxed);
}

/// For the runtime's 5 s line: blocks marked now, then per cause the views
/// and pages made real since the last call.
pub fn take_line() -> String {
    let k: Vec<u64> = KEPT.iter().map(|a| a.swap(0, Relaxed)).collect();
    let p: Vec<u64> = IN_PLACE.iter().map(|a| a.swap(0, Relaxed)).collect();
    let mut text = format!(
        "{} blocks unmapped now; guards kept unmapped {} (let go {}); reads through our view {} ({:.0} MB); read in place there {} ({:.0} MB)",
        MARKED.load(Relaxed),
        k[0],
        k[1],
        k[2],
        k[3] as f64 / 1048576.0,
        p[0],
        p[1] as f64 / 1048576.0
    );
    for (name, m) in ["fault", "kernel read", "query", "protect", "runtime"].iter().zip(&MADE) {
        let (n, pages) = (m[0].swap(0, Relaxed), m[1].swap(0, Relaxed));
        text.push_str(&format!("; made real by {name}: {n} views {pages} pages"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_digest_fed_in_pieces_is_the_digest_of_the_whole() {
        use crate::texture::{Digester, digest};
        let bytes: Vec<u8> = (0..200_003u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        for cuts in [vec![], vec![64], vec![1, 63], vec![65_536, 131_072], vec![7, 100, 4_000, 65_535, 199_999]] {
            let mut d = Digester::new();
            let mut from = 0;
            for &cut in cuts.iter().chain(std::iter::once(&bytes.len())) {
                d.feed(&bytes[from..cut]);
                from = cut;
            }
            assert_eq!(d.finish(), digest(&bytes), "cuts {cuts:?}");
        }
        for n in [0, 1, 63, 64, 65, 128] {
            let mut d = Digester::new();
            d.feed(&bytes[..n]);
            assert_eq!(d.finish(), digest(&bytes[..n]), "{n} bytes");
        }
    }

    #[test]
    fn marks_are_by_block_and_real_calls_the_maker() {
        static GOT: AtomicUsize = AtomicUsize::new(0);
        fn maker(at: usize, len: usize, _: Cause) -> usize {
            GOT.store(at + len, Relaxed);
            unmark(at, len);
            1
        }
        set_maker(maker);
        let at = 0x7a_0000_0000;
        assert!(!any(at, BLOCK));
        mark(at, 2 * BLOCK);
        assert!(any(at + BLOCK + 5, 1));
        assert!(!any(at + 2 * BLOCK, BLOCK));
        real(at + 2 * BLOCK, BLOCK, Cause::Query);
        assert_eq!(GOT.load(Relaxed), 0);
        real(at, 1, Cause::Query);
        assert_eq!(GOT.load(Relaxed), at + 1);
        unmark(at, 2 * BLOCK);
        assert!(!any(at, 2 * BLOCK));
    }
}
