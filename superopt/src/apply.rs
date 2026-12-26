//! Puts proven versions of the wider parts of `v4.rs` into a program.
//!
//! A version is in a file of rewrites, by the code and the types that it is for. It is only used
//! where all the bounds that its proof needed are proven for that place too.

use crate::ranges::Range;
use crate::regions::Types;
use crate::v4::{self, Region};
use milo_ir::{BitOp, BlockId, CtorId, IrBinOp, IrBranch, IrExpr, IrExprKind, IrField, IrPat, IrProgram, IrStmt, IrUnaryOp};
use serde_json::{json, Value as Json};
use std::collections::HashMap;

/// Versions of one part, the cheapest first.
struct Versions {
    ranges: Vec<Option<Range>>,
    parts: Vec<(String, Range)>,
    all: Vec<(String, Json)>,
}

#[derive(Default)]
pub struct Rewrites(HashMap<String, Vec<Versions>>);

fn key(types: &[&Json], body: &Json) -> String {
    format!("{}{body}", json!(types))
}

fn range(r: &Json) -> Option<Range> {
    Some((r[0].as_i64()?, r[1].as_i64()?))
}

impl Rewrites {
    pub fn read(all: &[Json]) -> Rewrites {
        let mut out = Rewrites::default();
        for e in all {
            let types: Vec<&Json> = list(&e["milo_fn"]["params"]).iter().map(|p| &p["ty"]).collect();
            out.0.entry(key(&types, &e["milo_fn"]["body"])).or_default().push(Versions {
                ranges: list(&e["proven_ranges"]).iter().map(range).collect(),
                parts: list(&e["proven_parts"]).iter().filter_map(|p| Some((p[0].as_str()?.to_string(), (p[1].as_i64()?, p[2].as_i64()?)))).collect(),
                all: list(&e["versions"]).iter().map(|v| (v["by"].as_str().unwrap_or("").to_string(), v["body"].clone())).collect(),
            });
        }
        out
    }

    fn all<'a>(&'a self, r: &Region, by: &[&str]) -> Vec<&'a Json> {
        let params: Vec<Json> = r.params.iter().map(v4::Ty::json).collect();
        let inside = |here: Option<Range>, needed: Range| here.is_some_and(|h| h.0 >= needed.0 && h.1 <= needed.1);
        self.0
            .get(&key(&params.iter().collect::<Vec<_>>(), &r.body))
            .into_iter()
            .flatten()
            .filter(|v| v.ranges.iter().enumerate().all(|(i, n)| n.is_none_or(|n| inside(r.proven.get(i).copied().flatten(), n))))
            .filter(|v| v.parts.iter().all(|(name, n)| inside(r.parts.iter().find(|p| p.0 == *name).map(|p| p.1), *n)))
            .flat_map(|v| v.all.iter().filter(|(b, _)| by.contains(&b.as_str())).map(|(_, body)| body))
            .collect()
    }
}

fn list(x: &Json) -> &[Json] {
    x.as_array().map_or(&[], |v| v)
}

/// Puts in the versions that were found by one of `by`, with `exits` also of parts that end with a call. Gives how many places changed, and the
/// functions that they are in.
pub fn apply(program: &mut IrProgram, types: &Types, rewrites: &Rewrites, by: &[&str], exits: bool) -> Vec<String> {
    let regions = v4::find(program, types, true);
    let at: HashMap<(usize, usize), (&Region, Vec<&Json>)> =
        regions
        .iter()
        .filter(|r| exits || !r.exits)
        .map(|r| (r.at, (r, rewrites.all(r, by))))
        .filter(|(_, (_, all))| !all.is_empty())
        .collect();
    let mut changed = Vec::new();
    for f in &mut program.functions {
        let before = changed.len();
        go(&mut f.body, &at, &mut f.num_locals, &mut changed);
        changed[before..].iter_mut().for_each(|name| *name = f.name.clone());
    }
    changed
}

