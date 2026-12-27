//! What the bytecode compiler needs to know about a function's locals: which reads are the last
//! ones, so that they can move the value out instead of copying it, and which locals are other
//! names for the same value.
//!
//! Every local has one definition in the IR, so this is one walk over each function, from its
//! end to its start. It has to agree with `compile.rs` on when things are read: an operand that is
//! just a local isn't read where it is written, but when the instruction that needs it runs.

use milo_ir::{BlockId, CaptureSource, IrExpr, IrExprKind, IrPat, IrStmt, CTOR_CONS};
use milo_syntax::hash::{HashMap, HashSet};

/// Literal lists longer than this are built element by element (see `long_list`).
const LONG_LIST: usize = 8;

/// The elements of `[a, b, …]` and what comes after them, if there are many. Such a list is one
/// `Cons` inside the other, so going through it like any other expression would take a stack frame
/// and a register for each element.
pub(crate) fn long_list(e: &IrExpr) -> Option<(Vec<&IrExpr>, &IrExpr)> {
    let mut items = Vec::new();
    let mut rest = e;
    while let IrExprKind::MakeCtor { ctor_id: CTOR_CONS, args } = &rest.kind {
        let [head, tail] = &args[..] else { break };
        items.push(head);
        rest = tail;
    }
    (items.len() > LONG_LIST).then_some((items, rest))
}

/// The parts of the tuple that a `case` takes apart at once. Then there is no need to make it.
pub(crate) fn split_scrutinee<'a>(scrutinee: &'a IrExpr, mut patterns: impl Iterator<Item = &'a IrPat>, pass_through: bool) -> Option<&'a [IrExpr]> {
    fn takes_apart(p: &IrPat, n: usize) -> bool {
        match p {
            IrPat::Wild => true,
            IrPat::Tuple(ps) => ps.len() == n,
            IrPat::Or(ps) => ps.iter().all(|p| takes_apart(p, n)),
            _ => false,
        }
    }
    let IrExprKind::Tuple(items) = &scrutinee.kind else { return None };
    (!pass_through && patterns.all(|p| takes_apart(p, items.len()))).then_some(items)
}

/// The local that a pattern puts its whole value in, if it does.
pub(crate) fn binder(p: &IrPat) -> Option<u16> {
    match p {
        IrPat::Bind(s) | IrPat::As { slot: s, .. } => Some(*s),
        IrPat::TypeTest { pat, .. } => binder(pat),
        _ => None,
    }
}

/// How many locals `e` uses: one more than the highest.
pub(crate) fn count_locals(e: &IrExpr) -> u32 {
    let mut most = 0;
    each_local(e, &mut |s, _| most = most.max(s as u32 + 1));
    most
}

/// Calls `f` with every local in `e`, and whether it is defined there rather than read.
fn each_local(e: &IrExpr, f: &mut dyn FnMut(u16, bool)) {
    fn in_pat(p: &IrPat, f: &mut dyn FnMut(u16, bool)) {
        match p {
            IrPat::Bind(s) => f(*s, true),
            IrPat::As { pat, slot } => {
                f(*slot, true);
                in_pat(pat, f);
            }
            IrPat::Tuple(ps) | IrPat::Ctor { args: ps, .. } | IrPat::Or(ps) => ps.iter().for_each(|p| in_pat(p, f)),
            IrPat::TypeTest { pat, .. } => in_pat(pat, f),
            IrPat::Module(fields) => fields.iter().for_each(|x| f(x.slot, true)),
            _ => {}
        }
    }
    match &e.kind {
        IrExprKind::Local(s) => f(*s, false),
        IrExprKind::MakeClosure { captures, .. } => {
            for c in captures {
                if let CaptureSource::Local(s) = c {
                    f(*s, false);
                }
            }
        }
        IrExprKind::Block { stmts, .. } => {
            for s in stmts {
                if let IrStmt::StoreLocal { slot, .. } = s {
                    f(*slot, true);
                }
            }
        }
        IrExprKind::For { pat, .. } => in_pat(pat, f),
        IrExprKind::Loop { slot, .. } => f(*slot, true),
        IrExprKind::Case { branches, .. } => branches.iter().for_each(|b| in_pat(&b.pat, f)),
        _ => {}
    }
    if let Some((items, rest)) = long_list(e) {
        items.into_iter().for_each(|x| each_local(x, f));
        return each_local(rest, f);
    }
    e.for_each_child(&mut |x| each_local(x, f));
}

