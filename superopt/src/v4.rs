//! Wider regions, for the next version of the model: with `/` and `%`, tuples, modules, any
//! constructor, and the calls that a function ends with.
//!
//! `regions.rs` finds what the current model and verifier understand, and changes programs. This
//! only finds, watches and writes. Its schema is in `../data/README.md`.

use crate::flow::{self, FnFlow};
use crate::harvest::MARK;
use crate::ranges::{Range, Ranges, Site, Value, ALL};
use crate::regions::Types;
use core_lang::Type;
use milo_ir::{
    BlockId, BuiltinId, CtorId, FnId, IrBinOp, IrBranch, IrExpr, IrExprKind, IrFn, IrPat, IrProgram, IrStmt, IrUnaryOp, CTOR_SOME,
};
use milo_vm::{RuntimeIo, Vm};
use serde_json::{json, Value as Json};
use std::collections::{BTreeMap, HashMap};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

/// Regions with more nodes than this are left to their parts.
const MOST_NODES: usize = 256;
const MOST_IN_TUPLE: usize = 4;
const FEWEST_OPS: usize = 2;
/// Functions with more nodes aren't put into their callers.
const LEAF: usize = 80;
/// How much a function may get longer by that.
const MOST_ADDED: usize = 3000;

/// The constructors of what a region with calls at its end gives: a plain result, or a call.
/// The first call is `EXIT + 1`.
pub const EXIT: u32 = 1000;
/// Constructors of the program itself are numbered from here, in the order that they are seen.
const OWN: u32 = 100;

// ---- Leaf functions

/// Puts the functions that call nothing into their callers, with a name for each argument.
pub fn inline(program: &mut IrProgram) -> usize {
    let slots = program.globals.iter().map(|g| g.slot as usize + 1).max().unwrap_or(0);
    let mut functions = vec![None; slots];
    program.globals.iter().for_each(|g| functions[g.slot as usize] = g.fn_id);
    let mut calls = 0;
    // What they are put into can become one too.
    for _ in 0..3 {
        let leaves: HashMap<FnId, IrFn> = program.functions.iter().filter(|f| f.arity > 0 && is_leaf(&f.body, &mut 0)).map(|f| (f.id, f.clone())).collect();
        let before = calls;
        for f in &mut program.functions {
            let mut left = MOST_ADDED;
            let (me, locals) = (f.id, &mut f.num_locals);
            put(&mut f.body, &functions, &leaves, me, locals, &mut left, &mut calls);
        }
        if calls == before {
            break;
        }
    }
    calls
}

fn is_leaf(e: &IrExpr, size: &mut usize) -> bool {
    *size += 1;
    let fits = *size <= LEAF
        && !matches!(
            e.kind,
            IrExprKind::Call { .. }
                | IrExprKind::Capture(_)
                | IrExprKind::Sibling(_)
                | IrExprKind::MakeClosure { .. }
                | IrExprKind::EarlyReturn { .. }
                | IrExprKind::For { .. }
                | IrExprKind::Loop { .. }
                | IrExprKind::Todo(_)
                | IrExprKind::Builtin(_)
                | IrExprKind::ConcatAll(_)
        );
    let mut ok = fits;
    e.for_each_child(&mut |c| ok = ok && is_leaf(c, size));
    ok
}

fn put(e: &mut IrExpr, functions: &[Option<FnId>], leaves: &HashMap<FnId, IrFn>, me: FnId, locals: &mut u16, left: &mut usize, calls: &mut usize) {
    // What is tried has to stay a call.
    if let IrExprKind::Attempt { fast, slow } = &mut e.kind {
        fast.for_each_child_mut(&mut |c| put(c, functions, leaves, me, locals, left, calls));
        return put(slow, functions, leaves, me, locals, left, calls);
    }
    e.for_each_child_mut(&mut |c| put(c, functions, leaves, me, locals, left, calls));
    let IrExprKind::Call { callee, args, .. } = &mut e.kind else { return };
    let IrExprKind::Global(g) = callee.kind else { return };
    let Some(f) = functions[g as usize].filter(|f| *f != me).and_then(|f| leaves.get(&f)) else { return };
    let mut size = 0;
    is_leaf(&f.body, &mut size);
    let last = *locals as usize + f.num_locals.max(f.arity) as usize;
    if f.arity as usize != args.len() || size > *left || last > 60_000 {
        return;
    }
    *left -= size;
    *calls += 1;
    let by = std::mem::replace(locals, last as u16);
    let mut body = f.body.clone();
    shift(&mut body, by);
    let stmts = args.drain(..).enumerate().map(|(i, value)| IrStmt::StoreLocal { slot: by + i as u16, value }).collect();
    // A leaf has no `?`, so nothing goes to this block by its number.
    *e = IrExprKind::Block { id: BlockId(u32::MAX), stmts, result: Box::new(body) }.at(e.span);
}

fn shift(e: &mut IrExpr, by: u16) {
    fn pattern(p: &mut IrPat, by: u16) {
        match p {
            IrPat::Bind(s) => *s += by,
            IrPat::As { pat, slot } => {
                *slot += by;
                pattern(pat, by);
            }
            IrPat::Tuple(ps) | IrPat::Or(ps) | IrPat::Ctor { args: ps, .. } => ps.iter_mut().for_each(|p| pattern(p, by)),
            IrPat::TypeTest { pat, .. } => pattern(pat, by),
            IrPat::Module(fs) => fs.iter_mut().for_each(|f| f.slot += by),
            _ => {}
        }
    }
    match &mut e.kind {
        IrExprKind::Local(s) => *s += by,
        IrExprKind::Block { stmts, .. } => stmts.iter_mut().for_each(|s| {
            if let IrStmt::StoreLocal { slot, .. } = s {
                *slot += by;
            }
        }),
        IrExprKind::Case { branches, .. } => branches.iter_mut().for_each(|b| pattern(&mut b.pat, by)),
        _ => {}
    }
    e.for_each_child_mut(&mut |c| shift(c, by));
}

