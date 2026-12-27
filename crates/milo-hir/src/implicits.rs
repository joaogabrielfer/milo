//! Implicit arguments. The type checker chose them (`Facts::evidence`); here they become ordinary
//! arguments, so the IR doesn't know about them.
//!
//! - A **definition** takes them first, in the same call as the others: `show .{S: …} x` is a
//!   function of two arguments.
//! - A **value** with such a type can come from anywhere, so all of them work the same way: it is a
//!   function of the implicit arguments, which gives the function of the others. `lower_use` makes
//!   one out of a definition where it isn't called.

use crate::{sources, FnCtx, Lowerer};
use milo_ir::{BlockId, BuiltinId, FnId, IrBinOp, IrBranch, IrExpr, IrExprKind, IrField, IrFn, IrPat, IrStmt, IrUnaryOp, ListFn, Native, CTOR_CONS, CTOR_ERR, CTOR_GREATER, CTOR_LESS, CTOR_NIL};
use milo_syntax::ast::*;
use milo_syntax::{evidence_name, is_prelude, pun_expr, std_file, union_module, Span, ROOT};
use milo_types::Evidence;

/// How many arguments a definition takes.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Takes {
    pub implicit: usize,
    pub params: usize,
}

/// What a function of the runtime was given for something that it needs.
#[derive(Clone)]
enum Given {
    Module(IrExpr),
    /// The runtime does it itself.
    Native,
    /// The same, for a string to show.
    Text,
}

/// One clause of a function.
pub(crate) struct Clause<'a> {
    /// The names of each implicit parameter.
    pub implicits: Vec<Vec<String>>,
    pub params: &'a [Pat],
    pub body: &'a Expr,
    pub span: Span,
}

impl Clause<'_> {
    pub fn takes(&self) -> Takes {
        Takes { implicit: self.implicits.len(), params: self.params.len() }
    }
}

/// The ordinary arguments of a call, which are lowered already.
pub(crate) struct Call {
    pub args: Vec<IrExpr>,
    pub span: Span,
    pub is_tail: bool,
}

fn call(callee: IrExpr, args: Vec<IrExpr>, is_tail: bool, span: Span) -> IrExpr {
    IrExprKind::Call { callee: Box::new(callee), args, is_tail }.at(span)
}

/// What the runtime does in place of a module of the prelude: an instance for a built-in type, or
/// what the root gives.
pub(crate) fn native_of(item: &Item, def: &Def) -> Option<Native> {
    let named = |te: &TypeExpr| match &te.kind {
        TypeKind::Named { path, args } => Some((path.last()?.name.clone(), args.first().cloned())),
        _ => None,
    };
    if matches!(&def.lhs, DefLhs::Name(id) if id.name == ROOT) {
        return Some(Native::Root);
    }
    if let Some((path, _)) = std_file(item.span.file) {
        let DefLhs::Name(id) = &def.lhs else { return None };
        return list_fn(path, &id.name);
    }
    if !is_prelude(item.span.file) || !item.attrs.iter().any(|a| a.is("implicit")) {
        return None;
    }
    let (signature, of) = named(&def.ret.as_ref()?.1)?;
    match signature.as_str() {
        "Showable" => Some(Native::Show),
        "Eq" => Some(Native::Eq),
        "Sequence" => Some(Native::Walk),
        "Applicative" if of.as_ref().and_then(named).is_some_and(|(n, _)| n == "List") => Some(Native::Lists),
        "Writes" => match &of?.kind {
            TypeKind::Atom(a) if a == "out" => Some(Native::Out),
            _ => Some(Native::Err),
        },
        // There is none for lists.
        "Ord" => match named(&of?)?.0.as_str() {
            "Int" | "String" => Some(Native::Order),
            "Float" => Some(Native::FloatOrder),
            _ => None,
        },
        _ => None,
    }
}

