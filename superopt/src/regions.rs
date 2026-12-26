//! Finds the parts of a program that the superoptimizer understands, and puts better ones there.
//!
//! Whole functions of real programs nearly always call something, so the unit is a *region*: the
//! biggest piece of an expression that is only arithmetic, comparisons, `if`, pairs, options and
//! local names. Everything else that it reads (a field, a capture, a local) is an argument of it.
//! Calls are never inside: they can fail or not end, so a proof that treats them as plain
//! functions wouldn't allow dropping one.

use crate::flow::{self, FnFlow, Seen};
use crate::harvest::MARK;
use core_lang::Type;
use milo_bridge::{
    eval_milo_fn, lift_core_to_milo, lower_milo_fn, LoweredMilo, MiloBinOp, MiloBranch, MiloExpr, MiloFn, MiloParam, MiloPat, MiloStmt,
    MiloTarget, MiloUnaryOp, MiloValue,
};
use milo_ir::{BlockId, BuiltinId, CtorId, IrBinOp, IrBranch, IrExpr, IrExprKind, IrFn, IrPat, IrProgram, IrStmt, IrUnaryOp, CTOR_NONE, CTOR_SOME};
use milo_syntax::Span;
use std::collections::HashMap;

/// The types that the checker found, by place. A place with two different types has none.
pub type Types = HashMap<Span, Option<Type>>;

/// What a region reads from around it.
#[derive(Debug, Clone, PartialEq)]
struct Leaf {
    /// To compare them: the same name is the same value.
    name: String,
    expr: IrExpr2,
}

/// An `IrExpr` that never counts as different.
#[derive(Debug, Clone)]
struct IrExpr2(IrExpr);
impl PartialEq for IrExpr2 {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

pub struct Region {
    pub milo: MiloFn,
    pub lowered: LoweredMilo,
    leaves: Vec<Leaf>,
    span: Span,
}

/// Regions with fewer operations than this have nothing to gain.
const FEWEST_OPS: usize = 2;
/// The model and the verifier take programs of up to 128 tokens.
const MOST_TOKENS: usize = 120;

struct Reader<'a> {
    flow: &'a FnFlow,
    types: &'a Types,
    leaves: Vec<Leaf>,
    /// The type of each leaf, once known. Leaf `i` is slot `i`.
    known: HashMap<u16, Type>,
    /// The slots of names defined inside.
    inner: HashMap<u16, u16>,
    next_inner: u16,
    ops: usize,
}

/// A path of fields from a local or a capture. Reading it can't fail in a checked program.
fn path(e: &IrExpr) -> Option<String> {
    match &e.kind {
        IrExprKind::Local(s) => Some(format!("l{s}")),
        IrExprKind::Capture(i) => Some(format!("c{i}")),
        IrExprKind::GetField { module, name } => Some(format!("{}.{name}", path(module)?)),
        _ => None,
    }
}

const FIRST_INNER: u16 = 1000;