// ---- Types

/// What is known of a type while a region is read. The numbers are of other entries.
#[derive(Debug, Clone)]
enum Known {
    Free,
    Same(usize),
    Int,
    Bool,
    /// The parts that were seen, and how many there are, if that is known.
    Tuple(BTreeMap<u16, usize>, Option<u16>),
    Record(BTreeMap<String, usize>),
    /// The constructors that were seen, with the types in them.
    Adt(BTreeMap<u32, Vec<usize>>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Ty {
    Int,
    Bool,
    /// Only moved around.
    Opaque,
    Tuple(Vec<Ty>),
    Record(Vec<(String, Ty)>),
    Adt(Vec<(u32, Vec<Ty>)>),
}

impl Ty {
    pub fn json(&self) -> Json {
        match self {
            Ty::Int => json!("Int"),
            Ty::Bool => json!("Bool"),
            Ty::Opaque => json!("Opaque"),
            Ty::Tuple(ts) => json!({ "Tuple": ts.iter().map(Ty::json).collect::<Vec<_>>() }),
            Ty::Record(fs) => json!({ "Record": fs.iter().map(|(n, t)| json!([n, t.json()])).collect::<Vec<_>>() }),
            Ty::Adt(cs) => {
                json!({ "Adt": cs.iter().map(|(c, ts)| json!([c, ts.iter().map(Ty::json).collect::<Vec<_>>()])).collect::<Vec<_>>() })
            }
        }
    }
}

#[derive(Default)]
struct Inference {
    all: Vec<Known>,
    /// They have to be numbers, or for `==` numbers or booleans.
    numbers: Vec<usize>,
    scalars: Vec<usize>,
}

impl Inference {
    fn new(&mut self, k: Known) -> usize {
        self.all.push(k);
        self.all.len() - 1
    }

    fn free(&mut self) -> usize {
        self.new(Known::Free)
    }

    fn end(&self, mut t: usize) -> usize {
        while let Known::Same(u) = self.all[t] {
            t = u;
        }
        t
    }

    fn same(&mut self, a: usize, b: usize) -> Option<()> {
        let (a, b) = (self.end(a), self.end(b));
        if a == b {
            return Some(());
        }
        let (x, y) = (self.all[a].clone(), self.all[b].clone());
        self.all[a] = Known::Same(b);
        let mut both = Vec::new();
        let new = match (x, y) {
            (Known::Free, y) => y,
            (x, Known::Free) => x,
            (Known::Int, Known::Int) => Known::Int,
            (Known::Bool, Known::Bool) => Known::Bool,
            (Known::Tuple(mut x, n), Known::Tuple(y, m)) => {
                if n.is_some() && m.is_some() && n != m {
                    return None;
                }
                for (i, t) in y {
                    if let Some(u) = x.insert(i, t) {
                        both.push((u, t));
                    }
                }
                Known::Tuple(x, n.or(m))
            }
            (Known::Record(mut x), Known::Record(y)) => {
                for (i, t) in y {
                    if let Some(u) = x.insert(i, t) {
                        both.push((u, t));
                    }
                }
                Known::Record(x)
            }
            (Known::Adt(mut x), Known::Adt(y)) => {
                for (c, ts) in y {
                    if let Some(us) = x.insert(c, ts.clone()) {
                        both.extend(us.into_iter().zip(ts));
                    }
                }
                Known::Adt(x)
            }
            _ => return None,
        };
        self.all[b] = new;
        both.into_iter().try_for_each(|(a, b)| self.same(a, b))
    }

    fn is(&mut self, t: usize, k: Known) -> Option<()> {
        let k = self.new(k);
        self.same(t, k)
    }

    fn from(&mut self, t: &Type) -> Option<usize> {
        let k = match t {
            Type::Int => Known::Int,
            Type::Bool => Known::Bool,
            Type::Pair(a, b) => Known::Tuple([(0, self.from(a)?), (1, self.from(b)?)].into(), Some(2)),
            Type::Option(t) => Known::Adt([(CTOR_SOME.0, vec![self.from(t)?])].into()),
            _ => return None,
        };
        Some(self.new(k))
    }

    /// A type that holds itself ends where it starts again.
    fn finish(&self, t: usize, around: &mut Vec<usize>) -> Ty {
        let t = self.end(t);
        if around.contains(&t) || around.len() > 6 {
            return Ty::Opaque;
        }
        around.push(t);
        let out = match &self.all[t] {
            Known::Free | Known::Same(_) => Ty::Opaque,
            Known::Int => Ty::Int,
            Known::Bool => Ty::Bool,
            Known::Tuple(ts, n) => {
                let n = n.unwrap_or(0).max(ts.keys().max().map_or(0, |i| i + 1));
                Ty::Tuple((0..n).map(|i| ts.get(&i).map_or(Ty::Opaque, |t| self.finish(*t, around))).collect())
            }
            Known::Record(fs) => Ty::Record(fs.iter().map(|(n, t)| (n.clone(), self.finish(*t, around))).collect()),
            Known::Adt(cs) => Ty::Adt(cs.iter().map(|(c, ts)| (*c, ts.iter().map(|t| self.finish(*t, around)).collect())).collect()),
        };
        around.pop();
        out
    }

    fn fits(&self) -> bool {
        self.numbers.iter().all(|t| matches!(self.all[self.end(*t)], Known::Int))
            && self.scalars.iter().all(|t| matches!(self.all[self.end(*t)], Known::Int | Known::Bool))
    }
}

// ---- Reading

pub struct Leaf {
    name: String,
    pub expr: IrExpr,
    ty: usize,
    range: Option<Range>,
}

pub struct Region {
    pub function: String,
    pub body: Json,
    pub nodes: usize,
    pub leaves: Vec<Leaf>,
    pub params: Vec<Ty>,
    pub ret: Ty,
    /// The numbers of the constructors here, with their names, and how many parts they have.
    pub ctors: Vec<(u32, String, usize)>,
    /// The number here of each constructor of the program.
    pub numbers: HashMap<u32, u32>,
    /// It ends with a call somewhere, so its value isn't known when it is done.
    pub exits: bool,
    /// What each call at its end calls, if that isn't its first argument, and whether it is a tail call.
    pub calls: HashMap<u32, (Option<IrExpr>, bool)>,
    /// Bounds that always hold: of each argument, and of the parts of them that are read.
    pub proven: Vec<Option<Range>>,
    pub parts: Vec<(String, Range)>,
    /// The place: the expression, and from which statement on if it is a block.
    pub at: (usize, usize),
    within: bool,
    /// It is all that its function does.
    whole: bool,
}

struct Reader<'a, 'b> {
    program: &'a IrProgram,
    flow: &'a FnFlow,
    types: &'a Types,
    ranges: &'a Ranges<'b>,
    t: Inference,
    leaves: Vec<Leaf>,
    inner: HashMap<u16, (u16, usize)>,
    next: u16,
    nodes: usize,
    ops: usize,
    ctors: Vec<(u32, String, usize)>,
    numbers: HashMap<u32, u32>,
    exits: bool,
    calls: HashMap<u32, (Option<IrExpr>, bool)>,
    parts: Vec<(String, Range)>,
}

const FIRST_INNER: u16 = 1000;

fn op_name(op: IrBinOp) -> Option<&'static str> {
    Some(match op {
        IrBinOp::Add => "Add",
        IrBinOp::Sub => "Sub",
        IrBinOp::Mul => "Mul",
        IrBinOp::Div => "Div",
        IrBinOp::Rem => "Rem",
        IrBinOp::Eq => "Eq",
        IrBinOp::Ne => "Ne",
        IrBinOp::Lt => "Lt",
        IrBinOp::Le => "Le",
        IrBinOp::Gt => "Gt",
        IrBinOp::Ge => "Ge",
        IrBinOp::Concat | IrBinOp::Bits(_) => return None,
    })
}

fn bounds(v: &Value) -> Option<Range> {
    match v {
        Value::Int(r) if *r != ALL => Some(*r),
        _ => None,
    }
}

type Read = Option<(Json, usize)>;

impl Reader<'_, '_> {
    fn leaf(&mut self, name: String, e: &IrExpr) -> Read {
        let i = match self.leaves.iter().position(|l| l.name == name) {
            Some(i) => i,
            None => {
                let ty = self.t.free();
                let (seen, value) = match &e.kind {
                    IrExprKind::Local(s) => (self.flow.locals.get(*s as usize), self.ranges.local(*s)),
                    IrExprKind::Capture(i) => (self.flow.captures.get(*i as usize), self.ranges.capture(*i)),
                    IrExprKind::Global(g) => (None, self.ranges.global(*g)),
                    _ => (None, Value::Any),
                };
                if let Some(t) = seen.and_then(flow::Seen::known).and_then(|t| self.t.from(&t)) {
                    self.t.same(ty, t)?;
                }
                self.leaves.push(Leaf { name, expr: e.clone(), ty, range: bounds(&value) });
                self.leaves.len() - 1
            }
        };
        Some((json!({ "Local": i }), self.leaves[i].ty))
    }

