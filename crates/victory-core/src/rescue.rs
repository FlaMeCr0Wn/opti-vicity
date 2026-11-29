//! A last chance for an exception nobody handled, before it ends the process.
//!
//! The unhandled-exception filter (`victory-loader`) asks [`caught`] first. A crate that knows a
//! thread's fault need not end the run (a pipeline worker under the card driver's compiler, in
//! `victory-gpu`) registers a hook with [`set`]: when it says yes, that thread is stopped for good
//! and the process goes on. The hook runs on the faulting thread, which may hold any lock of the
//! driver's or the heap's: it must not allocate, lock or log.

use std::sync::atomic::{AtomicUsize, Ordering};

/// A hook: the exception's code, the address it read or wrote (`usize::MAX`
/// when it names none), the faulting instruction; whether the thread may stop
/// there while the run goes on.
pub type Hook = fn(code: u32, address: usize, rip: usize) -> bool;

static HOOK: AtomicUsize = AtomicUsize::new(0);

/// Registers `hook` (one; a later call takes the place of an earlier one).
pub fn set(hook: Hook) {
    HOOK.store(hook as usize, Ordering::Release);
}

/// Whether the registered hook takes the exception: the caller then stops the
/// faulting thread for good instead of ending the process.
pub fn caught(code: u32, address: usize, rip: usize) -> bool {
    let at = HOOK.load(Ordering::Acquire);
    if at == 0 {
        return false;
    }
    // SAFETY: only `set` stores here, and it stores a `Hook`.
    let hook = unsafe { std::mem::transmute::<usize, Hook>(at) };
    hook(code, address, rip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_registered_hook_decides() {
        assert!(!caught(0xc000_0005, 8, 0), "no hook: nothing is caught");
        set(|code, address, _| code == 0xc000_0005 && address < 0x10000);
        assert!(caught(0xc000_0005, 8, 0));
        assert!(!caught(0xc000_0005, 0x7ff0_0000, 0));
        assert!(!caught(0x8000_0003, usize::MAX, 0));
    }
}
