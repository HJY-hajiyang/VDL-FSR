//! Placing repeated values once across sibling branches (ported from
//! VODKA 0.9.2, `emit/bitcode/opt/values.rs`, itself from larpcity/larp
//! #6596 and adapted from soothad's eldavier888/vodka@13e6cae).
//!
//! A program that repeats much of its arithmetic in sibling branches (a cell
//! index and its bounds tests, made again on each way through a search tree),
//! every instruction whose value does not depend on where it runs and that
//! cannot trap is placed up, in the block that makes the last of its operands,
//! where [`REUSE`] makes the copies one, then down, in the lowest block that
//! dominates its readers, never into a loop, and not below a call that may
//! read it in another lane.
//!
//! For Radeon cards (`emit::shader_opt`): `CS_ScreenProbes_ActivateRays`
//! (39f0e9aeb156a61c) needed more registers than there are, and AMD's compiler
//! kept the rest in memory: 1.6 ms a frame became 133 on an RX 6600 XT
//! (skuza-oss/vodka #2073).
//! On an RX 7900 GRE it went from 0.72 ms to under 0.12 with it, the
//! frame 0.6 to 0.9 ms faster over eight alternated pairs, and wrote the same
//! (larpcity/larp #6046).
//!
//! On RDNA 2 the lane masks stay local during the placement and merge (the
//! two night-lighting programs of [`crate::emit::by_hash::local_lane_masks`]
//! skip the placement altogether).

use super::{
    Bin, Cast, Const, Effect, FIXED, Module, Op, REUSE, Term, V, for_each_operand,
};

/// The least share of a program's instructions, in percent, that placing its
/// values must make one with another for the placement to be kept.
pub(super) const MIN_SHARE: usize = 20;

/// The least number of a program's instructions that placing its values must
/// make one with another for it to be kept. A calibration of the authors': six
/// smaller programs reach the share, had no registers in memory, and used
/// more of them with their values held over more of the program.
pub(super) const MIN_MERGED: usize = 3000;

const ACTIVATE_RAYS: u64 = 0x39f0_e9ae_b156_a61c;

impl Module {
    /// Whether instruction `i` gives the same value wherever it runs and
    /// cannot trap there: arithmetic but integer division and remainder (a
    /// divisor a branch kept from zero would no longer be), compares,
    /// selects, field extracts, casts but a float to integer one (not
    /// defined out of range, so it stays behind the branch that guards it)
    /// and the math calls [`Self::is_speculatable_pure_call`] takes. No
    /// memory, no handle, no wave operation, no derivative. A shift by the
    /// width or more has no defined result but does not trap, and each
    /// reader reads it where it read it before.
    fn placeable(&self, effects: &[Effect], i: u32) -> bool {
        if self.class(effects, i) != Effect::Pure {
            return false;
        }
        match &self.insts[i as usize].op {
            Op::Bin(b, ..) => !matches!(b, Bin::UDiv | Bin::SDiv | Bin::URem),
            Op::Cast(c, _) => !matches!(c, Cast::FpToUi | Cast::FpToSi),
            Op::Cmp(..) | Op::Select(..) | Op::Extract(..) => true,
            Op::Call(f, args) => {
                let full = self.funcs[*f as usize].name.as_str();
                full.strip_prefix("dx.op.")
                    .is_some_and(|name| self.is_speculatable_pure_call(name, args))
            }
            _ => false,
        }
    }

    /// Whether a `dx.op.*` call is arithmetic on its arguments alone, safe to
    /// run where the program did not: no resource, input, memory or other
    /// lane, and no trap on any bits.
    fn is_speculatable_pure_call(&self, name: &str, args: &[V]) -> bool {
        let opcode = match args.first() {
            Some(&V::Const(c)) => match self.consts.get(c as usize) {
                Some((_, Const::Int(op))) => Some(*op),
                _ => None,
            },
            _ => None,
        };
        match name.split('.').next().unwrap_or(name) {
            // (the derivatives, 83 to 86, read the lanes beside)
            "unary" => matches!(opcode, Some(6..=30)),
            // FMax, FMin, IMax, IMin, UMax, UMin
            "binary" => matches!(opcode, Some(35..=40)),
            "unaryBits" | "tertiary" | "quaternary" | "isSpecialFloat" | "legacyF16ToF32"
            | "legacyF32ToF16" | "bitcastI16toF16" | "bitcastF16ToI16" | "makeDouble"
            | "splitDouble" | "dot2AddHalf" | "dot2" | "dot3" | "dot4" => true,
            _ => false,
        }
    }