    /// The checker may have written the type of this place.
    fn written(&mut self, e: &IrExpr, t: usize) -> Option<()> {
        if let Some(Some(known)) = self.types.get(&e.span) {
            if let Some(k) = self.t.from(known) {
                self.t.same(t, k)?;
            }
        }
        Some(())
    }

    fn define(&mut self, slot: u16, ty: usize) -> u16 {
        self.inner.insert(slot, (self.next, ty));
        self.next += 1;
        self.next - 1
    }

    fn ctor(&mut self, id: CtorId, arity: usize) -> u32 {
        if let Some(n) = self.numbers.get(&id.0) {
            return *n;
        }
        let c = self.program.constructors.iter().find(|c| c.id == id);
        let n = if c.is_some_and(|c| c.is_prelude) { id.0 } else { OWN + self.numbers.values().filter(|n| (OWN..EXIT).contains(n)).count() as u32 };
        self.numbers.insert(id.0, n);
        self.ctors.push((n, c.map_or(String::new(), |c| c.name.clone()), arity));
        n
    }

    fn number(&mut self, t: usize) -> Option<()> {
        self.t.numbers.push(t);
        Some(())
    }

    /// `tail`: what is here is all that is left to do, so a call may be here.
    fn read(&mut self, e: &IrExpr, tail: bool) -> Read {
        self.nodes += 1;
        self.ops += 1;
        if self.nodes > MOST_NODES {
            return None;
        }
        let int = Known::Int;
        let simple = |r: &mut Self| r.ops -= 1;
        let (out, t) = match &e.kind {
            IrExprKind::Int(n) => {
                simple(self);
                (json!({ "Int": n }), self.t.new(int))
            }
            IrExprKind::Bool(b) => {
                simple(self);
                (json!({ "Bool": b }), self.t.new(Known::Bool))
            }
            IrExprKind::Unit => {
                simple(self);
                (json!({ "Tuple": [] }), self.t.new(Known::Tuple(BTreeMap::new(), Some(0))))
            }
            IrExprKind::Local(s) => {
                simple(self);
                match self.inner.get(s) {
                    Some((s, t)) => (json!({ "Local": s }), *t),
                    None => self.leaf(format!("l{s}"), e)?,
                }
            }
            IrExprKind::Capture(i) => {
                simple(self);
                self.leaf(format!("c{i}"), e)?
            }
            IrExprKind::Global(g) => {
                simple(self);
                self.leaf(format!("g{g}"), e)?
            }
            // Constants that can only be moved.
            IrExprKind::String(s) => {
                simple(self);
                self.leaf(format!("{s:?}"), e)?
            }
            IrExprKind::Float(x) => {
                simple(self);
                self.leaf(format!("{x:?}"), e)?
            }
            IrExprKind::Atom(a) => {
                simple(self);
                self.leaf(format!("${a}"), e)?
            }
            IrExprKind::Unary { op: IrUnaryOp::Neg, expr } => {
                let (x, t) = self.read(expr, false)?;
                self.number(t)?;
                (json!({ "Unary": { "op": "Neg", "expr": x } }), t)
            }
            IrExprKind::Unary { op: IrUnaryOp::Not, expr } => {
                let (x, t) = self.read(expr, false)?;
                self.t.is(t, Known::Bool)?;
                (json!({ "Unary": { "op": "Not", "expr": x } }), t)
            }
            IrExprKind::Binary { op, lhs, rhs } => {
                let name = op_name(*op)?;
                let ((a, t), (b, u)) = (self.read(lhs, false)?, self.read(rhs, false)?);
                self.t.same(t, u)?;
                let out = match op {
                    IrBinOp::Add | IrBinOp::Sub | IrBinOp::Mul | IrBinOp::Div | IrBinOp::Rem => {
                        self.number(t)?;
                        t
                    }
                    IrBinOp::Eq | IrBinOp::Ne => {
                        self.t.scalars.push(t);
                        self.t.new(Known::Bool)
                    }
                    _ => {
                        self.number(t)?;
                        self.t.new(Known::Bool)
                    }
                };
                (json!({ "Binary": { "op": name, "lhs": a, "rhs": b } }), out)
            }
            IrExprKind::If { cond, then_branch, else_branch } => {
                let (c, t) = self.read(cond, false)?;
                self.t.is(t, Known::Bool)?;
                let ((a, t), (b, u)) = (self.read(then_branch, tail)?, self.read(else_branch, tail)?);
                self.t.same(t, u)?;
                return Some((json!({ "If": { "cond": c, "then_branch": a, "else_branch": b } }), t));
            }
            IrExprKind::Tuple(es) if es.len() <= MOST_IN_TUPLE => {
                let (all, ts): (Vec<_>, Vec<_>) = es.iter().map(|e| self.read(e, false)).collect::<Option<Vec<_>>>()?.into_iter().unzip();
                let n = es.len() as u16;
                (json!({ "Tuple": all }), self.t.new(Known::Tuple(ts.into_iter().enumerate().map(|(i, t)| (i as u16, t)).collect(), Some(n))))
            }
            IrExprKind::TupleGet { tuple, index } => {
                let (x, t) = self.read(tuple, false)?;
                let part = self.t.free();
                self.t.is(t, Known::Tuple([(*index, part)].into(), None))?;
                (json!({ "TupleGet": { "tuple": x, "index": index } }), part)
            }
            IrExprKind::GetField { module, name } => {
                let (x, t) = self.read(module, false)?;
                let part = self.t.free();
                self.t.is(t, Known::Record([(name.clone(), part)].into()))?;
                if let Some(r) = bounds(&self.ranges.field(name)) {
                    self.part(format!(".{name}"), r);
                }
                (json!({ "GetField": { "record": x, "name": name } }), part)
            }
            IrExprKind::MakeModule(fields) if fields.iter().all(|f| !f.if_present) => {
                let (mut all, mut ts) = (Vec::new(), BTreeMap::new());
                for f in fields {
                    let (x, t) = self.read(&f.value, false)?;
                    all.push(json!([f.name, x]));
                    ts.insert(f.name.clone(), t);
                }
                (json!({ "MakeRecord": all }), self.t.new(Known::Record(ts)))
            }
            IrExprKind::MakeCtor { ctor_id, args } => {
                let (all, ts): (Vec<_>, Vec<_>) = args.iter().map(|e| self.read(e, false)).collect::<Option<Vec<_>>>()?.into_iter().unzip();
                let n = self.ctor(*ctor_id, args.len());
                (json!({ "MakeCtor": { "ctor_id": n, "args": all, "none_inner_ty": null } }), self.t.new(Known::Adt([(n, ts)].into())))
            }
            IrExprKind::Case { scrutinee, branches, pass_through: false } => {
                let (x, t) = self.read(scrutinee, false)?;
                let out = self.t.free();
                let mut all = Vec::new();
                for b in branches {
                    let pat = self.pattern(&b.pat, t)?;
                    let guard = match &b.guard {
                        Some(g) => {
                            let (g, t) = self.read(g, false)?;
                            self.t.is(t, Known::Bool)?;
                            g
                        }
                        None => Json::Null,
                    };
                    let (body, t) = self.read(&b.body, tail)?;
                    self.t.same(out, t)?;
                    all.push(json!({ "pat": pat, "guard": guard, "body": body }));
                }
                return Some((json!({ "Case": { "scrutinee": x, "branches": all } }), out));
            }
            IrExprKind::Block { stmts, result, .. } => return self.block(stmts, result, tail),
            IrExprKind::Call { callee, args, is_tail } if tail => return self.exit(callee, args, *is_tail),
            _ => return None,
        };
        self.written(e, t)?;
        // The value of a region that also ends with calls.
        Some(if tail { self.value(out, t) } else { (out, t) })
    }