fn list_fn(path: &str, name: &str) -> Option<Native> {
    Some(Native::List(match (path, name.rsplit('.').next()?) {
        ("std/list.milo", "fold") => ListFn::Fold,
        ("std/list.milo", "map") => ListFn::Map,
        ("std/list.milo", "filter") => ListFn::Filter,
        ("std/list.milo", "filter_map") => ListFn::FilterMap,
        ("std/range.milo", "to_list") => ListFn::Counted,
        _ => return None,
    }))
}

fn member_of(module: IrExpr, name: &str, span: Span) -> IrExpr {
    IrExprKind::GetField { module: Box::new(module), name: name.into() }.at(span)
}

/// Whether `name` stands for a fixed argument next to a hole (`fill_holes`).
fn is_fixed(name: &str) -> bool {
    name.starts_with("__fixed_")
}

impl Lowerer {
    /// `S`, and the name that evidence uses for it.
    fn parameter_names(&self, implicits: &[SigMember]) -> Vec<Vec<String>> {
        implicit_params(implicits)
            .filter(|(_, te)| !self.facts.planned.contains(&te.span))
            .map(|(id, _)| vec![id.name.clone(), evidence_name(&id.name, id.span)])
            .collect()
    }

    // ---- Definitions ---------------------------------------------------------------------

    /// The parameters that inference added to a function.
    fn forwarded(&self, def: &Def) -> &[String] {
        let DefLhs::Name(id) = &def.lhs else { return &[] };
        self.facts.forwarded.get(&id.span).map_or(&[], Vec::as_slice)
    }

    /// Whether `def` is lowered as a function. A lambda with a name is one if it takes implicits.
    pub(crate) fn is_fn(&self, def: &Def) -> bool {
        def.is_function() || !self.forwarded(def).is_empty()
    }

    /// What a function takes, by its first clause.
    pub(crate) fn takes_of_def(&self, def: &Def) -> Takes {
        Takes { implicit: self.parameter_names(&def.implicits).len() + self.forwarded(def).len(), params: def.params.len() }
    }

    pub(crate) fn note_takes(&mut self, id: FnId, takes: Takes) {
        if takes.implicit > 0 {
            self.fn_takes.insert(id, takes);
        }
    }

    /// Notes what a local function is and takes.
    pub(crate) fn note_local(&mut self, id: &Ident, slot: u16, fn_id: FnId) {
        let (takes, key) = (self.fn_takes.get(&fn_id).copied(), self.evidence_key(id));
        let ctx = self.fn_stack.last_mut().expect("inside a context");
        if let Some(takes) = takes {
            ctx.takes.insert(slot, takes);
        }
        if let Some(key) = key {
            ctx.bind_existing(key, slot);
        }
    }

    /// The name that evidence uses for the definition `id`, if any does.
    pub(crate) fn evidence_key(&self, id: &Ident) -> Option<String> {
        if self.evidence_names.is_empty() {
            return None;
        }
        Some(evidence_name(&id.name, id.span)).filter(|key| self.evidence_names.contains(key))
    }

    /// Where the evidence `key` is used inside `span`.
    pub(crate) fn evidence_uses(&self, key: &str, span: Span) -> Vec<Span> {
        let inside = |s: &Span| s.file == span.file && span.start <= s.start && s.end <= span.end;
        let uses = self.facts.evidence.iter().filter(|(s, all)| inside(s) && all.iter().any(|e| e.names().contains(&key)));
        uses.map(|(s, _)| *s).collect()
    }

