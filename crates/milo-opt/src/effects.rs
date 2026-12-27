//! What calling each function can do besides giving a result. A function that does nothing else
//! can be evaluated earlier, later, once instead of twice, or not at all.
//!
//! This looks at the code, not at types, so it says less than it could: a value that is called and
//! that nobody can tell is `CALLS`. Run it after `specialize`, which finds most of those.

use milo_ir::{BuiltinId, FnId, IrBinOp, IrExpr, IrExprKind, IrFn, IrPat, IrProgram, IrStmt, IrUnaryOp};
use milo_syntax::Span;
use std::collections::HashMap;
use std::fmt;
use std::ops::{BitOr, BitOrAssign};

/// A set of effects.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Effects(u8);

impl Effects {
    pub const NONE: Effects = Effects(0);
    /// It writes to one of the outputs.
    pub const WRITES: Effects = Effects(1);
    /// It gets something from outside of the program: input, arguments, the time, random numbers.
    pub const READS: Effects = Effects(1 << 1);
    /// It calls a function that isn't known here, such as one of its arguments, and does what that
    /// one does.
    pub const CALLS: Effects = Effects(1 << 2);
    /// It may stop the program: a panic, an overflow, a division by zero, no branch that fits, or
    /// too many calls that wait for each other.
    pub const STOPS: Effects = Effects(1 << 3);
    /// It may never end, because it is recursive or calls a function that is.
    pub const LOOPS: Effects = Effects(1 << 4);

    const NAMES: [(Effects, &str); 5] = [
        (Effects::WRITES, "writes"),
        (Effects::READS, "reads"),
        (Effects::CALLS, "calls"),
        (Effects::STOPS, "may stop"),
        (Effects::LOOPS, "may not end"),
    ];

    pub fn has(self, any_of: Effects) -> bool {
        self.0 & any_of.0 != 0
    }

    /// The same arguments always give the same result, or stop the program in the same way, and
    /// nobody sees that it ran.
    pub fn is_pure(self) -> bool {
        !self.has(Effects::WRITES | Effects::READS | Effects::CALLS)
    }

    /// It is pure and always gives a result, so a call whose result isn't used can go away.
    pub fn is_total(self) -> bool {
        self == Effects::NONE
    }

    /// The names of its effects.
    pub fn names(self) -> impl Iterator<Item = &'static str> {
        Self::NAMES.into_iter().filter(move |(e, _)| self.has(*e)).map(|(_, name)| name)
    }
}

impl BitOr for Effects {
    type Output = Effects;
    fn bitor(self, other: Effects) -> Effects {
        Effects(self.0 | other.0)
    }
}

impl BitOrAssign for Effects {
    fn bitor_assign(&mut self, other: Effects) {
        *self = *self | other;
    }
}

/// `pure`, `pure, may stop`, `writes, calls`.
impl fmt::Display for Effects {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pure = self.is_pure().then_some("pure");
        f.write_str(&pure.into_iter().chain(self.names()).collect::<Vec<_>>().join(", "))
    }
}

/// The effects of every function of a program.
pub struct EffectsOf<'a> {
    program: &'a IrProgram,
    /// The locals of each function that always are one function.
    closures: Vec<HashMap<u16, FnId>>,
    found: Vec<Effects>,
}

/// What a call calls.
enum Callee {
    Function(FnId),
    Builtin(BuiltinId),
    Constructor,
    Unknown,
}