    fn block(&mut self, stmts: &[IrStmt], result: &IrExpr, tail: bool) -> Read {
        let mut out = Vec::new();
        for s in stmts {
            let IrStmt::StoreLocal { slot, value } = s else { return None };
            let (x, t) = self.read(value, false)?;
            out.push(json!({ "StoreLocal": { "slot": self.define(*slot, t), "value": x } }));
        }
        let (x, t) = self.read(result, tail)?;
        Some((json!({ "Block": { "stmts": out, "result": x } }), t))
    }

    fn value(&mut self, x: Json, t: usize) -> (Json, usize) {
        let t = self.t.new(Known::Adt([(EXIT, vec![t])].into()));
        (json!({ "MakeCtor": { "ctor_id": EXIT, "args": [x], "none_inner_ty": null } }), t)
    }

    /// A call as the last thing: the region says what to call, and with what.
    fn exit(&mut self, callee: &IrExpr, args: &[IrExpr], is_tail: bool) -> Read {
        self.exits = true;
        let (mut all, mut ts) = (Vec::new(), Vec::new());
        let name = match &callee.kind {
            IrExprKind::Global(g) => self.program.globals.iter().find(|x| x.slot == *g)?.name.clone(),
            IrExprKind::Sibling(f) => self.program.functions[f.0 as usize].name.clone(),
            IrExprKind::Builtin(b) => b.name().to_string(),
            _ => {
                let (x, t) = self.read(callee, false)?;
                all.push(x);
                ts.push(t);
                "its first argument".to_string()
            }
        };
        for a in args {
            let (x, t) = self.read(a, false)?;
            all.push(x);
            ts.push(t);
        }
        let name = format!("call {name}");
        let n = match self.ctors.iter().find(|c| c.1 == name && c.2 == all.len()) {
            Some(c) => c.0,
            None => {
                let n = EXIT + 1 + self.ctors.iter().filter(|c| c.0 > EXIT).count() as u32;
                self.ctors.push((n, name, all.len()));
                n
            }
        };
        let named = matches!(callee.kind, IrExprKind::Global(_) | IrExprKind::Sibling(_) | IrExprKind::Builtin(_));
        self.calls.insert(n, (named.then(|| callee.clone()), is_tail));
        Some((json!({ "MakeCtor": { "ctor_id": n, "args": all, "none_inner_ty": null } }), self.t.new(Known::Adt([(n, ts)].into()))))
    }

