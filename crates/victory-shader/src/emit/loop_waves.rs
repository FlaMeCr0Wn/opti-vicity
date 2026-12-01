//! The branches that close or leave a loop, taken by each host wave together.
//!
//! The per-lane form lets every lane leave a console wave's loop on its own bit, and takes the
//! code after the loop as code the wave runs together. NVIDIA runs the lanes that left early
//! on as a wave of their own, so a ballot, a first-lane read or an exchange between the two
//! halves of a console wave after the loop saw only part of the wave. Taking these branches
//! by the host wave as a whole (`waveAnyTrue` / `waveAllTrue` of its lanes' bits) keeps its
//! lanes one wave behind the loop; the vector writes in the loop keep their EXEC guards, so a
//! lane that is done changes nothing in the extra turns.
//!
//! `emit_program` (in `emit`) tries this form once more for a console wave64 compute program
//! on a host of 32-lane waves whose first translation depends on the host's waves, and keeps
//! it when it needs no wider waves. `VICTORY_LOOPS_WAVE`: `0` never, `2` for every compute
//! program, anything else as just said.
//!
//! Ported from Skunk (GPL-3.0), which traced the title's dark water rectangles to this
//! (`water_shading:CS_TransmissionVolumetrics_GenerateTiles`, 1.0.2.1: the tiles with local
//! lights never counted themselves in). In this tree that program's two appends are also
//! rewritten to take one slot a lane (`water_tile_slots`), which removes the ballot there;
//! this form is the general one, for loops elsewhere in that program and in others.

use std::collections::HashSet;

use super::{Atom, Exit, LaneExit, Program, Structured};

/// The per-lane branches (by block) that close a loop or leave one and whose wave-wide
/// meaning is known ([`Structured::wave_any`]): the ones a host wave takes together
/// ([`crate::structure::structure_wide_host`]). Not those the wave takes together already,
/// nor those on scalar conditions.
pub(crate) fn loop_branches(p: &Program, st: &Structured) -> HashSet<usize> {
    let n = p.blocks.len();
    let mut rpo = vec![usize::MAX; n];
    for (k, b) in crate::ir::reverse_postorder(&p.blocks).into_iter().enumerate() {
        rpo[b] = k;
    }
    let succ = |b: usize| -> Vec<usize> {
        match p.blocks[b].exit {
            Exit::Jump(t) => vec![t],
            Exit::Branch { taken, not_taken } => vec![taken, not_taken],
            _ => Vec::new(),
        }
    };
    let mut out = HashSet::new();
    for latch in (0..n).filter(|&b| rpo[b] != usize::MAX) {
        for head in succ(latch).into_iter().filter(|&h| rpo[h] <= rpo[latch]) {
            // the loop: its head, and every block that reaches the latch without passing it
            let mut body = vec![false; n];
            body[head] = true;
            let mut stack = vec![latch];
            while let Some(b) = stack.pop() {
                if body[b] {
                    continue;
                }
                body[b] = true;
                stack.extend(p.blocks[b].preds.iter().copied().filter(|&q| rpo[q] != usize::MAX));
            }
            for b in (0..n).filter(|&b| body[b]) {
                let LaneExit::Branch { when, taken, not_taken } = st.exits[b] else { continue };
                let leaves = !body[taken] || !body[not_taken] || b == latch;
                let per_lane = !st.wide.contains(&b)
                    && !st.bools.support(when).iter().all(|a| matches!(a, Atom::Uniform(_)));
                if leaves && per_lane && st.wave_any.get(b).copied().flatten().is_some() {
                    out.insert(b);
                }
            }
        }
    }
    out
}

/// Whether `native`'s loop branches are tried taken by each host wave: `VICTORY_LOOPS_WAVE`'s
/// value (`0` none, `2` every compute program), else console wave64 compute programs on a
/// host of 32-lane waves. Pure, for testing.
pub(crate) fn loops_wave(value: Option<&str>, compute: bool, wave64: bool, host_wave: u32) -> bool {
    compute
        && match value.map(str::trim) {
            Some("0") => false,
            Some("2") => true,
            _ => wave64 && host_wave == 32,
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_console_wave64_compute_on_32_lane_hosts_by_default() {
        assert!(loops_wave(None, true, true, 32));
        assert!(!loops_wave(None, true, true, 64));
        assert!(!loops_wave(None, true, false, 32));
        assert!(!loops_wave(None, false, true, 32));
        assert!(!loops_wave(Some(" 0 "), true, true, 32));
        assert!(loops_wave(Some("2"), true, false, 64));
        assert!(!loops_wave(Some("2"), false, true, 32));
        assert!(loops_wave(Some("1"), true, true, 32));
    }
}