/// A set of locals.
#[derive(Debug, Clone, Default, PartialEq)]
struct Locals(Vec<u64>);

impl Locals {
    fn has(&self, s: u32) -> bool {
        self.0.get(s as usize / 64).is_some_and(|w| w >> (s % 64) & 1 == 1)
    }

    fn add(&mut self, s: u32) {
        let word = s as usize / 64;
        if self.0.len() <= word {
            self.0.resize(word + 1, 0);
        }
        self.0[word] |= 1 << (s % 64);
    }

    fn remove(&mut self, s: u32) {
        if let Some(w) = self.0.get_mut(s as usize / 64) {
            *w &= !(1 << (s % 64));
        }
    }

    fn add_all(&mut self, other: &Locals) {
        if self.0.len() < other.0.len() {
            self.0.resize(other.0.len(), 0);
        }
        self.0.iter_mut().zip(&other.0).for_each(|(a, b)| *a |= b);
    }
}

/// Which expression something is about.
type At = *const IrExpr;

#[derive(Debug, Default)]
pub(crate) struct Uses {
    /// Reads of a local after which nobody reads it.
    last: HashSet<At>,
    /// The same for the captures of a new closure, by position.
    last_captures: HashSet<(At, usize)>,
    /// Locals that are another name for the value in an earlier one.
    same: HashMap<u32, u32>,
    scrutinees: HashMap<At, Vec<u32>>,
    /// What is read from the start of each branch on.
    live: HashMap<At, Locals>,
    /// The locals of the program, and the ones added for scrutinees.
    pub(crate) locals: u32,
}

impl Uses {
    pub(crate) fn find(body: &IrExpr, locals: u32) -> Uses {
        let mut w = Walk { uses: Uses { locals, ..Uses::default() }, exits: Vec::new(), keep: 0 };
        w.expr(body, &mut Locals::default());
        w.uses
    }

    pub(crate) fn is_last(&self, e: &IrExpr) -> bool {
        self.last.contains(&(e as At))
    }

    pub(crate) fn is_last_capture(&self, closure: &IrExpr, i: usize) -> bool {
        self.last_captures.contains(&(closure as At, i))
    }

    /// The locals with the parts of the scrutinee of a `case`, or the element of a `for`.
    pub(crate) fn scrutinees(&self, e: &IrExpr) -> &[u32] {
        &self.scrutinees[&(e as At)]
    }

    /// The local that holds the value of `slot`.
    pub(crate) fn home(&self, slot: u16) -> u32 {
        self.same.get(&(slot as u32)).copied().unwrap_or(slot as u32)
    }

    /// Whether nobody reads `local` from the start of `branch` on.
    pub(crate) fn is_dead(&self, branch: &IrExpr, local: u32) -> bool {
        self.live.get(&(branch as At)).is_some_and(|l| !l.has(local))
    }

    fn new_local(&mut self) -> u32 {
        self.locals += 1;
        self.locals - 1
    }
}

struct Walk {
    uses: Uses,
    /// What is read after each open block.
    exits: Vec<(BlockId, Locals)>,
    /// In a pattern, every read copies: the value may still be needed for the next branch.
    keep: u32,
}

