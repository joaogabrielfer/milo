//! What every program in Core IR has to be like, before and after each pass.

use crate::is_cell;
use milo_ir::{BlockId, CaptureSource, IrExpr, IrExprKind, IrPat, IrPatFieldKind, IrProgram, IrStmt, IrTypeTag};
use std::collections::HashSet;

type Result = std::result::Result<(), String>;

/// Finds the first thing that is wrong with a program:
///
/// - a local that isn't defined where it is read, is defined twice, or is beyond `num_locals`;
/// - a global, function or constructor that doesn't exist, or a constructor with the wrong number
///   of arguments;
/// - an early return to a block that isn't around it;
/// - a tail call that isn't last.
pub fn check(program: &IrProgram) -> Result {
    for f in &program.functions {
        body(program, f.arity, Some(f.num_locals.max(f.arity)), &f.body).map_err(|e| format!("in `{}`, {e}", f.name))?;
    }
    for g in &program.globals {
        if let Some(init) = &g.init {
            body(program, 0, None, init).map_err(|e| format!("in `{}`, {e}", g.name))?;
        }
    }
    Ok(())
}

fn body(program: &IrProgram, arity: u16, num_locals: Option<u16>, e: &IrExpr) -> Result {
    let mut c = Check { program, num_locals, defined: (0..arity).collect(), visible: (0..arity).collect(), blocks: Vec::new() };
    c.expr(e, true)
}

struct Check<'a> {
    program: &'a IrProgram,
    num_locals: Option<u16>,
    /// Every local that has a definition.
    defined: HashSet<u16>,
    /// The ones that can be read here, in order.
    visible: Vec<u16>,
    /// The blocks around this place, and whether their result is the result of the function.
    blocks: Vec<(BlockId, bool)>,
}

fn all(mut results: impl Iterator<Item = Result>) -> Result {
    results.try_for_each(|r| r)
}

