//! Takes aggregate values apart where they are made and used.
//!
//! - **Local SROA:** a module, tuple or constructor stored in a local that is only read through
//!   its fields is replaced by one local per field, evaluated in the same order.
//! - **Loop-carried unboxing:** a self-recursive function that carries a record or tuple parameter
//!   through its tail calls gets a worker `f$unboxed` that takes the fields as parameters. `f`
//!   keeps its body for the first round, and its tail calls go to the worker.
//!
//! **Why `f` doesn't unpack what it is given:** a caller's record can have more fields than the
//! ones that `f` makes, which are there when `f` returns it, or lack one that `f` never reads. Only
//! the records that `f` makes itself have the fields that the worker takes.

use crate::plan::PassPlan;
use crate::{after_items, bottom_up};
use milo_ir::*;
use std::collections::{HashMap, HashSet};

/// The most fields that a parameter is unboxed into.
const MAX_FIELDS: usize = 8;
/// A function with more expressions than this isn't copied for its worker.
const MAX_SIZE: usize = 1000;

pub(crate) fn run(program: &mut IrProgram, plan: Option<&PassPlan>) {
    // Evaluate per-function plan gates before SROA mutates function bodies (so `by_hash` matches
    // the IR entering `unbox`). Derived `$unboxed` workers inherit `true` from their allowed parent.
    let allow_unbox: Vec<bool> = match plan {
        Some(plan) => program.functions.iter().map(|f| plan.allow_unbox(f)).collect(),
        None => Vec::new(),
    };
    let allowed = |i: usize| allow_unbox.get(i).copied().unwrap_or(true);

    // Local scalar replacement first, so that functions are simpler for the second part.
    for (i, f) in program.functions.iter_mut().enumerate() {
        if !allowed(i) {
            continue;
        }
        let next = next_slot_mut(&mut f.body).max(f.num_locals);
        let next = sroa_body(&mut f.body, next);
        f.num_locals = f.num_locals.max(next);
    }
    if plan.map_or(true, |p| p.default_allow_unbox) {
        for g in &mut program.globals {
            let Some(init) = &mut g.init else { continue };
            let next = next_slot_mut(init);
            sroa_body(init, next);
        }
    }

    let mut next_block = crate::inline::first_free_block(program);
    let mut i = 0;
    while i < program.functions.len() {
        if !allowed(i) {
            i += 1;
            continue;
        }
        let arity = program.functions[i].arity;
        let mut chosen = None;
        for p in built_params(program, i, arity) {
            if let Some(candidate) = analyze_param(program, i, p) {
                chosen = Some(candidate);
                break;
            }
        }
        if let Some(candidate) = chosen {
            transform_function(program, i, candidate, &mut next_block);
        }
        i += 1;
    }
}

// ---- Local scalar replacement --------------------------------------------------------------

#[derive(Clone, Debug)]
struct SroaSummary {
    defs: u32,
    raw: u32,
    captures: u32,
    fields: Vec<String>,
    indices: Vec<u16>,
}

impl SroaSummary {
    fn new() -> Self {
        Self { defs: 0, raw: 0, captures: 0, fields: Vec::new(), indices: Vec::new() }
    }
}

enum AggShape {
    Module(Vec<(String, bool)>),
    Tuple(usize),
    Ctor(usize),
}

enum SroaKind {
    Module { by_name: HashMap<String, u16>, order: Vec<u16> },
    Tuple { slots: Vec<u16> },
    Ctor { slots: Vec<u16> },
}

struct SroaCand {
    kind: SroaKind,
}

fn sroa_body(e: &mut IrExpr, mut next: u16) -> u16 {
    let mut summaries: HashMap<u16, SroaSummary> = HashMap::new();
    let mut shapes = Vec::new();
    scan_sroa_expr(e, &mut summaries, &mut shapes);
    let mut candidates = HashMap::new();
    for (slot, shape) in shapes {
        let summary = summaries.get(&slot).cloned().unwrap_or_else(SroaSummary::new);
        if summary.defs != 1 || summary.raw != 0 || summary.captures != 0 {
            continue;
        }
        match shape {
            AggShape::Module(fields) => {
                let mut names = HashSet::new();
                if fields.iter().any(|(_, if_present)| *if_present) {
                    continue;
                }
                if !fields.iter().all(|(name, _)| names.insert(name.clone())) {
                    continue;
                }
                if !summary.indices.is_empty() || summary.fields.iter().any(|name| !names.contains(name)) {
                    continue;
                }
                let mut by_name = HashMap::new();
                let mut order = Vec::with_capacity(fields.len());
                for (name, _) in &fields {
                    let fresh = next;
                    next = next.saturating_add(1);
                    by_name.insert(name.clone(), fresh);
                    order.push(fresh);
                }
                candidates.insert(slot, SroaCand { kind: SroaKind::Module { by_name, order } });
            }
            AggShape::Tuple(len) => {
                if !summary.fields.is_empty() || summary.indices.iter().any(|i| *i as usize >= len) {
                    continue;
                }
                let mut slots = Vec::with_capacity(len);
                for _ in 0..len {
                    slots.push(next);
                    next = next.saturating_add(1);
                }
                candidates.insert(slot, SroaCand { kind: SroaKind::Tuple { slots } });
            }
            AggShape::Ctor(len) => {
                if !summary.fields.is_empty() || !summary.indices.is_empty() {
                    continue;
                }
                let mut slots = Vec::with_capacity(len);
                for _ in 0..len {
                    slots.push(next);
                    next = next.saturating_add(1);
                }
                candidates.insert(slot, SroaCand { kind: SroaKind::Ctor { slots } });
            }
        }
    }
    if !candidates.is_empty() {
        rewrite_sroa(e, &candidates);
    }
    next
}