impl Walk {
    /// Goes through `e`. `live` has the locals that are read after it, and then the ones that are
    /// read from its start on.
    fn expr(&mut self, e: &IrExpr, live: &mut Locals) {
        if let Some((items, rest)) = long_list(e) {
            self.expr(rest, live);
            return items.into_iter().rev().for_each(|x| self.expr(x, live));
        }
        match &e.kind {
            IrExprKind::Local(s) => {
                let s = self.uses.home(*s);
                if !live.has(s) && self.keep == 0 {
                    self.uses.last.insert(e);
                }
                live.add(s);
            }
            IrExprKind::MakeClosure { captures, .. } => {
                for (i, c) in captures.iter().enumerate().rev() {
                    let CaptureSource::Local(s) = c else { continue };
                    let s = self.uses.home(*s);
                    if !live.has(s) && self.keep == 0 {
                        self.uses.last_captures.insert((e, i));
                    }
                    live.add(s);
                }
            }
            IrExprKind::MakeCtor { args, .. } | IrExprKind::Tuple(args) if args.len() <= 2 => self.operands(args, live),
            IrExprKind::MakeCtor { args, .. } | IrExprKind::Tuple(args) | IrExprKind::ConcatAll(args) => self.in_order(args, live),
            IrExprKind::MakeModule(fields) => fields.iter().rev().for_each(|f| self.expr(&f.value, live)),
            IrExprKind::Binary { lhs, rhs, .. } | IrExprKind::Range { start: lhs, end: rhs, .. } => {
                self.operands([&**lhs, &**rhs], live);
            }
            IrExprKind::Call { callee, args, .. } => {
                let read_late = matches!(callee.kind, IrExprKind::Local(_));
                if read_late {
                    self.expr(callee, live);
                }
                self.in_order(args, live);
                if !read_late {
                    self.expr(callee, live);
                }
            }
            IrExprKind::If { cond, then_branch, else_branch } => {
                let mut other = live.clone();
                self.expr(then_branch, live);
                self.expr(else_branch, &mut other);
                self.starts(then_branch, live);
                self.starts(else_branch, &other);
                live.add_all(&other);
                self.expr(cond, live);
            }
            // What `slow` reads has to be there after `fast`.
            IrExprKind::Attempt { fast, slow } => {
                let mut other = live.clone();
                self.expr(slow, &mut other);
                live.add_all(&other);
                self.expr(fast, live);
            }
            IrExprKind::Block { id, stmts, result } => {
                self.exits.push((*id, live.clone()));
                self.expr(result, live);
                for s in stmts.iter().rev() {
                    match s {
                        IrStmt::StoreLocal { slot, value } => {
                            live.remove(self.uses.home(*slot));
                            self.expr(value, live);
                        }
                        IrStmt::Expr(e) => self.expr(e, live),
                    }
                }
                self.exits.pop();
            }
            IrExprKind::EarlyReturn { target, value } => {
                let exit = self.exits.iter().rev().find(|(id, _)| Some(*id) == *target);
                *live = exit.map(|(_, l)| l.clone()).unwrap_or_default();
                self.expr(value, live);
            }
            IrExprKind::Case { scrutinee, branches, pass_through } => {
                let parts = split_scrutinee(scrutinee, branches.iter().map(|b| &b.pat), *pass_through);
                let split = parts.is_some();
                let parts: Vec<&IrExpr> = parts.map_or(vec![&**scrutinee], |xs| xs.iter().collect());
                let homes: Vec<u32> = parts
                    .iter()
                    .map(|x| match &x.kind {
                        IrExprKind::Local(s) => self.uses.home(*s),
                        _ => self.uses.new_local(),
                    })
                    .collect();
                self.uses.scrutinees.insert(e, homes.clone());
                for b in branches {
                    self.name_parts(&b.pat, &homes, split);
                }
                // What is read if none of the branches so far matches.
                let mut next = if *pass_through { live.clone() } else { Locals::default() };
                homes.iter().for_each(|h| next.add(*h));
                for b in branches.iter().rev() {
                    let mut before = live.clone();
                    self.expr(&b.body, &mut before);
                    self.starts(&b.body, &before);
                    before.add_all(&next);
                    if let Some(g) = &b.guard {
                        self.expr(g, &mut before);
                    }
                    self.pattern(&b.pat, &mut before);
                    before.add_all(&next);
                    next = before;
                }
                *live = next;
                for (x, h) in parts.iter().zip(&homes) {
                    if !matches!(x.kind, IrExprKind::Local(_)) {
                        live.remove(*h);
                    }
                }
                for x in parts.iter().rev() {
                    if !matches!(x.kind, IrExprKind::Local(_)) {
                        self.expr(x, live);
                    }
                }
            }
            IrExprKind::For { pat, source, body } => {
                let element = self.uses.new_local();
                self.uses.scrutinees.insert(e, vec![element]);
                self.name_parts(pat, &[element], false);
                live.add_all(&self.read_again(e, element));
                let after = live.clone();
                self.expr(body, live);
                live.add(element);
                self.pattern(pat, live);
                live.remove(element);
                live.add_all(&after);
                self.expr(source, live);
            }
            IrExprKind::Loop { slot, init, body } => {
                // As for `for`. Nothing is read after it, except where it leaves a block.
                let again = self.read_again(body, *slot as u32);
                *live = again.clone();
                self.expr(body, live);
                live.remove(*slot as u32);
                live.add_all(&again);
                self.expr(init, live);
            }
            // At most one child.
            _ => e.for_each_child(&mut |x| self.expr(x, live)),
        }
    }