fn go(e: &mut IrExpr, at: &HashMap<(usize, usize), (&Region, Vec<&Json>)>, locals: &mut u16, changed: &mut Vec<String>) {
    let (here, span) = (std::ptr::from_ref(e) as usize, e.span);
    let new = |from: usize, locals: &mut u16, changed: &mut Vec<String>| {
        let (region, all) = at.get(&(here, from))?;
        // The first that has a form in the IR; with none the place stays as it was.
        let new = all.iter().find_map(|body| Writer { region, slots: HashMap::new(), locals: &mut *locals, span }.last(body))?;
        changed.push(String::new());
        Some(new)
    };
    if let Some(better) = new(0, locals, changed) {
        *e = better;
        return;
    }
    if let IrExprKind::Block { stmts, result, .. } = &mut e.kind {
        for i in 0..stmts.len() {
            if let Some(better) = (i > 0).then(|| new(i, locals, changed)).flatten() {
                stmts.truncate(i);
                **result = better;
                return;
            }
            let (IrStmt::StoreLocal { value: x, .. } | IrStmt::Expr(x)) = &mut stmts[i];
            go(x, at, locals, changed);
        }
        return go(result, at, locals, changed);
    }
    e.for_each_child_mut(&mut |c| go(c, at, locals, changed));
}

struct Writer<'a> {
    region: &'a Region,
    slots: HashMap<u64, u16>,
    locals: &'a mut u16,
    span: milo_syntax::Span,
}