impl Reader<'_> {
    fn leaf(&mut self, e: &IrExpr) -> Option<MiloExpr> {
        let name = path(e)?;
        let i = match self.leaves.iter().position(|l| l.name == name) {
            Some(i) => i,
            None => {
                self.leaves.push(Leaf { name, expr: IrExpr2(e.clone()) });
                self.leaves.len() - 1
            }
        } as u16;
        let seen = match &e.kind {
            IrExprKind::Local(s) => self.flow.locals.get(*s as usize),
            IrExprKind::Capture(i) => self.flow.captures.get(*i as usize),
            _ => None,
        };
        let written = || self.types.get(&e.span).cloned().flatten();
        if let Some(t) = seen.and_then(Seen::known).or_else(written) {
            self.known.entry(i).or_insert(t);
        }
        Some(MiloExpr::Local(i))
    }

    fn define(&mut self, slot: u16) -> u16 {
        let s = self.next_inner;
        self.next_inner += 1;
        self.inner.insert(slot, s);
        s
    }

    fn all(&mut self, es: &[IrExpr]) -> Option<Vec<MiloExpr>> {
        es.iter().map(|e| self.read(e)).collect()
    }

    fn read(&mut self, e: &IrExpr) -> Option<MiloExpr> {
        self.ops += 1;
        let two = |r: &mut Self, a: &IrExpr, b: &IrExpr| Some((Box::new(r.read(a)?), Box::new(r.read(b)?)));
        Some(match &e.kind {
            IrExprKind::Int(n) => {
                self.ops -= 1;
                MiloExpr::Int(*n)
            }
            IrExprKind::Bool(b) => {
                self.ops -= 1;
                MiloExpr::Bool(*b)
            }
            IrExprKind::Local(s) if self.inner.contains_key(s) => {
                self.ops -= 1;
                MiloExpr::Local(self.inner[s])
            }
            IrExprKind::Local(_) | IrExprKind::Capture(_) | IrExprKind::GetField { .. } => {
                self.ops -= 1;
                self.leaf(e)?
            }
            IrExprKind::Unary { op, expr } => MiloExpr::Unary {
                op: match op {
                    IrUnaryOp::Neg => MiloUnaryOp::Neg,
                    IrUnaryOp::Not => MiloUnaryOp::Not,
                },
                expr: Box::new(self.read(expr)?),
            },
            // By a constant that can't fail, so it is a function of one number with no other effect.
            IrExprKind::Binary { op: op @ (IrBinOp::Div | IrBinOp::Rem), lhs, rhs } => {
                let IrExprKind::Int(n) = rhs.kind else { return None };
                if n == 0 || n == -1 {
                    return None;
                }
                let name = if *op == IrBinOp::Div { "div" } else { "rem" };
                MiloExpr::OpaqueCall { callee: format!("{name}#{n}"), arg: Box::new(self.read(lhs)?), ret_ty: Type::Int }
            }
            IrExprKind::Binary { op, lhs, rhs } => {
                let op = match op {
                    IrBinOp::Add => MiloBinOp::Add,
                    IrBinOp::Sub => MiloBinOp::Sub,
                    IrBinOp::Mul => MiloBinOp::Mul,
                    IrBinOp::Eq => MiloBinOp::Eq,
                    IrBinOp::Ne => MiloBinOp::Ne,
                    IrBinOp::Lt => MiloBinOp::Lt,
                    IrBinOp::Le => MiloBinOp::Le,
                    IrBinOp::Gt => MiloBinOp::Gt,
                    IrBinOp::Ge => MiloBinOp::Ge,
                    IrBinOp::Div | IrBinOp::Rem | IrBinOp::Concat | IrBinOp::Bits(_) => return None,
                };
                let (lhs, rhs) = two(self, lhs, rhs)?;
                MiloExpr::Binary { op, lhs, rhs }
            }
            IrExprKind::If { cond, then_branch, else_branch } => MiloExpr::If {
                cond: Box::new(self.read(cond)?),
                then_branch: Box::new(self.read(then_branch)?),
                else_branch: Box::new(self.read(else_branch)?),
            },
            IrExprKind::Tuple(es) if es.len() == 2 => MiloExpr::Tuple(self.all(es)?),
            IrExprKind::TupleGet { tuple, index } if *index < 2 => MiloExpr::TupleGet { tuple: Box::new(self.read(tuple)?), index: *index },
            IrExprKind::MakeCtor { ctor_id: id @ (CTOR_SOME | CTOR_NONE), args } => {
                MiloExpr::MakeCtor { ctor_id: id.0, args: self.all(args)?, none_inner_ty: None }
            }
            IrExprKind::Case { scrutinee, branches, pass_through: false } => {
                let scrutinee = Box::new(self.read(scrutinee)?);
                let branches = branches.iter().map(|b| self.branch(b)).collect::<Option<_>>()?;
                MiloExpr::Case { scrutinee, branches }
            }
            IrExprKind::Block { stmts, result, .. } => {
                let mut out = Vec::new();
                for s in stmts {
                    let IrStmt::StoreLocal { slot, value } = s else { return None };
                    let value = self.read(value)?;
                    out.push(MiloStmt::StoreLocal { slot: self.define(*slot), value });
                }
                MiloExpr::Block { stmts: out, result: Box::new(self.read(result)?) }
            }
            _ => return None,
        })
    }

    fn branch(&mut self, b: &IrBranch) -> Option<MiloBranch> {
        if b.guard.is_some() {
            return None;
        }
        let pat = match &b.pat {
            IrPat::Wild => MiloPat::Wild,
            IrPat::Ctor { ctor_id: id @ (CTOR_SOME | CTOR_NONE), args } => {
                let args = args
                    .iter()
                    .map(|p| match p {
                        IrPat::Wild => Some(MiloPat::Wild),
                        IrPat::Bind(s) => Some(MiloPat::Bind(self.define(*s))),
                        _ => None,
                    })
                    .collect::<Option<_>>()?;
                MiloPat::Ctor { ctor_id: id.0, args }
            }
            _ => return None,
        };
        Some(MiloBranch { pat, body: self.read(&b.body)? })
    }
}