impl Check<'_> {
    fn define(&mut self, slot: u16) -> Result {
        if self.num_locals.is_some_and(|n| slot >= n) {
            return Err(format!("local#{slot} is not one of the locals"));
        }
        if !self.defined.insert(slot) {
            return Err(format!("local#{slot} is defined twice"));
        }
        self.visible.push(slot);
        Ok(())
    }

    fn read(&self, slot: u16) -> Result {
        if self.visible.contains(&slot) { Ok(()) } else { Err(format!("local#{slot} is read where it isn't defined")) }
    }

    fn function(&self, id: u32) -> Result {
        if (id as usize) < self.program.functions.len() { Ok(()) } else { Err(format!("fn#{id} doesn't exist")) }
    }

    /// `last` is whether the value of `e` is the result of the function.
    fn expr(&mut self, mut e: &IrExpr, mut last: bool) -> Result {
        // A long list is as deep as it is long.
        while let (true, IrExprKind::MakeCtor { args, .. }) = (is_cell(e), &e.kind) {
            self.expr(&args[0], false)?;
            (e, last) = (&args[1], false);
        }
        let scope = self.visible.len();
        let result = self.expr_in(e, last);
        self.visible.truncate(scope);
        result
    }

    fn expr_in(&mut self, e: &IrExpr, last: bool) -> Result {
        match &e.kind {
            IrExprKind::Local(s) => self.read(*s),
            IrExprKind::Global(g) if *g as usize >= self.program.globals.len() => Err(format!("global#{g} doesn't exist")),
            IrExprKind::Sibling(id) => self.function(id.0),
            IrExprKind::MakeClosure { fn_id, captures } => {
                self.function(fn_id.0)?;
                all(captures.iter().map(|c| match c {
                    CaptureSource::Local(s) => self.read(*s),
                    CaptureSource::Sibling(id) => self.function(id.0),
                    CaptureSource::Capture(_) => Ok(()),
                }))
            }
            IrExprKind::MakeCtor { ctor_id, args } => {
                self.ctor(ctor_id.0, args.len())?;
                all(args.iter().map(|a| self.expr(a, false)))
            }
            IrExprKind::If { cond, then_branch, else_branch } => {
                self.expr(cond, false)?;
                self.expr(then_branch, last)?;
                self.expr(else_branch, last)
            }
            IrExprKind::Block { id, stmts, result } => {
                self.blocks.push((*id, last));
                for s in stmts {
                    match s {
                        IrStmt::StoreLocal { slot, value } => {
                            self.expr(value, false)?;
                            self.define(*slot)?;
                        }
                        IrStmt::Expr(e) => self.expr(e, false)?,
                    }
                }
                self.expr(result, last)?;
                self.blocks.pop();
                Ok(())
            }
            IrExprKind::Attempt { fast, slow } => {
                match &fast.kind {
                    IrExprKind::Call { callee, is_tail: false, .. } if matches!(callee.kind, IrExprKind::Global(g) if self.program.globals[g as usize].fn_id.is_some()) => {}
                    _ => return Err("only a call of a function at the top can be attempted".into()),
                }
                self.expr(fast, false)?;
                self.expr(slow, last)
            }
            IrExprKind::EarlyReturn { target: None, value } => self.expr(value, true),
            IrExprKind::EarlyReturn { target: Some(id), value } => {
                match self.blocks.iter().rev().find(|(b, _)| b == id) {
                    Some((_, last)) => self.expr(value, *last),
                    None => Err(format!("an early return leaves block#{}, which isn't around it", id.0)),
                }
            }
            IrExprKind::Case { scrutinee, branches, .. } => {
                self.expr(scrutinee, false)?;
                for b in branches {
                    let scope = self.visible.len();
                    self.pattern(&b.pat)?;
                    if let Some(g) = &b.guard {
                        self.expr(g, false)?;
                    }
                    self.expr(&b.body, last)?;
                    self.visible.truncate(scope);
                }
                Ok(())
            }
            IrExprKind::For { pat, source, body } => {
                self.expr(source, false)?;
                self.pattern(pat)?;
                self.expr(body, false)
            }
            IrExprKind::Loop { slot, init, body } => {
                self.expr(init, false)?;
                let scope = self.visible.len();
                self.pattern(&IrPat::Bind(*slot))?;
                self.expr(body, false)?;
                self.visible.truncate(scope);
                Ok(())
            }
            IrExprKind::Call { is_tail: true, .. } if !last => Err("a tail call isn't the last thing".into()),
            _ => {
                let mut result = Ok(());
                e.for_each_child(&mut |x| {
                    if result.is_ok() {
                        result = self.expr(x, false);
                    }
                });
                result
            }
        }
    }

    fn ctor(&self, id: u32, args: usize) -> Result {
        match self.program.constructors.get(id as usize) {
            Some(c) if c.arity as usize == args => Ok(()),
            Some(c) => Err(format!("`{}` has {args} arguments", c.name)),
            None => Err(format!("constructor #{id} doesn't exist")),
        }
    }

    fn pattern(&mut self, p: &IrPat) -> Result {
        match p {
            IrPat::Bind(s) => self.define(*s),
            IrPat::As { pat, slot } => {
                self.pattern(pat)?;
                self.define(*slot)
            }
            IrPat::Tuple(ps) => all(ps.iter().map(|p| self.pattern(p))),
            IrPat::Ctor { ctor_id, args } => {
                self.ctor(ctor_id.0, args.len())?;
                all(args.iter().map(|p| self.pattern(p)))
            }
            IrPat::Or(ps) => {
                // They bind the same locals.
                let (defined, visible) = (self.defined.clone(), self.visible.len());
                for p in ps {
                    self.defined = defined.clone();
                    self.visible.truncate(visible);
                    self.pattern(p)?;
                }
                Ok(())
            }
            IrPat::TypeTest { pat, tag } => {
                self.tag(tag)?;
                self.pattern(pat)
            }
            IrPat::Range { start, end, .. } => {
                self.expr(start, false)?;
                self.expr(end, false)
            }
            IrPat::Module(fields) => {
                for f in fields {
                    if let Some(t) = &f.tag {
                        self.tag(t)?;
                    }
                    if let IrPatFieldKind::Default(e) = &f.kind {
                        self.expr(e, false)?;
                    }
                    self.define(f.slot)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn tag(&self, t: &IrTypeTag) -> Result {
        match t {
            IrTypeTag::Ctor(id) if id.0 as usize >= self.program.constructors.len() => {
                Err(format!("constructor #{} doesn't exist", id.0))
            }
            IrTypeTag::CtorOf(id, ts) => {
                self.ctor(id.0, ts.len())?;
                all(ts.iter().map(|t| self.tag(t)))
            }
            IrTypeTag::Tuple(ts) | IrTypeTag::Union(ts) | IrTypeTag::All(ts) => all(ts.iter().map(|t| self.tag(t))),
            IrTypeTag::Module(fs) => all(fs.iter().map(|(_, _, t)| self.tag(t))),
            IrTypeTag::Not(t) => self.tag(t),
            _ => Ok(()),
        }
    }
}