    /// What the next round of a loop reads that this one does too, except for what each round
    /// defines. `own` is a local that does.
    fn read_again(&self, round: &IrExpr, own: u32) -> Locals {
        let mut again = Locals::default();
        let mut defined = Locals::default();
        defined.add(own);
        each_local(round, &mut |s, defines| {
            let s = self.uses.home(s);
            if defines { defined.add(s) } else { again.add(s) }
        });
        for (a, o) in again.0.iter_mut().zip(&defined.0) {
            *a &= !o;
        }
        again
    }

    fn starts(&mut self, branch: &IrExpr, live: &Locals) {
        if self.keep == 0 {
            self.uses.live.insert(branch, live.clone());
        }
    }

    /// Values that go to registers of their own, one after the other.
    fn in_order(&mut self, es: &[IrExpr], live: &mut Locals) {
        es.iter().rev().for_each(|e| self.expr(e, live));
    }

    /// The operands of one instruction, which reads all that are locals when it runs.
    fn operands<'a>(&mut self, es: impl IntoIterator<Item = &'a IrExpr>, live: &mut Locals) {
        let es: Vec<&IrExpr> = es.into_iter().collect();
        let is_local = |e: &&&IrExpr| matches!(e.kind, IrExprKind::Local(_));
        es.iter().rev().filter(is_local).for_each(|e| self.expr(e, live));
        es.iter().rev().filter(|e| !is_local(e)).for_each(|e| self.expr(e, live));
    }

    /// The expressions in a pattern. They may run before others that need the same values.
    fn pattern(&mut self, p: &IrPat, live: &mut Locals) {
        self.keep += 1;
        p.for_each_expr(&mut |e| self.expr(e, live));
        self.keep -= 1;
    }

    /// Finds the locals of a top-level pattern that hold one of the parts of the scrutinee.
    fn name_parts(&mut self, p: &IrPat, homes: &[u32], split: bool) {
        match p {
            IrPat::Tuple(ps) if split => ps.iter().zip(homes).for_each(|(p, h)| self.name(p, Some(*h))),
            _ if split => {}
            _ => self.name(p, Some(homes[0])),
        }
    }

    /// `from` is the local that has the value of `p`, if one does. The alternatives of an `|` may
    /// put different parts in the same local, so those stay as they are.
    fn name(&mut self, p: &IrPat, from: Option<u32>) {
        let inside = |w: &mut Self, ps: &[IrPat]| ps.iter().for_each(|p| w.name(p, binder(p).map(u32::from)));
        match p {
            IrPat::Bind(s) => {
                if let Some(home) = from.filter(|h| *h != *s as u32) {
                    self.uses.same.insert(*s as u32, home);
                }
            }
            IrPat::As { pat, slot } => {
                self.name(&IrPat::Bind(*slot), from);
                self.name(pat, from);
            }
            IrPat::TypeTest { pat, .. } => self.name(pat, from),
            IrPat::Tuple(ps) => inside(self, ps),
            IrPat::Ctor { args, .. } => inside(self, args),
            _ => {}
        }
    }
}