/// Finds the types of the leaves that the checker left open. A function of `'A & Number` can get
/// floats, but `x * 7` can't: the checker rejects a program that mixes them. Every rule here is
/// about an operation of the region itself, where the type of a name doesn't change.
fn infer(e: &MiloExpr, known: &mut HashMap<u16, Type>) -> Option<Type> {
    fn need(e: &MiloExpr, t: &Type, known: &mut HashMap<u16, Type>) {
        if let MiloExpr::Local(s) = e {
            known.entry(*s).or_insert_with(|| t.clone());
        }
        // What has the type of its operands gives them its own.
        match e {
            MiloExpr::Binary { op: MiloBinOp::Add | MiloBinOp::Sub | MiloBinOp::Mul, lhs, rhs } if *t == Type::Int => {
                need(lhs, t, known);
                need(rhs, t, known);
            }
            MiloExpr::Unary { op: MiloUnaryOp::Neg, expr } if *t == Type::Int => need(expr, t, known),
            MiloExpr::Unary { op: MiloUnaryOp::Not, expr } if *t == Type::Bool => need(expr, t, known),
            _ => {}
        }
    }
    match e {
        MiloExpr::Int(_) => Some(Type::Int),
        MiloExpr::Bool(_) => Some(Type::Bool),
        MiloExpr::Local(s) => known.get(s).cloned(),
        MiloExpr::Unary { op: MiloUnaryOp::Neg | MiloUnaryOp::Abs, expr } => infer(expr, known),
        MiloExpr::Unary { op: MiloUnaryOp::Not, expr } => {
            infer(expr, known);
            need(expr, &Type::Bool, known);
            Some(Type::Bool)
        }
        MiloExpr::Binary { op, lhs, rhs } => {
            let t = infer(lhs, known).or(infer(rhs, known));
            let same = !matches!(op, MiloBinOp::Eq | MiloBinOp::Ne);
            if let (true, Some(t)) = (same, &t) {
                need(lhs, t, known);
                need(rhs, t, known);
            }
            let _ = (infer(lhs, known), infer(rhs, known));
            if matches!(op, MiloBinOp::Add | MiloBinOp::Sub | MiloBinOp::Mul) { t } else { Some(Type::Bool) }
        }
        MiloExpr::If { cond, then_branch, else_branch } => {
            infer(cond, known);
            need(cond, &Type::Bool, known);
            let (a, b) = (infer(then_branch, known), infer(else_branch, known));
            if a == b { a } else { None }
        }
        MiloExpr::Tuple(es) => {
            let ts: Vec<_> = es.iter().map(|e| infer(e, known)).collect();
            let [Some(a), Some(b)] = &ts[..] else { return None };
            Some(Type::pair(a.clone(), b.clone()))
        }
        MiloExpr::TupleGet { tuple, index } => match infer(tuple, known) {
            Some(Type::Pair(a, b)) => Some(if *index == 0 { *a } else { *b }),
            _ => None,
        },
        MiloExpr::MakeCtor { args, .. } => match &args[..] {
            [x] => infer(x, known).map(Type::option),
            _ => None,
        },
        MiloExpr::Case { scrutinee, branches } => {
            let inner = match infer(scrutinee, known) {
                Some(Type::Option(t)) => Some(*t),
                _ => None,
            };
            let mut out = None;
            for b in branches {
                if let (MiloPat::Ctor { args, .. }, Some(t)) = (&b.pat, &inner) {
                    if let [MiloPat::Bind(s)] = args[..] {
                        known.insert(s, t.clone());
                    }
                }
                out = infer(&b.body, known).or(out);
            }
            out
        }
        MiloExpr::Block { stmts, result } => {
            for MiloStmt::StoreLocal { slot, value } in stmts {
                if let Some(t) = infer(value, known) {
                    known.insert(*slot, t);
                }
            }
            infer(result, known)
        }
        MiloExpr::OpaqueCall { arg, ret_ty, .. } => {
            infer(arg, known);
            need(arg, &Type::Int, known);
            Some(ret_ty.clone())
        }
    }
}