fn scan_sroa_expr(
    e: &IrExpr,
    summaries: &mut HashMap<u16, SroaSummary>,
    shapes: &mut Vec<(u16, AggShape)>,
) {
    let mut e = e;
    if crate::is_cell(e) {
        loop {
            if !crate::is_cell(e) {
                scan_sroa_expr(e, summaries, shapes);
                return;
            }
            let IrExprKind::MakeCtor { args, .. } = &e.kind else { unreachable!() };
            let [head, tail] = &args[..] else { unreachable!() };
            scan_sroa_expr(head, summaries, shapes);
            e = tail;
        }
    }
    match &e.kind {
        IrExprKind::Local(slot) => sroa_use(summaries, *slot).raw += 1,
        IrExprKind::GetField { module, name } => match &module.kind {
            IrExprKind::Local(slot) => sroa_use(summaries, *slot).fields.push(name.clone()),
            _ => scan_sroa_expr(module, summaries, shapes),
        },
        IrExprKind::TupleGet { tuple, index } => match &tuple.kind {
            IrExprKind::Local(slot) => sroa_use(summaries, *slot).indices.push(*index),
            _ => scan_sroa_expr(tuple, summaries, shapes),
        },
        IrExprKind::MakeClosure { captures, .. } => {
            for c in captures {
                if let CaptureSource::Local(slot) = c {
                    sroa_use(summaries, *slot).captures += 1;
                }
            }
        }
        IrExprKind::Block { stmts, result, .. } => {
            for stmt in stmts {
                match stmt {
                    IrStmt::StoreLocal { slot, value } => {
                        sroa_use(summaries, *slot).defs += 1;
                        if let Some(shape) = sroa_shape(value) {
                            shapes.push((*slot, shape));
                        }
                        scan_sroa_expr(value, summaries, shapes);
                    }
                    IrStmt::Expr(x) => scan_sroa_expr(x, summaries, shapes),
                }
            }
            scan_sroa_expr(result, summaries, shapes);
        }
        IrExprKind::Case { scrutinee, branches, .. } => {
            scan_sroa_expr(scrutinee, summaries, shapes);
            for b in branches {
                scan_sroa_pat(&b.pat, summaries, shapes);
                if let Some(g) = &b.guard {
                    scan_sroa_expr(g, summaries, shapes);
                }
                scan_sroa_expr(&b.body, summaries, shapes);
            }
        }
        IrExprKind::For { pat, source, body } => {
            scan_sroa_pat(pat, summaries, shapes);
            scan_sroa_expr(source, summaries, shapes);
            scan_sroa_expr(body, summaries, shapes);
        }
        IrExprKind::Loop { slot, init, body } => {
            sroa_use(summaries, *slot).defs += 1;
            scan_sroa_expr(init, summaries, shapes);
            scan_sroa_expr(body, summaries, shapes);
        }
        _ => e.for_each_child(&mut |x| scan_sroa_expr(x, summaries, shapes)),
    }
}

fn sroa_use<'a>(summaries: &'a mut HashMap<u16, SroaSummary>, slot: u16) -> &'a mut SroaSummary {
    summaries.entry(slot).or_insert_with(SroaSummary::new)
}

/// The shape of an aggregate, looking through blocks that only bind locals before making it.
/// `None` if those blocks have a block-scoped early return, since they can't be flattened.
fn sroa_shape(e: &IrExpr) -> Option<AggShape> {
    match &e.kind {
        IrExprKind::MakeModule(fields) => {
            Some(AggShape::Module(fields.iter().map(|f| (f.name.clone(), f.if_present)).collect()))
        }
        IrExprKind::Tuple(items) => Some(AggShape::Tuple(items.len())),
        IrExprKind::MakeCtor { args, .. } => Some(AggShape::Ctor(args.len())),
        IrExprKind::Block { id, stmts, result } => {
            let leaves = stmts.iter().any(|s| match s {
                IrStmt::StoreLocal { value, .. } | IrStmt::Expr(value) => targets_block(value, *id),
            });
            if leaves || targets_block(result, *id) {
                None
            } else {
                sroa_shape(result)
            }
        }
        _ => None,
    }
}

fn scan_sroa_pat(
    p: &IrPat,
    summaries: &mut HashMap<u16, SroaSummary>,
    shapes: &mut Vec<(u16, AggShape)>,
) {
    match p {
        IrPat::Bind(s) => sroa_use(summaries, *s).defs += 1,
        IrPat::As { pat, slot } => {
            scan_sroa_pat(pat, summaries, shapes);
            sroa_use(summaries, *slot).defs += 1;
        }
        IrPat::Tuple(ps) | IrPat::Or(ps) | IrPat::Ctor { args: ps, .. } => {
            for p in ps {
                scan_sroa_pat(p, summaries, shapes);
            }
        }
        IrPat::TypeTest { pat, .. } => scan_sroa_pat(pat, summaries, shapes),
        IrPat::Range { start, end, .. } => {
            scan_sroa_expr(start, summaries, shapes);
            scan_sroa_expr(end, summaries, shapes);
        }
        IrPat::Module(fields) => {
            for f in fields {
                if let IrPatFieldKind::Default(e) = &f.kind {
                    scan_sroa_expr(e, summaries, shapes);
                }
                sroa_use(summaries, f.slot).defs += 1;
            }
        }
        _ => {}
    }
}