impl<'a> EffectsOf<'a> {
    pub fn new(program: &'a IrProgram) -> Self {
        let closures = program.functions.iter().map(|f| closures(&f.body)).collect();
        let mut a = Self { program, closures, found: vec![Effects::NONE; program.functions.len()] };

        // What each function calls, and the same the other way round.
        let calls: Vec<Vec<(FnId, bool)>> = program.functions.iter().map(|f| a.calls(f)).collect();
        let mut callers = vec![Vec::new(); calls.len()];
        let mut waits_for: Vec<usize> = calls.iter().map(Vec::len).collect();
        for (caller, called) in calls.iter().enumerate() {
            called.iter().for_each(|(id, _)| callers[id.0 as usize].push(caller));
        }
        // The functions whose calls are all to functions before them. Any other one is recursive, or
        // calls one that is.
        let mut order: Vec<usize> = (0..calls.len()).filter(|f| waits_for[*f] == 0).collect();
        let mut next = 0;
        while let Some(f) = order.get(next) {
            next += 1;
            for caller in &callers[*f] {
                waits_for[*caller] -= 1;
                if waits_for[*caller] == 0 {
                    order.push(*caller);
                }
            }
        }
        for f in &order {
            a.found[*f] = a.of(FnId(*f as u32), &program.functions[*f].body);
        }
        let recursive: Vec<usize> = (0..calls.len()).filter(|f| waits_for[*f] > 0).collect();
        // One that no other of them calls is only a caller, and so on. The rest are taken for
        // recursive.
        let is_left = |f: usize| waits_for[f] > 0;
        let mut called_by: Vec<usize> = callers.iter().map(|of| of.iter().filter(|c| is_left(**c)).count()).collect();
        let mut only_callers: Vec<usize> = recursive.iter().copied().filter(|f| called_by[*f] == 0).collect();
        while let Some(f) = only_callers.pop() {
            for (id, _) in &calls[f] {
                let id = id.0 as usize;
                called_by[id] -= 1;
                if called_by[id] == 0 && is_left(id) {
                    only_callers.push(id);
                }
            }
        }
        for f in &recursive {
            let waits = called_by[*f] > 0 && calls[*f].iter().any(|(id, is_tail)| !is_tail && is_left(id.0 as usize) && called_by[id.0 as usize] > 0);
            a.found[*f] = Effects::LOOPS | if waits { Effects::STOPS } else { Effects::NONE };
        }
        // Effects are only ever added, so this ends.
        let mut work = recursive;
        while let Some(f) = work.pop() {
            let now = a.found[f] | a.of(FnId(f as u32), &program.functions[f].body);
            if now != a.found[f] {
                a.found[f] = now;
                work.extend(&callers[f]);
            }
        }
        a
    }

    /// What a call of `id` can do.
    pub fn function(&self, id: FnId) -> Effects {
        self.found[id.0 as usize]
    }

    /// What evaluating `e` can do, which is a part of the function `inside`. It can also leave the
    /// block that it is in with an `EarlyReturn`, which isn't one of these.
    pub fn of(&self, inside: FnId, e: &IrExpr) -> Effects {
        self.of_with(inside, e, &|_| None)
    }

    /// What calling the value of `e` can do.
    pub(crate) fn when_called(&self, e: &IrExprKind) -> Effects {
        match self.value(&e.clone().at(Span::dummy()), 0) {
            Callee::Function(id) => self.function(id),
            Callee::Builtin(b) => of_builtin(b),
            Callee::Constructor => Effects::NONE,
            Callee::Unknown => Effects::CALLS,
        }
    }

    /// `of`, where `captured` says what calling some of the captures does.
    pub(crate) fn of_with(&self, inside: FnId, e: &IrExpr, captured: &dyn Fn(u16) -> Option<Effects>) -> Effects {
        let mut all = Effects::NONE;
        // What is still to be looked at. Neither a long list nor a long sum needs the stack.
        let mut left = vec![e];
        while let Some(e) = left.pop() {
            if is_arithmetic(e) {
                let mut parts = vec![e];
                let mut on_floats = false;
                while let Some(x) = parts.pop() {
                    match &x.kind {
                        IrExprKind::Binary { lhs, rhs, .. } if is_arithmetic(x) => parts.extend([&**lhs, &**rhs]),
                        IrExprKind::Unary { expr, .. } if is_arithmetic(x) => parts.push(expr),
                        IrExprKind::Float(_) => on_floats = true,
                        _ => left.push(x),
                    }
                }
                // Everything in it has one type, and nothing stops with floats.
                all |= if on_floats { Effects::NONE } else { Effects::STOPS };
            } else {
                all |= self.of_one(inside, e, captured);
                e.for_each_child(&mut |x| left.push(x));
            }
        }
        all
    }

    /// What `e` does, without the expressions in it.
    fn of_one(&self, inside: FnId, e: &IrExpr, captured: &dyn Fn(u16) -> Option<Effects>) -> Effects {
        if let IrExprKind::Call { callee, .. } = &e.kind
            && let IrExprKind::Capture(i) = callee.kind
            && let Some(does) = captured(i)
        {
            return does;
        }
        match &e.kind {
            IrExprKind::Call { callee, .. } => match self.callee(inside, callee) {
                Callee::Function(id) => self.function(id),
                Callee::Builtin(b) => of_builtin(b),
                Callee::Constructor => Effects::NONE,
                Callee::Unknown => Effects::CALLS,
            },
            IrExprKind::Todo(_) => Effects::STOPS,
            // The type checker knows more, but doesn't say it here.
            IrExprKind::Case { branches, pass_through: false, .. } => {
                let fits_all = branches.iter().any(|b| b.guard.is_none() && matches!(b.pat, IrPat::Wild | IrPat::Bind(_)));
                if fits_all { Effects::NONE } else { Effects::STOPS }
            }
            _ => Effects::NONE,
        }
    }