/// Whether the types fit, for all parts. The translation doesn't check them itself: it would take
/// `x + y` as numbers whatever they are.
fn fits(e: &MiloExpr, known: &HashMap<u16, Type>) -> Option<Type> {
    let is = |e: &MiloExpr, t: Type| (fits(e, known)? == t).then_some(());
    match e {
        MiloExpr::Int(_) => Some(Type::Int),
        MiloExpr::Bool(_) => Some(Type::Bool),
        MiloExpr::Local(s) => known.get(s).cloned(),
        MiloExpr::Unary { op: MiloUnaryOp::Neg | MiloUnaryOp::Abs, expr } => is(expr, Type::Int).map(|_| Type::Int),
        MiloExpr::Unary { op: MiloUnaryOp::Not, expr } => is(expr, Type::Bool).map(|_| Type::Bool),
        MiloExpr::Binary { op, lhs, rhs } => {
            let t = fits(lhs, known)?;
            is(rhs, t.clone())?;
            match op {
                MiloBinOp::Eq | MiloBinOp::Ne => (t == Type::Int || t == Type::Bool).then_some(Type::Bool),
                _ if t != Type::Int => None,
                MiloBinOp::Lt | MiloBinOp::Le | MiloBinOp::Gt | MiloBinOp::Ge => Some(Type::Bool),
                _ => Some(Type::Int),
            }
        }
        MiloExpr::If { cond, then_branch, else_branch } => {
            is(cond, Type::Bool)?;
            let t = fits(then_branch, known)?;
            is(else_branch, t.clone())?;
            Some(t)
        }
        MiloExpr::Tuple(es) => Some(Type::pair(fits(&es[0], known)?, fits(&es[1], known)?)),
        MiloExpr::TupleGet { tuple, index } => match fits(tuple, known)? {
            Type::Pair(a, b) => Some(if *index == 0 { *a } else { *b }),
            _ => None,
        },
        MiloExpr::MakeCtor { args, .. } => match &args[..] {
            [x] => Some(Type::option(fits(x, known)?)),
            _ => Some(Type::option(Type::Int)),
        },
        MiloExpr::Case { scrutinee, branches } => {
            let Type::Option(_) = fits(scrutinee, known)? else { return None };
            let mut out: Option<Type> = None;
            for b in branches {
                let t = fits(&b.body, known)?;
                if out.as_ref().is_some_and(|o| *o != t) {
                    return None;
                }
                out = Some(t);
            }
            out
        }
        MiloExpr::Block { stmts, result } => {
            for MiloStmt::StoreLocal { slot, value } in stmts {
                (fits(value, known)? == *known.get(slot)?).then_some(())?;
            }
            fits(result, known)
        }
        MiloExpr::OpaqueCall { arg, ret_ty, .. } => is(arg, Type::Int).map(|_| ret_ty.clone()),
    }
}

/// `e` as a region, if all of it can be one.
fn region(e: &IrExpr, types: &Types, flow: &FnFlow, name: String) -> Option<Region> {
    if !matches!(
        e.kind,
        IrExprKind::Unary { .. } | IrExprKind::Binary { .. } | IrExprKind::If { .. } | IrExprKind::Block { .. } | IrExprKind::Case { .. } | IrExprKind::TupleGet { .. }
    ) {
        return None;
    }
    let mut r = Reader { flow, types, leaves: Vec::new(), known: HashMap::new(), inner: HashMap::new(), next_inner: FIRST_INNER, ops: 0 };
    let body = r.read(e)?;
    if r.ops < FEWEST_OPS {
        return None;
    }
    for _ in 0..3 {
        infer(&body, &mut r.known);
    }
    let ret_ty = fits(&body, &r.known)?;
    let params = r
        .leaves
        .iter()
        .enumerate()
        .map(|(i, l)| Some(MiloParam { slot: i as u16, name: l.name.clone(), ty: r.known.get(&(i as u16))?.clone() }))
        .collect::<Option<Vec<_>>>()?;
    let milo = MiloFn { name, is_pure: true, params, ret_ty, body };
    let lowered = lower(&milo)?;
    (lowered.core_tokens.len() <= MOST_TOKENS).then_some(Region { milo, lowered, leaves: r.leaves, span: e.span })
}

/// For the model and the cache, which have no `!=`: the bridge has a token for it since then.
pub fn lower(f: &MiloFn) -> Option<LoweredMilo> {
    fn go(e: &mut serde_json::Value) {
        match e {
            serde_json::Value::Array(all) => all.iter_mut().for_each(go),
            serde_json::Value::Object(all) => {
                all.values_mut().for_each(go);
                if all.get("Binary").is_some_and(|b| b["op"] == "Ne") {
                    all["Binary"]["op"] = "Eq".into();
                    *e = serde_json::json!({ "Unary": { "op": "Not", "expr": e.take() } });
                }
            }
            _ => {}
        }
    }
    let mut body = serde_json::to_value(&f.body).ok()?;
    go(&mut body);
    lower_milo_fn(&MiloFn { body: serde_json::from_value(body).ok()?, ..f.clone() }).ok()
}

/// Goes through every expression from the outside in. Where `f` gives something, it goes there and
/// what is inside is left alone.
fn outermost(e: &mut IrExpr, f: &mut dyn FnMut(&IrExpr) -> Option<Option<IrExpr>>) {
    match f(e) {
        Some(Some(new)) => *e = new,
        Some(None) => {}
        None => e.for_each_child_mut(&mut |c| outermost(c, f)),
    }
}

/// Every region of the program, with the function it is in.
pub fn find(program: &IrProgram, types: &Types) -> Vec<Region> {
    let mut found = Vec::new();
    let flows = flow::find(program, types);
    for f in &program.functions {
        let mut body = f.body.clone();
        outermost(&mut body, &mut |e| {
            let r = region(e, types, &flows[f.id.0 as usize], format!("{}@{}", f.name, found.len()))?;
            found.push(r);
            Some(None)
        });
    }
    found
}