fn rewrite_sroa(e: &mut IrExpr, candidates: &HashMap<u16, SroaCand>) {
    let e = after_items(e, &mut |head| rewrite_sroa(head, candidates));
    match &mut e.kind {
        IrExprKind::GetField { module, name } => {
            if let IrExprKind::Local(slot) = module.kind {
                if let Some(SroaCand { kind: SroaKind::Module { by_name, .. } }) = candidates.get(&slot) {
                    if let Some(&fresh) = by_name.get(name) {
                        e.kind = IrExprKind::Local(fresh);
                        return;
                    }
                }
            }
            rewrite_sroa(module, candidates);
        }
        IrExprKind::TupleGet { tuple, index } => {
            if let IrExprKind::Local(slot) = tuple.kind {
                if let Some(SroaCand { kind: SroaKind::Tuple { slots } }) = candidates.get(&slot) {
                    if let Some(&fresh) = slots.get(*index as usize) {
                        e.kind = IrExprKind::Local(fresh);
                        return;
                    }
                }
            }
            rewrite_sroa(tuple, candidates);
        }
        IrExprKind::Block { stmts, result, .. } => {
            let old = std::mem::take(stmts);
            let mut new = Vec::with_capacity(old.len());
            for stmt in old {
                sroa_stmt(stmt, candidates, &mut new);
            }
            *stmts = new;
            rewrite_sroa(result, candidates);
        }
        IrExprKind::Case { scrutinee, branches, .. } => {
            rewrite_sroa(scrutinee, candidates);
            for b in branches {
                b.pat.for_each_expr_mut(&mut |x| rewrite_sroa(x, candidates));
                if let Some(g) = &mut b.guard {
                    rewrite_sroa(g, candidates);
                }
                rewrite_sroa(&mut b.body, candidates);
            }
        }
        IrExprKind::For { pat, source, body } => {
            pat.for_each_expr_mut(&mut |x| rewrite_sroa(x, candidates));
            rewrite_sroa(source, candidates);
            rewrite_sroa(body, candidates);
        }
        IrExprKind::Loop { init, body, .. } => {
            rewrite_sroa(init, candidates);
            rewrite_sroa(body, candidates);
        }
        _ => e.for_each_child_mut(&mut |x| rewrite_sroa(x, candidates)),
    }
}

fn sroa_stmt(stmt: IrStmt, candidates: &HashMap<u16, SroaCand>, out: &mut Vec<IrStmt>) {
    match stmt {
        IrStmt::StoreLocal { slot, value } if candidates.contains_key(&slot) => {
            let cand = &candidates[&slot];
            let (lifted, value) = peel_sroa_value(value);
            for lifted in lifted {
                sroa_stmt(lifted, candidates, out);
            }
            match (value, &cand.kind) {
                (SroaValue::Module(fields), SroaKind::Module { order, .. }) => {
                    for (field, fresh) in fields.into_iter().zip(order.iter().copied()) {
                        let mut value = field.value;
                        rewrite_sroa(&mut value, candidates);
                        out.push(IrStmt::StoreLocal { slot: fresh, value });
                    }
                }
                (SroaValue::Tuple(items), SroaKind::Tuple { slots }) => {
                    for (item, fresh) in items.into_iter().zip(slots.iter().copied()) {
                        let mut value = item;
                        rewrite_sroa(&mut value, candidates);
                        out.push(IrStmt::StoreLocal { slot: fresh, value });
                    }
                }
                (SroaValue::Ctor(args), SroaKind::Ctor { slots }) => {
                    for (item, fresh) in args.into_iter().zip(slots.iter().copied()) {
                        let mut value = item;
                        rewrite_sroa(&mut value, candidates);
                        out.push(IrStmt::StoreLocal { slot: fresh, value });
                    }
                }
                _ => unreachable!("accepted candidates have an aggregate value"),
            }
        }
        IrStmt::StoreLocal { slot, mut value } => {
            rewrite_sroa(&mut value, candidates);
            out.push(IrStmt::StoreLocal { slot, value });
        }
        IrStmt::Expr(mut x) => {
            rewrite_sroa(&mut x, candidates);
            out.push(IrStmt::Expr(x));
        }
    }
}

enum SroaValue {
    Module(Vec<IrField>),
    Tuple(Vec<IrExpr>),
    Ctor(Vec<IrExpr>),
}

fn peel_sroa_value(e: IrExpr) -> (Vec<IrStmt>, SroaValue) {
    match e.kind {
        IrExprKind::Block { mut stmts, result, .. } => {
            let (rest, value) = peel_sroa_value(*result);
            stmts.extend(rest);
            (stmts, value)
        }
        IrExprKind::MakeModule(fields) => (Vec::new(), SroaValue::Module(fields)),
        IrExprKind::Tuple(items) => (Vec::new(), SroaValue::Tuple(items)),
        IrExprKind::MakeCtor { args, .. } => (Vec::new(), SroaValue::Ctor(args)),
        _ => unreachable!("accepted candidates have an aggregate value"),
    }
}

fn next_slot_mut(e: &mut IrExpr) -> u16 {
    let mut next = 0u16;
    bottom_up(e, &mut |x| {
        let mut see = |slot: u16| next = next.max(slot.saturating_add(1));
        match &mut x.kind {
            IrExprKind::Local(slot) => see(*slot),
            IrExprKind::MakeClosure { captures, .. } => {
                for c in captures {
                    if let CaptureSource::Local(slot) = c {
                        see(*slot);
                    }
                }
            }
            IrExprKind::Block { stmts, .. } => {
                for s in stmts {
                    if let IrStmt::StoreLocal { slot, .. } = s {
                        see(*slot);
                    }
                }
            }
            IrExprKind::For { pat, .. } => pat.for_each_slot_mut(&mut |s| see(*s)),
            IrExprKind::Loop { slot, .. } => see(*slot),
            IrExprKind::Case { branches, .. } => {
                for b in branches {
                    b.pat.for_each_slot_mut(&mut |s| see(*s));
                }
            }
            _ => {}
        }
    });
    next
}

// ---- Loop-carried parameter unboxing -------------------------------------------------------

#[derive(Clone, Debug)]
enum Shape {
    Record(Vec<String>),
    Tuple(usize),
}

impl Shape {
    fn len(&self) -> usize {
        match self {
            Shape::Record(fields) => fields.len(),
            Shape::Tuple(k) => *k,
        }
    }
}

#[derive(Clone, Debug)]
enum AggForm {
    Record(Vec<String>),
    Tuple(usize),
}