    fn part(&mut self, name: String, r: Range) {
        if !self.parts.iter().any(|(n, _)| *n == name) {
            self.parts.push((name, r));
        }
    }

    fn pattern(&mut self, p: &IrPat, t: usize) -> Option<Json> {
        self.nodes += 1;
        Some(match p {
            IrPat::Wild => json!("Wild"),
            IrPat::Bind(s) => json!({ "Bind": self.define(*s, t) }),
            IrPat::Int(n) => {
                self.t.is(t, Known::Int)?;
                json!({ "Int": n })
            }
            IrPat::Bool(b) => {
                self.t.is(t, Known::Bool)?;
                json!({ "Bool": b })
            }
            IrPat::Unit => {
                self.t.is(t, Known::Tuple(BTreeMap::new(), Some(0)))?;
                json!("Wild")
            }
            IrPat::Range { inclusive, start, end } => {
                let (IrExprKind::Int(a), IrExprKind::Int(b)) = (&start.kind, &end.kind) else { return None };
                self.t.is(t, Known::Int)?;
                json!({ "Range": [a, if *inclusive { *b } else { b.checked_sub(1)? }] })
            }
            IrPat::As { pat, slot } => {
                let slot = self.define(*slot, t);
                json!({ "As": { "slot": slot, "pat": self.pattern(pat, t)? } })
            }
            IrPat::Tuple(ps) if ps.len() <= MOST_IN_TUPLE => {
                let ts: Vec<usize> = ps.iter().map(|_| self.t.free()).collect();
                self.t.is(t, Known::Tuple(ts.iter().enumerate().map(|(i, t)| (i as u16, *t)).collect(), Some(ps.len() as u16)))?;
                json!({ "Tuple": ps.iter().zip(ts).map(|(p, t)| self.pattern(p, t)).collect::<Option<Vec<_>>>()? })
            }
            IrPat::Ctor { ctor_id, args } => {
                let ts: Vec<usize> = args.iter().map(|_| self.t.free()).collect();
                let n = self.ctor(*ctor_id, args.len());
                self.t.is(t, Known::Adt([(n, ts.clone())].into()))?;
                for i in 0..args.len() {
                    if let Some(r) = bounds(&self.ranges.part(ctor_id.0, i as u16)) {
                        self.part(format!("{n}.{i}"), r);
                    }
                }
                json!({ "Ctor": { "ctor_id": n, "args": args.iter().zip(ts).map(|(p, t)| self.pattern(p, t)).collect::<Option<Vec<_>>>()? } })
            }
            // Only without names, which would need the same slots in each.
            IrPat::Or(ps) => json!({ "Or": ps.iter().map(|p| match p {
                IrPat::Int(_) | IrPat::Bool(_) | IrPat::Range { .. } | IrPat::Wild => self.pattern(p, t),
                IrPat::Ctor { args, .. } if args.iter().all(|a| matches!(a, IrPat::Wild)) => self.pattern(p, t),
                _ => None,
            }).collect::<Option<Vec<_>>>()? }),
            _ => return None,
        })
    }
}

/// Whether anything other than a move happens somewhere in here.
fn has_work(x: &Json) -> bool {
    match x {
        Json::Object(o) => o.iter().any(|(k, v)| matches!(k.as_str(), "Binary" | "Unary" | "TupleGet" | "GetField" | "Case" | "If" | "Tuple" | "MakeRecord") || has_work(v)),
        Json::Array(all) => all.iter().any(has_work),
        _ => false,
    }
}

/// All regions. `inside` also gives the ones in others.
pub fn find(program: &IrProgram, types: &Types, inside: bool) -> Vec<Region> {
    let flows = flow::find(program, types);
    let mut ranges = Ranges::find(program);
    let mut found: Vec<Region> = Vec::new();
    ranges.visit(&mut |f, site, within, ranges| {
        if within && !inside {
            return false;
        }
        let (e, from) = match site {
            Site::Expr(e) => (e, 0),
            Site::Rest(e, i) => (e, i),
        };
        let read = |tail: bool| {
            let mut r = Reader {
                program,
                flow: &flows[f.0 as usize],
                types,
                ranges,
                t: Inference::default(),
                leaves: Vec::new(),
                inner: HashMap::new(),
                next: FIRST_INNER,
                nodes: 0,
                ops: 0,
                ctors: Vec::new(),
                numbers: HashMap::new(),
                exits: false,
                calls: HashMap::new(),
                parts: Vec::new(),
            };
            let (body, t) = match (&e.kind, from) {
                (IrExprKind::Block { stmts, result, .. }, 1..) => r.block(&stmts[from..], result, tail)?,
                _ => r.read(e, tail)?,
            };
            if r.ops < FEWEST_OPS || r.nodes > MOST_NODES || !r.t.fits() || !has_work(&body) {
                return None;
            }
            let finish = |t| r.t.finish(t, &mut Vec::new());
            let (params, ret) = (r.leaves.iter().map(|l| finish(l.ty)).collect::<Vec<_>>(), finish(t));
            let proven = r.leaves.iter().zip(&params).map(|(l, t)| l.range.filter(|_| *t == Ty::Int)).collect();
            Some(Region {
                function: program.functions[f.0 as usize].name.clone(),
                body,
                nodes: r.nodes,
                params,
                ret,
                proven,
                parts: r.parts,
                leaves: r.leaves,
                ctors: r.ctors,
                numbers: r.numbers,
                exits: r.exits,
                calls: r.calls,
                at: (std::ptr::from_ref(e) as usize, from),
                within,
                whole: from == 0 && std::ptr::eq(e, &program.functions[f.0 as usize].body),
            })
        };
        // First without calls, where the value is simply the value.
        let region = read(false).or_else(|| read(true));
        let taken = region.is_some();
        found.extend(region);
        taken
    });
    found
}

impl Region {
    pub fn json(&self) -> Json {
        let params: Vec<Json> = self.leaves.iter().zip(&self.params).enumerate().map(|(i, (l, t))| json!({ "slot": i, "name": l.name, "ty": t.json() })).collect();
        json!({
            "milo_fn": { "name": self.function, "is_pure": true, "params": params, "ret_ty": self.ret.json(), "body": self.body },
            "ctors": self.ctors.iter().map(|(n, name, arity)| json!([n, name, arity])).collect::<Vec<_>>(),
            "nodes": self.nodes,
            "proven_ranges": self.proven,
            "proven_parts": self.parts.iter().map(|(n, r)| json!([n, r.0, r.1])).collect::<Vec<_>>(),
            "exits": self.exits,
        })
    }