/// The regions inside of regions, down to the smallest: real code too, for training.
pub fn inside(program: &IrProgram, types: &Types) -> Vec<Region> {
    fn go(e: &IrExpr, types: &Types, flow: &FnFlow, name: &str, within: bool, found: &mut Vec<Region>) {
        let r = region(e, types, flow, name.to_string());
        let here = r.is_some();
        found.extend(r.filter(|_| within));
        e.for_each_child(&mut |c| go(c, types, flow, name, within || here, found));
    }
    let mut found = Vec::new();
    let flows = flow::find(program, types);
    for f in &program.functions {
        go(&f.body, types, &flows[f.id.0 as usize], &f.name, false, &mut found);
    }
    found
}

/// The program with a line on the error output each time that a region ran: its number in `find`,
/// its arguments and its value.
pub fn watch(program: &IrProgram, types: &Types) -> IrProgram {
    let mut out = program.clone();
    let mut blocks = first_free_block(program);
    let flows = flow::find(program, types);
    let mut n = 0;
    for f in &mut out.functions {
        let IrFn { id, name, num_locals, body, .. } = f;
        outermost(body, &mut |e| {
            let r = region(e, types, &flows[id.0 as usize], name.clone())?;
            let at = |k: IrExprKind| k.at(r.span);
            let call = |f: BuiltinId, x: IrExpr| at(IrExprKind::Call { callee: Box::new(at(IrExprKind::Builtin(f))), args: vec![x], is_tail: false });
            let slot = *num_locals;
            *num_locals += 1;
            blocks += 1;
            let mut line = vec![at(IrExprKind::String(format!("{MARK}{n}")))];
            n += 1;
            for x in r.leaves.iter().map(|l| l.expr.0.clone()).chain([at(IrExprKind::Local(slot))]) {
                line.push(at(IrExprKind::String(MARK.to_string())));
                line.push(call(BuiltinId::Show, x));
            }
            let stmts = vec![IrStmt::StoreLocal { slot, value: e.clone() }, IrStmt::Expr(call(BuiltinId::Eprintln, at(IrExprKind::ConcatAll(line))))];
            Some(Some(at(IrExprKind::Block { id: BlockId(blocks - 1), stmts, result: Box::new(at(IrExprKind::Local(slot))) })))
        });
    }
    out
}

/// The same place before and after the passes, where the code changed and means the same on its
/// own. A pass can also use what it knows from around it, and such a pair would be wrong. The
/// second is given as text and as tokens, with the arguments of the first.
pub fn pair<'a>(before: &'a [Region], after: &[Region]) -> Vec<Pair<'a>> {
    pair_by(before, after, |r| r.span)
}

/// The same function in two programs. The arguments have to have the same names.
pub fn pair_functions<'a>(before: &'a [Region], after: &[Region]) -> Vec<Pair<'a>> {
    pair_by(before, after, |r| r.milo.name.split('@').next().unwrap_or_default().to_string())
}

pub struct Pair<'a> {
    pub before: &'a Region,
    pub show: String,
    pub tokens: Vec<u8>,
    /// Whether they also stop on the same inputs. Otherwise the second goes on where the first
    /// stops.
    pub exact: bool,
}

fn pair_by<'a, K: std::hash::Hash + Eq>(before: &'a [Region], after: &[Region], key: impl Fn(&Region) -> K) -> Vec<Pair<'a>> {
    let mut places: HashMap<K, Vec<&Region>> = HashMap::new();
    after.iter().for_each(|r| places.entry(key(r)).or_default().push(r));
    let mut out = Vec::new();
    let mut had = std::collections::HashSet::new();
    for a in before {
        for b in places.get(&key(a)).into_iter().flatten() {
            let slots: Option<HashMap<u16, u16>> = b
                .milo
                .params
                .iter()
                .map(|p| a.milo.params.iter().find(|q| q.name == p.name && q.ty == p.ty).map(|q| (p.slot, q.slot)))
                .collect();
            let Some(slots) = slots else { continue };
            let mut f = b.milo.clone();
            rename(&mut f.body, &slots);
            f.params = a.milo.params.clone();
            let Ok(lowered) = lower_milo_fn(&f) else { continue };
            if lowered.core_tokens == a.lowered.core_tokens || lowered.type_tokens != a.lowered.type_tokens {
                continue;
            }
            let inputs = inputs(&f.params);
            let answers = |f: &MiloFn| run(f, &inputs).map(|all| all.into_iter().map(|(v, _)| v).collect::<Vec<_>>());
            let (Some(first), Some(second)) = (answers(&a.milo), answers(&f)) else { continue };
            let same = first.iter().zip(&second).all(|(x, y)| x.is_none() || x == y);
            if same && had.insert((a.lowered.core_tokens.clone(), lowered.core_tokens.clone())) {
                out.push(Pair { before: a, show: show(&f.body), tokens: lowered.core_tokens, exact: first == second });
            }
        }
    }
    out
}