enum PArg {
    PassThrough,
    Form(AggForm),
    Bad,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pos {
    Return,
    Value,
}

#[derive(Clone, Default)]
struct Uses {
    defs: u32,
    raw: u32,
    returns: u32,
    captures: u32,
    fields: Vec<String>,
    indices: Vec<u16>,
    copies: Vec<u16>,
}

struct Probe<'a> {
    program: &'a IrProgram,
    f_id: FnId,
    arity: u16,
    p: u16,
    uses: HashMap<u16, Uses>,
    copy_source: HashMap<u16, u16>,
    p_args: Vec<PArg>,
    bad: bool,
    early_return_none: bool,
}

struct Candidate {
    p: u16,
    shape: Shape,
    aliases: HashSet<u16>,
}

/// The parameters that get a record or a tuple made in a tail call of the function to itself.
/// Most functions have none, and one walk is enough to know.
fn built_params(program: &IrProgram, index: usize, arity: u16) -> Vec<u16> {
    let me = program.functions[index].id;
    let mut found = vec![false; arity as usize];
    let mut left = vec![&program.functions[index].body];
    while let Some(e) = left.pop() {
        if let IrExprKind::Call { callee, args, is_tail: true } = &e.kind
            && is_function(program, callee, me)
        {
            for (found, arg) in found.iter_mut().zip(args) {
                *found |= matches!(sroa_shape(arg), Some(AggShape::Module(_) | AggShape::Tuple(_)));
            }
        }
        e.for_each_child(&mut |x| left.push(x));
    }
    (0..arity).filter(|p| found[*p as usize]).collect()
}

fn is_function(program: &IrProgram, callee: &IrExpr, id: FnId) -> bool {
    match &callee.kind {
        IrExprKind::Sibling(f) => *f == id,
        IrExprKind::Global(g) => program.globals.get(*g as usize).and_then(|g| g.fn_id) == Some(id),
        IrExprKind::MakeClosure { fn_id, captures } => captures.is_empty() && *fn_id == id,
        _ => false,
    }
}

fn analyze_param(program: &IrProgram, index: usize, p: u16) -> Option<Candidate> {
    let f = &program.functions[index];
    if crate::specialize::size_of(&f.body) > MAX_SIZE {
        return None;
    }
    let mut probe = Probe {
        program,
        f_id: f.id,
        arity: f.arity,
        p,
        uses: HashMap::new(),
        copy_source: HashMap::new(),
        p_args: Vec::new(),
        bad: false,
        early_return_none: false,
    };
    probe.expr(&f.body, Pos::Return);
    if probe.bad || probe.early_return_none {
        return None;
    }

    let mut shape: Option<Shape> = None;
    let mut constructions = 0usize;
    for arg in &probe.p_args {
        match arg {
            PArg::PassThrough | PArg::Bad => {}
            PArg::Form(AggForm::Record(names)) => {
                if names.is_empty() || names.len() > MAX_FIELDS {
                    return None;
                }
                let mut unique = HashSet::new();
                if !names.iter().all(|n| unique.insert(n.as_str())) {
                    return None;
                }
                constructions += 1;
                match &mut shape {
                    None => shape = Some(Shape::Record(names.clone())),
                    Some(Shape::Record(existing)) => {
                        // The order shows when the record is printed.
                        if existing != names {
                            return None;
                        }
                    }
                    Some(Shape::Tuple(_)) => return None,
                }
            }
            PArg::Form(AggForm::Tuple(k)) => {
                if *k == 0 || *k > MAX_FIELDS {
                    return None;
                }
                constructions += 1;
                match &mut shape {
                    None => shape = Some(Shape::Tuple(*k)),
                    Some(Shape::Tuple(existing)) if existing == k => {}
                    Some(_) => return None,
                }
            }
        }
    }
    if constructions == 0 {
        return None;
    }
    let shape = shape?;

    let root = probe.uses.get(&p).cloned().unwrap_or_default();
    if root.defs != 0 || root.raw != 0 || root.captures != 0 {
        return None;
    }

    // Locals that are copies of `p` and only read through fields are aliases of `p`.
    let mut aliases = HashSet::new();
    let mut queue: Vec<(u16, u16)> = root.copies.iter().map(|t| (p, *t)).collect();
    while let Some((parent, target)) = queue.pop() {
        if !aliases.insert(target) {
            return None;
        }
        let uses = probe.uses.get(&target).cloned().unwrap_or_default();
        if uses.defs != 1 || uses.raw != 0 || uses.returns != 0 || uses.captures != 0 {
            return None;
        }
        if probe.copy_source.get(&target) != Some(&parent) {
            return None;
        }
        for next in &uses.copies {
            queue.push((target, *next));
        }
    }

    let mut fields = root.fields.clone();
    let mut indices = root.indices.clone();
    for &alias in &aliases {
        if let Some(uses) = probe.uses.get(&alias) {
            fields.extend(uses.fields.iter().cloned());
            indices.extend(uses.indices.iter().copied());
        }
    }
    match &shape {
        Shape::Record(names) => {
            if !indices.is_empty() {
                return None;
            }
            if fields.iter().any(|name| !names.contains(name)) {
                return None;
            }
        }
        Shape::Tuple(k) => {
            if !fields.is_empty() {
                return None;
            }
            if indices.iter().any(|i| *i as usize >= *k) {
                return None;
            }
        }
    }

    Some(Candidate { p, shape, aliases })
}