    /// Whether the call of `f` reads each operand in the lane that runs it
    /// and in no other, so that an operand may be made in the call's own
    /// block: the math calls of [`Self::is_speculatable_pure_call`], the
    /// reads and writes of memory and of textures at a place or an
    /// explicit level, handles, ray queries, and the wave operations over
    /// the lanes that run the call. Any other call is taken to read other
    /// lanes: a read of a named lane or of the quad, a sample or a level
    /// of detail that takes derivatives, a derivative, and every call not
    /// named here.
    fn reads_own_lane(&self, f: u32, args: &[V]) -> bool {
        let Some(name) = self.funcs[f as usize].name.strip_prefix("dx.op.") else {
            return false;
        };
        if self.is_speculatable_pure_call(name, args) {
            return true;
        }
        let base = name.split('.').next().unwrap_or(name);
        matches!(
            base,
            "bufferLoad"
                | "bufferStore"
                | "rawBufferLoad"
                | "rawBufferStore"
                | "textureLoad"
                | "textureStore"
                | "textureGather"
                | "textureGatherCmp"
                | "sampleLevel"
                | "sampleGrad"
                | "sampleCmpLevelZero"
                | "sampleCmpLevel"
                | "getDimensions"
                | "cbufferLoadLegacy"
                | "createHandle"
                | "createHandleFromHeap"
                | "createHandleFromBinding"
                | "annotateHandle"
                | "atomicBinOp"
                | "atomicCompareExchange"
                | "waveReadLaneFirst"
                | "waveActiveOp"
                | "waveActiveBit"
                | "waveActiveAllEqual"
                | "waveActiveBallot"
                | "waveAllTrue"
                | "waveAnyTrue"
                | "waveAllOp"
                | "wavePrefixOp"
                | "allocateRayQuery"
                | "barrier"
        ) || base.starts_with("rayQuery_")
    }

    /// How many instructions have an effect or are read by one that has,
    /// transitively: what dead-code elimination keeps. The module is left as
    /// it was.
    fn live_count(&mut self) -> usize {
        let saved = (self.insts.clone(), self.blocks.clone());
        let effects = self.effects();
        self.drop_dead_insts(&effects);
        let count = self.blocks.iter().map(|b| b.body.len()).sum();
        (self.insts, self.blocks) = saved;
        count
    }

    /// [`Self::place_values`] and the merge that follows it, kept only where
    /// they make at least `least_share` percent ([`MIN_SHARE`]) of the program's instructions
    /// one with another, and at least `least_merged` of them ([`MIN_MERGED`]).
    /// A program below either is put back as it was (instructions, blocks and
    /// constants are all that changes up to there). Returns whether the module changed.
    pub(super) fn place_shared_values(
        &mut self,
        passes: u32,
        least_merged: usize,
        least_share: usize,
    ) -> bool {
        if passes & REUSE == 0 || self.blocks.len() < 2 {
            return false;
        }
        // Retain the shared masks measured on the RX 6600 for ActivateRays.
        // Other RDNA 2 programs keep masks local during motion and reuse.
        let hash = crate::emit::by_hash::current_hash();
        let local_masks = crate::emit::host_is_rdna2() && hash != ACTIVATE_RAYS;
        // Even if every instruction were live, a smaller program cannot
        // reach the threshold. Avoid cloning it for the exact count.
        if self.blocks.iter().map(|b| b.body.len()).sum::<usize>() < least_merged {
            return false;
        }
        let before = self.live_count();
        if before < least_merged {
            return false;
        }
        let saved = (self.insts.clone(), self.blocks.clone());
        let constants = self.consts.len();
        // For ActivateRays, measured Radeon gains outweigh the SSA pressure estimate.
        let peak = (hash != ACTIVATE_RAYS).then(|| self.peak_live_scalars());
        if !self.place_values(passes, local_masks) {
            return false;
        }
        self.merge_cse(passes & (REUSE | FIXED), local_masks);
        let merged = before.saturating_sub(self.live_count());
        if merged >= least_merged && merged * 100 >= before * least_share {
            // Only report it if it also survives the pressure check after final folding.
            self.merge_cse(passes, local_masks);
            let pressure = peak.map(|before| (before, self.peak_live_scalars()));
            if let Some((before, after)) = pressure.filter(|(before, after)| after > before) {
                let _ = (before, after);
            } else {
                return true;
            }
        }
        (self.insts, self.blocks) = saved;
        for made in self.consts.drain(constants..) {
            self.const_ids.remove(&made);
        }
        false
    }