/// Gives arguments other slots. Names defined inside keep theirs.
fn rename(e: &mut MiloExpr, slots: &HashMap<u16, u16>) {
    match e {
        MiloExpr::Local(s) => *s = slots.get(s).copied().unwrap_or(*s),
        MiloExpr::Int(_) | MiloExpr::Bool(_) => {}
        MiloExpr::OpaqueCall { arg: x, .. } | MiloExpr::Unary { expr: x, .. } | MiloExpr::TupleGet { tuple: x, .. } => rename(x, slots),
        MiloExpr::Binary { lhs, rhs, .. } => [lhs, rhs].into_iter().for_each(|x| rename(x, slots)),
        MiloExpr::If { cond, then_branch, else_branch } => [cond, then_branch, else_branch].into_iter().for_each(|x| rename(x, slots)),
        MiloExpr::Tuple(es) | MiloExpr::MakeCtor { args: es, .. } => es.iter_mut().for_each(|x| rename(x, slots)),
        MiloExpr::Case { scrutinee, branches } => {
            rename(scrutinee, slots);
            branches.iter_mut().for_each(|b| rename(&mut b.body, slots));
        }
        MiloExpr::Block { stmts, result } => {
            stmts.iter_mut().for_each(|MiloStmt::StoreLocal { value, .. }| rename(value, slots));
            rename(result, slots);
        }
    }
}

/// How much was found and changed.
#[derive(Debug, Default)]
pub struct Report {
    pub regions: usize,
    pub improved: usize,
    pub changes: Vec<String>,
}

/// Puts the best proven version that `candidates` has for each region in its place.
pub fn apply(program: &mut IrProgram, types: &Types, candidates: &dyn Fn(&LoweredMilo) -> Vec<Vec<u8>>) -> Report {
    let mut report = Report::default();
    let mut blocks = first_free_block(program);
    let flows = flow::find(program, types);
    for f in &mut program.functions {
        let IrFn { id, name, num_locals, body, .. } = f;
        let flow = &flows[id.0 as usize];
        outermost(body, &mut |e| {
            let r = region(e, types, flow, name.clone())?;
            report.regions += 1;
            let Some(better) = best(&r, candidates(&r.lowered)) else { return Some(None) };
            report.improved += 1;
            report.changes.push(format!("{name}: {} => {}", show(&r.milo.body), show(&better.body)));
            Some(Some(write(&better.body, &r, &mut HashMap::new(), num_locals, &mut blocks)))
        });
    }
    report
}

fn first_free_block(program: &IrProgram) -> u32 {
    fn go(e: &IrExpr, most: &mut u32) {
        if let IrExprKind::Block { id, .. } = &e.kind {
            *most = (*most).max(id.0 + 1);
        }
        e.for_each_child(&mut |c| go(c, most));
    }
    let mut most = 0;
    program.functions.iter().for_each(|f| go(&f.body, &mut most));
    program.globals.iter().filter_map(|g| g.init.as_ref()).for_each(|e| go(e, &mut most));
    most
}

fn best(r: &Region, candidates: Vec<Vec<u8>>) -> Option<MiloFn> {
    let inputs = inputs(&r.milo.params);
    let cost = |f: &MiloFn| -> Option<usize> { Some(run(f, &inputs)?.iter().map(|(_, n)| n).sum()) };
    let answers = |f: &MiloFn| -> Option<Vec<Option<MiloValue>>> { Some(run(f, &inputs)?.into_iter().map(|(v, _)| v).collect()) };
    let (before, expected) = (cost(&r.milo)?, answers(&r.milo)?);
    candidates
        .into_iter()
        .filter_map(|tokens| {
            let core = core_lang::detokenize_ids(&tokens).ok()?;
            let f = lift_core_to_milo(&core, &r.lowered, MiloTarget::MiloVm).ok()?;
            // It is proven already. This is for the cache, which anybody can edit, and for the
            // two translations, which the proof is not about.
            (answers(&f)? == expected).then_some(())?;
            Some((cost(&f)?, f.body.node_count(), f))
        })
        .filter(|(c, n, _)| *c < before && *n <= r.milo.body.node_count())
        .min_by_key(|(c, n, _)| (*c, *n))
        .map(|(_, _, f)| f)
}

/// The value for each input (`None` if it stops with an overflow), and how much was done.
pub fn run(f: &MiloFn, inputs: &[Vec<MiloValue>]) -> Option<Vec<(Option<MiloValue>, usize)>> {
    let mut f = f.clone();
    let mut replaced = Vec::new();
    without_division(&mut f.body, &mut replaced);
    inputs
        .iter()
        .map(|args| match eval_milo_fn(&f, args, true) {
            Ok((v, n)) => Some((Some(v), n)),
            Err(milo_bridge::MiloEvalError::OverflowTrap) => Some((None, 0)),
            Err(_) => None,
        })
        .collect()
}