impl Probe<'_> {
    fn is_self_callee(&self, callee: &IrExpr) -> bool {
        is_function(self.program, callee, self.f_id)
    }

    fn expr(&mut self, mut e: &IrExpr, pos: Pos) {
        if crate::is_cell(e) {
            loop {
                if !crate::is_cell(e) {
                    self.expr(e, Pos::Value);
                    return;
                }
                let IrExprKind::MakeCtor { args, .. } = &e.kind else { unreachable!() };
                let [head, tail] = &args[..] else { unreachable!() };
                self.expr(head, Pos::Value);
                e = tail;
            }
        }
        match &e.kind {
            IrExprKind::Local(slot) => {
                let u = self.uses.entry(*slot).or_default();
                if pos == Pos::Return {
                    u.returns += 1;
                } else {
                    u.raw += 1;
                }
            }
            IrExprKind::GetField { module, name } => match &module.kind {
                IrExprKind::Local(slot) => self.uses.entry(*slot).or_default().fields.push(name.clone()),
                _ => self.expr(module, Pos::Value),
            },
            IrExprKind::TupleGet { tuple, index } => match &tuple.kind {
                IrExprKind::Local(slot) => self.uses.entry(*slot).or_default().indices.push(*index),
                _ => self.expr(tuple, Pos::Value),
            },
            IrExprKind::MakeClosure { captures, .. } => {
                for c in captures {
                    if let CaptureSource::Local(slot) = c {
                        self.uses.entry(*slot).or_default().captures += 1;
                    }
                }
            }
            IrExprKind::Block { stmts, result, .. } => {
                for stmt in stmts {
                    self.block_stmt(stmt);
                }
                self.expr(result, pos);
            }
            IrExprKind::Call { callee, args, is_tail } => {
                let self_call = self.is_self_callee(callee);
                self.expr(callee, Pos::Value);
                if self_call && *is_tail {
                    if args.len() as u16 != self.arity {
                        self.bad = true;
                    }
                    for (i, arg) in args.iter().enumerate() {
                        if i as u16 == self.p {
                            let form = self.p_arg(arg);
                            self.p_args.push(form);
                        } else {
                            self.expr(arg, Pos::Value);
                        }
                    }
                } else {
                    for arg in args {
                        self.expr(arg, Pos::Value);
                    }
                }
            }
            IrExprKind::If { cond, then_branch, else_branch } => {
                self.expr(cond, Pos::Value);
                self.expr(then_branch, pos);
                self.expr(else_branch, pos);
            }
            IrExprKind::Case { scrutinee, branches, .. } => {
                self.expr(scrutinee, Pos::Value);
                for b in branches {
                    self.pat(&b.pat);
                    if let Some(g) = &b.guard {
                        self.expr(g, Pos::Value);
                    }
                    self.expr(&b.body, pos);
                }
            }
            IrExprKind::For { pat, source, body } => {
                self.pat(pat);
                self.expr(source, Pos::Value);
                self.expr(body, Pos::Value);
            }
            IrExprKind::Loop { slot, init, body } => {
                self.uses.entry(*slot).or_default().defs += 1;
                self.expr(init, Pos::Value);
                self.expr(body, Pos::Value);
            }
            IrExprKind::EarlyReturn { target: None, value } => {
                self.early_return_none = true;
                self.expr(value, Pos::Value);
            }
            IrExprKind::EarlyReturn { target: Some(_), value } => self.expr(value, Pos::Value),
            _ => e.for_each_child(&mut |x| self.expr(x, Pos::Value)),
        }
    }

    fn block_stmt(&mut self, stmt: &IrStmt) {
        match stmt {
            IrStmt::StoreLocal { slot, value } => {
                self.uses.entry(*slot).or_default().defs += 1;
                if let IrExprKind::Local(src) = value.kind {
                    self.uses.entry(src).or_default().copies.push(*slot);
                    self.copy_source.entry(*slot).or_insert(src);
                } else {
                    self.expr(value, Pos::Value);
                }
            }
            IrStmt::Expr(x) => self.expr(x, Pos::Value),
        }
    }

    fn pat(&mut self, p: &IrPat) {
        match p {
            IrPat::Bind(s) => self.uses.entry(*s).or_default().defs += 1,
            IrPat::As { pat, slot } => {
                self.pat(pat);
                self.uses.entry(*slot).or_default().defs += 1;
            }
            IrPat::Tuple(ps) | IrPat::Or(ps) | IrPat::Ctor { args: ps, .. } => {
                for p in ps {
                    self.pat(p);
                }
            }
            IrPat::TypeTest { pat, .. } => self.pat(pat),
            IrPat::Range { start, end, .. } => {
                self.expr(start, Pos::Value);
                self.expr(end, Pos::Value);
            }
            IrPat::Module(fields) => {
                for f in fields {
                    if let IrPatFieldKind::Default(e) = &f.kind {
                        self.expr(e, Pos::Value);
                    }
                    self.uses.entry(f.slot).or_default().defs += 1;
                }
            }
            _ => {}
        }
    }

    fn p_arg(&mut self, arg: &IrExpr) -> PArg {
        if matches!(&arg.kind, IrExprKind::Local(s) if *s == self.p) {
            return PArg::PassThrough;
        }
        match self.aggregate(arg) {
            Some(form) => PArg::Form(form),
            None => {
                self.bad = true;
                PArg::Bad
            }
        }
    }

    fn aggregate(&mut self, e: &IrExpr) -> Option<AggForm> {
        match &e.kind {
            IrExprKind::MakeModule(fields) => {
                if fields.iter().any(|f| f.if_present) {
                    return None;
                }
                for f in fields {
                    self.expr(&f.value, Pos::Value);
                }
                Some(AggForm::Record(fields.iter().map(|f| f.name.clone()).collect()))
            }
            IrExprKind::Tuple(items) => {
                for item in items {
                    self.expr(item, Pos::Value);
                }
                Some(AggForm::Tuple(items.len()))
            }
            IrExprKind::Block { id, stmts, result } => {
                let target = stmts.iter().any(|s| match s {
                    IrStmt::StoreLocal { value, .. } | IrStmt::Expr(value) => targets_block(value, *id),
                }) || targets_block(result, *id);
                if target {
                    return None;
                }
                for stmt in stmts {
                    self.block_stmt(stmt);
                }
                self.aggregate(result)
            }
            _ => None,
        }
    }
}

fn targets_block(e: &IrExpr, id: BlockId) -> bool {
    let mut stack = vec![e];
    while let Some(x) = stack.pop() {
        if let IrExprKind::EarlyReturn { target: Some(t), .. } = &x.kind {
            if *t == id {
                return true;
            }
        }
        x.for_each_child(&mut |c| stack.push(c));
    }
    false
}

