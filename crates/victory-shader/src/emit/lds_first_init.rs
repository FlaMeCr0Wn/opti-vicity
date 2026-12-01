//! A thread group's set-up of its shared memory, done by the group's first thread even when
//! that thread's lane has already left.
//!
//! The compiler writes the starting values of a group's shared memory (constants to constant
//! addresses) under `v_cmpx_eq_u32 exec, 0, <the thread's place in the group>`: only thread
//! (0,0,0) writes them, and only while its lane is still in EXEC. When that lane has left
//! earlier (its pixel is not water, say), the console's group starts from what the group run
//! before it left in that memory, which happens to be sane there (the tile next to it). A PC
//! card leaves anything there. In `water_shading:CS_TransmissionVolumetrics_Tiled` (the
//! title, 1.0.2.1) the tile's nearest and farthest depth live in shared memory, set to "none
//! yet" this way; tiles whose first pixel was not water then worked from garbage and showed
//! as dark slabs on the water (along the horizon, beside rocks and hulls).
//!
//! Here the set-up is done by the first thread of the group whether its lane runs or not, so
//! every tile starts from "none yet" and works from its own depths. `VICTORY_LDS_FIRST_INIT=0`
//! keeps the console's rule (only while the lane runs).
//!
//! Ported from Skunk (GPL-3.0), whose translator found and fixed these slabs; the matching
//! here follows its rules (the compare, the place built from the thread id inputs by
//! `v_or_b32`, constants moved in by `v_mov_b32`, whole dwords inside the group's memory).

use super::{Attr, EXEC, Fields, Lower, Operand, Reg, StageIo, V, Value, flags, pred};

/// Whether the set-up is moved to the first thread (`VICTORY_LDS_FIRST_INIT=0`: no).
fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| !std::env::var("VICTORY_LDS_FIRST_INIT").is_ok_and(|v| v.trim() == "0"))
}

#[cfg(test)]
thread_local! {
    /// Tests: how many writes on this thread were taken as a group's set-up.
    pub(crate) static TEST_MATCHED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

impl<'a> Lower<'a> {
    /// If the LDS write `i` of block `b` (address `addr`, data `data`, `(byte offset, dwords)`
    /// per element) is a group's set-up as above: the test "this is the group's first thread"
    /// and the (byte address, value) of every dword it writes. `None` for any other write.
    pub(super) fn first_thread_init(
        &mut self,
        b: usize,
        i: usize,
        addr: Option<&Operand>,
        data: &[Operand],
        elements: &[(u32, u32)],
    ) -> Option<(V, Vec<(u32, u32)>)> {
        if !on() {
            return None;
        }
        let StageIo::Cs(cs) = self.x.native.io else { return None };
        let p = self.x.p;
        let insts = &p.blocks[b].insts;
        // the last write of EXEC before the store: `v_cmpx_eq_u32` of 0 and a VGPR
        let j = (0..i).rev().find(|&j| insts[j].write(Reg::S(EXEC)).is_some())?;
        let Fields::Valu(cmp) = &insts[j].fields else { return None };
        if insts[j].name() != "v_cmpx_eq_u32" {
            return None;
        }
        let place = match cmp.src.as_slice() {
            [Operand::Const(128), Operand::Vector { reg, .. }] | [Operand::Vector { reg, .. }, Operand::Const(128)] => {
                insts[j].read(Reg::V(*reg))?
            }
            _ => return None,
        };
        // that VGPR is the thread's place: one thread id input (v0..v2), or an `or` of them
        let input = |v: Value| {
            p.inputs.iter().find(|r| r.1 == v).and_then(|r| match r.0 {
                Reg::V(c @ 0..=2) => Some(c),
                _ => None,
            })
        };
        let mut parts: Vec<u8> = Vec::new();
        let mut open = vec![place];
        while let Some(v) = open.pop() {
            if let Some(c) = input(v) {
                parts.push(c);
                continue;
            }
            let made = p.blocks.iter().flat_map(|blk| &blk.insts).find(|k| k.writes.iter().any(|w| w.1 == v))?;
            let Fields::Valu(or) = &made.fields else { return None };
            if made.name() != "v_or_b32" || or.sdwa.is_some() || or.dpp.is_some() {
                return None;
            }
            for op in &or.src {
                let Operand::Vector { reg, .. } = op else { return None };
                open.push(made.read(Reg::V(*reg))?);
            }
            if parts.len() + open.len() > 3 {
                return None;
            }
        }
        // every dimension of the group with more than one thread is in the test
        if (0..3u8).any(|c| cs.threads[usize::from(c)] > 1 && !parts.contains(&c)) {
            return None;
        }
        // the address and the data: constants moved into their VGPRs after the compare
        let constant = |op: &Operand| -> Option<u32> {
            let Operand::Vector { reg, .. } = *op else { return None };
            let k = (j + 1..i).rev().find(|&k| insts[k].write(Reg::V(reg)).is_some())?;
            let Fields::Valu(mov) = &insts[k].fields else { return None };
            if insts[k].name() != "v_mov_b32" || mov.sdwa.is_some() || mov.dpp.is_some() {
                return None;
            }
            match mov.src.as_slice() {
                [Operand::Const(c)] => crate::resource::inline(*c),
                [Operand::Literal(x)] => Some(*x),
                _ => None,
            }
        };
        let at = constant(addr?)?;
        let mut out = Vec::new();
        for (e, &(off, w)) in elements.iter().enumerate() {
            if w != 1 {
                return None;
            }
            let bytes = at.checked_add(off)?;
            if bytes % 4 != 0 || bytes / 4 >= cs.lds_bytes() / 4 {
                return None;
            }
            out.push((bytes, constant(data.get(e)?)?));
        }
        // the first thread: every coordinate 0, so its index in the group is 0
        let flat = if self.console_lanes {
            self.s.flags |= flags::WAVE_OPS;
            self.console_thread()
        } else {
            let (e, i32t) = (self.s.entry, self.s.t.i32);
            self.s.op(e, "flattenedThreadIdInGroup.i32", Attr::ReadNone, i32t, 96, &[])
        };
        #[cfg(test)]
        TEST_MATCHED.set(TEST_MATCHED.get() + 1);
        let (c, zero) = (self.cur, self.s.m.i32(0));
        Some((self.s.m.cmp(c, pred::EQ, flat, zero), out))
    }
}