impl Writer<'_> {
    fn define(&mut self, slot: &Json) -> Option<u16> {
        let new = *self.locals;
        *self.locals = new.checked_add(1)?;
        self.slots.insert(slot.as_u64()?, new);
        Some(new)
    }

    fn all(&mut self, xs: &Json) -> Option<Vec<IrExpr>> {
        list(xs).iter().map(|x| self.expr(x)).collect()
    }

    fn boxed(&mut self, x: &Json) -> Option<Box<IrExpr>> {
        self.expr(x).map(Box::new)
    }

    fn ctor(&self, x: &Json) -> Option<CtorId> {
        let n = x["ctor_id"].as_u64()?;
        // Some and None may be there only in the new version.
        self.region.numbers.iter().find(|(_, m)| u64::from(**m) == n).map(|(id, _)| CtorId(*id)).or((n <= 10).then_some(CtorId(n as u32)))
    }

    /// What the part ends with. Where it can end with a call, `EXIT` is a plain value and what comes
    /// after it are the calls. They have to be here, and not somewhere that needs their value.
    fn last(&mut self, x: &Json) -> Option<IrExpr> {
        if !self.region.exits {
            return self.expr(x);
        }
        let (kind, x) = x.as_object()?.iter().next()?;
        let kind = match kind.as_str() {
            "MakeCtor" => {
                let n = x["ctor_id"].as_u64()? as u32;
                if n == v4::EXIT {
                    return self.expr(&x["args"][0]);
                }
                let (callee, is_tail) = self.region.calls.get(&n)?.clone();
                let mut args = self.all(&x["args"])?;
                let callee = callee.unwrap_or_else(|| args.remove(0));
                IrExprKind::Call { callee: Box::new(callee), args, is_tail }
            }
            "If" => {
                let cond = self.boxed(&x["cond"])?;
                IrExprKind::If { cond, then_branch: Box::new(self.last(&x["then_branch"])?), else_branch: Box::new(self.last(&x["else_branch"])?) }
            }
            "Block" => {
                let stmts = self.stmts(&x["stmts"])?;
                IrExprKind::Block { id: BlockId(u32::MAX), stmts, result: Box::new(self.last(&x["result"])?) }
            }
            "Case" => self.case(x, Self::last)?,
            _ => return None,
        };
        Some(kind.at(self.span))
    }

    fn stmts(&mut self, x: &Json) -> Option<Vec<IrStmt>> {
        let mut stmts = Vec::new();
        for s in list(x) {
            let s = &s["StoreLocal"];
            let value = self.expr(&s["value"])?;
            stmts.push(IrStmt::StoreLocal { slot: self.define(&s["slot"])?, value });
        }
        Some(stmts)
    }

    fn case(&mut self, x: &Json, body: fn(&mut Self, &Json) -> Option<IrExpr>) -> Option<IrExprKind> {
        let scrutinee = self.boxed(&x["scrutinee"])?;
        let mut branches = Vec::new();
        for b in list(&x["branches"]) {
            let pat = self.pattern(&b["pat"])?;
            let guard = if b["guard"].is_null() { None } else { Some(self.expr(&b["guard"])?) };
            branches.push(IrBranch { pat, guard, body: body(self, &b["body"])?, span: self.span });
        }
        Some(IrExprKind::Case { scrutinee, branches, pass_through: false })
    }

    fn expr(&mut self, x: &Json) -> Option<IrExpr> {
        let (kind, x) = x.as_object()?.iter().next()?;
        let kind = match kind.as_str() {
            "Int" => IrExprKind::Int(x.as_i64()?),
            "Bool" => IrExprKind::Bool(x.as_bool()?),
            "Local" => match self.slots.get(&x.as_u64()?) {
                Some(s) => IrExprKind::Local(*s),
                None => return self.region.leaves.get(x.as_u64()? as usize).map(|l| l.expr.clone()),
            },
            "Unary" => match x["op"].as_str()? {
                "Neg" => IrExprKind::Unary { op: IrUnaryOp::Neg, expr: self.boxed(&x["expr"])? },
                "Not" => IrExprKind::Unary { op: IrUnaryOp::Not, expr: self.boxed(&x["expr"])? },
                _ => return None,
            },
            "Binary" => {
                let op = match x["op"].as_str()? {
                    "Add" => IrBinOp::Add,
                    "Sub" => IrBinOp::Sub,
                    "Mul" => IrBinOp::Mul,
                    "Div" => IrBinOp::Div,
                    "Rem" => IrBinOp::Rem,
                    "Eq" => IrBinOp::Eq,
                    "Ne" => IrBinOp::Ne,
                    "Lt" => IrBinOp::Lt,
                    "Le" => IrBinOp::Le,
                    "Gt" => IrBinOp::Gt,
                    "Ge" => IrBinOp::Ge,
                    "BitAnd" => IrBinOp::Bits(BitOp::And),
                    "BitOr" => IrBinOp::Bits(BitOp::Or),
                    "BitXor" => IrBinOp::Bits(BitOp::Xor),
                    "Shl" => IrBinOp::Bits(BitOp::Shl),
                    "Shr" => IrBinOp::Bits(BitOp::Shr),
                    "Min" => IrBinOp::Bits(BitOp::Min),
                    "Max" => IrBinOp::Bits(BitOp::Max),
                    _ => return None,
                };
                IrExprKind::Binary { op, lhs: self.boxed(&x["lhs"])?, rhs: self.boxed(&x["rhs"])? }
            }
            "If" => IrExprKind::If { cond: self.boxed(&x["cond"])?, then_branch: self.boxed(&x["then_branch"])?, else_branch: self.boxed(&x["else_branch"])? },
            "Tuple" if list(x).is_empty() => IrExprKind::Unit,
            "Tuple" => IrExprKind::Tuple(self.all(x)?),
            "TupleGet" => IrExprKind::TupleGet { tuple: self.boxed(&x["tuple"])?, index: x["index"].as_u64()? as u16 },
            "MakeRecord" => {
                let field = |f: &Json| Some(IrField { name: f[0].as_str()?.to_string(), value: self.expr(&f[1])?, if_present: false });
                IrExprKind::MakeModule(list(x).iter().map(field).collect::<Option<_>>()?)
            }
            "GetField" => IrExprKind::GetField { module: self.boxed(&x["record"])?, name: x["name"].as_str()?.to_string() },
            "MakeCtor" => IrExprKind::MakeCtor { ctor_id: self.ctor(x)?, args: self.all(&x["args"])? },
            "Block" => {
                let stmts = self.stmts(&x["stmts"])?;
                IrExprKind::Block { id: BlockId(u32::MAX), stmts, result: self.boxed(&x["result"])? }
            }
            "Case" => self.case(x, Self::expr)?,
            _ => return None,
        };
        Some(kind.at(self.span))
    }

    fn pattern(&mut self, p: &Json) -> Option<IrPat> {
        if p == "Wild" {
            return Some(IrPat::Wild);
        }
        let (kind, x) = p.as_object()?.iter().next()?;
        Some(match kind.as_str() {
            "Bind" => IrPat::Bind(self.define(x)?),
            "Int" => IrPat::Int(x.as_i64()?),
            "Bool" => IrPat::Bool(x.as_bool()?),
            "Tuple" => IrPat::Tuple(list(x).iter().map(|p| self.pattern(p)).collect::<Option<_>>()?),
            "Or" => IrPat::Or(list(x).iter().map(|p| self.pattern(p)).collect::<Option<_>>()?),
            "Ctor" => IrPat::Ctor { ctor_id: self.ctor(x)?, args: list(&x["args"]).iter().map(|p| self.pattern(p)).collect::<Option<_>>()? },
            "As" => IrPat::As { slot: self.define(&x["slot"])?, pat: Box::new(self.pattern(&x["pat"])?) },
            "Range" => {
                let end = |n: &Json| Some(Box::new(IrExprKind::Int(n.as_i64()?).at(self.span)));
                IrPat::Range { inclusive: true, start: end(&x[0])?, end: end(&x[1])? }
            }
            _ => return None,
        })
    }
}