struct RewriteCtx {
    function_of_global: Vec<Option<FnId>>,
    f_id: FnId,
    old_arity: u16,
    p: u16,
    field_slots: Vec<u16>,
    shape: Shape,
    aliases: HashSet<u16>,
    new_param: Vec<Option<u16>>,
    delta: u16,
    worker_callee: IrExprKind,
    /// For the body that `f` keeps: only its tail calls that make the aggregate change.
    first_round: bool,
    next_local: u16,
    next_block: u32,
}

impl RewriteCtx {
    fn map_slot(&self, slot: u16) -> u16 {
        if self.first_round {
            slot
        } else if slot < self.old_arity {
            self.new_param[slot as usize].expect("an unboxed parameter has no old place")
        } else {
            slot + self.delta
        }
    }

    /// Whether the local is the aggregate, or a copy of it, and has no place of its own here.
    fn unboxed(&self, slot: u16) -> bool {
        !self.first_round && (slot == self.p || self.aliases.contains(&slot))
    }

    fn field_slot(&self, name: &str) -> Option<u16> {
        match &self.shape {
            Shape::Record(fields) => fields
                .iter()
                .position(|f| f == name)
                .map(|i| self.field_slots[i]),
            Shape::Tuple(_) => None,
        }
    }

    fn field_slot_index(&self, index: u16) -> Option<u16> {
        match &self.shape {
            Shape::Tuple(k) if (index as usize) < *k => self.field_slots.get(index as usize).copied(),
            _ => None,
        }
    }

    fn is_self_callee(&self, callee: &IrExpr) -> bool {
        match &callee.kind {
            IrExprKind::Sibling(id) => *id == self.f_id,
            IrExprKind::Global(g) => self.function_of_global.get(*g as usize).copied().flatten() == Some(self.f_id),
            IrExprKind::MakeClosure { fn_id, captures } if captures.is_empty() => *fn_id == self.f_id,
            _ => false,
        }
    }

    fn alloc_temp(&mut self) -> u16 {
        let slot = self.next_local;
        self.next_local = self.next_local.saturating_add(1);
        slot
    }

    fn alloc_block(&mut self) -> BlockId {
        let id = BlockId(self.next_block);
        self.next_block = self.next_block.wrapping_add(1);
        id
    }

    fn reconstruct(&self, span: milo_syntax::Span) -> IrExpr {
        match &self.shape {
            Shape::Record(fields) => {
                let fields = fields
                    .iter()
                    .zip(&self.field_slots)
                    .map(|(name, slot)| IrField {
                        name: name.clone(),
                        value: IrExprKind::Local(*slot).at(span),
                        if_present: false,
                    })
                    .collect();
                IrExprKind::MakeModule(fields).at(span)
            }
            Shape::Tuple(k) => {
                let items = (0..*k).map(|i| IrExprKind::Local(self.field_slots[i]).at(span)).collect();
                IrExprKind::Tuple(items).at(span)
            }
        }
    }
}

struct PreparedAgg {
    stmts: Vec<IrStmt>,
    canonical: Vec<IrExpr>,
    order: Vec<usize>,
}

enum Construct {
    Module(Vec<IrField>),
    Tuple(Vec<IrExpr>),
}

fn transform_function(program: &mut IrProgram, index: usize, cand: Candidate, next_block: &mut u32) {
    let f_id = program.functions[index].id;
    let name = program.functions[index].name.clone();
    let span = program.functions[index].span;
    let old_arity = program.functions[index].arity;
    let old_num_locals = program.functions[index].num_locals.max(old_arity);
    let p = cand.p;
    let k = cand.shape.len() as u16;
    let delta = k - 1;

    let old_global = program.globals.iter().find(|g| g.fn_id == Some(f_id)).map(|g| g.slot);
    // A closure may also have a global made for it, but its body needs captures. Such a
    // function is called through its closure, and its worker gets the captures with `Sibling`.
    let top_level = old_global.is_some() && !uses_captures(&program.functions[index].body);
    let worker_id = FnId(program.functions.len() as u32);
    let worker_global = top_level.then(|| program.globals.len() as u16);

    let mut new_param: Vec<Option<u16>> = vec![None; old_arity as usize];
    let mut field_slots = Vec::with_capacity(k as usize);
    let mut next_param = 0u16;
    for i in 0..old_arity {
        if i == p {
            for _ in 0..k {
                field_slots.push(next_param);
                next_param += 1;
            }
        } else {
            new_param[i as usize] = Some(next_param);
            next_param += 1;
        }
    }
    let new_arity = next_param;

    let worker_callee = if let Some(slot) = worker_global {
        IrExprKind::Global(slot)
    } else {
        IrExprKind::Sibling(worker_id)
    };
    let function_of_global: Vec<Option<FnId>> = program.globals.iter().map(|g| g.fn_id).collect();

    let old_body = std::mem::replace(&mut program.functions[index].body, IrExprKind::Unit.at(span));
    let mut ctx = RewriteCtx {
        function_of_global,
        f_id,
        old_arity,
        p,
        field_slots,
        shape: cand.shape,
        aliases: cand.aliases,
        new_param,
        delta,
        worker_callee,
        first_round: true,
        next_local: old_num_locals,
        next_block: *next_block,
    };
    let mut worker_body = old_body.clone();
    let mut first_body = old_body;
    ctx.rewrite(&mut first_body, Pos::Return);
    let first_locals = ctx.next_local;
    ctx.first_round = false;
    ctx.next_local = old_num_locals + delta;
    ctx.rewrite(&mut worker_body, Pos::Return);
    let worker_locals = ctx.next_local;
    *next_block = ctx.next_block;

    let f = &mut program.functions[index];
    f.body = first_body;
    f.num_locals = first_locals;

    let worker = IrFn {
        id: worker_id,
        name: format!("{name}$unboxed"),
        arity: new_arity,
        num_locals: worker_locals,
        body: worker_body,
        span,
    };
    program.functions.push(worker);
    if let Some(slot) = worker_global {
        program.globals.push(IrGlobal {
            slot,
            name: format!("{name}$unboxed"),
            is_fn: true,
            init: None,
            fn_id: Some(worker_id),
            native: None,
            span,
        });
    }
}

