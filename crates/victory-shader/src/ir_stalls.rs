//! Skips of a wave64 program that must stay: the region they leave out holds a loop that
//! never ends once no lane of the wave is left in it.
//!
//! [`super::without_skips`] drops an `s_cbranch_execz` around a region when running the
//! region with no lane changes nothing. The console never runs such a region with EXEC empty;
//! without the skip the host's lanes do. A loop in it that finds its end behind an inner
//! `s_cbranch_execz` (the loop's compare sits in a block that skip jumps over, and on the way
//! around SCC is the inner mask operation's "no lane") then never ends, and the lowering's
//! bound on a loop's turns stops the program before anything after the region runs.
//! In `water_shading:CS_TransmissionVolumetrics_Tiled` (the title, 1.0.2.1) a skip of that kind
//! guards the loop that fills the slices up to the tile's farthest depth: a tile none of
//! whose lanes took the long way hit the bound, and its 64 pixels wrote nothing (a few dozen
//! water tiles a frame, other ones every frame: dark tiles that flicker).
//!
//! Followed here from where the region starts, knowing that EXEC is empty: masks saved from
//! it or narrowed from it are empty, and the SCC of such a narrowing is clear. A branch that
//! this decides is followed; a chain of decided branches that comes back to a place it has
//! been, knowing the same, never ends. Such a skip stays (taken wave-wide by `emit`'s
//! `widen`, it is the console's). `VICTORY_STALL_SKIPS=0`: dropped as before.
//!
//! Ported from Skunk (GPL-3.0), which traced the flickering water tiles to this.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::{EXEC, Exit, Inst, Program, Reg, Value};

/// Whether stalling skips are kept (`VICTORY_STALL_SKIPS=0`: no).
fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_STALL_SKIPS").is_none_or(|v| v != "0"))
}

/// Dwords known to hold no lane, and SCC values known.
type Facts = (BTreeSet<Value>, BTreeMap<Value, bool>);
/// A block, the block come from, and what is known on the way in.
type State = (usize, usize, Facts);

fn exec(r: &(Reg, Value)) -> bool {
    matches!(r.0, Reg::S(c) if c == EXEC || c == EXEC + 1)
}

/// Whether `inst` reads EXEC and every dword of it it reads is known empty.
fn none_left(inst: &Inst, facts: &Facts) -> bool {
    let mut dwords = inst.reads.iter().filter(|r| exec(r)).peekable();
    dwords.peek().is_some() && dwords.all(|r| facts.0.contains(&r.1))
}

fn set(facts: &mut Facts, v: Value, empty: bool, scc: Option<bool>) {
    if empty {
        facts.0.insert(v);
    } else {
        facts.0.remove(&v);
    }
    match scc {
        Some(s) => facts.1.insert(v, s),
        None => facts.1.remove(&v),
    };
}

/// Whether the region a skip of block `b` to `target` leaves out (`inside`, entered at
/// `first`) holds a loop that never ends with no lane left in it.
pub(super) fn stalls(p: &Program, b: usize, target: usize, first: usize, inside: &[bool]) -> bool {
    if !on() {
        return false;
    }
    let Some(branch) = p.blocks[b].insts.last() else {
        return false;
    };
    let mut facts: Facts = Default::default();
    facts.0.extend(branch.reads.iter().filter(|r| exec(r)).map(|r| r.1));
    if facts.0.is_empty() {
        return false;
    }
    // What follows (block, from, facts): whether the block's exit is decided, and the states
    // after it (none past the region).
    let step = |(x, from, mut facts): State| -> (bool, Vec<State>) {
        let block = &p.blocks[x];
        let at = block.preds.iter().position(|&q| q == from);
        let merged: Vec<(Value, bool, Option<bool>)> = block
            .phis
            .iter()
            .map(|phi| match at.and_then(|at| phi.args.get(at)) {
                Some(a) => (phi.value, facts.0.contains(a), facts.1.get(a).copied()),
                None => (phi.value, false, None),
            })
            .collect();
        for (v, empty, scc) in merged {
            set(&mut facts, v, empty, scc);
        }
        for inst in &block.insts {
            let name = inst.name();
            let none = none_left(inst, &facts);
            let mut empty = vec![false; inst.writes.len()];
            let mut scc = None;
            if matches!(name, "s_mov_b32" | "s_mov_b64")
                && inst.reads.len() == inst.writes.len()
                && inst.reads.iter().chain(&inst.writes).all(|r| matches!(r.0, Reg::S(_)))
            {
                for (e, r) in empty.iter_mut().zip(&inst.reads) {
                    *e = facts.0.contains(&r.1);
                }
            } else if none && name.contains("saveexec") {
                // the old EXEC (empty) is saved; `and` and `andn1` keep lanes of it only
                let narrows = name.starts_with("s_and_saveexec") || name.starts_with("s_andn1_saveexec");
                for (e, w) in empty.iter_mut().zip(&inst.writes) {
                    *e = match w.0 {
                        Reg::S(_) if exec(w) => narrows,
                        Reg::S(_) => true,
                        _ => false,
                    };
                }
                scc = narrows.then_some(false);
            } else if none && name.starts_with("v_cmpx") {
                empty.fill(true);
            }
            for (e, w) in empty.into_iter().zip(&inst.writes) {
                set(&mut facts, w.1, e, if w.0 == Reg::Scc { scc } else { None });
            }
        }
        let on = |t: usize, facts: Facts| (t != target && inside[t]).then_some((t, x, facts));
        match block.exit {
            Exit::Jump(t) => (true, on(t, facts).into_iter().collect()),
            Exit::Branch { taken, not_taken } => {
                let decided = block.insts.last().and_then(|last| match last.name() {
                    "s_cbranch_execz" => none_left(last, &facts).then_some(taken),
                    "s_cbranch_execnz" => none_left(last, &facts).then_some(not_taken),
                    name @ ("s_cbranch_scc0" | "s_cbranch_scc1") => last
                        .read(Reg::Scc)
                        .and_then(|v| facts.1.get(&v))
                        .map(|&s| if s == (name == "s_cbranch_scc1") { taken } else { not_taken }),
                    _ => None,
                });
                match decided {
                    Some(t) => (true, on(t, facts).into_iter().collect()),
                    None => (false, on(taken, facts.clone()).into_iter().chain(on(not_taken, facts)).collect()),
                }
            }
            Exit::End | Exit::Indirect => (false, Vec::new()),
        }
    };
    let mut seen: HashSet<State> = HashSet::new();
    let mut work = vec![(first, b, facts)];
    // (states followed in all; past that the region is taken not to stall, as before)
    let mut budget = 20_000u32;
    while let Some(start) = work.pop() {
        if !seen.insert(start.clone()) {
            continue;
        }
        let mut chain = vec![start.clone()];
        let mut at = start;
        loop {
            budget -= 1;
            if budget == 0 {
                return false;
            }
            let (decided, next) = step(at);
            if !decided {
                work.extend(next);
                break;
            }
            let Some(next) = next.into_iter().next() else {
                break;
            };
            if chain.contains(&next) {
                return true;
            }
            if !seen.insert(next.clone()) {
                break;
            }
            chain.push(next.clone());
            at = next;
        }
    }
    false
}