    /// Whether `watch` can write the value.
    pub fn answers(&self) -> bool {
        !self.exits && self.at.1 == 0
    }
}

// ---- Watching

struct Writer<'a> {
    region: &'a Region,
    locals: &'a mut u16,
    span: milo_syntax::Span,
}

impl Writer<'_> {
    fn text(&self, s: impl Into<String>) -> IrExpr {
        IrExprKind::String(s.into()).at(self.span)
    }

    fn slot(&mut self) -> u16 {
        *self.locals += 1;
        *self.locals - 1
    }

    fn joined(&mut self, open: &str, all: Vec<IrExpr>, close: &str) -> IrExpr {
        let mut out = vec![self.text(open)];
        for (i, x) in all.into_iter().enumerate() {
            if i > 0 {
                out.push(self.text(","));
            }
            out.push(x);
        }
        out.push(self.text(close));
        IrExprKind::ConcatAll(out).at(self.span)
    }

    /// `x` as JSON.
    fn write(&mut self, x: IrExpr, t: &Ty) -> IrExpr {
        let span = self.span;
        match t {
            Ty::Int => IrExprKind::Call { callee: Box::new(IrExprKind::Builtin(BuiltinId::Show).at(span)), args: vec![x], is_tail: false }.at(span),
            Ty::Bool => IrExprKind::If { cond: Box::new(x), then_branch: Box::new(self.text("true")), else_branch: Box::new(self.text("false")) }.at(span),
            Ty::Opaque => self.text("\"?\""),
            Ty::Tuple(ts) => {
                let get = |i| IrExprKind::TupleGet { tuple: Box::new(x.clone()), index: i as u16 }.at(span);
                let all = ts.iter().enumerate().map(|(i, t)| self.write(get(i), t)).collect();
                self.joined("[", all, "]")
            }
            Ty::Record(fs) => {
                let mut all = Vec::new();
                for (name, t) in fs {
                    let v = self.write(IrExprKind::GetField { module: Box::new(x.clone()), name: name.clone() }.at(span), t);
                    all.push(self.joined(&format!("{}:", json!(name)), vec![v], ""));
                }
                self.joined("{", all, "}")
            }
            Ty::Adt(cs) => {
                let mut branches = Vec::new();
                for (n, ts) in cs {
                    let Some((id, _)) = self.region.numbers.iter().find(|(_, m)| *m == n) else { continue };
                    let slots: Vec<u16> = ts.iter().map(|_| self.slot()).collect();
                    let all = slots.iter().zip(ts).map(|(s, t)| self.write(IrExprKind::Local(*s).at(span), t)).collect();
                    let body = self.joined(&format!("{{\"ctor\":{n},\"args\":["), all, "]}");
                    let pat = IrPat::Ctor { ctor_id: CtorId(*id), args: slots.into_iter().map(IrPat::Bind).collect() };
                    branches.push(IrBranch { pat, guard: None, body, span });
                }
                branches.push(IrBranch { pat: IrPat::Wild, guard: None, body: self.text("{\"ctor\":-1,\"args\":[]}"), span });
                IrExprKind::Case { scrutinee: Box::new(x), branches, pass_through: false }.at(span)
            }
        }
    }

    /// `mark` is `=` for a value, and nothing for arguments.
    fn line(&mut self, n: usize, mark: &str, args: Vec<(IrExpr, &Ty)>) -> IrStmt {
        let all = args.into_iter().map(|(x, t)| self.write(x, t)).collect();
        let line = self.joined(&format!("{MARK}{n}{MARK}{mark}["), all, "]");
        let callee = Box::new(IrExprKind::Builtin(BuiltinId::Eprintln).at(self.span));
        IrStmt::Expr(IrExprKind::Call { callee, args: vec![line], is_tail: false }.at(self.span))
    }
}

