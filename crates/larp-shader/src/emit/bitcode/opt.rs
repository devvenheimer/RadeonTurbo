//! Clean-up of a finished module before it is written: the lowering emits
//! one instruction after another as the console code names them, and
//! nothing stands between it and the driver's compiler. Every pass here is
//! exact: the module computes the same values and has the same effects for
//! every input.
//!
//! - [`DEAD`]: instructions without an effect whose result nothing reads
//!   are left out (the lowering computes every dword of every register a
//!   console instruction writes; a guarded write reads the register's old
//!   value whether anything reads the new one or not).
//! - [`FOLD`]: integer arithmetic on constants is done here, and identities
//!   (`x + 0`, `x & -1`, a select between a value and itself, a cast there
//!   and back, a join of one value) give their operand. Float arithmetic is
//!   left alone: `x + 0.0` and `x * 1.0` are not `x` for every `x`.
//! - [`REUSE`]: an instruction without an effect whose operands are those
//!   of an earlier one that every path to it has run gives that one's
//!   result (a descriptor handle made again in each block, an index clamped
//!   again, a register read as a float again).
//! - [`FACTS`]: in the blocks only one side of a branch leads to, the
//!   branch's condition is that side's constant, and so is what the
//!   condition was made of (both terms of an `and` that held, the opposite
//!   comparison). The lowering branches on a lane's condition and then
//!   guards each instruction behind the branch with the same condition.
//! - [`LOADS`]: within a block, a read of the same place as an earlier read
//!   gives that one's result while no store, atomic, barrier or other call
//!   with an effect stands between them (another thread's unsynchronised
//!   store may fall between any two reads or before both: the title's code
//!   cannot tell which).
//! - [`FIXED`]: a read of a buffer the program cannot change gives the
//!   result of the same read in a block above it (one every path to it has
//!   run), as a value without an effect does: in a program that stores to
//!   no buffer, every buffer read; in any program, the reads of the host's
//!   own tables (the lists of view slots, the views' shifts and strides).
//!   The handles and bounds made from a slot so read are then one value
//!   for [`REUSE`]. A read whose first place is inside a branch or a loop
//!   stays there. Not by the view's kind alone: a program can hold a
//!   writable view of memory its read-only views lie in (one of the whole
//!   graphics heap, where its constants are).
//!
//! Which passes run is `emit::shader_opt()` (`LARP_SHADER_OPT`), part of
//! the translation and so of the shader cache's key.

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};

use super::{
    Attr, Bin, Cast, Const, Func, FxHashMap, FxHasher, Inst, MdDef, Module, Op, Term, Ty, TypeDef,
    V, for_each_operand, pred, successors,
};
use crate::emit::shader::{
    ROOT_CBV_SPACE, SLOT_MEMORY, SLOT_SHIFTS, SLOT_STRIDES, SLOT_STRIDES_COUNT,
    SLOT_TABLES, is_direct_constant_slot,
};

/// Dead-code elimination.
pub const DEAD: u32 = 1;
/// Constants folded, identities removed.
pub const FOLD: u32 = 2;
/// One instruction for one value.
pub const REUSE: u32 = 4;
/// What a branch taken says about its condition.
pub const FACTS: u32 = 8;
/// One read for one place within a block, while nothing is stored.
pub const LOADS: u32 = 16;
/// One read for one place of a buffer the program cannot change, over the
/// blocks above it.
pub const FIXED: u32 = 64;
/// Coalesce contiguous raw SRV `rawBufferLoad`s into 64/96/128-bit wide loads.
pub const WIDE: u32 = 4096;
/// Reuse raw SRV `rawBufferLoad`s across write-free dominated blocks.
pub const DOM_LOADS: u32 = 8192;
/// Not a pass over the module: the lowering of a first-lane read in a
/// wave64 program run as two host waves skips the exchange that asks which
/// half has a lane where every lane is in EXEC (`lower.rs`,
/// `v_readfirstlane_b32`).
pub const FIRST: u32 = 32;
/// The passes over the module.
pub const MODULE: u32 = DEAD | FOLD | REUSE | FACTS | LOADS | FIXED | WIDE | DOM_LOADS;
/// Every pass.
pub const ALL: u32 = MODULE | FIRST;

/// `LARP_COALESCE_TABLES=0` restores block-local WIDE for A/B testing.
fn coalesce_tables_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| !std::env::var("LARP_COALESCE_TABLES").is_ok_and(|s| {
        matches!(s.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false")
    }))
}

/// [`Module::heap_index_kinds`]: the index of a heap handle that is not marked non-uniform.
const UNIFORM_INDEX: u8 = 1;
/// [`Module::heap_index_kinds`]: the index of a heap handle marked non-uniform.
const NON_UNIFORM_INDEX: u8 = 2;

/// What the instructions a module writes use, of the features a shader
/// declares by flag (the validator's "flags must match usage").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Usage {
    /// A wave or quad operation.
    pub wave_ops: bool,
    /// A 64-bit integer, as a result or an operand.
    pub int64: bool,
    /// A typed load of several components from a UAV.
    pub typed_uav_loads: bool,
    /// A handle from the view heap.
    pub heap_views: bool,
    /// A handle from the sampler heap.
    pub heap_samplers: bool,
    /// A 64-bit atomic.
    pub atomic64: bool,
}

const EMPTY_SLOT: u32 = u32::MAX;

/// Result of looking up (and inserting on miss) an instruction in [`InstSet`].
#[derive(Debug)]
enum Lookup {
    /// Identical earlier instruction already present in the set.
    Hit(V),
    /// Newly inserted with this hash (pass `(hash, inst_idx)` to [`InstSet::remove`]).
    Inserted(u64),
    /// Instruction kind is not value-numbered (Phi, Store, AtomicRmw, CmpXchg).
    Unkeyable,
}

/// Open-addressed hash set of instruction indices (`u32`) keyed by structural
/// value-numbering equality over `insts` and `types`, with backward-shift
/// deletion (zero tombstones, zero `Key`/`Vec<V>` heap allocations).
#[derive(Default)]
struct InstSet {
    slots: Vec<(u64, u32)>,
    len: usize,
}

#[inline]
fn inst_key_hash(insts: &[Inst], types: &[TypeDef], i: u32) -> Option<u64> {
    let inst = &insts[i as usize];
    let mut h = FxHasher::default();
    match &inst.op {
        Op::Bin(op, a, b) => {
            // Integer sums, products and bit operations whichever way round;
            // float ones as written (which NaN an operation of two NaNs gives
            // is the hardware's choice by operand).
            let commutes = matches!(op, Bin::Add | Bin::Mul | Bin::And | Bin::Or | Bin::Xor)
                && matches!(types[inst.ty.0 as usize], TypeDef::Int(_));
            let (a, b) = if commutes && b < a { (*b, *a) } else { (*a, *b) };
            h.add(0);
            h.add(u64::from(*op as u8));
            a.hash(&mut h);
            b.hash(&mut h);
        }
        Op::Cast(op, v) => {
            h.add(1);
            h.add(u64::from(*op as u8));
            h.add(u64::from(inst.ty.0));
            v.hash(&mut h);
        }
        Op::Cmp(p, a, b) => {
            h.add(2);
            h.add(u64::from(*p));
            a.hash(&mut h);
            b.hash(&mut h);
        }
        Op::Select(c, t, f) => {
            h.add(3);
            c.hash(&mut h);
            t.hash(&mut h);
            f.hash(&mut h);
        }
        Op::Extract(a, n) => {
            h.add(4);
            a.hash(&mut h);
            h.add(u64::from(*n));
        }
        Op::Call(f, args) => {
            h.add(5);
            h.add(u64::from(*f));
            h.add(args.len() as u64);
            for a in args {
                a.hash(&mut h);
            }
        }
        Op::Gep(ty, p, idx) => {
            h.add(6);
            h.add(u64::from(ty.0));
            p.hash(&mut h);
            h.add(idx.len() as u64);
            for x in idx {
                x.hash(&mut h);
            }
        }
        Op::Load(p) => {
            h.add(7);
            p.hash(&mut h);
        }
        _ => return None,
    }
    Some(h.finish())
}

#[inline]
fn inst_key_eq(insts: &[Inst], types: &[TypeDef], a_idx: u32, b_idx: u32) -> bool {
    let ia = &insts[a_idx as usize];
    let ib = &insts[b_idx as usize];
    match (&ia.op, &ib.op) {
        (Op::Bin(op1, x1, y1), Op::Bin(op2, x2, y2)) => {
            if op1 != op2 {
                return false;
            }
            let c1 = matches!(op1, Bin::Add | Bin::Mul | Bin::And | Bin::Or | Bin::Xor)
                && matches!(types[ia.ty.0 as usize], TypeDef::Int(_));
            let c2 = matches!(op2, Bin::Add | Bin::Mul | Bin::And | Bin::Or | Bin::Xor)
                && matches!(types[ib.ty.0 as usize], TypeDef::Int(_));
            let (x1, y1) = if c1 && y1 < x1 { (*y1, *x1) } else { (*x1, *y1) };
            let (x2, y2) = if c2 && y2 < x2 { (*y2, *x2) } else { (*x2, *y2) };
            x1 == x2 && y1 == y2
        }
        (Op::Cast(op1, v1), Op::Cast(op2, v2)) => op1 == op2 && ia.ty == ib.ty && v1 == v2,
        (Op::Cmp(p1, x1, y1), Op::Cmp(p2, x2, y2)) => p1 == p2 && x1 == x2 && y1 == y2,
        (Op::Select(c1, t1, f1), Op::Select(c2, t2, f2)) => c1 == c2 && t1 == t2 && f1 == f2,
        (Op::Extract(x1, n1), Op::Extract(x2, n2)) => x1 == x2 && n1 == n2,
        (Op::Call(f1, args1), Op::Call(f2, args2)) => f1 == f2 && args1 == args2,
        (Op::Gep(ty1, p1, idx1), Op::Gep(ty2, p2, idx2)) => {
            ty1 == ty2 && p1 == p2 && idx1 == idx2
        }
        (Op::Load(p1), Op::Load(p2)) => p1 == p2,
        _ => false,
    }
}

impl InstSet {
    fn grow(&mut self) {
        let new_cap = (self.slots.len() * 2).max(16);
        let mask = new_cap - 1;
        let mut next = vec![(0u64, EMPTY_SLOT); new_cap];
        for &(h, cur) in &self.slots {
            if cur == EMPTY_SLOT {
                continue;
            }
            let mut idx = (h as usize) & mask;
            while next[idx].1 != EMPTY_SLOT {
                idx = (idx + 1) & mask;
            }
            next[idx] = (h, cur);
        }
        self.slots = next;
    }

    fn get_or_insert(&mut self, insts: &[Inst], types: &[TypeDef], i: u32) -> Lookup {
        let Some(hash) = inst_key_hash(insts, types, i) else {
            return Lookup::Unkeyable;
        };
        if !self.slots.is_empty() {
            let mask = self.slots.len() - 1;
            let mut idx = (hash as usize) & mask;
            loop {
                let (h, cur) = self.slots[idx];
                if cur == EMPTY_SLOT {
                    if (self.len + 1) * 10 < self.slots.len() * 7 {
                        self.slots[idx] = (hash, i);
                        self.len += 1;
                        return Lookup::Inserted(hash);
                    }
                    break;
                }
                if h == hash && inst_key_eq(insts, types, cur, i) {
                    return Lookup::Hit(V::Inst(cur));
                }
                idx = (idx + 1) & mask;
            }
        }
        self.grow();
        let mask = self.slots.len() - 1;
        let mut idx = (hash as usize) & mask;
        while self.slots[idx].1 != EMPTY_SLOT {
            idx = (idx + 1) & mask;
        }
        self.slots[idx] = (hash, i);
        self.len += 1;
        Lookup::Inserted(hash)
    }

    fn remove(&mut self, hash: u64, i: u32) {
        if self.slots.is_empty() {
            return;
        }
        let mask = self.slots.len() - 1;
        let mut idx = (hash as usize) & mask;
        loop {
            let cur = self.slots[idx].1;
            debug_assert_ne!(cur, EMPTY_SLOT, "InstSet::remove of absent entry");
            if cur == EMPTY_SLOT {
                return;
            }
            if cur == i {
                break;
            }
            idx = (idx + 1) & mask;
        }
        let mut hole = idx;
        let mut next = (hole + 1) & mask;
        loop {
            let (h, cur) = self.slots[next];
            if cur == EMPTY_SLOT {
                break;
            }
            let ideal = (h as usize) & mask;
            let dist_hole = hole.wrapping_sub(ideal) & mask;
            let dist_next = next.wrapping_sub(ideal) & mask;
            if dist_hole < dist_next {
                self.slots[hole] = (h, cur);
                hole = next;
            }
            next = (next + 1) & mask;
        }
        self.slots[hole] = (0, EMPTY_SLOT);
        self.len -= 1;
    }

    #[inline]
    fn clear(&mut self) {
        if self.len > 0 {
            self.slots.fill((0, EMPTY_SLOT));
            self.len = 0;
        }
    }
}

/// Precomputed per-function flags for [`Module::merge`]'s [`FIXED`] pass so
/// instruction loops compare integer IDs instead of matching `dx.op.` strings.
struct FixedFuncs {
    buf_load: Vec<bool>,
    annotate: Option<u32>,
    binding: Option<u32>,
}

/// Precomputed per-function category for [`Module::usage`].
#[derive(Clone, Copy)]
enum UsageCall {
    Other,
    Wave,
    Heap,
    Atomic64,
    TypedLoad,
}

/// The blocks reached from the entry, each after the blocks that dominate
/// it, and each block's children in the dominator tree.
struct Tree {
    order: Vec<usize>,
    children: Vec<Vec<usize>>,
    /// Per block: the reached blocks that branch to it, once per edge.
    preds: Vec<Vec<usize>>,
    idom: Vec<usize>,
    number: Vec<usize>,
}

impl Tree {
    fn dominates(&self, a: usize, mut b: usize) -> bool {
        if a == usize::MAX || b == usize::MAX {
            return false;
        }
        while b != a {
            if self.number[b] <= self.number[a] {
                return false;
            }
            let next = self.idom[b];
            if next == b || next == usize::MAX {
                return false;
            }
            b = next;
        }
        true
    }

    fn lca(&self, mut x: usize, mut y: usize) -> usize {
        while x != y {
            while self.number[x] > self.number[y] {
                x = self.idom[x];
            }
            while self.number[y] > self.number[x] {
                y = self.idom[y];
            }
        }
        x
    }
}

/// The comparison that holds exactly when `p` does not (floats 0-15,
/// integers 32-41).
fn opposite(p: u8) -> u8 {
    match p {
        0..=15 => 15 - p,
        pred::EQ => pred::NE,
        pred::NE => pred::EQ,
        pred::IUGT => pred::IULE,
        pred::IULE => pred::IUGT,
        pred::IUGE => pred::IULT,
        pred::IULT => pred::IUGE,
        pred::SGT => pred::SLE,
        pred::SLE => pred::SGT,
        pred::SGE => pred::SLT,
        _ => pred::SGE,
    }
}

/// What holds in the block being walked: values that are a known bit there
/// (direct-indexed by instruction ID: `0 = unknown, 1 = false, 2 = true`), and
/// comparisons (by their operands) with a known outcome, backed by flat undo
/// stacks to avoid per-block heap allocations during the dominator-tree walk.
struct Facts {
    bits: Vec<u8>,
    bits_undo: Vec<u32>,
    compares: FxHashMap<(u8, V, V), bool>,
    compares_undo: Vec<(u8, V, V)>,
}

impl Facts {
    fn new(num_insts: usize) -> Self {
        Self {
            bits: vec![0; num_insts],
            bits_undo: Vec::new(),
            compares: FxHashMap::default(),
            compares_undo: Vec::new(),
        }
    }
}

fn mask(bits: u32) -> u64 {
    if bits >= 64 { !0 } else { (1 << bits) - 1 }
}

/// `x` of `bits` bits as a signed number.
fn signed(bits: u32, x: u64) -> i64 {
    if bits < 64 && x >> (bits - 1) & 1 != 0 {
        (x | !mask(bits)) as i64
    } else {
        x as i64
    }
}

/// What `v` stands for after the replacements so far.
fn resolve(repl: &[Option<V>], mut v: V) -> V {
    while let V::Inst(i) = v {
        match repl[i as usize] {
            Some(r) => v = r,
            None => break,
        }
    }
    v
}

/// Replaces every value `op` reads by `f` of it.
fn map_operands(op: &mut Op, mut f: impl FnMut(V) -> V) {
    match op {
        Op::Bin(_, a, b) | Op::Cmp(_, a, b) | Op::Store(a, b) | Op::AtomicRmw(_, a, b) => {
            *a = f(*a);
            *b = f(*b);
        }
        Op::Cast(_, v) | Op::Extract(v, _) | Op::Load(v) => *v = f(*v),
        Op::Select(a, b, c) | Op::CmpXchg(a, b, c) => {
            *a = f(*a);
            *b = f(*b);
            *c = f(*c);
        }
        Op::Call(_, args) => args.iter_mut().for_each(|a| *a = f(*a)),
        Op::Phi(inc) => inc.iter_mut().for_each(|x| x.0 = f(x.0)),
        Op::Gep(_, p, idx) => {
            *p = f(*p);
            idx.iter_mut().for_each(|i| *i = f(*i));
        }
    }
}

/// What a call does besides returning its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Effect {
    /// Nothing, and the result depends on the arguments alone for the whole
    /// run of the shader (arithmetic, handles, inputs, constant buffers,
    /// resource sizes).
    Pure,
    /// Nothing, but the result depends on memory a store may change
    /// (buffer and texture reads).
    Reads,
    /// Nothing, but the result depends on which lanes run the instruction
    /// (wave and quad operations).
    Lanes,
    /// Stores, atomics, barriers, outputs, discards: always kept.
    Writes,
}