    /// Places every [`Self::placeable`] instruction once, between its
    /// operands and its readers. First up, to the block that makes the
    /// last of its operands (never into a loop it was not in): the same
    /// arithmetic made again in sibling branches then stands in one block,
    /// and the merge makes it one value. Then down, to the lowest block
    /// that dominates every reader, or the one above that in the fewest
    /// loops (never into a loop the upper place was not in): a value one
    /// branch reads is made in that branch and crosses no other block.
    /// What a call reads does not go down unless the call is known to
    /// read its operands in its own lane alone ([`Self::reads_own_lane`]):
    /// a read of another lane (`waveReadLaneAt`, the quad reads) and a
    /// call that takes a derivative of its operand (`sample`,
    /// `sampleCmp`, `calculateLOD`, the derivatives) read it in lanes
    /// that may not run the reader's block, and those have the value only
    /// where every lane made it.
    ///
    /// Exact: only moves, of instructions whose value does not depend on
    /// where they run and that cannot trap; each stays below its operands
    /// and above its readers, so every reader gets the value it got.
    /// After C. Click, "Global code motion / global value numbering"
    /// (PLDI 1995). Returns whether anything moved.
    fn place_values(&mut self, passes: u32, local_masks: bool) -> bool {
        let effects = self.effects();
        let n = self.blocks.len();
        let tree = self.dominator_tree();
        // Per block: the natural loops it is in, one bit each.
        let mut loops = vec![0u64; n];
        let mut count = 0u32;
        for &h in &tree.order {
            let mut stack: Vec<usize> = tree.preds[h]
                .iter()
                .copied()
                .filter(|&p| Self::dominates(&tree.idom, h, p))
                .collect();
            if stack.is_empty() {
                continue;
            }
            if count == u64::BITS {
                return false;
            }
            let bit = 1u64 << count;
            count += 1;
            loops[h] |= bit;
            while let Some(b) = stack.pop() {
                if loops[b] & bit == 0 {
                    loops[b] |= bit;
                    stack.extend(&tree.preds[b]);
                }
            }
        }
        // Of the instructions that stand in a block: one dropped before may
        // name a function that is gone.
        let mut placeable = vec![false; self.insts.len()];
        for &b in &tree.order {
            for &i in &self.blocks[b].body {
                placeable[i as usize] =
                    self.placeable(&effects, i) && !(local_masks && self.is_lane_mask(i));
            }
        }
        let block_of = |m: &Self| {
            let mut def_block = vec![usize::MAX; m.insts.len()];
            for &b in &tree.order {
                for &i in m.blocks[b].phis.iter().chain(&m.blocks[b].body) {
                    def_block[i as usize] = b;
                }
            }
            def_block
        };
        // Up: to the block of the operand made last.
        let mut def_block = block_of(self);
        let mut changed = false;
        for &b in &tree.order[1..] {
            let body = std::mem::take(&mut self.blocks[b].body);
            let mut keep = Vec::with_capacity(body.len());
            for i in body {
                let mut target = None::<usize>;
                let mut ok = placeable[i as usize];
                if ok {
                    for_each_operand(&self.insts[i as usize].op, |v| {
                        if let V::Inst(d) = v {
                            let db = def_block[d as usize];
                            if db == usize::MAX {
                                ok = false;
                            } else if target.is_none_or(|t| tree.depth[db] > tree.depth[t]) {
                                target = Some(db);
                            }
                        }
                    });
                }
                match target {
                    Some(to) if ok && to != b && loops[to] & !loops[b] == 0 => {
                        def_block[i as usize] = to;
                        // After everything there: its operands, and what
                        // moved up before it.
                        self.blocks[to].body.push(i);
                        changed = true;
                    }
                    _ => keep.push(i),
                }
            }
            self.blocks[b].body = keep;
        }
        // Equal instructions that now stand in one block, or one above the
        // other, are one.
        if changed {
            self.merge_cse(passes & (REUSE | FIXED), local_masks);
        }
        // Down: per instruction, the instructions that read it, and the
        // blocks that read it at their end (a branch, or a join of a block
        // below).
        let mut def_block = block_of(self);
        let mut readers: Vec<Vec<u32>> = vec![Vec::new(); self.insts.len()];
        let mut ends: Vec<Vec<usize>> = vec![Vec::new(); self.insts.len()];
        let mut stays = vec![false; self.insts.len()];
        for &b in &tree.order {
            for &p in &self.blocks[b].phis {
                if let Op::Phi(incoming) = &self.insts[p as usize].op {
                    for &(v, from) in incoming {
                        if let V::Inst(d) = v {
                            ends[d as usize].push(from);
                        }
                    }
                }
            }
            for &i in &self.blocks[b].body {
                let across = matches!(&self.insts[i as usize].op, Op::Call(f, args)
                    if !self.reads_own_lane(*f, args));
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Inst(d) = v {
                        readers[d as usize].push(i);
                        if across {
                            stays[d as usize] = true;
                        }
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(c), ..)) = self.blocks[b].term {
                ends[c as usize].push(b);
            }
        }
        // Blocks from the bottom, instructions from the end: a reader has
        // its new place before what it reads looks for its own.
        for &b in tree.order.iter().rev() {
            let body = std::mem::take(&mut self.blocks[b].body);
            let mut keep = Vec::with_capacity(body.len());
            for &i in body.iter().rev() {
                let mut low = None::<usize>;
                // (an instruction the merge made is not looked at)
                let mut ok = placeable.get(i as usize) == Some(&true) && !stays[i as usize];
                if ok {
                    let read_in = readers[i as usize].iter().map(|&r| def_block[r as usize]);
                    for u in ends[i as usize].iter().copied().chain(read_in) {
                        if u == usize::MAX || tree.idom[u] == usize::MAX {
                            ok = false;
                            break;
                        }
                        low = Some(low.map_or(u, |l| tree.common(l, u)));
                    }
                }
                let Some(low) = low.filter(|_| ok) else {
                    keep.push(i);
                    continue;
                };
                // From there up to the old place: the lowest block in the
                // fewest loops.
                let (mut best, mut at) = (low, low);
                while at != b {
                    let up = tree.idom[at];
                    if up == at {
                        // The old place is not above the readers: it stays.
                        best = b;
                        break;
                    }
                    at = up;
                    if loops[at].count_ones() < loops[best].count_ones() {
                        best = at;
                    }
                }
                if best == b || loops[best] & !loops[b] != 0 {
                    keep.push(i);
                } else {
                    def_block[i as usize] = best;
                    // That block is done: the value goes first there,
                    // before its readers and before the readers that came
                    // down ahead of it.
                    self.blocks[best].body.insert(0, i);
                    changed = true;
                }
            }
            keep.reverse();
            self.blocks[b].body = keep;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::super::{Bin, FOLD, Module, Op, REUSE, Term, V, pred};
    use super::MIN_SHARE;

    fn values_block_of(m: &Module, v: V) -> usize {
        let V::Inst(id) = v else { return usize::MAX };
        (0..m.blocks.len())
            .find(|&b| m.blocks[b].body.contains(&id))
            .unwrap_or(usize::MAX)
    }

    /// A value made the same way in two sibling branches becomes one in the
    /// block that makes its operand.
    #[test]
    fn repeated_values_in_sibling_branches_are_placed_once() {
        let mut m = Module::default();
        let i32t = m.int(32);
        let ptr = m.global("varying", i32t, 3);
        let entry = m.new_block();
        let left = m.new_block();
        let right = m.new_block();
        let join = m.new_block();
        let x = m.load(entry, ptr);
        let cond = m.bool(true);
        m.terminate(entry, Term::CondBr(cond, left, right));
        let one = m.i32(1);
        let plus_l = m.bin(left, Bin::Add, x, one);
        m.store(left, ptr, plus_l);
        m.terminate(left, Term::Br(join));
        let plus_r = m.bin(right, Bin::Add, x, one);
        m.store(right, ptr, plus_r);
        m.terminate(right, Term::Br(join));
        m.terminate(join, Term::Ret);

        // Below the thresholds nothing changes.
        assert!(!m.place_shared_values(FOLD | REUSE, 40, MIN_SHARE));
        assert_eq!(values_block_of(&m, plus_l), left);
        assert_eq!(values_block_of(&m, plus_r), right);

        // With the thresholds met, both become one in the entry block.
        assert!(m.place_shared_values(FOLD | REUSE, 1, 0));
        let effects = m.effects();
        m.drop_dead_insts(&effects);
        let made: Vec<usize> = [plus_l, plus_r]
            .iter()
            .map(|&v| values_block_of(&m, v))
            .filter(|&b| b != usize::MAX)
            .collect();
        assert_eq!(made, [entry]);
    }

    /// A division stays behind the branch that guards its divisor.
    #[test]
    fn divisions_stay_behind_their_guard() {
        let mut m = Module::default();
        let i32t = m.int(32);
        let ptr = m.global("varying", i32t, 3);
        let entry = m.new_block();
        let left = m.new_block();
        let right = m.new_block();
        let x = m.load(entry, ptr);
        let cond = m.bool(true);
        m.terminate(entry, Term::CondBr(cond, left, right));
        let seven = m.i32(7);
        let q = m.bin(right, Bin::UDiv, seven, x);
        m.store(right, ptr, q);
        m.terminate(right, Term::Ret);
        m.store(left, ptr, x);
        m.terminate(left, Term::Ret);
        m.set_place_shared(true);
        m.place_shared_values(FOLD | REUSE, 1, 0);
        assert_eq!(values_block_of(&m, q), right);
    }

    /// `m` after `place_values` and the merge that follows it.
    fn values_placed(mut m: Module) -> Module {
        m.place_values(REUSE, false);
        m.merge_cse(REUSE, false);
        let effects = m.effects();
        m.drop_dead_insts(&effects);
        m
    }

    /// Runs `m` from its entry with every load reading `input`, and gives
    /// what the stores wrote, in order. Integer code only; a value read
    /// before it is made and a division by zero panic.
    fn values_run(m: &Module, input: u32) -> Vec<u32> {
        let mut val: HashMap<u32, u32> = HashMap::new();
        let mut stored = Vec::new();
        let (mut at, mut from) = (0usize, usize::MAX);
        for _ in 0..10_000 {
            let get = |val: &HashMap<u32, u32>, v: V| match v {
                V::Inst(i) => *val
                    .get(&i)
                    .unwrap_or_else(|| panic!("%{i} read before it was made")),
                _ => m.int_value(v).expect("an integer constant") as u32,
            };
            let joined: Vec<(u32, u32)> = m.blocks[at]
                .phis
                .iter()
                .map(|&p| {
                    let Op::Phi(incoming) = &m.insts[p as usize].op else {
                        panic!("a join")
                    };
                    let way = incoming
                        .iter()
                        .find(|x| x.1 == from)
                        .expect("a value for the way in");
                    (p, get(&val, way.0))
                })
                .collect();
            val.extend(joined);
            for &i in &m.blocks[at].body {
                let r = match &m.insts[i as usize].op {
                    Op::Load(_) => input,
                    Op::Store(_, v) => {
                        stored.push(get(&val, *v));
                        continue;
                    }
                    Op::Bin(op, a, b) => {
                        let (a, b) = (get(&val, *a), get(&val, *b));
                        match op {
                            Bin::Add => a.wrapping_add(b),
                            Bin::Mul => a.wrapping_mul(b),
                            Bin::And => a & b,
                            Bin::Or => a | b,
                            Bin::Xor => a ^ b,
                            Bin::UDiv => a.checked_div(b).expect("a division by zero ran"),
                            other => panic!("not evaluated: {other:?}"),
                        }
                    }
                    Op::Cmp(p, a, b) => {
                        let (a, b) = (get(&val, *a), get(&val, *b));
                        u32::from(match *p {
                            pred::NE => a != b,
                            pred::EQ => a == b,
                            pred::IUGT => a > b,
                            pred::IULT => a < b,
                            other => panic!("predicate {other}"),
                        })
                    }
                    other => panic!("not evaluated: {other:?}"),
                };
                val.insert(i, r);
            }
            from = at;
            at = match m.blocks[at].term {
                Some(Term::Br(t)) => t,
                Some(Term::CondBr(c, t, f)) => {
                    if get(&val, c) != 0 {
                        t
                    } else {
                        f
                    }
                }
                _ => return stored,
            };
        }
        panic!("the module did not end");
    }

    struct ValuesTree {
        m: Module,
        /// `x + 1` in the two siblings.
        plus: [V; 2],
        /// The product of the loop's count one sibling alone reads.
        product: V,
        /// The division one sibling guards.
        quotient: V,
        /// What the latch makes of values from before the loop.
        before_loop: V,
        /// What the latch makes of the loop's count.
        in_loop: V,
        blocks: [usize; 7],
    }

    /// A search tree in a loop, as the console code has it.
    fn values_tree(wide: u32) -> ValuesTree {
        let mut m = Module::default();
        let i32t = m.int(32);
        let ptr = m.global("varying", i32t, 3);
        let entry = m.new_block();
        let [header, test, left, right, latch, exit] = [(); 6].map(|_| m.new_block());
        let (zero, one, three, seven) = (m.i32(0), m.i32(1), m.i32(3), m.i32(7));
        let x = m.load(entry, ptr);
        m.terminate(entry, Term::Br(header));
        let i = m.phi(header, i32t);
        let more = m.cmp(header, pred::IULT, i, three);
        m.terminate(header, Term::CondBr(more, test, exit));
        let product = m.bin(test, Bin::Mul, i, seven);
        let low = m.bin(test, Bin::And, x, one);
        let odd = m.cmp(test, pred::NE, low, zero);
        m.terminate(test, Term::CondBr(odd, right, left));
        let mut side = |m: &mut Module, b: usize| {
            let plus = m.bin(b, Bin::Add, x, one);
            for n in 0..wide {
                let step = m.i32(2 + n);
                let more = m.bin(b, Bin::Add, x, step);
                let twice = m.bin(b, Bin::Mul, more, more);
                m.store(b, ptr, twice);
            }
            plus
        };
        let plus_l = side(&mut m, left);
        let sum_l = m.bin(left, Bin::Add, plus_l, product);
        m.terminate(left, Term::Br(latch));
        let plus_r = side(&mut m, right);
        let quotient = m.bin(right, Bin::UDiv, seven, x);
        let sum_r = m.bin(right, Bin::Add, plus_r, quotient);
        m.terminate(right, Term::Br(latch));
        let joined = m.phi(latch, i32t);
        m.set_phi(joined, vec![(sum_l, left), (sum_r, right)]);
        let before_loop = m.bin(latch, Bin::Xor, x, three);
        let in_loop = m.bin(latch, Bin::Add, before_loop, i);
        let out = m.bin(latch, Bin::Add, joined, in_loop);
        m.store(latch, ptr, out);
        let next = m.bin(latch, Bin::Add, i, one);
        m.terminate(latch, Term::Br(header));
        m.set_phi(i, vec![(zero, entry), (next, latch)]);
        m.store(exit, ptr, i);
        m.terminate(exit, Term::Ret);
        ValuesTree {
            m,
            plus: [plus_l, plus_r],
            product,
            quotient,
            before_loop,
            in_loop,
            blocks: [entry, header, test, left, right, latch, exit],
        }
    }

    /// The `x + 1` both siblings make becomes one instruction above the
    /// loop its operand is outside of; the product one sibling reads goes
    /// down into it; a division stays behind its branch; what reads only
    /// values from before the loop is made before the loop and does not go
    /// back into it; what reads the loop's count stays in the loop.
    #[test]
    fn values_are_placed_once_between_their_operands_and_their_readers() {
        let t = values_tree(0);
        let [entry, _header, _test, left, right, latch, _exit] = t.blocks;
        let m = values_placed(t.m);
        let made: Vec<usize> = t
            .plus
            .iter()
            .map(|&v| values_block_of(&m, v))
            .filter(|&b| b != usize::MAX)
            .collect();
        assert_eq!(made, [entry], "one x + 1, above the loop");
        assert_eq!(values_block_of(&m, t.product), left, "read by one sibling: made there");
        assert_eq!(values_block_of(&m, t.quotient), right, "a division stays behind its branch");
        assert_eq!(values_block_of(&m, t.before_loop), entry, "not back into the loop");
        assert_eq!(values_block_of(&m, t.in_loop), latch, "reads the loop's count");
    }

    /// Placement is exact: for every input the stores write what they
    /// wrote without it. The division by `x` never runs where `x` is even
    /// (zero included), and no value is read before it is made.
    #[test]
    fn value_placement_stores_what_the_module_stored() {
        for wide in [0, 6] {
            let plain = values_tree(wide).m;
            let placed = values_placed(values_tree(wide).m);
            for input in (0..64).chain([u32::MAX, u32::MAX - 1, 0x8000_0000, 12345]) {
                let want = values_run(&plain, input);
                assert_eq!(want.len(), 4 + 3 * wide as usize, "three rounds and the exit");
                assert_eq!(values_run(&placed, input), want, "input {input}, wide {wide}");
            }
        }
    }
}