/// Makes the program write a line on the error output whenever a region starts, with its number
/// and its arguments. Then the value follows where it is known. The regions have to be of this
/// program, which has not moved since.
pub fn watch(program: &mut IrProgram, regions: &[Region]) {
    let at: HashMap<usize, usize> = regions.iter().enumerate().filter(|(_, r)| !r.within).map(|(i, r)| (r.at.0, i)).collect();
    fn go(e: &mut IrExpr, at: &HashMap<usize, usize>, regions: &[Region], locals: &mut u16) {
        let Some(n) = at.get(&(std::ptr::from_ref(e) as usize)) else {
            return e.for_each_child_mut(&mut |c| go(c, at, regions, locals));
        };
        let r = &regions[*n];
        let span = e.span;
        // What is before the region first, while it is where it was.
        if let (IrExprKind::Block { stmts, .. }, from @ 1..) = (&mut e.kind, r.at.1) {
            for s in &mut stmts[..from] {
                let (IrStmt::StoreLocal { value: x, .. } | IrStmt::Expr(x)) = s;
                go(x, at, regions, locals);
            }
        }
        let mut w = Writer { region: r, locals, span };
        let line = w.line(*n, "", r.leaves.iter().map(|l| l.expr.clone()).zip(&r.params).collect());
        if let (IrExprKind::Block { stmts, .. }, from @ 1..) = (&mut e.kind, r.at.1) {
            stmts.insert(from, line);
            return;
        }
        let old = std::mem::replace(e, IrExprKind::Unit.at(span));
        *e = if r.answers() {
            let slot = w.slot();
            let get = || IrExprKind::Local(slot).at(span);
            let value = w.line(*n, "=", vec![(get(), &r.ret)]);
            IrExprKind::Block { id: BlockId(u32::MAX), stmts: vec![line, IrStmt::StoreLocal { slot, value: old }, value], result: Box::new(get()) }.at(span)
        } else {
            IrExprKind::Block { id: BlockId(u32::MAX), stmts: vec![line], result: Box::new(old) }.at(span)
        };
    }
    for f in &mut program.functions {
        go(&mut f.body, &at, regions, &mut f.num_locals);
    }
}

// ---- Harvesting

const SAMPLES: usize = 24;

#[derive(Default, Clone)]
struct Seen {
    runs: u64,
    samples: Vec<(Vec<Json>, Option<Json>)>,
    ranges: Vec<Option<Range>>,
    /// The next value is of the last sample.
    open: bool,
}

struct Watcher {
    seen: Vec<Seen>,
    until: Instant,
    random: u64,
}