/// The evaluator doesn't have `/` and `%`. Any other function of the operand tells two programs
/// apart as well.
fn without_division(e: &mut MiloExpr, names: &mut Vec<String>) {
    let take = |e: &mut MiloExpr| std::mem::replace(e, MiloExpr::Int(0));
    match e {
        MiloExpr::OpaqueCall { callee, arg, .. } => {
            without_division(arg, names);
            let salt = callee.bytes().fold(7i64, |h, b| (h * 31 + b as i64) % 1009);
            let arg = Box::new(take(arg));
            let cond = Box::new(MiloExpr::Binary { op: MiloBinOp::Lt, lhs: arg.clone(), rhs: Box::new(MiloExpr::Int(salt - 500)) });
            // `arg` is there twice, but it is the same on both sides.
            let near = MiloExpr::If { cond, then_branch: Box::new(MiloExpr::Int(salt)), else_branch: arg };
            *e = near;
        }
        MiloExpr::Unary { expr, .. } | MiloExpr::TupleGet { tuple: expr, .. } => without_division(expr, names),
        MiloExpr::Binary { lhs, rhs, .. } => {
            without_division(lhs, names);
            without_division(rhs, names);
        }
        MiloExpr::If { cond, then_branch, else_branch } => {
            [cond, then_branch, else_branch].into_iter().for_each(|x| without_division(x, names));
        }
        MiloExpr::Tuple(es) | MiloExpr::MakeCtor { args: es, .. } => es.iter_mut().for_each(|x| without_division(x, names)),
        MiloExpr::Case { scrutinee, branches } => {
            without_division(scrutinee, names);
            branches.iter_mut().for_each(|b| without_division(&mut b.body, names));
        }
        MiloExpr::Block { stmts, result } => {
            stmts.iter_mut().for_each(|MiloStmt::StoreLocal { value, .. }| without_division(value, names));
            without_division(result, names);
        }
        MiloExpr::Int(_) | MiloExpr::Bool(_) | MiloExpr::Local(_) => {}
    }
}

pub fn inputs(params: &[MiloParam]) -> Vec<Vec<MiloValue>> {
    const EDGES: [i64; 12] = [0, 1, -1, 2, 7, -17, 64, 255, 1000, i64::MAX, i64::MIN, 1 << 40];
    // Small numbers are what programs have most of the time, so most rounds only use those.
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    fn value(t: &Type, wild: bool, random: &mut dyn FnMut() -> u64) -> MiloValue {
        match t {
            Type::Bool => MiloValue::Bool(random() % 2 == 0),
            Type::Pair(a, b) => MiloValue::Pair(Box::new(value(a, wild, random)), Box::new(value(b, wild, random))),
            Type::Option(_) if random() % 3 == 0 => MiloValue::Option(None),
            Type::Option(t) => MiloValue::Option(Some(Box::new(value(t, wild, random)))),
            _ if wild => MiloValue::Int(EDGES[(random() % 12) as usize]),
            _ => MiloValue::Int((random() % 201) as i64 - 100),
        }
    }
    (0..96).map(|i| params.iter().map(|p| value(&p.ty, i % 4 == 0, &mut random)).collect()).collect()
}