pub(super) fn effect(f: &Func) -> Effect {
    let name = f.name.strip_prefix("dx.op.").unwrap_or(&f.name);
    match f.attr {
        Some(Attr::ReadNone) => Effect::Pure,
        // A shader cannot write a constant buffer or resize a resource.
        Some(Attr::ReadOnly)
            if name.starts_with("cbufferLoadLegacy") || name.starts_with("getDimensions") =>
        {
            Effect::Pure
        }
        Some(Attr::ReadOnly) if name.starts_with("wave") => Effect::Lanes,
        Some(Attr::ReadOnly) => Effect::Reads,
        // Declared with the attribute of calls that have effects, and have
        // none: they read the other lanes' values.
        _ if name.starts_with("wave") || name.starts_with("quad") => Effect::Lanes,
        _ => Effect::Writes,
    }
}

impl Module {
    /// Runs the clean-up passes named in `passes` ([`ALL`]: every one).
    pub(crate) fn optimise(&mut self, passes: u32) {
        if passes & (FOLD | REUSE | FACTS | LOADS | FIXED | DOM_LOADS) != 0 {
            // Values merged in one round can make two joins the same in
            // the next (a loop's registers that only go round), and a
            // branch that goes one way leaves blocks with one way in.
            for _ in 0..6 {
                let mut changed = self.merge(passes);
                if passes & FOLD != 0 {
                    changed |= self.prune();
                }
                if passes & (REUSE | FIXED) != 0 {
                    changed |= self.hoist_duplicates(passes);
                }
                if !changed {
                    break;
                }
            }
        }
        if passes & WIDE != 0
            && self.coalesce_raw_loads(coalesce_tables_enabled())
            && passes & (FOLD | REUSE) != 0
        {
            self.merge(passes);
        }
        if passes & FOLD != 0 {
            self.narrow_raw_loads();
        }
        if self.allow_fmad_contract {
            self.contract_non_strict_fmad();
        }
        if passes & DEAD != 0 {
            self.drop_dead();
        }
    }

    /// Per function: what a call of it does.
    pub(super) fn effects(&self) -> Vec<Effect> {
        self.funcs.iter().map(effect).collect()
    }

    /// The blocks reached from the entry.
    pub(super) fn reached(&self) -> Vec<bool> {
        let mut seen = vec![false; self.blocks.len()];
        if self.blocks.is_empty() {
            return seen;
        }
        let mut stack = vec![0usize];
        seen[0] = true;
        while let Some(b) = stack.pop() {
            for &s in successors(self.blocks[b].term).iter() {
                if !seen[s] {
                    seen[s] = true;
                    stack.push(s);
                }
            }
        }
        seen
    }

    fn dominator_tree(&self) -> Tree {
        let n = self.blocks.len();
        let succs = |b: usize| successors(self.blocks[b].term);
        // Reverse postorder, as `write` lays the blocks out.
        let mut seen = vec![false; n];
        let mut post = Vec::new();
        let mut stack = vec![(0usize, 0usize)];
        seen[0] = true;
        while let Some(top) = stack.last_mut() {
            let (b, k) = *top;
            top.1 += 1;
            match succs(b).get(k) {
                Some(&s) if !seen[s] => {
                    seen[s] = true;
                    stack.push((s, 0));
                }
                Some(_) => {}
                None => {
                    post.push(b);
                    stack.pop();
                }
            }
        }
        post.reverse();
        let order = post;
        let mut number = vec![usize::MAX; n];
        for (k, &b) in order.iter().enumerate() {
            number[b] = k;
        }
        let mut preds = vec![Vec::new(); n];
        for &b in &order {
            for &s in succs(b).iter() {
                preds[s].push(b);
            }
        }
        // Immediate dominators (Cooper, Harvey and Kennedy's iteration).
        let mut idom = vec![usize::MAX; n];
        idom[0] = 0;
        let mut changed = true;
        while changed {
            changed = false;
            for &b in &order[1..] {
                let mut new = usize::MAX;
                for &p in &preds[b] {
                    if idom[p] == usize::MAX {
                        continue;
                    }
                    if new == usize::MAX {
                        new = p;
                        continue;
                    }
                    let (mut x, mut y) = (p, new);
                    while x != y {
                        while number[x] > number[y] {
                            x = idom[x];
                        }
                        while number[y] > number[x] {
                            y = idom[y];
                        }
                    }
                    new = x;
                }
                if idom[b] != new {
                    idom[b] = new;
                    changed = true;
                }
            }
        }
        let mut children = vec![Vec::new(); n];
        for &b in &order[1..] {
            children[idom[b]].push(b);
        }
        Tree {
            order,
            children,
            preds,
            idom,
            number,
        }
    }

    /// Notes that `v` (an i1) is `holds` in the block being walked, and what
    /// follows from it for the values `v` was made of.
    fn learn(&self, v: V, holds: bool, facts: &mut Facts, depth: u32) {
        let V::Inst(i) = v else { return };
        if facts.bits[i as usize] != 0 {
            return;
        }
        facts.bits[i as usize] = if holds { 2 } else { 1 };
        facts.bits_undo.push(i);
        if depth == 0 {
            return;
        }
        match self.insts[i as usize].op {
            // Both terms of an `and` that holds hold; neither of an `or`
            // that does not.
            Op::Bin(Bin::And, a, b) if holds => {
                self.learn(a, true, facts, depth - 1);
                self.learn(b, true, facts, depth - 1);
            }
            Op::Bin(Bin::Or, a, b) if !holds => {
                self.learn(a, false, facts, depth - 1);
                self.learn(b, false, facts, depth - 1);
            }
            Op::Bin(Bin::Xor, a, b) => {
                let (x, k) = match (self.int_k(a), self.int_k(b)) {
                    (None, Some((1, k))) => (a, k),
                    (Some((1, k)), None) => (b, k),
                    _ => return,
                };
                self.learn(x, holds != (k != 0), facts, depth - 1);
            }
            // The opposite comparison of the same operands.
            Op::Cmp(p, a, b) => {
                let key = (opposite(p), a, b);
                if let std::collections::hash_map::Entry::Vacant(e) = facts.compares.entry(key) {
                    e.insert(!holds);
                    facts.compares_undo.push(key);
                }
            }
            _ => {}
        }
    }

    fn int_bits(&self, ty: Ty) -> Option<u32> {
        match self.types[ty.0 as usize] {
            TypeDef::Int(bits) => Some(bits),
            _ => None,
        }
    }

    /// An integer constant's width and value (the bits of that width).
    pub(crate) fn int_k(&self, v: V) -> Option<(u32, u64)> {
        let V::Const(i) = v else { return None };
        let (ty, Const::Int(x)) = &self.consts[i as usize] else {
            return None;
        };
        let bits = self.int_bits(*ty)?;
        Some((bits, *x as u64 & mask(bits)))
    }

    /// The constant `x` of the integer type `ty`, kept sign-extended as
    /// [`Module::i32`] and [`Module::bool`] keep theirs.
    fn k(&mut self, ty: Ty, bits: u32, x: u64) -> V {
        self.int_const(ty, signed(bits, x & mask(bits)))
    }

    /// Sound upper bound on a 32-bit unsigned value (or `u32::MAX` when unknown).
    fn u32_upper(&self, v: V, depth: u32) -> u32 {
        if let Some((32, k)) = self.int_k(v) {
            return k as u32;
        }
        if depth == 0 {
            return u32::MAX;
        }
        let V::Inst(i) = v else {
            return u32::MAX;
        };
        let inst = &self.insts[i as usize];
        if self.int_bits(inst.ty) != Some(32) {
            return u32::MAX;
        }
        match &inst.op {
            Op::Bin(Bin::And, a, b) => self
                .u32_upper(*a, depth - 1)
                .min(self.u32_upper(*b, depth - 1)),
            Op::Bin(Bin::Or, a, b) => {
                let bits = self.u32_upper(*a, depth - 1) | self.u32_upper(*b, depth - 1);
                if bits == 0 {
                    0
                } else {
                    u32::MAX >> bits.leading_zeros()
                }
            }
            Op::Bin(Bin::LShr, a, b) => match self.int_k(*b) {
                Some((32, k)) if k < 32 => self.u32_upper(*a, depth - 1) >> (k as u32),
                _ => u32::MAX,
            },
            Op::Bin(Bin::Shl, a, b) => match self.int_k(*b) {
                Some((32, k)) if k < 32 => {
                    let s = k as u32;
                    let hi = self.u32_upper(*a, depth - 1);
                    if hi <= (u32::MAX >> s) {
                        hi << s
                    } else {
                        u32::MAX << s
                    }
                }
                _ => u32::MAX,
            },
            Op::Bin(Bin::Add, a, b) => self
                .u32_upper(*a, depth - 1)
                .checked_add(self.u32_upper(*b, depth - 1))
                .unwrap_or(u32::MAX),
            Op::Bin(Bin::Mul, a, b) => self
                .u32_upper(*a, depth - 1)
                .checked_mul(self.u32_upper(*b, depth - 1))
                .unwrap_or(u32::MAX),
            Op::Bin(Bin::UDiv, a, b) => match self.int_k(*b) {
                Some((32, k)) if k > 0 => self.u32_upper(*a, depth - 1) / (k as u32),
                _ => u32::MAX,
            },
            Op::Bin(Bin::URem, _, b) => match self.int_k(*b) {
                Some((32, k)) if k > 0 => (k as u32) - 1,
                _ => u32::MAX,
            },
            Op::Select(_, t, f) => self
                .u32_upper(*t, depth - 1)
                .max(self.u32_upper(*f, depth - 1)),
            Op::Cast(Cast::ZExt, x) => match self.int_bits(self.type_of(*x)) {
                Some(bits) if bits > 0 && bits < 32 => (1u32 << bits) - 1,
                _ => u32::MAX,
            },
            Op::Phi(edges) => {
                if edges.is_empty() {
                    u32::MAX
                } else {
                    edges
                        .iter()
                        .fold(0u32, |acc, &(val, _)| acc.max(self.u32_upper(val, depth - 1)))
                }
            }
            Op::Call(f, args)
                if args.len() == 3 && self.funcs[*f as usize].name == "dx.op.binary.i32" =>
            {
                match self.int_k(args[0]) {
                    // UMin (40)
                    Some((32, 40)) => self
                        .u32_upper(args[1], depth - 1)
                        .min(self.u32_upper(args[2], depth - 1)),
                    // UMax (39)
                    Some((32, 39)) => self
                        .u32_upper(args[1], depth - 1)
                        .max(self.u32_upper(args[2], depth - 1)),
                    _ => u32::MAX,
                }
            }
            Op::Call(f, args) if crate::emit::host_uses_wave32() => {
                match (
                    self.funcs[*f as usize].name.as_str(),
                    args.first().and_then(|&a| self.int_k(a)),
                ) {
                    ("dx.op.waveGetLaneIndex", Some((32, 111))) => 31,
                    ("dx.op.waveGetLaneCount", Some((32, 112))) => 32,
                    _ => u32::MAX,
                }
            }
            _ => u32::MAX,
        }
    }