    /// The functions that `f` calls itself, with whether that is the last thing it does.
    fn calls(&self, f: &IrFn) -> Vec<(FnId, bool)> {
        let mut found = Vec::new();
        walk(&f.body, &mut |x| {
            if let IrExprKind::Call { callee, is_tail, .. } = &x.kind {
                if let Callee::Function(id) = self.callee(f.id, callee) {
                    found.push((id, *is_tail));
                }
            }
        });
        found
    }

    fn callee(&self, inside: FnId, e: &IrExpr) -> Callee {
        match &e.kind {
            IrExprKind::Local(slot) => self.closures.get(inside.0 as usize).and_then(|c| c.get(slot)).map_or(Callee::Unknown, |id| Callee::Function(*id)),
            _ => self.value(e, 0),
        }
    }

    /// What is called when the value of `e` is, if that doesn't depend on where `e` is.
    fn value(&self, e: &IrExpr, depth: usize) -> Callee {
        match &e.kind {
            IrExprKind::Builtin(b) => Callee::Builtin(*b),
            IrExprKind::CtorFn(_) => Callee::Constructor,
            IrExprKind::Sibling(id) | IrExprKind::MakeClosure { fn_id: id, .. } => Callee::Function(*id),
            // A name for another name. There is no circle of them, but nothing here says so.
            IrExprKind::Global(slot) if depth < 16 => {
                let global = &self.program.globals[*slot as usize];
                match (global.fn_id, &global.init) {
                    (Some(id), _) => Callee::Function(id),
                    (None, Some(init)) => self.value(init, depth + 1),
                    (None, None) => Callee::Unknown,
                }
            }
            IrExprKind::GetField { module, name } => match &module.kind {
                IrExprKind::Global(slot) => match self.program.globals[*slot as usize].init.as_ref().map(|i| &i.kind) {
                    Some(IrExprKind::MakeModule(fields)) if fields.iter().all(|f| !f.if_present) => {
                        fields.iter().rfind(|f| f.name == *name).map_or(Callee::Unknown, |f| self.value(&f.value, depth + 1))
                    }
                    _ => Callee::Unknown,
                },
                _ => Callee::Unknown,
            },
            _ => Callee::Unknown,
        }
    }
}

fn of_builtin(b: BuiltinId) -> Effects {
    match b {
        BuiltinId::Println | BuiltinId::Eprintln | BuiltinId::PrintOut | BuiltinId::PrintErr => Effects::WRITES,
        BuiltinId::ReadLine | BuiltinId::Args | BuiltinId::Now | BuiltinId::Entropy => Effects::READS,
        BuiltinId::Panic => Effects::STOPS,
        BuiltinId::Show | BuiltinId::Quoted | BuiltinId::FirstPiece | BuiltinId::HashOf => Effects::NONE,
        _ => Effects::NONE,
    }
}

fn is_arithmetic(e: &IrExpr) -> bool {
    matches!(
        &e.kind,
        IrExprKind::Binary { op: IrBinOp::Add | IrBinOp::Sub | IrBinOp::Mul | IrBinOp::Div | IrBinOp::Rem, .. } | IrExprKind::Unary { op: IrUnaryOp::Neg, .. }
    )
}

/// The locals that are given a value in one place, which is a function.
fn closures(body: &IrExpr) -> HashMap<u16, FnId> {
    let mut stored: HashMap<u16, Option<FnId>> = HashMap::new();
    walk(body, &mut |x| {
        let IrExprKind::Block { stmts, .. } = &x.kind else { return };
        for s in stmts {
            if let IrStmt::StoreLocal { slot, value } = s {
                let id = if let IrExprKind::MakeClosure { fn_id, .. } = value.kind { Some(fn_id) } else { None };
                stored.entry(*slot).and_modify(|old| *old = None).or_insert(id);
            }
        }
    });
    stored.into_iter().filter_map(|(slot, id)| Some((slot, id?))).collect()
}

/// Visits `e` and everything in it. It doesn't use the stack, because a long list is as deep as it
/// is long.
fn walk(e: &IrExpr, f: &mut dyn FnMut(&IrExpr)) {
    f(e);
    let mut e = e;
    while let IrExprKind::MakeCtor { args, .. } = &e.kind {
        let Some((last, before)) = args.split_last() else { return };
        before.iter().for_each(|x| walk(x, f));
        f(last);
        e = last;
    }
    e.for_each_child(&mut |x| walk(x, f));
}