/// The region's new expression in the program: arguments are what they were, and new names get
/// slots of their own.
fn write(e: &MiloExpr, r: &Region, slots: &mut HashMap<u16, u16>, locals: &mut u16, blocks: &mut u32) -> IrExpr {
    let mut go = |e: &MiloExpr| write(e, r, slots, locals, blocks);
    let two = |a: IrExpr, b: IrExpr| (Box::new(a), Box::new(b));
    let kind = match e {
        MiloExpr::Int(n) => IrExprKind::Int(*n),
        MiloExpr::Bool(b) => IrExprKind::Bool(*b),
        MiloExpr::Local(s) => match slots.get(s) {
            Some(s) => IrExprKind::Local(*s),
            None => return r.leaves[*s as usize].expr.0.clone(),
        },
        MiloExpr::Unary { op, expr } => {
            let op = match op {
                MiloUnaryOp::Neg => IrUnaryOp::Neg,
                MiloUnaryOp::Not => IrUnaryOp::Not,
                MiloUnaryOp::Abs => unreachable!("it isn't made for the VM"),
            };
            // `Core` has no `!=`.
            match (op, &**expr) {
                (IrUnaryOp::Not, MiloExpr::Binary { op: MiloBinOp::Eq, lhs, rhs }) => {
                    let (lhs, rhs) = two(go(lhs), go(rhs));
                    IrExprKind::Binary { op: IrBinOp::Ne, lhs, rhs }
                }
                _ => IrExprKind::Unary { op, expr: Box::new(go(expr)) },
            }
        }
        MiloExpr::Binary { op, lhs, rhs } => {
            let op = match op {
                MiloBinOp::Add => IrBinOp::Add,
                MiloBinOp::Sub => IrBinOp::Sub,
                MiloBinOp::Mul => IrBinOp::Mul,
                MiloBinOp::Eq => IrBinOp::Eq,
                MiloBinOp::Ne => IrBinOp::Ne,
                MiloBinOp::Lt => IrBinOp::Lt,
                MiloBinOp::Le => IrBinOp::Le,
                MiloBinOp::Gt => IrBinOp::Gt,
                MiloBinOp::Ge => IrBinOp::Ge,
                other => unreachable!("{other:?} isn't made for the VM"),
            };
            let (lhs, rhs) = two(go(lhs), go(rhs));
            IrExprKind::Binary { op, lhs, rhs }
        }
        MiloExpr::OpaqueCall { callee, arg, .. } => {
            let (name, n) = callee.split_once('#').expect("made by `read`");
            let op = if name == "div" { IrBinOp::Div } else { IrBinOp::Rem };
            let (lhs, rhs) = two(go(arg), IrExprKind::Int(n.parse().expect("a number")).at(r.span));
            IrExprKind::Binary { op, lhs, rhs }
        }
        MiloExpr::If { cond, then_branch, else_branch } => {
            IrExprKind::If { cond: Box::new(go(cond)), then_branch: Box::new(go(then_branch)), else_branch: Box::new(go(else_branch)) }
        }
        MiloExpr::Tuple(es) => IrExprKind::Tuple(es.iter().map(go).collect()),
        MiloExpr::TupleGet { tuple, index } => IrExprKind::TupleGet { tuple: Box::new(go(tuple)), index: *index },
        MiloExpr::MakeCtor { ctor_id, args, .. } => IrExprKind::MakeCtor { ctor_id: CtorId(*ctor_id), args: args.iter().map(go).collect() },
        MiloExpr::Case { scrutinee, branches } => {
            let scrutinee = Box::new(go(scrutinee));
            let mut out = Vec::new();
            for b in branches {
                let pat = match &b.pat {
                    MiloPat::Ctor { ctor_id, args } => IrPat::Ctor {
                        ctor_id: CtorId(*ctor_id),
                        args: args
                            .iter()
                            .map(|p| match p {
                                MiloPat::Bind(s) => {
                                    slots.insert(*s, *locals);
                                    *locals += 1;
                                    IrPat::Bind(*locals - 1)
                                }
                                _ => IrPat::Wild,
                            })
                            .collect(),
                    },
                    _ => IrPat::Wild,
                };
                out.push(IrBranch { pat, guard: None, body: write(&b.body, r, slots, locals, blocks), span: r.span });
            }
            IrExprKind::Case { scrutinee, branches: out, pass_through: false }
        }
        MiloExpr::Block { stmts, result } => {
            let mut out = Vec::new();
            for MiloStmt::StoreLocal { slot, value } in stmts {
                let value = write(value, r, slots, locals, blocks);
                slots.insert(*slot, *locals);
                out.push(IrStmt::StoreLocal { slot: *locals, value });
                *locals += 1;
            }
            let result = Box::new(write(result, r, slots, locals, blocks));
            *blocks += 1;
            IrExprKind::Block { id: BlockId(*blocks - 1), stmts: out, result }
        }
    };
    kind.at(r.span)
}

/// For reports.
pub fn show(e: &MiloExpr) -> String {
    match e {
        MiloExpr::Int(n) => n.to_string(),
        MiloExpr::Bool(b) => b.to_string(),
        MiloExpr::Local(s) if *s < FIRST_INNER => format!("a{s}"),
        MiloExpr::Local(s) => format!("n{}", s - FIRST_INNER),
        MiloExpr::Unary { op, expr } => format!("({op:?} {})", show(expr)),
        MiloExpr::Binary { op, lhs, rhs } => format!("({} {op:?} {})", show(lhs), show(rhs)),
        MiloExpr::If { cond, then_branch, else_branch } => format!("(if {} then {} else {})", show(cond), show(then_branch), show(else_branch)),
        MiloExpr::Tuple(es) => format!("({})", es.iter().map(show).collect::<Vec<_>>().join(", ")),
        MiloExpr::TupleGet { tuple, index } => format!("{}.{index}", show(tuple)),
        MiloExpr::MakeCtor { args, .. } => args.first().map_or("None".into(), |x| format!("(Some {})", show(x))),
        MiloExpr::Case { scrutinee, branches } => {
            format!("(case {} of {})", show(scrutinee), branches.iter().map(|b| format!("| {:?} => {}", b.pat, show(&b.body))).collect::<Vec<_>>().join(" "))
        }
        MiloExpr::Block { stmts, result } => {
            let stmts: Vec<_> = stmts.iter().map(|MiloStmt::StoreLocal { slot, value }| format!("{slot} := {}; ", show(value))).collect();
            format!("({}{})", stmts.concat(), show(result))
        }
        MiloExpr::OpaqueCall { callee, arg, .. } => format!("{callee}({})", show(arg)),
    }
}