    /// The value instruction `i` is known to have without it, if any: a
    /// constant or an earlier value. May instead give `i` simpler operands
    /// (`changed` says so).
    fn simplify(&mut self, i: u32, changed: &mut bool) -> Option<V> {
        let ty = self.insts[i as usize].ty;
        match self.insts[i as usize].op {
            Op::Bin(op, a, b) => {
                if self.fast_fp && matches!(self.types[ty.0 as usize], TypeDef::Float) {
                    let fa = self.f32_value(a).filter(|x| x.is_finite());
                    let fb = self.f32_value(b).filter(|x| x.is_finite());
                    if let (Some(x), Some(y)) = (fa, fb) {
                        let r = match op {
                            Bin::Add => Some(x + y),
                            Bin::Sub => Some(x - y),
                            Bin::Mul => Some(x * y),
                            Bin::SDiv if y != 0.0 => Some(x / y),
                            _ => None,
                        };
                        if let Some(r) = r.filter(|r| r.is_finite()) {
                            return Some(self.f32(r.to_bits()));
                        }
                    }
                    let negated = |m: &Self, v: V| -> Option<V> {
                        let V::Inst(vi) = v else { return None };
                        if let Op::Bin(Bin::Sub, z, x) = m.insts[vi as usize].op
                            && m.f32_value(z) == Some(0.0)
                        {
                            Some(x)
                        } else {
                            None
                        }
                    };
                    match (op, fa, fb) {
                        (Bin::Add, _, Some(y)) if y == 0.0 => return Some(a),
                        (Bin::Add, Some(x), _) if x == 0.0 => return Some(b),
                        (Bin::Sub, Some(x), _) if x == 0.0 => return negated(self, b),
                        (Bin::Sub, _, Some(y)) if y == 0.0 => return Some(a),
                        (Bin::Sub, _, _) if a == b => return Some(self.f32(0)),
                        (Bin::Mul, _, Some(y)) if y == 1.0 => return Some(a),
                        (Bin::Mul, Some(x), _) if x == 1.0 => return Some(b),
                        (Bin::Mul, _, Some(y)) if y == 0.0 => return Some(self.f32(0)),
                        (Bin::Mul, Some(x), _) if x == 0.0 => return Some(self.f32(0)),
                        (Bin::Mul, None, Some(y)) => {
                            if let Some(na) = negated(self, a) {
                                let neg_y = self.f32((-y).to_bits());
                                self.insts[i as usize].op = Op::Bin(Bin::Mul, na, neg_y);
                                *changed = true;
                            }
                            return None;
                        }
                        (Bin::Mul, Some(x), None) => {
                            if let Some(nb) = negated(self, b) {
                                let neg_x = self.f32((-x).to_bits());
                                self.insts[i as usize].op = Op::Bin(Bin::Mul, neg_x, nb);
                                *changed = true;
                            }
                            return None;
                        }
                        (Bin::SDiv, _, Some(y)) if y == 1.0 => return Some(a),
                        (Bin::SDiv, None, Some(y)) if y.is_normal() => {
                            let inv = 1.0f32 / y;
                            if inv.is_normal() {
                                let inv_v = self.f32(inv.to_bits());
                                self.insts[i as usize].op = Op::Bin(Bin::Mul, a, inv_v);
                                *changed = true;
                            }
                            return None;
                        }
                        _ => return None,
                    }
                }
                // Floats: `x + 0.0`, `x * 1.0` and the like are not `x` for
                // every `x` (a negative zero, a signalling NaN).
                let bits = self.int_bits(ty)?;
                let (ka, kb) = (self.int_k(a).map(|k| k.1), self.int_k(b).map(|k| k.1));
                let all = mask(bits);
                if let (Some(x), Some(y)) = (ka, kb) {
                    // A shift by the width or more and a division by zero
                    // have no defined result: left as they are.
                    let amount = u32::try_from(y).ok().filter(|&y| y < bits);
                    let r = match op {
                        Bin::Add => x.wrapping_add(y),
                        Bin::Sub => x.wrapping_sub(y),
                        Bin::Mul => x.wrapping_mul(y),
                        Bin::And => x & y,
                        Bin::Or => x | y,
                        Bin::Xor => x ^ y,
                        Bin::Shl => x << amount?,
                        Bin::LShr => x >> amount?,
                        Bin::AShr => (signed(bits, x) >> amount?) as u64,
                        Bin::UDiv if y != 0 => x / y,
                        Bin::URem if y != 0 => x % y,
                        _ => return None,
                    };
                    return Some(self.k(ty, bits, r));
                }
                match (op, ka, kb) {
                    (
                        Bin::Add | Bin::Sub | Bin::Or | Bin::Xor | Bin::Shl | Bin::LShr | Bin::AShr,
                        _,
                        Some(0),
                    ) => Some(a),
                    (Bin::Add | Bin::Or | Bin::Xor, Some(0), _) => Some(b),
                    (Bin::Mul | Bin::UDiv, _, Some(1)) => Some(a),
                    (Bin::Mul, Some(1), _) => Some(b),
                    (Bin::Mul | Bin::And, _, Some(0)) => Some(b),
                    (Bin::Mul | Bin::And, Some(0), _) => Some(a),
                    (Bin::And, _, Some(m)) if m == all => Some(a),
                    (Bin::And, Some(m), _) if m == all => Some(b),
                    (Bin::And, _, Some(m))
                        if bits == 32
                            && (m as u32).wrapping_add(1).is_power_of_two()
                            && self.u32_upper(a, 6) <= m as u32 =>
                    {
                        Some(a)
                    }
                    (Bin::And, Some(m), _)
                        if bits == 32
                            && (m as u32).wrapping_add(1).is_power_of_two()
                            && self.u32_upper(b, 6) <= m as u32 =>
                    {
                        Some(b)
                    }
                    (Bin::LShr, _, Some(k))
                        if bits == 32
                            && k > 0
                            && k < 32
                            && self.u32_upper(a, 6) < (1u32 << (k as u32)) =>
                    {
                        Some(self.k(ty, bits, 0))
                    }
                    (Bin::Or, _, Some(m)) if m == all => Some(b),
                    (Bin::Or, Some(m), _) if m == all => Some(a),
                    (Bin::And | Bin::Or, _, _) if a == b => Some(a),
                    _ => None,
                }
            }
            Op::Cmp(p, a, b) if p <= pred::TRUE => {
                // Two float constants compare one way (`v_mul_legacy` asks
                // whether its constant factor is zero).
                let (V::Const(x), V::Const(y)) = (a, b) else {
                    return None;
                };
                let (Const::Float(x), Const::Float(y)) =
                    (&self.consts[x as usize].1, &self.consts[y as usize].1)
                else {
                    return None;
                };
                let (x, y) = (f32::from_bits(*x), f32::from_bits(*y));
                let unordered = x.is_nan() || y.is_nan();
                // Bits 0-2 of a predicate: equal, greater, less; bit 3:
                // or unordered.
                let holds = if unordered {
                    p & 8 != 0
                } else {
                    (p & 1 != 0 && x == y) || (p & 2 != 0 && x > y) || (p & 4 != 0 && x < y)
                };
                Some(self.bool(holds))
            }
            Op::Cmp(p, a, b) => {
                if !(pred::EQ..=pred::SLE).contains(&p) {
                    return None;
                }
                let holds = |x: u64, y: u64, bits: u32| {
                    let (sx, sy) = (signed(bits, x), signed(bits, y));
                    match p {
                        pred::EQ => x == y,
                        pred::NE => x != y,
                        pred::IUGT => x > y,
                        pred::IUGE => x >= y,
                        pred::IULT => x < y,
                        pred::IULE => x <= y,
                        pred::SGT => sx > sy,
                        pred::SGE => sx >= sy,
                        pred::SLT => sx < sy,
                        _ => sx <= sy,
                    }
                };
                if let (Some((bits, x)), Some((_, y))) = (self.int_k(a), self.int_k(b)) {
                    return Some(self.bool(holds(x, y, bits)));
                }
                if a == b {
                    return Some(self.bool(holds(0, 0, 32)));
                }
                // A bit widened and tested again is the bit.
                if p == pred::NE
                    && self.int_k(b).is_some_and(|k| k.1 == 0)
                    && let V::Inst(z) = a
                    && let Op::Cast(Cast::ZExt, x) = self.insts[z as usize].op
                    && self.type_of(x) == ty
                {
                    return Some(x);
                }
                if self.int_bits(self.type_of(a)) == Some(32) {
                    if let Some((32, c)) = self.int_k(b) {
                        let hi = self.u32_upper(a, 6);
                        let c = c as u32;
                        match p {
                            pred::IULE if hi <= c => return Some(self.bool(true)),
                            pred::IULT if hi < c => return Some(self.bool(true)),
                            pred::IUGT if hi <= c => return Some(self.bool(false)),
                            pred::IUGE if hi < c => return Some(self.bool(false)),
                            _ => {}
                        }
                    } else if let Some((32, c)) = self.int_k(a) {
                        let hi = self.u32_upper(b, 6);
                        let c = c as u32;
                        match p {
                            pred::IUGE if hi <= c => return Some(self.bool(true)),
                            pred::IUGT if hi < c => return Some(self.bool(true)),
                            pred::IULT if hi <= c => return Some(self.bool(false)),
                            pred::IULE if hi < c => return Some(self.bool(false)),
                            _ => {}
                        }
                    }
                    // Non-wrapping `u32` addition check (`(x + y) < x` / `>= x`).
                    if let V::Inst(add_i) = a
                        && let Op::Bin(Bin::Add, x, y) = self.insts[add_i as usize].op
                        && (b == x || b == y)
                        && self
                            .u32_upper(x, 6)
                            .checked_add(self.u32_upper(y, 6))
                            .is_some()
                    {
                        match p {
                            pred::IULT => return Some(self.bool(false)),
                            pred::IUGE => return Some(self.bool(true)),
                            _ => {}
                        }
                    }
                    if let V::Inst(add_i) = b
                        && let Op::Bin(Bin::Add, x, y) = self.insts[add_i as usize].op
                        && (a == x || a == y)
                        && self
                            .u32_upper(x, 6)
                            .checked_add(self.u32_upper(y, 6))
                            .is_some()
                    {
                        match p {
                            pred::IUGT => return Some(self.bool(false)),
                            pred::IULE => return Some(self.bool(true)),
                            _ => {}
                        }
                    }
                }
                None
            }
            Op::Select(c, mut t, mut f) => {
                if let Some((_, c)) = self.int_k(c) {
                    return Some(if c != 0 { t } else { f });
                }
                // Under the same condition an inner select is one of its
                // operands (two guarded writes of one register in a row).
                let mut inner = false;
                while let V::Inst(x) = t
                    && let Op::Select(c2, t2, _) = self.insts[x as usize].op
                    && c2 == c
                {
                    (t, inner) = (t2, true);
                }
                while let V::Inst(x) = f
                    && let Op::Select(c2, _, f2) = self.insts[x as usize].op
                    && c2 == c
                {
                    (f, inner) = (f2, true);
                }
                if t == f {
                    return Some(t);
                }
                if self.int_bits(ty) == Some(1)
                    && self.int_k(t).is_some_and(|k| k.1 == 1)
                    && self.int_k(f).is_some_and(|k| k.1 == 0)
                {
                    return Some(c);
                }
                if inner {
                    self.insts[i as usize].op = Op::Select(c, t, f);
                    *changed = true;
                }
                None
            }
            Op::Cast(op, x) => {
                let from = self.type_of(x);
                let through = match x {
                    V::Inst(y) => match self.insts[y as usize].op {
                        Op::Cast(op2, z) => Some((op2, z)),
                        _ => None,
                    },
                    _ => None,
                };
                match op {
                    Cast::Bitcast => {
                        if from == ty {
                            return Some(x);
                        }
                        // There and back: the bits are the same.
                        if let Some((Cast::Bitcast, z)) = through
                            && self.type_of(z) == ty
                        {
                            return Some(z);
                        }
                        let V::Const(c) = x else { return None };
                        let to_float = matches!(self.types[ty.0 as usize], TypeDef::Float);
                        match self.consts[c as usize].1 {
                            Const::Int(bits) if to_float && self.int_bits(from) == Some(32) => {
                                Some(self.f32(bits as u32))
                            }
                            Const::Float(bits) if self.int_bits(ty) == Some(32) => {
                                Some(self.int_const(ty, i64::from(bits as i32)))
                            }
                            _ => None,
                        }
                    }
                    Cast::ZExt | Cast::SExt | Cast::Trunc => {
                        let to = self.int_bits(ty)?;
                        if let Some((bits, k)) = self.int_k(x) {
                            let k = if op == Cast::SExt {
                                signed(bits, k) as u64
                            } else {
                                k
                            };
                            return Some(self.k(ty, to, k));
                        }
                        // Widened and narrowed again.
                        if op == Cast::Trunc
                            && let Some((Cast::ZExt | Cast::SExt, z)) = through
                            && self.type_of(z) == ty
                        {
                            return Some(z);
                        }
                        None
                    }
                    _ => None,
                }
            }
            Op::Call(f, ref args)
                if self.fast_fp
                    && args.len() == 3
                    && matches!(self.types[ty.0 as usize], TypeDef::Float)
                    && self.funcs[f as usize].name == "dx.op.binary.f32" =>
            {
                let (op, a, b) = (args[0], args[1], args[2]);
                let Some((32, op_code @ (35 | 36))) = self.int_k(op) else {
                    return None;
                };
                if let (Some(ka), Some(kb)) = (self.f32_value(a), self.f32_value(b))
                    && ka.is_finite()
                    && kb.is_finite()
                {
                    let res = if op_code == 35 { ka.max(kb) } else { ka.min(kb) };
                    return Some(self.f32(res.to_bits()));
                }
                if a == b {
                    return Some(a);
                }
                let other_code = if op_code == 35 { 36 } else { 35 };
                let bin_f32 = |v: V, want: u64| -> Option<(V, V)> {
                    let V::Inst(vi) = v else { return None };
                    let Op::Call(vf, vargs) = &self.insts[vi as usize].op else {
                        return None;
                    };
                    if self.funcs[*vf as usize].name == "dx.op.binary.f32"
                        && let [vop, va, vb] = vargs.as_slice()
                        && self.int_k(*vop) == Some((32, want))
                    {
                        Some((*va, *vb))
                    } else {
                        None
                    }
                };
                for (inner_v, outer_k_v) in [(a, b), (b, a)] {
                    if let Some(k2) = self.float_k(outer_k_v)
                        && k2.is_finite()
                        && let Some((ia, ib)) = bin_f32(inner_v, other_code)
                    {
                        for (x, inner_k_v) in [(ia, ib), (ib, ia)] {
                            if let Some(k1) = self.float_k(inner_k_v)
                                && k1.is_finite()
                            {
                                if (op_code == 36 && k1 == 0.0 && k2 == 1.0)
                                    || (op_code == 35 && k1 == 1.0 && k2 == 0.0)
                                {
                                    let f32t = self.float();
                                    let i32t = self.int(32);
                                    let sig = self.func_ty(f32t, vec![i32t, f32t]);
                                    let V::Func(uf) = self.function(
                                        "dx.op.unary.f32",
                                        sig,
                                        Some(Attr::ReadNone),
                                        false,
                                    ) else {
                                        unreachable!()
                                    };
                                    let k7 = self.i32(7);
                                    self.insts[i as usize].op = Op::Call(uf, vec![k7, x]);
                                    *changed = true;
                                    return None;
                                }
                                if (op_code == 36 && k2 <= k1) || (op_code == 35 && k2 >= k1) {
                                    return Some(self.f32(k2.to_bits()));
                                }
                            }
                        }
                    }
                }
                None
            }
            Op::Call(f, ref args)
                if args.len() == 3
                    && self.int_bits(ty) == Some(32)
                    && self.funcs[f as usize].name == "dx.op.binary.i32" =>
            {
                let (op, a, b) = (args[0], args[1], args[2]);
                match self.int_k(op) {
                    // UMin (40): fold identity, constants, and provably redundant address clamps.
                    Some((32, 40)) => {
                        if a == b {
                            return Some(a);
                        }
                        match (self.int_k(a), self.int_k(b)) {
                            (Some((32, x)), Some((32, y))) => Some(self.k(ty, 32, x.min(y))),
                            (_, Some((32, c))) if self.u32_upper(a, 6) <= c as u32 => Some(a),
                            (Some((32, c)), _) if self.u32_upper(b, 6) <= c as u32 => Some(b),
                            _ => None,
                        }
                    }
                    // UMax (39)
                    Some((32, 39)) => {
                        if a == b {
                            return Some(a);
                        }
                        match (self.int_k(a), self.int_k(b)) {
                            (Some((32, x)), Some((32, y))) => Some(self.k(ty, 32, x.max(y))),
                            (_, Some((32, 0))) => Some(a),
                            (Some((32, 0)), _) => Some(b),
                            (_, Some((32, c))) if self.u32_upper(a, 6) <= c as u32 => Some(b),
                            (Some((32, c)), _) if self.u32_upper(b, 6) <= c as u32 => Some(a),
                            _ => None,
                        }
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// What kind of instruction `i` is for merging.
    fn class(&self, effects: &[Effect], i: u32) -> Effect {
        match &self.insts[i as usize].op {
            Op::Bin(..)
            | Op::Cast(..)
            | Op::Cmp(..)
            | Op::Select(..)
            | Op::Extract(..)
            | Op::Gep(..) => Effect::Pure,
            Op::Load(p) => {
                // A constant table reads the same whatever is stored.
                let base = match *p {
                    V::Inst(g) => match &self.insts[g as usize].op {
                        Op::Gep(_, base, _) => *base,
                        _ => *p,
                    },
                    _ => *p,
                };
                match base {
                    V::Global(g) if self.globals[g as usize].init.is_some() => Effect::Pure,
                    _ => Effect::Reads,
                }
            }
            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => Effect::Writes,
            Op::Phi(_) => Effect::Lanes,
            Op::Call(f, _) => effects
                .get(*f as usize)
                .copied()
                .unwrap_or_else(|| effect(&self.funcs[*f as usize])),
        }
    }

    /// Whether the program holds a store to a buffer or an atomic (texture
    /// stores change no buffer).
    fn stores_to_buffers(&self) -> bool {
        let is_store: Vec<bool> = self
            .funcs
            .iter()
            .map(|f| {
                let name = f.name.strip_prefix("dx.op.").unwrap_or(&f.name);
                name.starts_with("bufferStore")
                    || name.starts_with("rawBufferStore")
                    || name.starts_with("atomic")
            })
            .collect();
        if !is_store.iter().any(|&s| s) {
            return false;
        }
        self.blocks.iter().flat_map(|blk| &blk.body).any(|&i| {
            matches!(self.insts[i as usize].op, Op::Call(f, _) if is_store[f as usize])
        })
    }

    fn fixed_funcs(&self) -> FixedFuncs {
        let mut buf_load = Vec::with_capacity(self.funcs.len());
        let mut annotate = None;
        let mut binding = None;
        for (idx, f) in self.funcs.iter().enumerate() {
            let name = f.name.as_str();
            let short = name.strip_prefix("dx.op.").unwrap_or(name);
            buf_load.push(short.starts_with("rawBufferLoad") || short.starts_with("bufferLoad"));
            if name == "dx.op.annotateHandle" {
                annotate = Some(idx as u32);
            } else if name == "dx.op.createHandleFromBinding" {
                binding = Some(idx as u32);
            }
        }
        FixedFuncs { buf_load, annotate, binding }
    }

    /// [`FIXED`]: whether `i` reads a buffer the program cannot change:
    /// any buffer read where the program stores to none (`every`), else a
    /// read of one of the host's own tables, which no view of the title's
    /// lies in.
    fn fixed_read(&self, i: u32, every: bool, ff: &FixedFuncs) -> bool {
        let call = |v: V, expected_fn: Option<u32>| -> Option<&[V]> {
            let target = expected_fn?;
            let V::Inst(a) = v else { return None };
            let Op::Call(f, args) = &self.insts[a as usize].op else {
                return None;
            };
            (*f == target).then_some(&args[..])
        };
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return false;
        };
        if !ff.buf_load.get(*f as usize).copied().unwrap_or(false) {
            return false;
        }
        if every {
            return true;
        }
        // The handle's binding: (first, last, space, class), class 0 an SRV.
        let binding = || -> Option<bool> {
            let annotated = call(*args.get(1)?, ff.annotate)?;
            let made = call(*annotated.get(1)?, ff.binding)?;
            let V::Const(bind) = *made.get(1)? else {
                return None;
            };
            let Const::Aggregate(fields) = &self.consts[bind as usize].1 else {
                return None;
            };
            let field = |n: usize| match self.consts[*fields.get(n)? as usize].1 {
                Const::Int(x) => Some(x as u64 & 0xffff_ffff),
                _ => None,
            };
            let slot = field(0)?;
            let tables = [SLOT_TABLES, SLOT_SHIFTS, SLOT_STRIDES, SLOT_MEMORY].map(u64::from);
            let direct = u8::try_from(slot).ok().is_some_and(is_direct_constant_slot);
            Some((tables.contains(&slot) || direct) && field(2)? == u64::from(ROOT_CBV_SPACE) && field(3)? == 0)
        };
        binding().unwrap_or(false)
    }

    /// Per instruction: how the handles `createHandleFromHeap` makes with it as their index
    /// take it, [`UNIFORM_INDEX`] and [`NON_UNIFORM_INDEX`] (0: none does).
    ///
    /// A buffer's size query gets a handle of its own with a non-uniform index (the lowering's
    /// `size_view_handle`: AMD's `amdxc64` crashes, null read at 0x8, when a `getDimensions`
    /// shares a uniform heap handle with the buffer's loads). Its index is computed apart from
    /// the loads' handle's, the same way: one value for both, after a merge of the two, crashes
    /// the same compiler again (22 compute programs of the title on an RX 9070 XT, 25.x
    /// drivers). [`Self::merge`] keeps two such indices apart.
    fn heap_index_kinds(&self) -> Vec<u8> {
        let mut kinds = vec![0u8; self.insts.len()];
        for inst in &self.insts {
            let Op::Call(f, args) = &inst.op else { continue };
            if !self.funcs[*f as usize].name.starts_with("dx.op.createHandleFromHeap") {
                continue;
            }
            // (opcode, index, samplerHeap, nonUniformIndex)
            let (Some(&V::Inst(index)), Some(&flag)) = (args.get(1), args.get(3)) else {
                continue;
            };
            kinds[index as usize] |= match self.int_k(flag) {
                Some((_, 0)) => UNIFORM_INDEX,
                _ => NON_UNIFORM_INDEX,
            };
        }
        kinds
    }

    /// [`FOLD`], [`REUSE`], [`FACTS`], [`LOADS`] and [`FIXED`]: one walk over the
    /// dominator tree. Returns whether anything changed.
    fn merge(&mut self, passes: u32) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let mut index_kinds = self.heap_index_kinds();
        // Two values that index handles of different kinds stay two (see
        // `heap_index_kinds`); a merge makes the kept one index both kinds.
        let kinds_apart = |kinds: &[u8], i: u32, first: V| {
            let V::Inst(f) = first else { return false };
            let (a, b) = (kinds[i as usize], kinds[f as usize]);
            a != 0 && b != 0 && a != b
        };
        // A value kept apart from the first of its key (by kind, above) is the
        // first of its own kind for that key: later equal values of that kind
        // merge into it rather than each staying apart. One map for `known`
        // (undone as the walk leaves a block, like `known`), one for the
        // block's reads and one for its joins (both cleared with theirs).
        let mut alt_known: FxHashMap<(u32, u8), u32> = FxHashMap::default();
        let mut alt_known_undo: Vec<(u32, u8)> = Vec::new();
        let mut alt_read: FxHashMap<(u32, u8), u32> = FxHashMap::default();
        let mut alt_joins: FxHashMap<(u32, u8), u32> = FxHashMap::default();
        let effects = self.effects();
        let tree = self.dominator_tree();
        let fixed = (passes & FIXED != 0).then(|| (!self.stores_to_buffers(), self.fixed_funcs()));
        let regions = (passes & DOM_LOADS != 0).then(|| self.memory_regions(&tree, &effects));
        let mut known_dom_loads: FxHashMap<(usize, u32, Vec<V>), u32> = FxHashMap::default();
        let mut dom_loads_undo: Vec<(usize, u32, Vec<V>)> = Vec::new();
        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut changed = false;
        // Joins of one value: until none is left (one gone can leave
        // another with one value).
        if passes & FOLD != 0 {
            let mut again = true;
            while again {
                again = false;
                for &b in &tree.order {
                    for &p in &self.blocks[b].phis {
                        if repl[p as usize].is_some() {
                            continue;
                        }
                        let Op::Phi(incoming) = &self.insts[p as usize].op else {
                            continue;
                        };
                        let mut one = None;
                        let mut same = true;
                        for &(v, _) in incoming {
                            let v = resolve(&repl, v);
                            if v == V::Inst(p) {
                                continue;
                            }
                            match one {
                                None => one = Some(v),
                                Some(o) if o == v => {}
                                Some(_) => same = false,
                            }
                        }
                        if let (true, Some(v)) = (same, one) {
                            repl[p as usize] = Some(v);
                            again = true;
                            changed = true;
                        }
                    }
                }
            }
        }
        // The values every path to the block being walked has computed
        // (those of the blocks above it in the tree, and its own so far).
        let mut known = InstSet::default();
        let mut known_undo: Vec<(u64, u32)> = Vec::new();
        // The reads of the block being walked since its last store.
        let mut read = InstSet::default();
        let mut facts = Facts::new(self.insts.len());
        let mut joins: FxHashMap<Vec<(usize, V)>, V> = FxHashMap::default();
        let (yes, no) = (self.bool(true), self.bool(false));
        enum Step {
            Enter(usize),
            Leave(usize, usize, usize, usize, usize),
        }
        let mut steps = vec![Step::Enter(0)];
        while let Some(step) = steps.pop() {
            let b = match step {
                Step::Enter(b) => b,
                Step::Leave(known_mark, bits_mark, cmp_mark, alt_mark, dom_mark) => {
                    for (hash, idx) in known_undo.drain(known_mark..) {
                        known.remove(hash, idx);
                    }
                    for key in alt_known_undo.drain(alt_mark..) {
                        alt_known.remove(&key);
                    }
                    for key in dom_loads_undo.drain(dom_mark..) {
                        known_dom_loads.remove(&key);
                    }
                    for idx in facts.bits_undo.drain(bits_mark..) {
                        facts.bits[idx as usize] = 0;
                    }
                    for k in facts.compares_undo.drain(cmp_mark..) {
                        facts.compares.remove(&k);
                    }
                    continue;
                }
            };
            let known_mark = known_undo.len();
            let bits_mark = facts.bits_undo.len();
            let cmp_mark = facts.compares_undo.len();
            let alt_mark = alt_known_undo.len();
            let dom_mark = dom_loads_undo.len();
            let mut region = regions.as_ref().map_or(0, |r| r[b]);
            // Reached from one block alone, by one side of its branch: the
            // condition is that side's, here and in every block below.
            if passes & FACTS != 0
                && let [p] = tree.preds[b][..]
                && let Some(Term::CondBr(c, t, f)) = self.blocks[p].term
                && t != f
            {
                self.learn(resolve(&repl, c), b == t, &mut facts, 8);
            }
            let has_bits = !facts.bits_undo.is_empty();
            let known_bit = |facts_bits: &[u8], v: V| match v {
                V::Inst(idx) => match facts_bits[idx as usize] {
                    2 => yes,
                    1 => no,
                    _ => v,
                },
                _ => v,
            };
            read.clear();
            alt_read.clear();
            // Two joins of the same values from the same blocks are one.
            if passes & REUSE != 0 && self.blocks[b].phis.len() > 1 {
                joins.clear();
                alt_joins.clear();
                for &p in &self.blocks[b].phis {
                    if repl[p as usize].is_some() {
                        continue;
                    }
                    let ty = self.insts[p as usize].ty;
                    let Op::Phi(incoming) = &self.insts[p as usize].op else {
                        continue;
                    };
                    let mut key: Vec<(usize, V)> = Vec::with_capacity(incoming.len() + 1);
                    for &(v, from) in incoming {
                        key.push((from, resolve(&repl, v)));
                    }
                    key.sort_unstable();
                    // The type too: an undefined value of one type is not
                    // that of another.
                    key.push((ty.0 as usize, V::Global(u32::MAX)));
                    match joins.get(&key) {
                        Some(&first) if !kinds_apart(&index_kinds, p, first) => {
                            if let V::Inst(f) = first {
                                index_kinds[f as usize] |= index_kinds[p as usize];
                            }
                            repl[p as usize] = Some(first);
                            changed = true;
                        }
                        Some(&first) => {
                            // Apart by kind: the first of this kind, if any.
                            let V::Inst(f) = first else { unreachable!() };
                            let slot = (f, index_kinds[p as usize]);
                            match alt_joins.get(&slot) {
                                Some(&r) => {
                                    repl[p as usize] = Some(V::Inst(r));
                                    changed = true;
                                }
                                None => {
                                    alt_joins.insert(slot, p);
                                }
                            }
                        }
                        None => {
                            joins.insert(key, V::Inst(p));
                        }
                    }
                }
            }
            let body = std::mem::take(&mut self.blocks[b].body);
            let mut kept = Vec::with_capacity(body.len());
            for i in body {
                map_operands(&mut self.insts[i as usize].op, |v| {
                    let v = resolve(&repl, v);
                    if !has_bits {
                        return v;
                    }
                    let bit = known_bit(&facts.bits, v);
                    changed |= bit != v;
                    bit
                });
                if !facts.compares.is_empty()
                    && let Op::Cmp(p, x, y) = self.insts[i as usize].op
                    && let Some(&holds) = facts.compares.get(&(p, x, y))
                {
                    repl[i as usize] = Some(if holds { yes } else { no });
                    changed = true;
                    continue;
                }
                if passes & FOLD != 0
                    && let Some(v) = self.simplify(i, &mut changed)
                {
                    repl[i as usize] = Some(v);
                    changed = true;
                    continue;
                }
                let class = self.class(&effects, i);
                let unchanging = match class {
                    Effect::Pure => passes & REUSE != 0,
                    Effect::Reads => fixed
                        .as_ref()
                        .is_some_and(|(every, ff)| self.fixed_read(i, *every, ff)),
                    _ => false,
                };
                if unchanging {
                    match known.get_or_insert(&self.insts, &self.types, i) {
                        Lookup::Hit(first) if !kinds_apart(&index_kinds, i, first) => {
                            if let V::Inst(f) = first {
                                index_kinds[f as usize] |= index_kinds[i as usize];
                            }
                            repl[i as usize] = Some(first);
                            changed = true;
                            continue;
                        }
                        Lookup::Hit(first) => {
                            // Apart by kind: the first of this kind, if any.
                            let V::Inst(f) = first else { unreachable!() };
                            let slot = (f, index_kinds[i as usize]);
                            if let Some(&r) = alt_known.get(&slot) {
                                repl[i as usize] = Some(V::Inst(r));
                                changed = true;
                                continue;
                            }
                            alt_known.insert(slot, i);
                            alt_known_undo.push(slot);
                        }
                        Lookup::Inserted(hash) => known_undo.push((hash, i)),
                        Lookup::Unkeyable => {}
                    }
                } else if regions.is_some()
                    && class == Effect::Reads
                    && let Some((f, args, _)) = self.raw_srv_load(i)
                {
                    let key = (region, f, args.to_vec());
                    if let Some(&first) = known_dom_loads.get(&key) {
                        if !kinds_apart(&index_kinds, i, V::Inst(first)) {
                            index_kinds[first as usize] |= index_kinds[i as usize];
                            repl[i as usize] = Some(V::Inst(first));
                            changed = true;
                            continue;
                        }
                    } else {
                        known_dom_loads.insert(key.clone(), i);
                        dom_loads_undo.push(key);
                    }
                }
                // Reads of memory, and wave operations (the same lanes run
                // the whole block): the block's own earlier one.
                if passes & LOADS != 0
                    && matches!(class, Effect::Reads | Effect::Lanes)
                    && let Lookup::Hit(first) = read.get_or_insert(&self.insts, &self.types, i)
                {
                    if !kinds_apart(&index_kinds, i, first) {
                        if let V::Inst(f) = first {
                            index_kinds[f as usize] |= index_kinds[i as usize];
                        }
                        repl[i as usize] = Some(first);
                        changed = true;
                        continue;
                    }
                    // Apart by kind: the first of this kind, if any.
                    let V::Inst(f) = first else { unreachable!() };
                    let slot = (f, index_kinds[i as usize]);
                    if let Some(&r) = alt_read.get(&slot) {
                        repl[i as usize] = Some(V::Inst(r));
                        changed = true;
                        continue;
                    }
                    alt_read.insert(slot, i);
                }
                if class == Effect::Writes {
                    read.clear();
                    alt_read.clear();
                    region = self.blocks.len() + i as usize;
                }
                kept.push(i);
            }
            self.blocks[b].body = kept;
            if let Some(Term::CondBr(c, t, f)) = self.blocks[b].term {
                let c = resolve(&repl, c);
                let c = if has_bits { known_bit(&facts.bits, c) } else { c };
                self.blocks[b].term = Some(Term::CondBr(c, t, f));
            }
            steps.push(Step::Leave(known_mark, bits_mark, cmp_mark, alt_mark, dom_mark));
            for &c in tree.children[b].iter().rev() {
                steps.push(Step::Enter(c));
            }
        }
        if !changed {
            return false;
        }
        // Everything that read a replaced value reads its replacement
        // (joins read values from blocks walked after them).
        for blk in &mut self.blocks {
            blk.phis.retain(|&p| repl[p as usize].is_none());
            if let Some(Term::CondBr(c, t, f)) = blk.term {
                blk.term = Some(Term::CondBr(resolve(&repl, c), t, f));
            }
        }
        let (blocks, insts) = (&self.blocks, &mut self.insts);
        for blk in blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                map_operands(&mut insts[i as usize].op, |v| resolve(&repl, v));
            }
        }
        true
    }

    /// Hoists identical pure or immutable host-table read instructions that
    /// appear in multiple sibling branches to their nearest common dominator
    /// (`dom_lca`), allowing dependent expressions to cascade and merge in the
    /// next [`Self::merge`] round.
    fn hoist_duplicates(&mut self, passes: u32) -> bool {
        if self.blocks.len() < 3 {
            return false;
        }
        let tree = self.dominator_tree();
        if tree.order.len() < 3 {
            return false;
        }
        let index_kinds = self.heap_index_kinds();
        let fixed = (passes & FIXED != 0).then(|| self.fixed_funcs());
        let is_non_hoistable: Vec<bool> = self
            .funcs
            .iter()
            .map(|f| {
                let short = f.name.strip_prefix("dx.op.").unwrap_or(&f.name);
                short.starts_with("createHandleFromHeap")
                    || short.starts_with("wave")
                    || short.starts_with("quad")
                    || short.starts_with("deriv")
            })
            .collect();

        let mut def_block = vec![usize::MAX; self.insts.len()];
        for &b in &tree.order {
            for &p in &self.blocks[b].phis {
                def_block[p as usize] = b;
            }
            for &i in &self.blocks[b].body {
                def_block[i as usize] = b;
            }
        }

        // Group hoist-eligible instructions in deterministic RPO order.
        let mut buckets: FxHashMap<u64, Vec<usize>> = FxHashMap::default();
        let mut groups: Vec<Vec<(usize, u32)>> = Vec::new();
        for &b in &tree.order {
            for &i in &self.blocks[b].body {
                // Keep heap-handle indices strictly untouched (amdxc64 invariant).
                if index_kinds[i as usize] != 0 {
                    continue;
                }
                let eligible = match &self.insts[i as usize].op {
                    Op::Bin(Bin::UDiv | Bin::URem | Bin::SDiv, _, rhs) => {
                        passes & REUSE != 0 && self.int_k(*rhs).is_some_and(|(_, k)| k != 0)
                    }
                    Op::Bin(..)
                    | Op::Cast(..)
                    | Op::Cmp(..)
                    | Op::Select(..)
                    | Op::Extract(..)
                    | Op::Gep(..) => passes & REUSE != 0,
                    Op::Call(f, _) => {
                        let pure_readnone = passes & REUSE != 0
                            && self.funcs[*f as usize].attr == Some(Attr::ReadNone)
                            && !is_non_hoistable[*f as usize];
                        let fixed_table = fixed
                            .as_ref()
                            .is_some_and(|ff| self.fixed_read(i, false, ff));
                        pure_readnone || fixed_table
                    }
                    _ => false,
                };
                if !eligible {
                    continue;
                }
                let Some(h) = inst_key_hash(&self.insts, &self.types, i) else {
                    continue;
                };
                let bucket = buckets.entry(h).or_default();
                let mut found = None;
                for &g_idx in bucket.iter() {
                    let rep = groups[g_idx][0].1;
                    if inst_key_eq(&self.insts, &self.types, rep, i) {
                        found = Some(g_idx);
                        break;
                    }
                }
                if let Some(g_idx) = found {
                    groups[g_idx].push((b, i));
                } else {
                    let g_idx = groups.len();
                    groups.push(vec![(b, i)]);
                    bucket.push(g_idx);
                }
            }
        }

        let mut removed = vec![false; self.insts.len()];
        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut hoisted: Vec<Vec<u32>> = vec![Vec::new(); self.blocks.len()];
        let mut changed = false;

        for group in groups {
            if group.len() < 2 {
                continue;
            }
            let mut lca = group[0].0;
            for &(b, _) in &group[1..] {
                lca = tree.lca(lca, b);
            }
            // Only hoist genuine sibling duplicates (no copy already in `lca`).
            if group.iter().any(|&(b, _)| b == lca) {
                continue;
            }
            let keep = group[0].1;
            let mut operands_ok = true;
            for_each_operand(&self.insts[keep as usize].op, |v| {
                if let V::Inst(op) = v
                    && !tree.dominates(def_block[op as usize], lca)
                {
                    operands_ok = false;
                }
            });
            if !operands_ok {
                continue;
            }
            for &(_, inst) in &group {
                removed[inst as usize] = true;
            }
            for &(_, dup) in &group[1..] {
                repl[dup as usize] = Some(V::Inst(keep));
            }
            hoisted[lca].push(keep);
            changed = true;
        }

        if !changed {
            return false;
        }

        for &b in &tree.order {
            if self.blocks[b].body.iter().any(|&i| removed[i as usize]) {
                self.blocks[b].body.retain(|&i| !removed[i as usize]);
            }
            if !hoisted[b].is_empty() {
                self.blocks[b].body.extend_from_slice(&hoisted[b]);
            }
        }
        for blk in &mut self.blocks {
            if let Some(Term::CondBr(c, t, f)) = blk.term {
                blk.term = Some(Term::CondBr(resolve(&repl, c), t, f));
            }
        }
        let (blocks, insts) = (&self.blocks, &mut self.insts);
        for blk in blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                map_operands(&mut insts[i as usize].op, |v| resolve(&repl, v));
            }
        }
        true
    }

    /// [`FOLD`]: a branch on a constant goes one way. The side not taken
    /// loses the branching block's values at its joins, and so do the joins
    /// of blocks that nothing reaches any more. Returns whether a branch
    /// changed.
    fn prune(&mut self) -> bool {
        let mut changed = false;
        for b in 0..self.blocks.len() {
            let Some(Term::CondBr(c, t, f)) = self.blocks[b].term else {
                continue;
            };
            // Both sides one block: two edges into it, left as they are.
            if t == f {
                continue;
            }
            let Some((_, k)) = self.int_k(c) else {
                continue;
            };
            let (taken, not) = if k != 0 { (t, f) } else { (f, t) };
            self.blocks[b].term = Some(Term::Br(taken));
            changed = true;
            for n in 0..self.blocks[not].phis.len() {
                let p = self.blocks[not].phis[n];
                if let Op::Phi(incoming) = &mut self.insts[p as usize].op {
                    incoming.retain(|&(_, from)| from != b);
                }
            }
        }
        if !changed {
            return false;
        }
        let reached = self.reached();
        let (blocks, insts) = (&self.blocks, &mut self.insts);
        for (_, blk) in blocks.iter().enumerate().filter(|(b, _)| reached[*b]) {
            for &p in &blk.phis {
                if let Op::Phi(incoming) = &mut insts[p as usize].op {
                    incoming.retain(|&(_, from)| reached[from]);
                }
            }
        }
        true
    }

    /// Whether instruction `i` must stay whatever reads it.
    fn has_effect(&self, effects: &[Effect], i: u32) -> bool {
        match &self.insts[i as usize].op {
            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => true,
            Op::Call(f, _) => {
                effects
                    .get(*f as usize)
                    .copied()
                    .unwrap_or_else(|| effect(&self.funcs[*f as usize]))
                    == Effect::Writes
            }
            _ => false,
        }
    }

    /// [`DEAD`]: keeps the instructions with an effect, the branch
    /// conditions, and what they read, transitively; the rest leave their
    /// blocks. Blocks no branch reaches are emptied (they are not written).
    fn drop_dead(&mut self) {
        let effects = self.effects();
        let reached = self.reached();
        let mut live = vec![false; self.insts.len()];
        let mut work: Vec<u32> = Vec::new();
        let mark = |live: &mut [bool], work: &mut Vec<u32>, v: V| {
            if let V::Inst(i) = v
                && !live[i as usize]
            {
                live[i as usize] = true;
                work.push(i);
            }
        };
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &i in &blk.body {
                if self.has_effect(&effects, i) {
                    mark(&mut live, &mut work, V::Inst(i));
                }
            }
            if let Some(Term::CondBr(c, ..)) = blk.term {
                mark(&mut live, &mut work, c);
            }
        }
        while let Some(i) = work.pop() {
            for_each_operand(&self.insts[i as usize].op, |v| {
                mark(&mut live, &mut work, v)
            });
        }
        for (b, blk) in self.blocks.iter_mut().enumerate() {
            if reached[b] {
                blk.body.retain(|&i| live[i as usize]);
                blk.phis.retain(|&i| live[i as usize]);
            } else {
                blk.body.clear();
                blk.phis.clear();
            }
        }
        self.drop_unused_functions();
        self.drop_unused_tables();
    }

    fn op_of(&self, v: V) -> Option<&Op> {
        let V::Inst(i) = v else { return None };
        Some(&self.insts[i as usize].op)
    }

    /// For a raw-buffer SRV `dx.op.rawBufferLoad.*` (`ResourceProperties` kind
    /// `11`), returns `(func, args, source_handle)` from `annotateHandle`.
    fn raw_srv_load(&self, i: u32) -> Option<(u32, &[V], V)> {
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return None;
        };
        if !self.funcs[*f as usize].name.starts_with("dx.op.rawBufferLoad.") {
            return None;
        }
        let V::Inst(handle) = *args.get(1)? else {
            return None;
        };
        let Op::Call(annotate, a) = &self.insts[handle as usize].op else {
            return None;
        };
        if self.funcs[*annotate as usize].name != "dx.op.annotateHandle" {
            return None;
        }
        let V::Const(props) = *a.get(2)? else {
            return None;
        };
        let Const::Aggregate(words) = &self.consts[props as usize].1 else {
            return None;
        };
        let src = *a.get(1)?;
        (self.int_k(V::Const(*words.first()?)) == Some((32, 11)))
            .then_some((*f, args.as_slice(), src))
    }

    /// Computes a conservative per-block memory region ID: a block inherits its
    /// predecessors' region only when all predecessors agree (unvisited back
    /// edges and any intervening `Effect::Writes` start a fresh region).
    fn memory_regions(&self, tree: &Tree, effects: &[Effect]) -> Vec<usize> {
        let n = self.blocks.len();
        let mut entry: Vec<_> = (0..n).collect();
        let mut exit = vec![None; n];
        for &b in &tree.order {
            if let Some((&p, rest)) = tree.preds[b].split_first()
                && let Some(region) = exit[p]
                && rest.iter().all(|&p| exit[p] == Some(region))
            {
                entry[b] = region;
            }
            exit[b] = Some(
                self.blocks[b]
                    .body
                    .iter()
                    .rev()
                    .find(|&&i| self.class(effects, i) == Effect::Writes)
                    .map_or(entry[b], |&i| n + i as usize),
            );
        }
        entry
    }

    fn raw_read_args(&self, v: V) -> Option<(u32, &[V], u32)> {
        let Op::Call(f, args) = self.op_of(v)? else {
            return None;
        };
        if !matches!(
            self.funcs[*f as usize].name.as_str(),
            "dx.op.rawBufferLoad.i32" | "dx.op.rawBufferLoad.f32"
        ) {
            return None;
        }
        let [_, _, at, element, mask, align] = args[..] else {
            return None;
        };
        if !self.undef_value(element)
            || self.undef_value(at)
            || !self
                .int_k(align)
                .is_some_and(|(bits, k)| bits == 32 && k >= 4)
        {
            return None;
        }
        let width = match self.int_k(mask) {
            Some((8, 1)) => 1,
            Some((8, 3)) => 2,
            Some((8, 7)) => 3,
            Some((8, 15)) => 4,
            _ => return None,
        };
        Some((*f, args, width))
    }

    fn low_zero_bits(&self, v: V, depth: u32) -> u32 {
        if let Some((32, k)) = self.int_k(v) {
            let k = k as u32;
            return if k == 0 { 32 } else { k.trailing_zeros() };
        }
        if depth == 0 {
            return 0;
        }
        let V::Inst(i) = v else { return 0 };
        match self.insts[i as usize].op {
            Op::Bin(Bin::Shl, a, b) => match self.int_k(b) {
                Some((32, k)) if k < 32 => (self.low_zero_bits(a, depth - 1) + k as u32).min(32),
                _ => 0,
            },
            Op::Bin(Bin::And, a, b) => self
                .low_zero_bits(a, depth - 1)
                .max(self.low_zero_bits(b, depth - 1)),
            Op::Bin(Bin::Or | Bin::Xor | Bin::Add | Bin::Sub, a, b) => self
                .low_zero_bits(a, depth - 1)
                .min(self.low_zero_bits(b, depth - 1)),
            Op::Bin(Bin::Mul, a, b) => (self.low_zero_bits(a, depth - 1)
                + self.low_zero_bits(b, depth - 1))
            .min(32),
            Op::Select(_, t, f) => self
                .low_zero_bits(t, depth - 1)
                .min(self.low_zero_bits(f, depth - 1)),
            _ => 0,
        }
    }

    fn add_cannot_wrap(&self, a: V, b: V, depth: u32) -> bool {
        let ua = u64::from(self.u32_upper(a, depth));
        let ub = u64::from(self.u32_upper(b, depth));
        ua + ub <= u64::from(u32::MAX)
    }

    fn umin_limit(&self, op: &Op) -> Option<(V, u32)> {
        let Op::Call(f, args) = op else { return None };
        if self.funcs[*f as usize].name != "dx.op.binary.i32" || args.len() != 3 {
            return None;
        }
        if self.int_k(args[0]) != Some((32, 40)) {
            return None;
        }
        if let Some((32, k)) = self.int_k(args[2]) {
            Some((args[1], k as u32))
        } else if let Some((32, k)) = self.int_k(args[1]) {
            Some((args[2], k as u32))
        } else {
            None
        }
    }

    fn split_byte_address(&self, at: V, depth: u32, terms: &mut Vec<V>, offset: &mut u32) {
        if let Some((32, k)) = self.int_k(at) {
            *offset = offset.wrapping_add(k as u32);
            return;
        }
        if depth > 0
            && let Some(op) = self.op_of(at)
        {
            let next = depth - 1;
            if let Op::Bin(Bin::Add, a, b) = *op
                && self.add_cannot_wrap(a, b, 6)
            {
                self.split_byte_address(a, next, terms, offset);
                self.split_byte_address(b, next, terms, offset);
                return;
            }
            if let Op::Bin(Bin::Or, a, b) = *op {
                for (base, literal) in [(a, b), (b, a)] {
                    if let Some((32, k)) = self.int_k(literal) {
                        let k32 = k as u32;
                        let needed = if k32 == 0 { 0 } else { 32 - k32.leading_zeros() };
                        if self.low_zero_bits(base, 6) >= needed {
                            *offset = offset.wrapping_add(k32);
                            self.split_byte_address(base, next, terms, offset);
                            return;
                        }
                    }
                }
            }
        }
        terms.push(at);
    }

    fn raw_addr_base_offset(&self, v: V) -> Option<(Option<V>, u32)> {
        if let Some((32, k)) = self.int_k(v) {
            return Some((None, k as u32));
        }
        if let V::Inst(id) = v {
            match &self.insts[id as usize].op {
                Op::Bin(Bin::Add, a, b) => {
                    if let Some((32, k)) = self.int_k(*b) {
                        return Some((Some(*a), k as u32));
                    }
                    if let Some((32, k)) = self.int_k(*a) {
                        return Some((Some(*b), k as u32));
                    }
                }
                Op::Bin(Bin::Or, a, b) => {
                    let (base, k) = if let Some((32, k)) = self.int_k(*b) {
                        (*a, k as u32)
                    } else if let Some((32, k)) = self.int_k(*a) {
                        (*b, k as u32)
                    } else {
                        return Some((Some(v), 0));
                    };
                    if k == 0 || self.low_zero_bits(base, 6) >= (32 - k.leading_zeros()) {
                        return Some((Some(base), k));
                    }
                }
                _ => {}
            }
        }
        Some((Some(v), 0))
    }

    fn raw_load_terms_offset(&self, v: V) -> Option<(Vec<V>, u32, bool)> {
        if let Some(op) = self.op_of(v)
            && let Some((inner, 0x7fff_ffc0)) = self.umin_limit(op)
        {
            let mut terms = Vec::new();
            let mut offset = 0u32;
            self.split_byte_address(inner, 6, &mut terms, &mut offset);
            terms.sort_unstable();
            return Some((terms, offset, true));
        }
        let mut terms = Vec::new();
        let mut offset = 0u32;
        self.split_byte_address(v, 6, &mut terms, &mut offset);
        if terms.len() == 1 && terms[0] == v && offset == 0 {
            let (base, off) = self.raw_addr_base_offset(v)?;
            let t = base.into_iter().collect();
            return Some((t, off, false));
        }
        terms.sort_unstable();
        Some((terms, offset, false))
    }

    /// The exact singleton raw SRV binding made by `Shader::root_srv_handle`.
    /// A heap handle (even one with a constant index) never qualifies.
    fn metadata_slot(&self, source: V) -> Option<u8> {
        let Op::Call(f, args) = self.op_of(source)? else { return None };
        if self.funcs[*f as usize].name != "dx.op.createHandleFromBinding" {
            return None;
        }
        let [_, V::Const(binding), index, flag] = args[..] else { return None };
        let Const::Aggregate(fields) = &self.consts[binding as usize].1 else { return None };
        let [first, last, space, class] = fields[..] else { return None };
        let (32, slot) = self.int_k(index)? else { return None };
        let slot = u8::try_from(slot).ok()?;
        (matches!(slot, SLOT_TABLES | SLOT_SHIFTS)
            && self.int_k(flag) == Some((1, 0))
            && V::Const(first) == index && first == last
            && self.int_k(V::Const(space)) == Some((32, ROOT_CBV_SPACE.into()))
            && self.int_k(V::Const(class)) == Some((8, 0)))
            .then_some(slot)
    }

    /// [`WIDE`]: ordinary SRVs stay in one block and write-free region. Host
    /// table reads can share a load at their nearest common dominator. Move
    /// only the raw read and address arithmetic. Its extracts and any heap
    /// indices stay in place for `merge`'s uniform/non-uniform separation.
    fn coalesce_raw_loads(&mut self, tables: bool) -> bool {
        let mut repl_extract: FxHashMap<(u32, u32), (V, u32)> = FxHashMap::default();
        let extract_lanes = self.raw_extract_lanes();
        let effects = self.effects();
        let i32_ty = self.int(32);
        let mut def_block = vec![usize::MAX; self.insts.len()];
        let mut def_pos = vec![usize::MAX; self.insts.len()];
        for (b, blk) in self.blocks.iter().enumerate() {
            for &p in &blk.phis {
                def_block[p as usize] = b;
            }
            for (pos, &id) in blk.body.iter().enumerate() {
                def_block[id as usize] = b;
                def_pos[id as usize] = pos;
            }
        }
        struct Candidate {
            block: usize,
            pos: usize,
            inst: u32,
            off: u32,
            width: u32,
            addr: V,
        }

        // None is reserved for immutable tables. Build a dominator tree only
        // if at least one pair actually spans blocks.
        let tree = std::cell::OnceCell::new();
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        enum Address {
            Bytes,
            Clamped2GB,
            Dwords,
        }
        type Key = (Option<(usize, usize)>, V, Vec<V>, Address, u32);
        let mut by_key: BTreeMap<Key, Vec<Candidate>> = BTreeMap::new();
        for (b, blk) in self.blocks.iter().enumerate() {
            let mut region_id = 0usize;
            for (pos, &id) in blk.body.iter().enumerate() {
                if self.class(&effects, id) == Effect::Writes {
                    region_id += 1;
                    continue;
                }
                let Some((f, args, source)) = self.raw_srv_load(id) else {
                    continue;
                };
                let lanes = extract_lanes[id as usize];
                if lanes == 0xff {
                    continue;
                }
                let [_, handle, index, elem_off, mask_v, align_v] = args else {
                    continue;
                };
                if !self.undef_value(*elem_off) || self.int_k(*align_v) != Some((32, 4)) {
                    continue;
                }
                let Some((8, mask_bits)) = self.int_k(*mask_v) else {
                    continue;
                };
                let width = match mask_bits {
                    1 => 1,
                    3 => 2,
                    7 => 3,
                    _ => continue,
                };
                let mut region = Some((b, region_id));
                let (terms, off, address) = if tables
                    && let Some(slot) = self.metadata_slot(source)
                {
                    // t252 is a bounded scratch SRV. t253 is a root SRV, so
                    // prove every dword in the span is in its allocation.
                    // Never peel a possibly wrapping add or distribute a
                    // saturated clamp over offsets (the lanes could alias).
                    if width != 1
                        || lanes != 1
                        || self.low_zero_bits(*index, 6) < 2
                        || (slot == SLOT_SHIFTS
                            && self.u32_upper(*index, 6) > (SLOT_STRIDES_COUNT - 1) * 4)
                    {
                        continue;
                    }
                    let mut terms = Vec::new();
                    let mut off = 0;
                    self.split_byte_address(*index, 6, &mut terms, &mut off);
                    // Two branches can each shift the same clamped slot by
                    // two. Key on the slot itself, rebuilding the shift at
                    // the common dominator. Split (slot + k) << 2 only if
                    // the shift discards no high bits.
                    let mut address = Address::Bytes;
                    if let [term] = terms[..]
                        && let Some(&Op::Bin(Bin::Shl, words, shift)) = self.op_of(term)
                        && self.int_k(shift) == Some((32, 2))
                        && self.u32_upper(words, 6) <= u32::MAX >> 2
                    {
                        let mut extra = 0;
                        terms.clear();
                        self.split_byte_address(words, 6, &mut terms, &mut extra);
                        off += extra * 4;
                        address = Address::Dwords;
                    }
                    terms.sort_unstable();
                    region = None;
                    (terms, off, address)
                } else {
                    let Some((terms, off, clamped)) = self.raw_load_terms_offset(*index) else {
                        continue;
                    };
                    (terms, off, if clamped { Address::Clamped2GB } else { Address::Bytes })
                };
                if !terms.is_empty() && off >= 0x1000_0000 {
                    continue;
                }
                by_key.entry((region, *handle, terms, address, f))
                    .or_default()
                    .push(Candidate { block: b, pos, inst: id, off, width, addr: *index });
            }
        }
        if by_key.is_empty() {
            return false;
        }
        let mut removed = vec![false; self.insts.len()];
        let mut insert_at = vec![Vec::new(); self.blocks.len()];
        for ((region, handle, terms, address, _), mut cands) in by_key {
            if cands.len() < 2 {
                continue;
            }
            cands.sort_by_key(|c| (c.off, c.block, c.pos));
            let mut i = 0;
            while i < cands.len() {
                let min_cand = &cands[i];
                let run_start = min_cand.off;
                let mut run = vec![min_cand];
                let Some(mut cur_end) = run_start.checked_add(4 * min_cand.width) else {
                    break;
                };
                let mut j = i + 1;
                while let Some(c) = cands.get(j) {
                    if region.is_none() && c.off < cur_end {
                        // Repeated scalar metadata read, including the last lane.
                        run.push(c);
                    } else if let Some(end) = c.off.checked_add(4 * c.width)
                        && c.off >= cur_end
                        && (region.is_none() || c.off - cur_end <= 4)
                        && end - run_start <= 16
                    {
                        cur_end = end;
                        run.push(c);
                    } else if c.off >= cur_end || cur_end - run_start >= 16 {
                        break;
                    }
                    j += 1;
                }
                i = if run.len() >= 2 { j } else { i + 1 };
                if run.len() < 2 {
                    continue;
                }
                let total_dwords = (cur_end - run_start) / 4;
                let mut b = min_cand.block;
                let across = run.iter().any(|c| c.block != b);
                let dom = across.then(|| tree.get_or_init(|| self.dominator_tree()));
                if let Some(t) = dom {
                    if run.iter().any(|c| t.number[c.block] == usize::MAX) {
                        continue;
                    }
                    for c in &run {
                        b = t.lca(b, c.block);
                    }
                }
                let first_pos = run.iter().filter(|c| c.block == b).map(|c| c.pos)
                    .min().unwrap_or(self.blocks[b].body.len());
                let available = |v: V| {
                    let V::Inst(id) = v else { return true };
                    let block = def_block[id as usize];
                    if block == b {
                        def_pos[id as usize] < first_pos
                            || (region.is_none() && matches!(self.insts[id as usize].op, Op::Phi(_)))
                    } else {
                        dom.is_none_or(|t| t.dominates(block, b))
                    }
                };
                if !available(handle) || !terms.iter().all(|&t| available(t)) {
                    continue;
                }
                let addr_available = available(min_cand.addr);
                let insertions = &mut insert_at[b];
                let wide_mask = self.i8(((1u32 << total_dwords) - 1) as u8);
                let wide_addr = if addr_available {
                    min_cand.addr
                } else if !terms.is_empty() {
                    let mut acc = terms[0];
                    for &t in &terms[1..] {
                        let add_id = self.insts.len() as u32;
                        self.insts.push(Inst {
                            ty: i32_ty,
                            op: Op::Bin(Bin::Add, acc, t),
                        });
                        insertions.push((first_pos, add_id));
                        acc = V::Inst(add_id);
                    }
                    if address == Address::Dwords {
                        let shift = self.i32(2);
                        let id = self.insts.len() as u32;
                        self.insts.push(Inst {
                            ty: i32_ty,
                            op: Op::Bin(Bin::Shl, acc, shift),
                        });
                        insertions.push((first_pos, id));
                        acc = V::Inst(id);
                    }
                    if min_cand.off != 0 {
                        let off_c = self.i32(min_cand.off);
                        let add_id = self.insts.len() as u32;
                        self.insts.push(Inst {
                            ty: i32_ty,
                            op: Op::Bin(Bin::Add, acc, off_c),
                        });
                        insertions.push((first_pos, add_id));
                        acc = V::Inst(add_id);
                    }
                    if address == Address::Clamped2GB {
                        let sig = self.func_ty(i32_ty, vec![i32_ty; 3]);
                        let V::Func(bin_f) =
                            self.function("dx.op.binary.i32", sig, Some(Attr::ReadNone), false)
                        else {
                            unreachable!()
                        };
                        let k40 = self.i32(40);
                        let k_limit = self.i32(0x7fff_ffc0);
                        let umin_id = self.insts.len() as u32;
                        self.insts.push(Inst {
                            ty: i32_ty,
                            op: Op::Call(bin_f, vec![k40, acc, k_limit]),
                        });
                        insertions.push((first_pos, umin_id));
                        acc = V::Inst(umin_id);
                    }
                    acc
                } else {
                    continue;
                };

                if let Op::Call(_, ref mut args) = self.insts[min_cand.inst as usize].op {
                    args[2] = wide_addr;
                    args[4] = wide_mask;
                }
                if min_cand.block != b || min_cand.pos != first_pos {
                    removed[min_cand.inst as usize] = true;
                    insertions.push((first_pos, min_cand.inst));
                }
                let wide_v = V::Inst(min_cand.inst);
                for c in &run {
                    let lane_base = (c.off - run_start) / 4;
                    if c.inst != min_cand.inst {
                        removed[c.inst as usize] = true;
                    }
                    for k in 0..c.width {
                        let dst_lane = lane_base + k;
                        if !(c.inst == min_cand.inst && dst_lane == k) {
                            repl_extract.insert((c.inst, k), (wide_v, dst_lane));
                        }
                    }
                }
            }
        }
        if repl_extract.is_empty() {
            return false;
        }
        for (b, mut insertions) in insert_at.into_iter().enumerate() {
            if insertions.is_empty() {
                self.blocks[b].body.retain(|&id| !removed[id as usize]);
                continue;
            }
            insertions.sort_by_key(|&(pos, _)| pos);
            let old_body = std::mem::take(&mut self.blocks[b].body);
            let mut new_body = Vec::with_capacity(old_body.len() + insertions.len());
            let mut ins_it = insertions.into_iter().peekable();
            for (pos, id) in old_body.into_iter().enumerate() {
                while let Some(&(ins_pos, ins_id)) = ins_it.peek()
                    && ins_pos == pos
                {
                    new_body.push(ins_id);
                    ins_it.next();
                }
                if !removed[id as usize] {
                    new_body.push(id);
                }
            }
            for (_, ins_id) in ins_it {
                new_body.push(ins_id);
            }
            self.blocks[b].body = new_body;
        }
        for inst in &mut self.insts {
            if let Op::Extract(V::Inst(src), k) = inst.op
                && let Some(&(new_v, new_k)) = repl_extract.get(&(src, k))
            {
                inst.op = Op::Extract(new_v, new_k);
            }
        }
        true
    }

    /// Bits 0..3 mark data extracts. Any status extract or aggregate use
    /// means the entire result must be preserved.
    fn raw_extract_lanes(&self) -> Vec<u8> {
        let mut used_lanes = vec![0u8; self.insts.len()];
        for blk in &self.blocks {
            for &p in &blk.phis {
                for_each_operand(&self.insts[p as usize].op, |v| {
                    if let V::Inst(src) = v {
                        used_lanes[src as usize] = 0xFF;
                    }
                });
            }
            for &id in &blk.body {
                if let Op::Extract(V::Inst(src), lane) = self.insts[id as usize].op {
                    if lane <= 3 {
                        if used_lanes[src as usize] != 0xFF {
                            used_lanes[src as usize] |= 1u8 << lane;
                        }
                    } else {
                        used_lanes[src as usize] = 0xFF;
                    }
                    continue;
                }
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(src) = v {
                        used_lanes[src as usize] = 0xFF;
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(src), _, _)) = blk.term {
                used_lanes[src as usize] = 0xFF;
            }
        }
        used_lanes
    }

    /// Trims unused trailing components from wide `dx.op.rawBufferLoad.{f32,i32}`
    /// calls without ever shifting leading components forward.
    fn narrow_raw_loads(&mut self) {
        let reached = self.reached();
        let used_lanes = self.raw_extract_lanes();
        for b in 0..self.blocks.len() {
            if !reached[b] {
                continue;
            }
            for pos in 0..self.blocks[b].body.len() {
                let id = self.blocks[b].body[pos];
                let lanes = used_lanes[id as usize];
                if lanes == 0 || lanes == 0xFF {
                    continue;
                }
                let Some((_, _, orig_w)) = self.raw_read_args(V::Inst(id)) else {
                    continue;
                };
                let max_lane = 31 - u32::from(lanes).leading_zeros();
                if max_lane + 1 < orig_w {
                    let new_mask = self.i8(((1u32 << (max_lane + 1)) - 1) as u8);
                    if let Op::Call(_, ref mut mut_args) = self.insts[id as usize].op {
                        mut_args[4] = new_mask;
                    }
                }
            }
        }
    }

    /// Contracts single-use, same-block `fmul` + `fadd` (and `fmul` + `fsub`
    /// with a finite constant) into `dx.op.tertiary.f32(FMad)` ONLY for
    /// instructions outside [`Module::strict_fp_insts`].
    fn contract_non_strict_fmad(&mut self) {
        let strict_fp = self.strict_fp_insts();
        let reached = self.reached();
        let mut uses = vec![0u32; self.insts.len()];
        let mut def_block = vec![usize::MAX; self.insts.len()];
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &p in &blk.phis {
                def_block[p as usize] = b;
            }
            for &id in &blk.body {
                def_block[id as usize] = b;
            }
            for &id in blk.phis.iter().chain(&blk.body) {
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v {
                        uses[u as usize] += 1;
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(u), _, _)) = blk.term {
                uses[u as usize] += 1;
            }
        }
        let mut fmad_decl: Option<(u32, V)> = None;
        let num_blocks = self.blocks.len();
        for b in 0..num_blocks {
            if !reached[b] {
                continue;
            }
            for pos in 0..self.blocks[b].body.len() {
                let i = self.blocks[b].body[pos];
                if strict_fp[i as usize]
                    || !matches!(self.types[self.insts[i as usize].ty.0 as usize], TypeDef::Float)
                {
                    continue;
                }
                let fmad_operands = match self.insts[i as usize].op {
                    Op::Bin(Bin::Add, a, b_op) => {
                        let single_mul = |v: V| -> Option<(V, V)> {
                            let V::Inst(mi) = v else { return None };
                            if uses[mi as usize] != 1
                                || def_block[mi as usize] != b
                                || strict_fp[mi as usize]
                            {
                                return None;
                            }
                            match self.insts[mi as usize].op {
                                Op::Bin(Bin::Mul, x, y) => Some((x, y)),
                                _ => None,
                            }
                        };
                        if let Some((x, y)) = single_mul(a) {
                            Some((x, y, b_op))
                        } else if let Some((x, y)) = single_mul(b_op) {
                            Some((x, y, a))
                        } else {
                            None
                        }
                    }
                    Op::Bin(Bin::Sub, a, b_op) => {
                        let single_mul = |v: V| -> Option<(V, V)> {
                            let V::Inst(mi) = v else { return None };
                            if uses[mi as usize] != 1
                                || def_block[mi as usize] != b
                                || strict_fp[mi as usize]
                            {
                                return None;
                            }
                            match self.insts[mi as usize].op {
                                Op::Bin(Bin::Mul, x, y) => Some((x, y)),
                                _ => None,
                            }
                        };
                        if let Some((x, y)) = single_mul(a)
                            && let Some(kb) = self.f32_value(b_op).filter(|v| v.is_finite())
                        {
                            Some((x, y, self.f32((-kb).to_bits())))
                        } else if let Some((x, y)) = single_mul(b_op) {
                            if let Some(kx) = self.f32_value(x).filter(|v| v.is_finite()) {
                                Some((self.f32((-kx).to_bits()), y, a))
                            } else if let Some(ky) = self.f32_value(y).filter(|v| v.is_finite()) {
                                Some((x, self.f32((-ky).to_bits()), a))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                if let Some((x, y, z)) = fmad_operands {
                    let (fmad_fn, k46) = *fmad_decl.get_or_insert_with(|| {
                        let f32t = self.float();
                        let i32t = self.int(32);
                        let sig = self.func_ty(f32t, vec![i32t, f32t, f32t, f32t]);
                        let V::Func(f) =
                            self.function("dx.op.tertiary.f32", sig, Some(Attr::ReadNone), false)
                        else {
                            unreachable!()
                        };
                        (f, self.i32(46))
                    });
                    self.insts[i as usize].op = Op::Call(fmad_fn, vec![k46, x, y, z]);
                }
            }
        }
    }

    /// See [`Usage`]: over the blocks reached from the entry.
    pub(crate) fn usage(&self) -> Usage {
        let mut u = Usage::default();
        let reached = self.reached();
        let wide = |ty: Ty| self.types[ty.0 as usize] == TypeDef::Int(64);
        let mut call_kind = Vec::with_capacity(self.funcs.len());
        let mut annotate_id = None;
        for (idx, f) in self.funcs.iter().enumerate() {
            let full = f.name.as_str();
            if full == "dx.op.annotateHandle" {
                annotate_id = Some(idx as u32);
            }
            let name = full.strip_prefix("dx.op.").unwrap_or(full);
            let kind = if name.starts_with("wave") || name.starts_with("quad") {
                UsageCall::Wave
            } else if name == "createHandleFromHeap" {
                UsageCall::Heap
            } else if name.starts_with("atomic") && name.ends_with(".i64") {
                UsageCall::Atomic64
            } else if name.starts_with("textureLoad") || name.starts_with("bufferLoad") {
                UsageCall::TypedLoad
            } else {
                UsageCall::Other
            };
            call_kind.push(kind);
        }
        // The first field of a handle's annotation: its kind, with the UAV
        // bit; the second: the component type and count.
        let annotation = |h: V| -> Option<(i64, i64)> {
            let target = annotate_id?;
            let V::Inst(a) = h else { return None };
            let Op::Call(f, args) = &self.insts[a as usize].op else {
                return None;
            };
            if *f != target {
                return None;
            }
            let V::Const(props) = *args.get(2)? else {
                return None;
            };
            let Const::Aggregate(fields) = &self.consts[props as usize].1 else {
                return None;
            };
            match (
                &self.consts[fields[0] as usize].1,
                &self.consts[fields[1] as usize].1,
            ) {
                (Const::Int(kind), Const::Int(components)) => Some((*kind, *components)),
                _ => None,
            }
        };
        for (_, blk) in self.blocks.iter().enumerate().filter(|(b, _)| reached[*b]) {
            for &i in blk.phis.iter().chain(&blk.body) {
                let inst = &self.insts[i as usize];
                u.int64 |= wide(inst.ty);
                for_each_operand(&inst.op, |v| u.int64 |= wide(self.type_of(v)));
                let Op::Call(f, args) = &inst.op else {
                    continue;
                };
                match call_kind[*f as usize] {
                    UsageCall::Wave => u.wave_ops = true,
                    UsageCall::Heap => match args.get(2).and_then(|&s| self.int_k(s)) {
                        Some((_, 0)) => u.heap_views = true,
                        _ => u.heap_samplers = true,
                    },
                    UsageCall::Atomic64 => u.atomic64 = true,
                    UsageCall::TypedLoad => {
                        u.typed_uav_loads |= args.get(1).and_then(|&h| annotation(h)).is_none_or(
                            |(kind, components)| kind & 0x1000 != 0 && components >> 8 & 0xff > 1,
                        );
                    }
                    UsageCall::Other => {}
                }
            }
        }
        u
    }

    /// A constant table no remaining load reads leaves the module (the
    /// validator refuses an internal declaration nothing uses). Shared
    /// memory stays declared whether it is read or not.
    fn drop_unused_tables(&mut self) {
        let mut used: Vec<bool> = self.globals.iter().map(|g| g.init.is_none()).collect();
        if used.iter().all(|&u| u) {
            return;
        }
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Global(g) = v {
                        used[g as usize] = true;
                    }
                });
            }
        }
        for md in &self.mds {
            if let MdDef::Value(_, V::Global(g)) = md {
                used[*g as usize] = true;
            }
        }
        if used.iter().all(|&u| u) {
            return;
        }
        let mut new = vec![u32::MAX; used.len()];
        for (next, (old, _)) in used.iter().enumerate().filter(|u| *u.1).enumerate() {
            new[old] = next as u32;
        }
        let mut old = 0;
        self.globals.retain(|_| {
            old += 1;
            used[old - 1]
        });
        let renumber = |v: V| match v {
            V::Global(g) if used[g as usize] => V::Global(new[g as usize]),
            v => v,
        };
        for inst in &mut self.insts {
            map_operands(&mut inst.op, renumber);
        }
        for md in &mut self.mds {
            if let MdDef::Value(_, v) = md {
                *v = renumber(*v);
            }
        }
    }

    /// Declarations no remaining call names leave the module (the validator
    /// refuses an external function nothing uses); the others keep their
    /// order, so `main` stays function 0.
    fn drop_unused_functions(&mut self) {
        let mut used: Vec<bool> = self.funcs.iter().map(|f| f.body).collect();
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                if let Op::Call(f, _) = self.insts[i as usize].op {
                    used[f as usize] = true;
                }
            }
        }
        for md in &self.mds {
            if let MdDef::Value(_, V::Func(f)) = md {
                used[*f as usize] = true;
            }
        }
        if used.iter().all(|&u| u) {
            return;
        }
        let mut new = vec![u32::MAX; used.len()];
        for (next, (old, _)) in used.iter().enumerate().filter(|u| *u.1).enumerate() {
            new[old] = next as u32;
        }
        let mut old = 0;
        self.funcs.retain(|_| {
            old += 1;
            used[old - 1]
        });
        self.func_ids = self
            .funcs
            .iter()
            .enumerate()
            .map(|(i, f)| (f.name.clone(), i as u32))
            .collect();
        // Instructions that left their block keep a stale number: nothing
        // reads them again.
        for inst in &mut self.insts {
            if let Op::Call(f, _) = &mut inst.op
                && used[*f as usize]
            {
                *f = new[*f as usize];
            }
        }
        for md in &mut self.mds {
            if let MdDef::Value(_, V::Func(f)) = md {
                *f = new[*f as usize];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    enum RefKey {
        Bin(u8, V, V),
        Cast(u8, Ty, V),
        Cmp(u8, V, V),
        Select(V, V, V),
        Extract(V, u32),
        Call(u32, Vec<V>),
        Gep(Ty, V, Vec<V>),
        Load(V),
    }

    fn ref_key(insts: &[Inst], types: &[TypeDef], i: u32) -> Option<RefKey> {
        let inst = &insts[i as usize];
        Some(match &inst.op {
            Op::Bin(op, a, b) => {
                let commutes = matches!(op, Bin::Add | Bin::Mul | Bin::And | Bin::Or | Bin::Xor)
                    && matches!(types[inst.ty.0 as usize], TypeDef::Int(_));
                let (a, b) = if commutes && b < a { (*b, *a) } else { (*a, *b) };
                RefKey::Bin(*op as u8, a, b)
            }
            Op::Cast(op, v) => RefKey::Cast(*op as u8, inst.ty, *v),
            Op::Cmp(p, a, b) => RefKey::Cmp(*p, *a, *b),
            Op::Select(c, t, f) => RefKey::Select(*c, *t, *f),
            Op::Extract(a, n) => RefKey::Extract(*a, *n),
            Op::Call(f, args) => RefKey::Call(*f, args.clone()),
            Op::Gep(ty, p, idx) => RefKey::Gep(*ty, *p, idx.clone()),
            Op::Load(p) => RefKey::Load(*p),
            _ => return None,
        })
    }

    #[test]
    fn inst_set_backward_shift_matches_hashmap_across_stress_ops() {
        let types = vec![TypeDef::Int(32), TypeDef::Float, TypeDef::Int(1)];
        let (i32t, f32t, i1t) = (Ty(0), Ty(1), Ty(2));

        // Build a diverse pool of instructions covering all 8 keyable Op variants
        // (including commutative int vs non-commutative float Bin, duplicate Calls/Geps)
        // plus unkeyable Phi/Store.
        let mut insts = Vec::new();
        let vals = [V::Const(0), V::Const(1), V::Const(2), V::Const(3), V::Const(4), V::Const(5)];
        for round in 0..3 {
            for &a in &vals {
                for &b in &vals {
                    // Commutative int Add (reversed on round 1 -> must collide!)
                    let (x, y) = if round == 1 { (b, a) } else { (a, b) };
                    insts.push(Inst { ty: i32t, op: Op::Bin(Bin::Add, x, y) });
                    // Non-commutative float Add (reversed -> must NOT collide when a != b!)
                    insts.push(Inst { ty: f32t, op: Op::Bin(Bin::Add, x, y) });
                    // Non-commutative int Sub
                    insts.push(Inst { ty: i32t, op: Op::Bin(Bin::Sub, x, y) });
                }
            }
            for k in 0..16u32 {
                insts.push(Inst { ty: f32t, op: Op::Cast(Cast::Bitcast, vals[(k % 6) as usize]) });
                insts.push(Inst { ty: i1t, op: Op::Cmp(pred::EQ, vals[(k % 6) as usize], vals[((k + 1) % 6) as usize]) });
                insts.push(Inst { ty: i32t, op: Op::Select(vals[0], vals[(k % 6) as usize], vals[((k + 2) % 6) as usize]) });
                insts.push(Inst { ty: i32t, op: Op::Extract(vals[(k % 6) as usize], k % 4) });
                insts.push(Inst { ty: i32t, op: Op::Call(k % 3, vec![vals[0], vals[(k % 6) as usize], vals[((k + 3) % 6) as usize]]) });
                insts.push(Inst { ty: i32t, op: Op::Gep(i32t, V::Global(0), vec![vals[0], vals[(k % 6) as usize]]) });
                insts.push(Inst { ty: i32t, op: Op::Load(vals[(k % 6) as usize]) });
            }
            insts.push(Inst { ty: i32t, op: Op::Phi(vec![(vals[0], 0)]) });
            insts.push(Inst { ty: i32t, op: Op::Store(vals[0], vals[1]) });
        }

        let mut set = InstSet::default();
        let mut ref_map: HashMap<RefKey, V> = HashMap::new();
        let mut active: Vec<(u64, u32, RefKey)> = Vec::new();
        let mut rng = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };

        for step in 0..2_000 {
            let action = next() % 10;
            if action == 0 && !active.is_empty() && step % 37 == 0 {
                set.clear();
                ref_map.clear();
                active.clear();
                assert_eq!(set.len, 0);
            } else if action < 4 && !active.is_empty() {
                // Remove from arbitrary position to exercise backward-shift across wrap boundaries.
                let pos = (next() as usize) % active.len();
                let (hash, idx, key) = active.swap_remove(pos);
                set.remove(hash, idx);
                let removed = ref_map.remove(&key);
                assert_eq!(removed, Some(V::Inst(idx)));
                assert_eq!(set.len, ref_map.len());
            } else {
                let idx = (next() as usize % insts.len()) as u32;
                let rk = ref_key(&insts, &types, idx);
                match (set.get_or_insert(&insts, &types, idx), rk) {
                    (Lookup::Unkeyable, None) => {}
                    (Lookup::Hit(got), Some(key)) => {
                        assert_eq!(ref_map.get(&key).copied(), Some(got));
                    }
                    (Lookup::Inserted(hash), Some(key)) => {
                        assert!(ref_map.insert(key.clone(), V::Inst(idx)).is_none());
                        active.push((hash, idx, key));
                    }
                    other => panic!("InstSet/HashMap divergence at step {step}: {other:?}"),
                }
                assert_eq!(set.len, ref_map.len());
            }
        }
        // Drain everything in reverse (LIFO dominator-tree pattern).
        while let Some((hash, idx, key)) = active.pop() {
            set.remove(hash, idx);
            assert_eq!(ref_map.remove(&key), Some(V::Inst(idx)));
        }
        assert_eq!(set.len, 0);
        assert!(ref_map.is_empty());
    }

    fn build_random_module(seed: u64) -> Module {
        let mut rng = seed ^ 0x517c_c1b7_2722_0a95;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };

        let mut m = Module::default();
        let void = m.void();
        let i1t = m.int(1);
        let i8t = m.int(8);
        let i32t = m.int(32);
        let f32t = m.float();
        let bind_ty = m.named_struct("dx.types.ResBind", vec![i32t, i32t, i32t, i8t]);
        let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
        let ptr_i8 = m.ptr(i8t);
        let handle_ty = m.named_struct("dx.types.Handle", vec![ptr_i8]);
        let res_ret = m.named_struct("dx.types.ResRet.i32", vec![i32t, i32t, i32t, i32t, i32t]);

        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        let _main = m.function("main", main_ty, None, true);

        let f_bind_ty = m.func_ty(handle_ty, vec![i32t, bind_ty, i32t, i1t]);
        m.ptr(f_bind_ty);
        let f_bind = m.function("dx.op.createHandleFromBinding", f_bind_ty, Some(Attr::ReadNone), false);

        let f_ann_ty = m.func_ty(handle_ty, vec![i32t, handle_ty, props_ty]);
        m.ptr(f_ann_ty);
        let f_ann = m.function("dx.op.annotateHandle", f_ann_ty, Some(Attr::ReadNone), false);

        let f_load_ty = m.func_ty(res_ret, vec![i32t, handle_ty, i32t, i32t, i8t, i32t]);
        m.ptr(f_load_ty);
        let f_load = m.function("dx.op.rawBufferLoad.i32", f_load_ty, Some(Attr::ReadOnly), false);

        let f_store_ty = m.func_ty(void, vec![i32t, handle_ty, i32t, i32t, i32t, i32t, i32t, i32t, i8t, i32t]);
        m.ptr(f_store_ty);
        let f_store = m.function("dx.op.rawBufferStore.i32", f_store_ty, Some(Attr::NoUnwind), false);

        let f_bin_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
        m.ptr(f_bin_ty);
        let f_bin = m.function("dx.op.binary.i32", f_bin_ty, Some(Attr::ReadNone), false);

        let f_wave_ty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(f_wave_ty);
        let f_wave = m.function("dx.op.waveReadLaneFirst.i32", f_wave_ty, Some(Attr::ReadOnly), false);

        // Unused function + unused constant table to exercise DEAD cleanup.
        let f_dead_ty = m.func_ty(i32t, vec![i32t]);
        m.ptr(f_dead_ty);
        let _f_dead = m.function("dx.op.unusedHelper", f_dead_ty, Some(Attr::ReadNone), false);
        let arr_ty = m.array(4, i32t);
        let c0 = m.i32(0);
        let c1 = m.i32(1);
        let c2 = m.i32(2);
        let c3 = m.i32(3);
        let tbl_init = m.aggregate(arr_ty, &[c0, c1, c2, c3]);
        let live_tbl = m.constant_global("live_tbl", tbl_init);
        let _dead_tbl = m.constant_global("dead_tbl", tbl_init);
        let lds = m.global("lds", arr_ty, 3);

        let b_entry = m.new_block();
        let b_then = m.new_block();
        let b_else = m.new_block();
        let b_join = m.new_block();
        let b_loop = m.new_block();
        let b_exit = m.new_block();

        let slot = m.i32(u32::from(SLOT_TABLES));
        let space = m.i32(ROOT_CBV_SPACE);
        let srv_cls = m.i8(0);
        let uav_cls = m.i8(1);
        let bind_srv = m.aggregate(bind_ty, &[slot, slot, space, srv_cls]);
        let bind_uav = m.aggregate(bind_ty, &[c1, c1, space, uav_cls]);
        let c11 = m.i32(11);
        let c16 = m.i32(16);
        let op_bind = m.i32(217);
        let op_ann = m.i32(216);
        let op_load = m.i32(139);
        let op_store = m.i32(140);
        let op_bin = m.i32(40);
        let op_wave = m.i32(118);
        let b_false = m.bool(false);
        let props = m.aggregate(props_ty, &[c11, c0]);
        let h_raw = m.call(b_entry, f_bind, vec![op_bind, bind_srv, slot, b_false]);
        let h_srv = m.call(b_entry, f_ann, vec![op_ann, h_raw, props]);
        let h_uav_raw = m.call(b_entry, f_bind, vec![op_bind, bind_uav, c1, b_false]);
        let h_uav = m.call(b_entry, f_ann, vec![op_ann, h_uav_raw, props]);

        let undef = m.undef(i32t);
        let mask15 = m.i8(15);
        let four = m.i32(4);
        let mut pool: Vec<V> = vec![c0, c1, c2, c3];

        // Entry: fixed loads, ALU, branch facts (And / Cmp).
        for k in 0..8 {
            let off = m.i32(((next() % 4) as u32) * 4);
            let r = m.call(b_entry, f_load, vec![op_load, h_srv, off, undef, mask15, four]);
            let v = m.extract(b_entry, r, (k % 4) as u32);
            pool.push(v);
        }
        let cmp_a = m.cmp(b_entry, pred::IULT, pool[4], pool[5]);
        let cmp_b = m.cmp(b_entry, pred::NE, pool[6], c0);
        let cond = m.bin(b_entry, Bin::And, cmp_a, cmp_b);
        m.terminate(b_entry, Term::CondBr(cond, b_then, b_else));

        // Both branches emit redundant ALU, opposite compares, selects, casts, GEPs, loads, waves.
        let mut branch_out = [c0; 2];
        for (bi, &blk) in [b_then, b_else].iter().enumerate() {
            let mut local = pool.clone();
            for _ in 0..24 {
                let a = local[next() as usize % local.len()];
                let b = local[next() as usize % local.len()];
                let v = match next() % 8 {
                    0 => m.bin(blk, Bin::Add, a, b),
                    1 => m.bin(blk, Bin::Xor, a, b),
                    2 => m.bin(blk, Bin::And, a, b),
                    3 => {
                        let f = m.cast(blk, Cast::Bitcast, a, f32t);
                        m.cast(blk, Cast::Bitcast, f, i32t)
                    }
                    4 => {
                        let c = m.cmp(blk, pred::IUGE, pool[4], pool[5]);
                        m.select(blk, c, a, b)
                    }
                    5 => {
                        let off = m.i32(((next() % 4) as u32) * 4);
                        let r = m.call(blk, f_load, vec![op_load, h_srv, off, undef, mask15, four]);
                        m.extract(blk, r, 0)
                    }
                    6 => m.call(blk, f_bin, vec![op_bin, a, b]),
                    _ => {
                        let p = m.element(blk, live_tbl, c1);
                        m.load(blk, p)
                    }
                };
                local.push(v);
            }
            let last_v = *local.last().unwrap();
            let w1 = m.call(blk, f_wave, vec![op_wave, last_v]);
            let w2 = m.call(blk, f_wave, vec![op_wave, last_v]);
            let sum = m.bin(blk, Bin::Add, w1, w2);
            if bi == 0 && seed.is_multiple_of(2) {
                let p = m.element(blk, lds, c0);
                m.store(blk, p, sum);
            }
            branch_out[bi] = sum;
            m.terminate(blk, Term::Br(b_join));
        }

        // Duplicate phis in join block -> REUSE deduplicates them.
        let p1 = m.phi(b_join, i32t);
        let p2 = m.phi(b_join, i32t);
        m.set_phi(p1, vec![(branch_out[0], b_then), (branch_out[1], b_else)]);
        m.set_phi(p2, vec![(branch_out[1], b_else), (branch_out[0], b_then)]);
        let joined = m.bin(b_join, Bin::Add, p1, p2);
        // Constant branch on some seeds to exercise prune().
        if seed.is_multiple_of(3) {
            let always = m.bool(true);
            m.terminate(b_join, Term::CondBr(always, b_loop, b_exit));
        } else {
            m.terminate(b_join, Term::Br(b_loop));
        }

        // Loop with induction phi + invariant table read.
        let l_phi = m.phi(b_loop, i32t);
        let inv_r = m.call(b_loop, f_load, vec![op_load, h_srv, c0, undef, mask15, four]);
        let inv_v = m.extract(b_loop, inv_r, 0);
        let l_next = m.bin(b_loop, Bin::Add, l_phi, inv_v);
        let l_cmp = m.cmp(b_loop, pred::IULT, l_next, c16);
        m.set_phi(l_phi, vec![(joined, b_join), (l_next, b_loop)]);
        m.terminate(b_loop, Term::CondBr(l_cmp, b_loop, b_exit));

        let exit_phi = m.phi(b_exit, i32t);
        if seed.is_multiple_of(3) {
            m.set_phi(exit_phi, vec![(joined, b_join), (l_next, b_loop)]);
        } else {
            m.set_phi(exit_phi, vec![(l_next, b_loop)]);
        }
        m.call(
            b_exit,
            f_store,
            vec![op_store, h_uav, c0, undef, exit_phi, exit_phi, exit_phi, exit_phi, mask15, four],
        );
        m.terminate(b_exit, Term::Ret);
        m
    }

    #[test]
    fn optimise_usage_and_write_are_deterministic_across_random_modules() {
        for seed in 0..50u64 {
            let mut m1 = build_random_module(seed);
            let mut m2 = build_random_module(seed);
            m1.optimise(ALL);
            m2.optimise(ALL);
            assert_eq!(m1.usage(), m2.usage());
            m1.single_latches();
            m2.single_latches();
            let b1 = m1.write();
            let b2 = m2.write();
            assert_eq!(b1, b2, "non-deterministic output on seed {seed}");
            assert!(b1.starts_with(b"BC\xC0\xDE"));
            // Unused helper function & unused constant table must be dropped.
            assert!(!m1.funcs.iter().any(|f| f.name == "dx.op.unusedHelper"));
            assert!(!m1.globals.iter().any(|g| g.name == "dead_tbl"));
        }
    }

    #[test]
    #[ignore = "release microbenchmark"]
    fn benchmark_bitcode_opt_and_write() {
        use std::hint::black_box;
        use std::time::Instant;

        // 1) Print combined digest of 50 seeded modules (for cross-branch bit-exact checks).
        let mut digest = blake3::Hasher::new();
        for seed in 0..50u64 {
            let mut m = build_random_module(seed);
            m.optimise(ALL);
            let u = m.usage();
            m.single_latches();
            let bytes = m.write();
            digest.update(&[
                u8::from(u.wave_ops),
                u8::from(u.int64),
                u8::from(u.typed_uav_loads),
                u8::from(u.heap_views),
                u8::from(u.heap_samplers),
                u8::from(u.atomic64),
            ]);
            digest.update(&(bytes.len() as u64).to_le_bytes());
            digest.update(&bytes);
        }
        println!("50-module blake3={}", digest.finalize().to_hex());

        // 2) Benchmark building + optimising + writing 2,000 complex modules.
        let t0 = Instant::now();
        let mut total_bytes = 0usize;
        for seed in 0..2_000u64 {
            let mut m = build_random_module(seed);
            m.optimise(ALL);
            let _ = black_box(m.usage());
            m.single_latches();
            total_bytes += black_box(m.write()).len();
        }
        let elapsed_mod = t0.elapsed();

        // 3) Benchmark large single-shader lowering + opt + write (200 shaders × 400 loop steps).
        let mut big_digest = blake3::Hasher::new();
        let t1 = Instant::now();
        let mut big_bytes = 0usize;
        for k in 0..200u32 {
            let mut s = crate::emit::shader::Shader::new(false);
            s.threads = Some([64, 1, 1]);
            let b = s.entry;
            let h_srv = s.root_srv_handle(0);
            let h_uav = s.root_uav_handle(1);
            let undef = s.m.undef(s.t.i32);
            let mask = s.m.i8(15);
            let four = s.m.i32(4);
            let mut acc = s.m.i32(k);
            for step in 0..400u32 {
                let off = s.m.i32((step % 32) * 4);
                let r = s.op(b, "rawBufferLoad.i32", Attr::ReadOnly, s.t.res_ret, 139, &[h_srv, off, undef, mask, four]);
                let v0 = s.m.extract(b, r, 0);
                let v1 = s.m.extract(b, r, 1);
                let m0 = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[v0, v1]);
                let m1 = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[v0, v1]);
                let sum = s.m.bin(b, Bin::Add, m0, m1);
                acc = s.m.bin(b, Bin::Xor, acc, sum);
            }
            let out_off = s.m.i32(0);
            s.op(b, "rawBufferStore.i32", Attr::NoUnwind, s.t.void, 140, &[h_uav, out_off, undef, acc, acc, acc, acc, mask, four]);
            s.m.terminate(b, Term::Ret);
            let dxil = black_box(s.finish());
            if k < 4 {
                big_digest.update(&dxil);
            }
            big_bytes += dxil.len();
        }
        let elapsed_big = t1.elapsed();
        println!("large-shader blake3={}", big_digest.finalize().to_hex());

        println!(
            "2000 complex modules (build+opt+usage+write): {:.2}ms ({total_bytes} bytes)",
            elapsed_mod.as_secs_f64() * 1e3
        );
        println!(
            "200 large shaders (Shader::op+opt+write+md5): {:.2}ms ({big_bytes} bytes)",
            elapsed_big.as_secs_f64() * 1e3
        );
    }

    /// Two equal indices, one for a handle marked non-uniform and one for a handle that is
    /// not (when `second_non_uniform` is false): the index arguments of the two handles after
    /// [`REUSE`].
    fn handle_indices(second_non_uniform: bool) -> (V, V) {
        let mut m = Module::default();
        let (i32t, void) = (m.int(32), m.void());
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let tid_ty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(tid_ty);
        let tid = m.function("dx.op.threadIdInGroup.i32", tid_ty, Some(Attr::ReadNone), false);
        let bool_t = m.int(1);
        let heap_ty = m.func_ty(i32t, vec![i32t, i32t, bool_t, bool_t]);
        m.ptr(heap_ty);
        let heap = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadNone), false);
        let sink_ty = m.func_ty(void, vec![i32t, i32t, i32t]);
        m.ptr(sink_ty);
        let sink = m.function("dx.op.sink", sink_ty, Some(Attr::NoUnwind), false);
        let b = m.new_block();
        let (k95, k0, k1, k218) = (m.i32(95), m.i32(0), m.i32(1), m.i32(218));
        let (no, yes) = (m.bool(false), m.bool(true));
        let lane = m.call(b, tid, vec![k95, k0]);
        let a = m.bin(b, Bin::Add, lane, k1);
        let first = m.call(b, heap, vec![k218, a, no, yes]);
        let again = m.bin(b, Bin::Add, lane, k1);
        let flag = m.bool(second_non_uniform);
        let second = m.call(b, heap, vec![k218, again, no, flag]);
        m.call(b, sink, vec![k0, first, second]);
        m.terminate(b, Term::Ret);
        m.optimise(REUSE);
        let index = |m: &Module, h: V| {
            let V::Inst(i) = h else { panic!() };
            let Op::Call(_, args) = &m.insts[i as usize].op else { panic!() };
            args[1]
        };
        (index(&m, first), index(&m, second))
    }

    /// The index of each of three heap handles made from one value computed three times, the
    /// handles' non-uniform marks `flags`, after [`REUSE`].
    fn three_handle_indices(flags: [bool; 3]) -> [V; 3] {
        let mut m = Module::default();
        let (i32t, void) = (m.int(32), m.void());
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let tid_ty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(tid_ty);
        let tid = m.function("dx.op.threadIdInGroup.i32", tid_ty, Some(Attr::ReadNone), false);
        let bool_t = m.int(1);
        let heap_ty = m.func_ty(i32t, vec![i32t, i32t, bool_t, bool_t]);
        m.ptr(heap_ty);
        let heap = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadNone), false);
        let sink_ty = m.func_ty(void, vec![i32t, i32t, i32t, i32t]);
        m.ptr(sink_ty);
        let sink = m.function("dx.op.sink", sink_ty, Some(Attr::NoUnwind), false);
        let b = m.new_block();
        let (k95, k0, k1, k218) = (m.i32(95), m.i32(0), m.i32(1), m.i32(218));
        let no = m.bool(false);
        let lane = m.call(b, tid, vec![k95, k0]);
        let mut handles = Vec::new();
        for flag in flags {
            let index = m.bin(b, Bin::Add, lane, k1);
            let flag = m.bool(flag);
            handles.push(m.call(b, heap, vec![k218, index, no, flag]));
        }
        m.call(b, sink, vec![k0, handles[0], handles[1], handles[2]]);
        m.terminate(b, Term::Ret);
        m.optimise(REUSE);
        let index = |m: &Module, h: V| {
            let V::Inst(i) = h else { panic!() };
            let Op::Call(_, args) = &m.insts[i as usize].op else { panic!() };
            args[1]
        };
        [index(&m, handles[0]), index(&m, handles[1]), index(&m, handles[2])]
    }

    #[test]
    fn indices_of_one_kind_still_merge_after_one_of_the_other_kind() {
        // Uniform, then two non-uniform: the two non-uniform indices are one value, apart from
        // the uniform one (not one value each).
        let [u, n1, n2] = three_handle_indices([false, true, true]);
        assert_ne!(u, n1);
        assert_eq!(n1, n2);
        // The other way round.
        let [n, u1, u2] = three_handle_indices([true, false, false]);
        assert_ne!(n, u1);
        assert_eq!(u1, u2);
        // All of one kind: one value.
        let [a, b, c] = three_handle_indices([true, true, true]);
        assert!(a == b && b == c);
    }

    #[test]
    fn the_index_of_a_non_uniform_heap_handle_is_kept_apart_from_an_equal_uniform_one() {
        // A size query's handle and the loads' handle of one buffer (amdxc64 crash).
        let (a, b) = handle_indices(false);
        assert_ne!(a, b);
        // Of one kind: merged as before.
        let (a, b) = handle_indices(true);
        assert_eq!(a, b);
    }

    #[test]
    fn range_folding_drops_redundant_umin_clamps_and_keeps_tight_or_overflowing_ones() {
        let mut m = Module::default();
        let (i32t, void) = (m.int(32), m.void());
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let tid_ty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(tid_ty);
        let tid = m.function("dx.op.threadIdInGroup.i32", tid_ty, Some(Attr::ReadNone), false);
        let bin_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
        m.ptr(bin_ty);
        let bin = m.function("dx.op.binary.i32", bin_ty, Some(Attr::ReadNone), false);
        let sink_ty = m.func_ty(void, vec![i32t, i32t, i32t, i32t]);
        m.ptr(sink_ty);
        let sink = m.function("dx.op.sink", sink_ty, Some(Attr::NoUnwind), false);

        let b = m.new_block();
        let (k95, k0, k2, k5, k40) = (m.i32(95), m.i32(0), m.i32(2), m.i32(5), m.i32(40));
        let clamp = m.i32(0x7fff_ffc0);
        let tight = m.i32(0x1000);
        let k16 = m.i32(16);
        let x = m.call(b, tid, vec![k95, k0]);

        // `(x >> 5) << 2` is <= 0x1fff_fffc < 0x7fff_ffc0: outer clamp folds away.
        let shr = m.bin(b, Bin::LShr, x, k5);
        let shl = m.bin(b, Bin::Shl, shr, k2);
        let redundant = m.call(b, bin, vec![k40, shl, clamp]);

        // Same value clamped to a tighter bound (0x1000): must stay.
        let kept_tight = m.call(b, bin, vec![k40, shl, tight]);

        // `(x >> 5) << 2 + 16 < (x >> 5) << 2` cannot overflow u32: select folds to sum.
        let sum = m.bin(b, Bin::Add, shl, k16);
        let wrapped = m.cmp(b, pred::IULT, sum, shl);
        let non_wrapping = m.select(b, wrapped, clamp, sum);

        // Unbounded `x + 16` can wrap: clamp must stay.
        let raw_sum = m.bin(b, Bin::Add, x, k16);
        let kept_wrap = m.call(b, bin, vec![k40, raw_sum, clamp]);

        let sink_call = m.call(b, sink, vec![redundant, kept_tight, non_wrapping, kept_wrap]);
        m.terminate(b, Term::Ret);
        m.optimise(FOLD | REUSE);

        let V::Inst(si) = sink_call else { panic!() };
        let Op::Call(_, args) = &m.insts[si as usize].op else {
            panic!()
        };
        assert_eq!(args[0], shl, "redundant 0x7fffffc0 clamp should fold away");
        assert_eq!(args[1], kept_tight, "tighter clamp must remain");
        assert_eq!(args[2], sum, "provably non-wrapping addition guard should fold away");
        assert_eq!(args[3], kept_wrap, "unbounded clamp must remain");
    }

    #[test]
    fn sibling_branch_duplicates_hoist_to_common_dominator_and_cascade() {
        let mut m = Module::default();
        let (i32t, i1t, void) = (m.int(32), m.int(1), m.void());
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let tid_ty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(tid_ty);
        let tid = m.function("dx.op.threadIdInGroup.i32", tid_ty, Some(Attr::ReadNone), false);
        let sink_ty = m.func_ty(void, vec![i32t]);
        m.ptr(sink_ty);
        let sink = m.function("dx.op.sink", sink_ty, Some(Attr::NoUnwind), false);

        let entry = m.new_block();
        let left = m.new_block();
        let right = m.new_block();
        let join = m.new_block();

        let (k95, k0, k1, k5, k2) = (m.i32(95), m.i32(0), m.i32(1), m.i32(5), m.i32(2));
        let x = m.call(entry, tid, vec![k95, k0]);
        let bit = m.bin(entry, Bin::And, x, k1);
        let cond = m.cmp(entry, pred::NE, bit, k0);
        m.terminate(entry, Term::CondBr(cond, left, right));

        // Identical two-step expression in both sibling branches.
        let l1 = m.bin(left, Bin::LShr, x, k5);
        let l2 = m.bin(left, Bin::Shl, l1, k2);
        m.terminate(left, Term::Br(join));

        let r1 = m.bin(right, Bin::LShr, x, k5);
        let r2 = m.bin(right, Bin::Shl, r1, k2);
        m.terminate(right, Term::Br(join));

        let phi = m.phi(join, i32t);
        m.set_phi(phi, vec![(l2, left), (r2, right)]);
        m.call(join, sink, vec![phi]);
        m.terminate(join, Term::Ret);
        let _ = i1t;

        m.optimise(DEAD | FOLD | REUSE | FIXED);

        // Both steps should cascade-hoist into `entry` and collapse the phi.
        assert!(m.blocks[left].body.is_empty(), "left body should be empty");
        assert!(m.blocks[right].body.is_empty(), "right body should be empty");
        assert!(m.blocks[join].phis.is_empty(), "collapsed phi should be removed");
    }

    use crate::emit::shader::Shader;

    fn metadata_word(s: &mut Shader, b: usize, slot: u8, byte: V) -> V {
        let h = s.root_srv_handle(slot);
        let ret = s.m.named_struct("dx.types.ResRet.i32", vec![s.t.i32; 5]);
        let args = [h, byte, s.m.undef(s.t.i32), s.m.i8(1), s.m.i32(4)];
        let load = s.op(b, "rawBufferLoad.i32", Attr::ReadOnly, ret, 139, &args);
        s.m.extract(b, load, 0)
    }

    fn raw_loads(m: &Module) -> Vec<(usize, V, u32)> {
        let mut loads = Vec::new();
        for (b, blk) in m.blocks.iter().enumerate() {
            for &i in &blk.body {
                if let Some((_, args, _)) = m.raw_srv_load(i) {
                    loads.push((b, args[2], m.int_k(args[4]).unwrap().1 as u32));
                }
            }
        }
        loads
    }

    #[test]
    fn immutable_table_words_cross_writes_and_keep_their_lanes() {
        for slot in [SLOT_TABLES, SLOT_SHIFTS] {
            for n in 2..=4 {
                let mut s = Shader::new(false);
                let b = s.entry;
                let (start, end) = (s.m.i32(16), s.m.i32(16 + (n - 1) * 4));
                let high = metadata_word(&mut s, b, slot, end);
                let uav = s.root_uav_handle(0);
                let args = [uav, start, s.m.undef(s.t.i32), high, high, high, high, s.m.i8(15), s.m.i32(4)];
                s.op(b, "rawBufferStore.i32", Attr::NoUnwind, s.t.void, 140, &args);
                let low = metadata_word(&mut s, b, slot, start);
                s.op(b, "rawBufferStore.i32", Attr::NoUnwind, s.t.void, 140, &args);
                let again = metadata_word(&mut s, b, slot, end);
                s.m.terminate(b, Term::Ret);
                s.m.optimise(FOLD);
                assert!(!s.m.coalesce_raw_loads(false), "local WIDE stops at the store");
                assert!(s.m.coalesce_raw_loads(true));
                s.m.narrow_raw_loads();
                assert_eq!(raw_loads(&s.m), [(b, start, (1 << n) - 1)]);
                let Some(&Op::Extract(load, 0)) = s.m.op_of(low) else { panic!() };
                for word in [high, again] {
                    assert!(matches!(s.m.op_of(word), Some(&Op::Extract(r, k)) if r == load && k == n - 1));
                }
            }
        }
    }

    #[test]
    fn table_read_hoists_but_heap_indices_of_different_kinds_stay_apart() {
        let mut s = Shader::new(false);
        let (entry, a, b) = (s.entry, s.m.new_block(), s.m.new_block());
        let (zero, two, four, eight) = (s.m.i32(0), s.m.i32(2), s.m.i32(4), s.m.i32(8));
        let x = s.op(entry, "threadId.i32", Attr::ReadNone, s.t.i32, 93, &[zero]);
        let mask = s.m.i32(255);
        let small = s.m.bin(entry, Bin::And, x, mask);
        let base = s.m.bin(entry, Bin::Shl, small, two);
        let cond = s.m.cmp(entry, pred::NE, x, zero);
        s.m.terminate(entry, Term::CondBr(cond, a, b));
        let lo = s.m.bin(a, Bin::Add, base, four);
        let hi = s.m.bin(b, Bin::Add, base, eight);
        let i = metadata_word(&mut s, a, SLOT_TABLES, lo);
        let j = metadata_word(&mut s, a, SLOT_TABLES, lo);
        metadata_word(&mut s, b, SLOT_TABLES, hi);
        let no = s.m.bool(false);
        let yes = s.m.bool(true);
        let h1 = s.op(a, "createHandleFromHeap", Attr::ReadNone, s.t.handle, 218, &[i, no, no]);
        let h2 = s.op(a, "createHandleFromHeap", Attr::ReadNone, s.t.handle, 218, &[j, no, yes]);
        s.m.terminate(a, Term::Ret);
        s.m.terminate(b, Term::Ret);
        s.m.optimise(FOLD);
        assert!(s.m.coalesce_raw_loads(true));
        s.m.optimise(FOLD | FIXED | REUSE);
        let loads = raw_loads(&s.m);
        assert_eq!(loads.len(), 1);
        assert_eq!((loads[0].0, loads[0].2), (entry, 3));
        let Some(&Op::Bin(Bin::Add, shifted, k)) = s.m.op_of(loads[0].1) else { panic!() };
        assert_eq!(k, four);
        assert!(matches!(s.m.op_of(shifted), Some(&Op::Bin(Bin::Shl, x, y)) if x == small && y == two));
        let index = |h| match s.m.op_of(h) {
            Some(Op::Call(_, args)) => args[1],
            _ => panic!(),
        };
        assert_ne!(index(h1), index(h2));
        assert!(matches!(s.m.op_of(index(h1)), Some(Op::Extract(_, 0))));
        assert!(matches!(s.m.op_of(index(h2)), Some(Op::Extract(_, 0))));
    }

    #[test]
    fn shifted_slot_addresses_share_a_bounded_load_across_branches() {
        let mut s = Shader::new(false);
        let (entry, a, b) = (s.entry, s.m.new_block(), s.m.new_block());
        let (zero, one, two) = (s.m.i32(0), s.m.i32(1), s.m.i32(2));
        let x = s.op(entry, "threadId.i32", Attr::ReadNone, s.t.i32, 93, &[zero]);
        let bound = s.m.i32(SLOT_STRIDES_COUNT - 2);
        let slot = s.op(entry, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[x, bound]);
        let cond = s.m.cmp(entry, pred::NE, x, zero);
        s.m.terminate(entry, Term::CondBr(cond, a, b));
        for block in [a, b] {
            let byte = s.m.bin(block, Bin::Shl, slot, two);
            metadata_word(&mut s, block, SLOT_SHIFTS, byte);
        }
        let next = s.m.bin(b, Bin::Add, slot, one);
        let byte = s.m.bin(b, Bin::Shl, next, two);
        let high = metadata_word(&mut s, b, SLOT_SHIFTS, byte);
        s.m.terminate(a, Term::Ret);
        s.m.terminate(b, Term::Ret);
        s.m.optimise(FOLD);
        assert!(s.m.coalesce_raw_loads(true));
        let loads = raw_loads(&s.m);
        assert_eq!(loads.len(), 1);
        assert_eq!((loads[0].0, loads[0].2), (entry, 3));
        assert!(matches!(s.m.op_of(loads[0].1), Some(&Op::Bin(Bin::Shl, x, y)) if x == slot && y == two));
        assert!(matches!(s.m.op_of(high), Some(Op::Extract(_, 1))));
    }

    #[test]
    fn table_coalescing_rejects_misalignment_status_oob_and_other_srvs() {
        let last = 4 * (SLOT_STRIDES_COUNT - 1);
        for (slot, first, next, status) in [
            (SLOT_TABLES, 0, 6, false),
            (SLOT_TABLES, 2, 6, false),
            (SLOT_TABLES, 0, 16, false),
            (SLOT_SHIFTS, last, last + 4, false),
            (SLOT_TABLES, 0, 4, true),
            (0, 0, 4, false),
        ] {
            let mut s = Shader::new(false);
            let b = s.entry;
            let (lo, hi) = (s.m.i32(first), s.m.i32(next));
            let v = metadata_word(&mut s, b, slot, lo);
            if status {
                let Some(&Op::Extract(load, 0)) = s.m.op_of(v) else { panic!() };
                s.m.extract(b, load, 4);
            }
            s.op(b, "barrier", Attr::NoUnwind, s.t.void, 80, &[lo]);
            metadata_word(&mut s, b, slot, hi);
            s.m.terminate(b, Term::Ret);
            s.m.optimise(FOLD);
            assert!(!s.m.coalesce_raw_loads(true));
            assert_eq!(raw_loads(&s.m).len(), 2);
        }
    }

    #[test]
    fn fast_fp_saturate_fold_declares_unary_f32_without_out_of_bounds_effect_lookup() {
        let mut m = Module::default();
        m.set_fast_fp(true);
        let i32t = m.int(32);
        let f32t = m.float();
        let void = m.void();
        let entry_ty = m.func_ty(void, vec![]);
        m.function("main", entry_ty, None, true);
        let tid_ty = m.func_ty(i32t, vec![i32t, i32t]);
        let tid = m.function("dx.op.threadId.i32", tid_ty, Some(Attr::ReadNone), false);
        let bin_ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
        let bin_f32 = m.function("dx.op.binary.f32", bin_ty, Some(Attr::ReadNone), false);
        let sink_ty = m.func_ty(void, vec![f32t]);
        let sink = m.function("sink", sink_ty, Some(Attr::NoUnwind), false);

        let b = m.new_block();
        let (k93, k0, k35, k36) = (m.i32(93), m.i32(0), m.i32(35), m.i32(36));
        let (f0, f1) = (m.f32(0.0f32.to_bits()), m.f32(1.0f32.to_bits()));
        let raw = m.call(b, tid, vec![k93, k0]);
        let x = m.cast(b, Cast::Bitcast, raw, f32t);
        let hi = m.call(b, bin_f32, vec![k35, x, f0]);
        let sat = m.call(b, bin_f32, vec![k36, hi, f1]);
        m.call(b, sink, vec![sat]);
        m.terminate(b, Term::Ret);

        // `dx.op.unary.f32` is NOT pre-declared; folding FMin(FMax(x, 0.0), 1.0)
        // must append it and classify it without panicking on `effects`.
        m.optimise(ALL);
        assert!(m.funcs.iter().any(|f| f.name == "dx.op.unary.f32"));
    }
}