impl RewriteCtx {
    fn rewrite(&mut self, mut e: &mut IrExpr, pos: Pos) {
        if crate::is_cell(e) {
            loop {
                if !crate::is_cell(e) {
                    self.rewrite(e, Pos::Value);
                    return;
                }
                let IrExprKind::MakeCtor { args, .. } = &mut e.kind else { unreachable!() };
                let [head, tail] = &mut args[..] else { unreachable!() };
                self.rewrite(head, Pos::Value);
                e = tail;
            }
        }
        match &mut e.kind {
            IrExprKind::Local(slot) => {
                if self.first_round {
                    return;
                }
                if *slot == self.p {
                    if pos == Pos::Return {
                        *e = self.reconstruct(e.span);
                    } else {
                        debug_assert!(false, "an unboxed parameter was used where it cannot be");
                    }
                } else if self.aliases.contains(slot) {
                    debug_assert!(false, "an alias of an unboxed parameter is still read");
                } else {
                    *slot = self.map_slot(*slot);
                }
            }
            IrExprKind::GetField { module, name } => {
                if let IrExprKind::Local(slot) = &module.kind {
                    if self.unboxed(*slot) {
                        if let Some(fresh) = self.field_slot(name) {
                            e.kind = IrExprKind::Local(fresh);
                            return;
                        }
                    }
                }
                self.rewrite(module, Pos::Value);
            }
            IrExprKind::TupleGet { tuple, index } => {
                if let IrExprKind::Local(slot) = &tuple.kind {
                    if self.unboxed(*slot) {
                        if let Some(fresh) = self.field_slot_index(*index) {
                            e.kind = IrExprKind::Local(fresh);
                            return;
                        }
                    }
                }
                self.rewrite(tuple, Pos::Value);
            }
            IrExprKind::Block { stmts, result, .. } => {
                let old = std::mem::take(stmts);
                *stmts = self.rewrite_stmts(old);
                self.rewrite(result, pos);
            }
            IrExprKind::Call { callee, args, is_tail } => {
                let self_call = self.is_self_callee(callee);
                let p = self.p;
                let same = |args: &[IrExpr]| matches!(args[p as usize].kind, IrExprKind::Local(s) if s == p);
                if self_call && *is_tail && !(self.first_round && same(args)) {
                    let callee_span = callee.span;
                    let call_span = e.span;
                    let original = std::mem::take(args);
                    let mut before = Vec::new();
                    let mut after = Vec::new();
                    let mut p_arg = None;
                    for (i, arg) in original.into_iter().enumerate() {
                        if i as u16 == self.p {
                            p_arg = Some(arg);
                        } else if (i as u16) < self.p {
                            before.push(arg);
                        } else {
                            after.push(arg);
                        }
                    }
                    for arg in &mut before {
                        self.rewrite(arg, Pos::Value);
                    }
                    for arg in &mut after {
                        self.rewrite(arg, Pos::Value);
                    }
                    let prepared = self.prepare(p_arg.expect("the parameter is one of the arguments"), callee_span);
                    let order_matches = prepared.order.iter().enumerate().all(|(i, idx)| i == *idx);
                    let worker_callee = self.worker_callee.clone().at(callee_span);
                    if prepared.stmts.is_empty() && order_matches {
                        let mut call_args = Vec::new();
                        call_args.extend(before);
                        call_args.extend(prepared.canonical);
                        call_args.extend(after);
                        e.kind = IrExprKind::Call { callee: Box::new(worker_callee), args: call_args, is_tail: true };
                    } else {
                        let mut stmts = Vec::new();
                        let mut before_args = Vec::new();
                        for arg in before {
                            if is_trivial_pure(&arg.kind) {
                                before_args.push(arg);
                            } else {
                                let span = arg.span;
                                let temp = self.alloc_temp();
                                stmts.push(IrStmt::StoreLocal { slot: temp, value: arg });
                                before_args.push(IrExprKind::Local(temp).at(span));
                            }
                        }
                        stmts.extend(prepared.stmts);
                        let field_args = if order_matches {
                            prepared.canonical
                        } else {
                            let mut canonical: Vec<Option<IrExpr>> = prepared.canonical.into_iter().map(Some).collect();
                            for idx in prepared.order {
                                let expr = canonical[idx].take().expect("a field is in one place");
                                let span = expr.span;
                                let temp = self.alloc_temp();
                                stmts.push(IrStmt::StoreLocal { slot: temp, value: expr });
                                canonical[idx] = Some(IrExprKind::Local(temp).at(span));
                            }
                            canonical.into_iter().map(Option::unwrap).collect()
                        };
                        let mut call_args = Vec::new();
                        call_args.extend(before_args);
                        call_args.extend(field_args);
                        call_args.extend(after);
                        let call =
                            IrExprKind::Call { callee: Box::new(worker_callee), args: call_args, is_tail: true }.at(call_span);
                        let id = self.alloc_block();
                        e.kind = IrExprKind::Block { id, stmts, result: Box::new(call) };
                    }
                    return;
                }
                self.rewrite(callee, Pos::Value);
                for arg in args {
                    self.rewrite(arg, Pos::Value);
                }
            }
            IrExprKind::If { cond, then_branch, else_branch } => {
                self.rewrite(cond, Pos::Value);
                self.rewrite(then_branch, pos);
                self.rewrite(else_branch, pos);
            }
            IrExprKind::Case { scrutinee, branches, .. } => {
                self.rewrite(scrutinee, Pos::Value);
                for b in branches {
                    self.rewrite_pat(&mut b.pat);
                    if let Some(g) = &mut b.guard {
                        self.rewrite(g, Pos::Value);
                    }
                    self.rewrite(&mut b.body, pos);
                }
            }
            IrExprKind::For { pat, source, body } => {
                self.rewrite_pat(pat);
                self.rewrite(source, Pos::Value);
                self.rewrite(body, Pos::Value);
            }
            IrExprKind::Loop { slot, init, body } => {
                *slot = self.map_slot(*slot);
                self.rewrite(init, Pos::Value);
                self.rewrite(body, Pos::Value);
            }
            IrExprKind::MakeClosure { captures, .. } => {
                for c in captures {
                    if let CaptureSource::Local(slot) = c {
                        if self.unboxed(*slot) {
                            debug_assert!(false, "an unboxed parameter was captured");
                        } else {
                            *slot = self.map_slot(*slot);
                        }
                    }
                }
            }
            IrExprKind::EarlyReturn { value, .. } => self.rewrite(value, Pos::Value),
            _ => e.for_each_child_mut(&mut |x| self.rewrite(x, Pos::Value)),
        }
    }