impl Watcher {
    fn note(&mut self, text: &str) {
        let mut parts = text.trim_end_matches('\n').splitn(3, MARK);
        let (Some(""), Some(id), Some(values)) = (parts.next(), parts.next(), parts.next()) else { return };
        let s = &mut self.seen[id.parse::<usize>().expect("written by `watch`")];
        if let Some(value) = values.strip_prefix('=') {
            if let (true, Some((_, answer))) = (std::mem::take(&mut s.open), s.samples.last_mut()) {
                *answer = serde_json::from_str::<Vec<Json>>(value).expect("written by `watch`").pop();
            }
            return;
        }
        s.open = false;
        s.runs += 1;
        // Later runs are looked at less and less often, or this would take all the time.
        self.random = self.random.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        if s.runs > 2000 && (self.random >> 40) % 64 != 0 {
            if self.random >> 54 == 0 && Instant::now() > self.until {
                resume_unwind(Box::new(()));
            }
            return;
        }
        let values: Vec<Json> = serde_json::from_str(values).expect("written by `watch`");
        s.ranges.resize(values.len(), None);
        for (r, v) in s.ranges.iter_mut().zip(&values) {
            if let Some(n) = v.as_i64() {
                *r = Some(r.map_or((n, n), |(a, b)| (a.min(n), b.max(n))));
            }
        }
        if s.samples.iter().all(|(v, _)| *v != values) {
            if s.samples.len() < SAMPLES {
                s.samples.push((values, None));
                s.open = true;
            } else if (self.random >> 33) % s.runs < SAMPLES as u64 {
                s.samples.remove((self.random >> 35) as usize % SAMPLES);
                s.samples.push((values, None));
                s.open = true;
            }
        }
    }
}

impl RuntimeIo for Watcher {
    fn write_out(&mut self, _: &str) -> std::io::Result<()> {
        Ok(())
    }

    fn write_err(&mut self, text: &str) -> std::io::Result<()> {
        self.note(text);
        Ok(())
    }

    fn read_line(&mut self) -> std::io::Result<Option<String>> {
        Ok(None)
    }

    fn args(&self) -> Vec<String> {
        Vec::new()
    }

    fn now(&self) -> i64 {
        0
    }

    fn entropy(&mut self) -> i64 {
        0
    }
}

/// What was found in all programs so far.
#[derive(Default)]
pub struct Harvest {
    entries: HashMap<String, (Json, Vec<String>, u64)>,
    order: Vec<String>,
}

impl Harvest {
    pub fn read(&mut self, name: &str, program: &IrProgram, types: &Types, limit: Duration) {
        let mut program = program.clone();
        let calls = inline(&mut program);
        let regions = find(&program, types, true);
        // Its own copy of what runs, with the lines.
        watch(&mut program, &regions);
        let mut io = Watcher { seen: vec![Seen::default(); regions.len()], until: Instant::now() + limit, random: 1 };
        let mut vm = Vm::compile(&program);
        let whole = catch_unwind(AssertUnwindSafe(|| vm.run_main(&mut io).is_ok()));
        let mut wrong = 0;
        for (r, s) in regions.iter().zip(&io.seen) {
            // What always holds has to hold for what was seen.
            for (seen, proven) in s.ranges.iter().zip(&r.proven) {
                if let (Some(a), Some(b)) = (seen, proven) {
                    if a.0 < b.0 || a.1 > b.1 {
                        wrong += 1;
                        eprintln!("WRONG: {} has {a:?} where {b:?} was proven: {}", r.function, r.body);
                    }
                }
            }
            self.add(name, r, s);
        }
        let outer = regions.iter().filter(|r| !r.within).count();
        println!(
            "{name}: {calls} calls put in place; {} regions and {} in them, {} ran, {} times{}{}",
            outer,
            regions.len() - outer,
            io.seen.iter().filter(|s| s.runs > 0).count(),
            io.seen.iter().map(|s| s.runs).sum::<u64>(),
            match whole {
                Err(_) => " (stopped by the time limit)",
                Ok(false) => " (it failed)",
                Ok(true) => "",
            },
            if wrong > 0 { format!("; {wrong} WRONG RANGES") } else { String::new() }
        );
    }

    fn add(&mut self, program: &str, r: &Region, s: &Seen) {
        let mut entry = r.json();
        let types: Vec<&Json> = entry["milo_fn"]["params"].as_array().expect("an array").iter().map(|p| &p["ty"]).collect();
        let key = format!("{}{}", json!(types), r.body);
        let known = self.entries.get(&key).is_some_and(|(_, _, runs)| *runs > 0 || s.runs == 0);
        if !known {
            entry["stage"] = json!(if r.within { "inside of a larger one" } else if r.whole { "a function" } else { "a part" });
            entry["ranges"] = json!(s.ranges);
            entry["samples"] = s.samples.iter().map(|(v, a)| json!([v, a])).collect();
        }
        match self.entries.get_mut(&key) {
            Some((old, programs, runs)) => {
                if !known {
                    *old = entry;
                }
                *runs += s.runs;
                if !programs.iter().any(|p| p == program) {
                    programs.push(program.to_string());
                }
            }
            None => {
                self.order.push(key.clone());
                self.entries.insert(key, (entry, vec![program.to_string()], s.runs));
            }
        }
    }

    pub fn functions(self) -> Vec<Json> {
        let Harvest { mut entries, order } = self;
        let mut all: Vec<_> = order.iter().filter_map(|k| entries.remove(k)).collect();
        all.sort_by_key(|(_, _, runs)| std::cmp::Reverse(*runs));
        all.into_iter()
            .map(|(mut e, programs, runs)| {
                e["runs"] = json!(runs);
                e["programs"] = json!(programs);
                e
            })
            .collect()
    }
}