    /// The clauses of a function, with the names of all its implicit parameters.
    pub(crate) fn clauses_of<'a>(&self, clauses: &[(&'a Def, Span)]) -> Vec<Clause<'a>> {
        let first = clauses[0].0;
        let added = self.forwarded(first);
        let clause = |(def, span): &(&'a Def, Span)| {
            let own = if def.implicits.is_empty() { &first.implicits } else { &def.implicits };
            let mut implicits = self.parameter_names(own);
            implicits.extend(added.iter().map(|key| vec![key.clone()]));
            Clause { implicits, params: &def.params, body: &def.body, span: *span }
        };
        clauses.iter().map(clause).collect()
    }

    // ---- Uses ----------------------------------------------------------------------------

    /// What the definition that `name` is here takes, if some of it is implicit.
    fn takes_of(&self, name: &str) -> Option<Takes> {
        for ctx in self.fn_stack.iter().rev() {
            if let Some(slot) = ctx.lookup_local(name) {
                return ctx.takes.get(&slot).copied();
            }
            if let Some(id) = ctx.lookup_sibling(name) {
                return self.fn_takes.get(&id).copied();
            }
        }
        let slot = *self.global_names.get(name)?;
        self.fn_takes.get(&self.globals[slot as usize].fn_id?).copied()
    }

    /// Whether a call of `callee` passes it implicit arguments.
    pub(crate) fn takes_implicitly(&self, callee: &Expr) -> bool {
        match &callee.kind {
            ExprKind::Paren(e) => !self.facts.receives.contains_key(&callee.span) && self.takes_implicitly(e),
            // What is at its place in the source has been evaluated, with its evidence.
            ExprKind::Ident(name) if is_fixed(name) => false,
            ExprKind::Ident(_) | ExprKind::ImplicitApp { .. } => self.facts.evidence.contains_key(&callee.span),
            _ => false,
        }
    }

    /// The implicit arguments for the value of `e`.
    pub(crate) fn evidence_at(&mut self, e: &Expr) -> Option<Vec<IrExpr>> {
        if matches!(&e.kind, ExprKind::Ident(name) if is_fixed(name)) {
            return None;
        }
        let evidence = self.facts.evidence.get(&e.span)?.clone();
        Some(evidence.iter().map(|x| self.lower_evidence(x, &[], e.span)).collect())
    }

    fn lower_evidence(&mut self, e: &Evidence, given: &[IrExpr], span: Span) -> IrExpr {
        match e {
            Evidence::Given(i) => given[*i].clone(),
            Evidence::Native | Evidence::Text => unreachable!("only operators have it, and they look for it first"),
            Evidence::Shown => {
                let show = IrExprKind::Builtin(BuiltinId::Show).at(span);
                IrExprKind::MakeModule(vec![IrField { name: "error".into(), value: show, if_present: false }]).at(span)
            }
            Evidence::Name(key, args) => {
                let args: Vec<IrExpr> = args.iter().map(|a| self.lower_evidence(a, given, span)).collect();
                let evidence = Some(args).filter(|a| !a.is_empty());
                self.lower_name(key, evidence, None, span)
            }
            Evidence::Cases(cases, args) => {
                let args = args.iter().map(|a| self.lower_evidence(a, given, span)).collect();
                self.with_evidence(args, span, |l, names| l.lower_expr(&union_module(cases.signature, &cases.tests, names), false))
            }
        }
    }

    /// Lowers a name, or `f.{…}`, with the implicit arguments that it is given.
    pub(crate) fn lower_use(&mut self, e: &Expr, args: Option<Call>, exclude: Option<&[Ident]>) -> IrExpr {
        match &e.kind {
            ExprKind::Paren(inner) => self.lower_use(inner, args, exclude),
            ExprKind::ImplicitApp { target, args: given } => {
                let given: Vec<IrExpr> = given
                    .iter()
                    .map(|a| match a {
                        ImplicitArg::Positional(x) | ImplicitArg::Named { value: x, .. } => self.lower_expr_excluding(x, exclude, false),
                        ImplicitArg::Pun(path, _) => self.lower_expr_excluding(&pun_expr(path), exclude, false),
                    })
                    .collect();
                let evidence = self.facts.evidence.get(&e.span).cloned();
                let evidence = evidence.map(|all| all.iter().map(|x| self.lower_evidence(x, &given, e.span)).collect());
                let mut target = &**target;
                while let ExprKind::Paren(inner) = &target.kind {
                    target = inner;
                }
                match &target.kind {
                    ExprKind::Ident(name) => self.lower_name(name, evidence, args, target.span),
                    _ => {
                        let value = self.lower_expr_excluding(target, exclude, false);
                        self.apply_value(value, evidence, args, e.span)
                    }
                }
            }
            ExprKind::Ident(name) => {
                if self.takes_of(name).is_none() {
                    let value = self.resolve_ident(name, e.span);
                    let IrExprKind::Builtin(b) = value.kind else {
                        let evidence = self.evidence_at(e);
                        return self.apply_value(value, evidence, args, e.span);
                    };
                    // What only the prelude uses needs nothing.
                    let given = if name.starts_with('~') { Some(Vec::new()) } else { self.given_at(e.span) };
                    return self.lower_builtin(b, given, args, e.span);
                }
                let evidence = self.evidence_at(e);
                self.lower_name(name, evidence, args, e.span)
            }
            _ => unreachable!("only names are used like this"),
        }
    }

    pub(crate) fn lower_name(&mut self, name: &str, evidence: Option<Vec<IrExpr>>, args: Option<Call>, span: Span) -> IrExpr {
        let Some(takes) = self.takes_of(name) else {
            let value = self.resolve_ident(name, span);
            if let IrExprKind::Builtin(b) = value.kind {
                let given = evidence.map(|all| all.into_iter().map(Given::Module).collect());
                return self.lower_builtin(b, given, args, span);
            }
            return self.apply_value(value, evidence, args, span);
        };
        let Some(evidence) = evidence else {
            // The value itself. A definition with no other parameters is one already.
            if takes.params == 0 {
                return self.resolve_ident(name, span);
            }
            return self.closure(takes.implicit, span, |l, evidence| {
                l.closure(takes.params, span, |l, args| {
                    let evidence = evidence.iter().map(|n| l.resolve_ident(n, span));
                    let all = evidence.collect::<Vec<_>>().into_iter().chain(args.iter().map(|n| l.resolve_ident(n, span)));
                    let all = all.collect();
                    call(l.resolve_ident(name, span), all, true, span)
                })
            });
        };
        match args {
            Some(c) if c.args.len() == takes.params => {
                let all = evidence.into_iter().chain(c.args).collect();
                call(self.resolve_ident(name, span), all, c.is_tail, c.span)
            }
            args if takes.params == 0 => {
                let value = call(self.resolve_ident(name, span), evidence, false, span);
                self.apply_value(value, None, args, span)
            }
            args => {
                // The evidence is made once, however often the function is called.
                let value = self.with_evidence(evidence, span, |l, names| {
                    l.closure(takes.params, span, |l, args| {
                        let all = names.iter().chain(args).map(|n| l.resolve_ident(n, span)).collect();
                        call(l.resolve_ident(name, span), all, true, span)
                    })
                });
                match args {
                    Some(c) => call(value, c.args, c.is_tail, c.span),
                    None => value,
                }
            }
        }
    }

    // ---- Operators -----------------------------------------------------------------------

    /// Whether what is at `span` needs no module: all is like that before types are known. A name
    /// without evidence later is a value that takes the module when it is used.
    fn is_native(&self, span: Span) -> bool {
        match self.facts.evidence.get(&span) {
            None => self.names_only,
            Some(e) => matches!(e[..], [Evidence::Native | Evidence::Text]),
        }
    }

    /// The text of `value`, for the expression at `span` that shows it.
    pub(crate) fn lower_shown(&mut self, value: IrExpr, span: Span) -> IrExpr {
        if let Some([Evidence::Text]) = self.facts.evidence.get(&span).map(Vec::as_slice) {
            return value;
        }
        match self.operator_module(span) {
            Some(module) => self.show_with(module, value),
            None => self.wrap_show(value),
        }
    }

    /// The module that the operator at `span` uses, if it needs one.
    pub(crate) fn operator_module(&mut self, span: Span) -> Option<IrExpr> {
        if self.is_native(span) {
            return None;
        }
        let evidence = self.facts.evidence.get(&span)?[0].clone();
        Some(self.lower_evidence(&evidence, &[], span))
    }

    /// `a * b`, `-a` and the others, with the module that does it.
    pub(crate) fn combine_with(&mut self, module: IrExpr, member: &str, args: Vec<IrExpr>, is_tail: bool, span: Span) -> IrExpr {
        call(member_of(module, member, span), args, is_tail, span)
    }

    /// `for pat in source => body`, with the module that takes `source` apart. `body` leaves the
    /// block `id` by itself if it fails.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn loop_with(&mut self, module: IrExpr, source: IrExpr, pat: IrPat, body: IrExpr, id: BlockId, from: Span, span: Span) -> IrExpr {
        let ctx = self.fn_stack.last_mut().expect("inside a context");
        let (left, rest) = (ctx.alloc_local(None), ctx.alloc_local(None));
        let mut stmts = Vec::new();
        let module = match module.kind {
            IrExprKind::Global(_) | IrExprKind::Local(_) | IrExprKind::Capture(_) => module,
            // Made once, and before the first item.
            _ => {
                let slot = ctx.alloc_local(None);
                stmts.push(IrStmt::StoreLocal { slot, value: module });
                IrExprKind::Local(slot).at(span)
            }
        };
        let next = call(member_of(module, "uncons", from), vec![IrExprKind::Local(left).at(from)], false, from);
        let end = IrExprKind::EarlyReturn { target: Some(id), value: Box::new(IrExprKind::Unit.at(span)) }.at(span);
        let again = IrExprKind::Block { id: self.fresh_block(), stmts: vec![IrStmt::Expr(body)], result: Box::new(IrExprKind::Local(rest).at(span)) }.at(span);
        let case = IrExprKind::Case {
            scrutinee: Box::new(next),
            branches: vec![
                IrBranch { pat: IrPat::Ctor { ctor_id: CTOR_NIL, args: Vec::new() }, guard: None, body: end, span },
                IrBranch { pat: IrPat::Ctor { ctor_id: CTOR_CONS, args: vec![pat, IrPat::Bind(rest)] }, guard: None, body: again, span },
            ],
            pass_through: false,
        };
        let looped = IrExprKind::Loop { slot: left, init: Box::new(source), body: Box::new(case.at(span)) }.at(span);
        IrExprKind::Block { id, stmts, result: Box::new(looped) }.at(span)
    }

    /// `a == b`, `a < b` and the others, with the module that compares.
    ///
    /// `a > b` is `b < a`. That is the same for everything with an order. A NaN has none, and
    /// `compare` still has to answer: it says `Greater` both ways, so all four are `False`.
    pub(crate) fn compare_with(&mut self, module: IrExpr, op: IrBinOp, mut args: Vec<IrExpr>, span: Span) -> IrExpr {
        if let IrBinOp::Eq | IrBinOp::Ne = op {
            let same = call(member_of(module, "eq", span), args, false, span);
            return match op {
                IrBinOp::Eq => same,
                _ => IrExprKind::Unary { op: IrUnaryOp::Not, expr: Box::new(same) }.at(span),
            };
        }
        // `a` is still evaluated first.
        let mut stmts = Vec::new();
        if let IrBinOp::Gt | IrBinOp::Ge = op {
            let is_ready = |x: &IrExpr| matches!(x.kind, IrExprKind::Local(_) | IrExprKind::Capture(_) | IrExprKind::Int(_) | IrExprKind::Float(_) | IrExprKind::String(_));
            if !args.iter().any(is_ready) {
                for x in &mut args {
                    let slot = self.fn_stack.last_mut().expect("inside a context").alloc_local(None);
                    let value = std::mem::replace(x, IrExprKind::Local(slot).at(span));
                    stmts.push(IrStmt::StoreLocal { slot, value });
                }
            }
            args.reverse();
        }
        let found = call(member_of(module, "compare", span), args, false, span);
        let (op, ctor_id) = match op {
            IrBinOp::Lt | IrBinOp::Gt => (IrBinOp::Eq, CTOR_LESS),
            _ => (IrBinOp::Ne, CTOR_GREATER),
        };
        let which = IrExprKind::MakeCtor { ctor_id, args: Vec::new() }.at(span);
        let result = IrExprKind::Binary { op, lhs: Box::new(found), rhs: Box::new(which) }.at(span);
        if stmts.is_empty() {
            return result;
        }
        IrExprKind::Block { id: self.fresh_block(), stmts, result: Box::new(result) }.at(span)
    }

    /// The text of `value`, by the module that shows it.
    pub(crate) fn show_with(&self, module: IrExpr, value: IrExpr) -> IrExpr {
        let span = value.span;
        call(member_of(module, "show", span), vec![value], false, span)
    }

    /// The message for the error in `failure`, an `Err`, by the module that gives it.
    pub(crate) fn message_of(&mut self, module: IrExpr, failure: IrExpr, span: Span) -> IrExpr {
        let error = self.fn_stack.last_mut().expect("inside a context").alloc_local(None);
        let pat = IrPat::Ctor { ctor_id: CTOR_ERR, args: vec![IrPat::Bind(error)] };
        let body = call(member_of(module, "error", span), vec![IrExprKind::Local(error).at(span)], false, span);
        let branches = vec![IrBranch { pat, guard: None, body, span }];
        IrExprKind::Case { scrutinee: Box::new(failure), branches, pass_through: false }.at(span)
    }

    /// The function that the root calls for `main` or a test: the same, but an error that has an
    /// `Error` becomes its message.
    pub(crate) fn with_message(&mut self, ends: FnId, slot: u16, name: &str, def: &Def) -> FnId {
        let DefLhs::Name(id) = &def.lhs else { return ends };
        self.fn_stack.push(FnCtx::new(Vec::new(), Vec::new()));
        let unit = self.fn_stack.last_mut().expect("just pushed").alloc_local(None);
        let module = self.operator_module(id.span);
        let ctx = self.fn_stack.last_mut().expect("just pushed");
        let Some(module) = module else {
            self.fn_stack.pop();
            return ends;
        };
        let (span, fn_id) = (def.body.span, FnId(self.functions.len() as u32));
        let (error, result) = (ctx.alloc_local(None), ctx.alloc_local(None));
        let local = |slot| IrExprKind::Local(slot).at(span);
        let given = call(IrExprKind::Global(slot).at(span), vec![local(unit)], false, span);
        let failed = |of: IrExpr| IrExprKind::MakeCtor { ctor_id: CTOR_ERR, args: vec![of] }.at(span);
        let branch = |pat: IrPat, body: IrExpr| IrBranch { pat, guard: None, body, span };
        let is = |of: IrPat| IrPat::Ctor { ctor_id: CTOR_ERR, args: vec![of] };
        let message = call(member_of(module, "error", span), vec![local(error)], false, span);
        let branches = vec![
            // It says nothing.
            branch(is(IrPat::Unit), failed(IrExprKind::Unit.at(span))),
            branch(is(IrPat::Bind(error)), failed(message)),
            branch(IrPat::Bind(result), local(result)),
        ];
        let body = IrExprKind::Case { scrutinee: Box::new(given), branches, pass_through: false }.at(span);
        let ctx = self.fn_stack.pop().expect("just pushed");
        self.functions.push(IrFn { id: fn_id, name: format!("{name}~ends"), arity: 1, num_locals: ctx.next_local, body, span });
        fn_id
    }

    /// What the function of the runtime at `span` is given, unless it is a value that gets it later.
    fn given_at(&mut self, span: Span) -> Option<Vec<Given>> {
        let Some(evidence) = self.facts.evidence.get(&span).cloned() else {
            return self.names_only.then(Vec::new);
        };
        let given = |e: &Evidence| match e {
            Evidence::Native => Given::Native,
            Evidence::Text => Given::Text,
            e => Given::Module(self.lower_evidence(e, &[], span)),
        };
        Some(evidence.iter().map(given).collect())
    }

    /// A function of the runtime, with the modules that it was given for what it needs.
    fn lower_builtin(&mut self, b: BuiltinId, given: Option<Vec<Given>>, args: Option<Call>, span: Span) -> IrExpr {
        let builtin = IrExprKind::Builtin(b).at(span);
        let takes = match b {
            BuiltinId::Show | BuiltinId::Panic => 1,
            BuiltinId::Println | BuiltinId::Eprintln => 2,
            _ => return self.apply_value(builtin, None, args, span),
        };
        let Some(given) = given else {
            return self.closure(takes, span, |l, names| {
                let modules = names.iter().map(|n| Given::Module(l.resolve_ident(n, span))).collect();
                l.lower_builtin(b, Some(modules), None, span)
            });
        };
        if given.iter().all(|g| matches!(g, Given::Native | Given::Text)) {
            return match args {
                Some(mut c) if b == BuiltinId::Show => self.lower_shown(c.args.remove(0), span),
                args => self.apply_value(builtin, None, args, span),
            };
        }
        match args {
            Some(mut c) if c.args.len() == 1 => self.call_builtin(b, given, c.args.remove(0), c.is_tail, c.span),
            args => {
                // The modules are made once, however often the function is called.
                let modules = given.iter().map(|g| if let Given::Module(m) = g { m.clone() } else { IrExprKind::Unit.at(span) }).collect();
                let value = self.with_evidence(modules, span, |l, names| {
                    l.closure(1, span, |l, args| {
                        let module = |(g, n): (Given, &String), l: &mut Self| match g {
                            Given::Module(_) => Given::Module(l.resolve_ident(n, span)),
                            native => native,
                        };
                        let given = given.into_iter().zip(names).map(|x| module(x, l)).collect();
                        let x = l.resolve_ident(&args[0], span);
                        l.call_builtin(b, given, x, true, span)
                    })
                });
                self.apply_value(value, None, args, span)
            }
        }
    }

    fn call_builtin(&mut self, b: BuiltinId, given: Vec<Given>, x: IrExpr, is_tail: bool, span: Span) -> IrExpr {
        let mut given = given.into_iter();
        let mut next = || given.next().unwrap_or(Given::Native);
        let shown = |l: &Self, g: Given| match g {
            Given::Module(m) => l.show_with(m, x.clone()),
            Given::Text => x.clone(),
            Given::Native => l.wrap_show(x.clone()),
        };
        match b {
            BuiltinId::Panic => match next() {
                Given::Module(m) => call(member_of(m, "panic", span), vec![x], is_tail, span),
                _ => call(IrExprKind::Builtin(b).at(span), vec![x], is_tail, span),
            },
            BuiltinId::Show => shown(self, next()),
            _ => match (next(), next()) {
                (s, Given::Module(w)) => {
                    let line = vec![shown(self, s), IrExprKind::String("\n".into()).at(span)];
                    call(member_of(w, "write", span), vec![IrExprKind::ConcatAll(line).at(span)], is_tail, span)
                }
                (Given::Module(m), _) => call(IrExprKind::Builtin(b).at(span), vec![self.show_with(m, x)], is_tail, span),
                _ => call(IrExprKind::Builtin(b).at(span), vec![x], is_tail, span),
            },
        }
    }

    /// Stops the program with `message`, for the `!!` at `at`.
    pub(crate) fn lower_panic(&mut self, message: IrExpr, at: Span, span: Span) -> IrExpr {
        let given = self.given_at(at).unwrap_or_default();
        self.call_builtin(BuiltinId::Panic, given, message, false, span)
    }

    /// What `body` makes where the evidence has the names that it gets.
    fn with_evidence(&mut self, evidence: Vec<IrExpr>, span: Span, body: impl FnOnce(&mut Self, &[String]) -> IrExpr) -> IrExpr {
        let id = self.fresh_block();
        self.fn_stack.last_mut().expect("inside a context").scopes.push(Default::default());
        let mut stmts = Vec::new();
        let mut names = Vec::new();
        for value in evidence {
            let n = self.fresh_name("evidence~");
            let slot = self.fn_stack.last_mut().expect("still there").alloc_local(Some(n.clone()));
            stmts.push(IrStmt::StoreLocal { slot, value });
            names.push(n);
        }
        let value = body(self, &names);
        self.fn_stack.last_mut().expect("still there").scopes.pop();
        IrExprKind::Block { id, stmts, result: Box::new(value) }.at(span)
    }

    /// Calls a value with its implicit arguments, and then with the others.
    fn apply_value(&mut self, value: IrExpr, evidence: Option<Vec<IrExpr>>, args: Option<Call>, span: Span) -> IrExpr {
        let value = match evidence {
            Some(evidence) => call(value, evidence, false, span),
            None => value,
        };
        match args {
            Some(c) => call(value, c.args, c.is_tail, c.span),
            None => value,
        }
    }

    // ---- Functions of implicit arguments ---------------------------------------------------

    /// A function whose body `body` makes from the names of its parameters.
    fn closure(&mut self, arity: usize, span: Span, body: impl FnOnce(&mut Self, &[String]) -> IrExpr) -> IrExpr {
        let names: Vec<String> = (0..arity).map(|_| self.fresh_name("implicit~")).collect();
        self.closure_of(&names, span, |l| body(l, &names))
    }

    fn closure_of(&mut self, params: &[String], span: Span, body: impl FnOnce(&mut Self) -> IrExpr) -> IrExpr {
        let fn_id = FnId(self.functions.len() as u32);
        let name = self.fresh_name("lambda");
        let unit = IrExprKind::Unit.at(span);
        self.functions.push(IrFn { id: fn_id, name, arity: params.len() as u16, num_locals: 0, body: unit, span });
        self.fn_stack.push(FnCtx::new(Vec::new(), Vec::new()));
        for n in params {
            self.fn_stack.last_mut().expect("just pushed").alloc_local(Some(n.clone()));
        }
        let body = body(self);
        let ctx = self.fn_stack.pop().expect("just pushed");
        let f = &mut self.functions[fn_id.0 as usize];
        (f.num_locals, f.body) = (ctx.next_local, body);
        IrExprKind::MakeClosure { fn_id, captures: sources(ctx.captures) }.at(span)
    }

    /// Lowers `expr`, if what it goes to gives it implicit arguments.
    pub(crate) fn lower_receiving(&mut self, expr: &Expr, exclude: Option<&[Ident]>) -> Option<IrExpr> {
        let keys = self.facts.receives.remove(&expr.span)?;
        let value = self.closure_of(&keys, expr.span, |l| l.lower_expr_excluding(expr, exclude, true));
        self.facts.receives.insert(expr.span, keys);
        Some(value)
    }

    /// `\.{L: Logs} x => …`
    pub(crate) fn lower_taking_lambda(&mut self, implicits: &[SigMember], params: &[Pat], body: &Expr, span: Span) -> IrExpr {
        if self.parameter_names(implicits).is_empty() {
            return self.lower_lambda(params, body, span);
        }
        let name = self.fresh_name("lambda");
        let outer = Clause { implicits: self.parameter_names(implicits), params: &[], body, span };
        if params.is_empty() {
            return self.lower_closure_clauses(&name, Vec::new(), &[outer], span);
        }
        let rest = Expr {
            kind: ExprKind::Lambda { implicits: Vec::new(), params: params.to_vec(), ret: None, body: Box::new(body.clone()) },
            span,
        };
        self.lower_closure_clauses(&name, Vec::new(), &[Clause { body: &rest, ..outer }], span)
    }
}