    fn rewrite_stmts(&mut self, stmts: Vec<IrStmt>) -> Vec<IrStmt> {
        let mut out = Vec::with_capacity(stmts.len());
        for stmt in stmts {
            match stmt {
                IrStmt::StoreLocal { slot, .. } if self.unboxed(slot) => {}
                IrStmt::StoreLocal { slot, mut value } => {
                    let slot = self.map_slot(slot);
                    self.rewrite(&mut value, Pos::Value);
                    out.push(IrStmt::StoreLocal { slot, value });
                }
                IrStmt::Expr(mut x) => {
                    self.rewrite(&mut x, Pos::Value);
                    out.push(IrStmt::Expr(x));
                }
            }
        }
        out
    }

    fn rewrite_pat(&mut self, p: &mut IrPat) {
        match p {
            IrPat::Bind(slot) => *slot = self.map_slot(*slot),
            IrPat::As { pat, slot } => {
                self.rewrite_pat(pat);
                *slot = self.map_slot(*slot);
            }
            IrPat::Tuple(ps) | IrPat::Or(ps) | IrPat::Ctor { args: ps, .. } => {
                for p in ps {
                    self.rewrite_pat(p);
                }
            }
            IrPat::TypeTest { pat, .. } => self.rewrite_pat(pat),
            IrPat::Range { start, end, .. } => {
                self.rewrite(start, Pos::Value);
                self.rewrite(end, Pos::Value);
            }
            IrPat::Module(fields) => {
                for f in fields {
                    if let IrPatFieldKind::Default(e) = &mut f.kind {
                        self.rewrite(e, Pos::Value);
                    }
                    f.slot = self.map_slot(f.slot);
                }
            }
            _ => {}
        }
    }

    fn prepare(&mut self, arg: IrExpr, span: milo_syntax::Span) -> PreparedAgg {
        if matches!(&arg.kind, IrExprKind::Local(slot) if *slot == self.p) {
            let canonical = self
                .field_slots
                .iter()
                .map(|slot| IrExprKind::Local(*slot).at(span))
                .collect();
            let order = (0..self.field_slots.len()).collect();
            return PreparedAgg { stmts: Vec::new(), canonical, order };
        }
        let (raw_stmts, construct) = peel_construct(arg);
        let stmts = self.rewrite_stmts(raw_stmts);
        match construct {
            Construct::Tuple(items) => {
                let mut canonical = Vec::with_capacity(items.len());
                for mut item in items {
                    self.rewrite(&mut item, Pos::Value);
                    canonical.push(item);
                }
                let order = (0..canonical.len()).collect();
                PreparedAgg { stmts, canonical, order }
            }
            Construct::Module(fields) => {
                let k = self.field_slots.len();
                let mut canonical: Vec<Option<IrExpr>> = (0..k).map(|_| None).collect();
                let mut order = Vec::with_capacity(k);
                for field in fields {
                    let idx = match &self.shape {
                        Shape::Record(names) => names
                            .iter()
                            .position(|name| *name == field.name)
                            .expect("the field was checked"),
                        Shape::Tuple(_) => unreachable!("a module was checked against a tuple"),
                    };
                    let mut value = field.value;
                    self.rewrite(&mut value, Pos::Value);
                    canonical[idx] = Some(value);
                    order.push(idx);
                }
                PreparedAgg {
                    stmts,
                    canonical: canonical.into_iter().map(Option::unwrap).collect(),
                    order,
                }
            }
        }
    }
}

fn peel_construct(mut e: IrExpr) -> (Vec<IrStmt>, Construct) {
    match e.kind {
        IrExprKind::Block { mut stmts, result, .. } => {
            let (rest, construct) = peel_construct(*result);
            stmts.extend(rest);
            (stmts, construct)
        }
        IrExprKind::MakeModule(fields) => (Vec::new(), Construct::Module(fields)),
        IrExprKind::Tuple(items) => (Vec::new(), Construct::Tuple(items)),
        _ => {
            // Only accepted forms reach here.
            e.kind = IrExprKind::Unit;
            unreachable!("the argument was checked")
        }
    }
}

fn uses_captures(e: &IrExpr) -> bool {
    let mut found = false;
    let mut stack = vec![e];
    while let Some(x) = stack.pop() {
        match &x.kind {
            IrExprKind::Capture(_) => {
                found = true;
                break;
            }
            IrExprKind::MakeClosure { captures, .. } => {
                if captures.iter().any(|c| matches!(c, CaptureSource::Capture(_))) {
                    found = true;
                    break;
                }
            }
            _ => {}
        }
        x.for_each_child(&mut |c| stack.push(c));
    }
    found
}

fn is_trivial_pure(e: &IrExprKind) -> bool {
    matches!(
        e,
        IrExprKind::Int(_)
            | IrExprKind::Float(_)
            | IrExprKind::Bool(_)
            | IrExprKind::String(_)
            | IrExprKind::Atom(_)
            | IrExprKind::Unit
            | IrExprKind::Local(_)
            | IrExprKind::Global(_)
            | IrExprKind::Builtin(_)
            | IrExprKind::CtorFn(_)
            | IrExprKind::Sibling(_)
    )
}
