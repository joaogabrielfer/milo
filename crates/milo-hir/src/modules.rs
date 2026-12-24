//! Module literals. Each member becomes a local, after the ones it uses, and then the module
//! is made from them.

use crate::{sources, FnCtx, Lowerer};
use milo_ir::{BlockId, CaptureSource, FnId, IrExpr, IrExprKind, IrField, IrFn, IrStmt};
use milo_syntax::ast::*;
use milo_syntax::{bound_idents, free_names_of_def, pun_expr, strongly_connected, Diagnostic, Span};
use milo_types::FieldFact;
use std::collections::{HashMap, HashSet, VecDeque};

/// A member: a value, the clauses of a function, or a pattern that defines several names.
struct Member<'a> {
    names: Vec<Ident>,
    span: Span,
    private: bool,
    kind: Kind<'a>,
}

enum Kind<'a> {
    Value(&'a Expr),
    Pattern(&'a Pat, &'a Def),
    Fn(Vec<(&'a Def, Span)>),
    /// `=cfg.port`
    Pun(Expr),
    /// A constructor that the module declares.
    Ctor(Expr),
}

impl Member<'_> {
    fn is_fn(&self) -> bool {
        matches!(self.kind, Kind::Fn(_))
    }

    /// The name of anything but a pattern.
    fn name(&self) -> &Ident {
        &self.names[0]
    }

    /// The names it reads from around it, and where. A value's own name is the outer one.
    fn reads(&self) -> Vec<(String, Span)> {
        let mut names = match &self.kind {
            Kind::Value(e) => milo_syntax::free_names(e),
            Kind::Pattern(_, def) => free_names_of_def(def),
            Kind::Pun(e) => milo_syntax::free_names(e),
            Kind::Ctor(_) => Vec::new(),
            Kind::Fn(clauses) => clauses.iter().flat_map(|(d, _)| free_names_of_def(d)).collect(),
        };
        names.retain(|(n, _)| self.names.iter().all(|own| own.name != *n));
        names
    }
}

fn is_private(item: &Item) -> bool {
    item.attrs.iter().any(|a| a.is("private"))
}

/// Whether an item is `pattern := …` with this name in the pattern.
fn binds(item: &Item, name: &str) -> bool {
    matches!(&item.kind, ItemKind::Def(Def { lhs: DefLhs::Pat(p), .. }) if bound_idents(p).iter().any(|id| id.name == name))
}

impl Lowerer {
    fn ctx(&mut self) -> &mut FnCtx {
        self.fn_stack.last_mut().expect("expressions are lowered inside a context")
    }

    /// Reports `x: Int` with no `x = …` after it in the same scope.
    pub(crate) fn require_definitions(&mut self, items: &[&Item]) {
        for (i, item) in items.iter().enumerate() {
            let ItemKind::Decl { name, .. } = &item.kind else { continue };
            let defines = |other: &&Item| {
                matches!(&other.kind, ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) if id.name == name.name)
            };
            if items[i..].iter().any(defines) {
                continue;
            }
            let mut d = Diagnostic::error("$missingDefinition", format!("`{}` has a type but no value", name.name), item.span)
                .with_label("only declared");
            d = match items[..i].iter().find(|x| defines(x)) {
                Some(before) => d
                    .with_secondary(before.span, "defined here, before its declaration")
                    .with_help("put the declaration first"),
                None if items.iter().any(|x| binds(x, &name.name)) => d
                    .with_help("a pattern takes its types inside, so there is no declaration to write: `(a: Int, b) := …`"),
                None => d.with_help(format!("define it below, as in `{} = …`, or `= todo` to leave it for later", name.name)),
            };
            self.emit_diag(d);
        }
    }

    pub(crate) fn lower_module(&mut self, literal: &[ModuleMember], span: Span) -> IrExpr {
        let items: Vec<&Item> =
            literal.iter().filter_map(|m| if let ModuleMember::Item(item) = m { Some(item) } else { None }).collect();
        self.require_definitions(&items);
        let members = self.group_members(literal);
        let index: HashMap<&str, usize> =
            members.iter().enumerate().flat_map(|(i, m)| m.names.iter().map(move |id| (id.name.as_str(), i))).collect();
        let mut reads: Vec<Vec<(usize, Span)>> = members
            .iter()
            .map(|m| m.reads().into_iter().filter_map(|(n, sp)| Some((*index.get(n.as_str())?, sp))).collect())
            .collect();
        // What they use implicitly.
        for (i, m) in members.iter().enumerate() {
            let Some(key) = self.evidence_key(m.names.first().unwrap_or(&Ident { name: String::new(), span: m.span })) else { continue };
            for (j, span) in members.iter().enumerate().flat_map(|(j, m)| self.evidence_uses(&key, m.span).into_iter().map(move |s| (j, s))) {
                if i != j || !m.is_fn() {
                    reads[j].push((i, span));
                }
            }
        }
        let deps: Vec<Vec<usize>> = reads.iter().map(|r| r.iter().map(|(i, _)| *i).collect()).collect();

        let mut stmts: Vec<IrStmt> = Vec::new();
        self.ctx().scopes.push(HashMap::new());
        for group in strongly_connected(&deps) {
            if group.iter().all(|i| members[*i].is_fn()) {
                self.lower_member_fns(group.iter().map(|i| &members[*i]).collect(), &mut stmts);
                continue;
            }
            if group.len() > 1 {
                self.report_member_cycle(&members, &reads, &group);
                // Their names still resolve, so nothing else is reported about them.
                for id in group.iter().flat_map(|i| &members[*i].names) {
                    self.ctx().alloc_local(Some(id.name.clone()));
                }
                continue;
            }
            let m = &members[group[0]];
            let value = match &m.kind {
                Kind::Value(e) => self.lower_expr(e, false),
                Kind::Pun(e) | Kind::Ctor(e) => self.lower_expr(e, false),
                Kind::Pattern(pat, def) => {
                    let value = self.lower_expr(&def.body, false);
                    let value = self.lower_destructured(pat, value, m.span);
                    if m.names.len() == 1 {
                        value
                    } else {
                        let all = self.ctx().alloc_local(None);
                        stmts.push(IrStmt::StoreLocal { slot: all, value });
                        for (index, id) in m.names.iter().enumerate() {
                            let tuple = Box::new(IrExprKind::Local(all).at(id.span));
                            let value = IrExprKind::TupleGet { tuple, index: index as u16 }.at(id.span);
                            let slot = self.ctx().alloc_local(Some(id.name.clone()));
                            stmts.push(IrStmt::StoreLocal { slot, value });
                        }
                        continue;
                    }
                }
                Kind::Fn(_) => unreachable!("functions are handled above"),
            };
            let slot = self.ctx().alloc_local(Some(m.name().name.clone()));
            if let Some(key) = self.evidence_key(m.name()) {
                self.ctx().bind_existing(key, slot);
            }
            stmts.push(IrStmt::StoreLocal { slot, value });
        }
        let mut spreads: Vec<u16> = Vec::new();
        for m in literal {
            if let ModuleMember::Spread(e, _) = m {
                let value = self.lower_expr(e, false);
                let slot = self.ctx().alloc_local(None);
                stmts.push(IrStmt::StoreLocal { slot, value });
                spreads.push(slot);
            }
        }

        // With a spread, the type checker says which fields there are.
        let facts = self.facts.modules.get(&span).cloned().unwrap_or_else(|| {
            let public = members.iter().filter(|m| !m.private).flat_map(|m| &m.names);
            public.map(|id| FieldFact { name: id.name.clone(), spread: None, optional: false }).collect()
        });
        let mut fields: Vec<IrField> = Vec::new();
        for f in facts {
            let local = |slot: u16| IrExprKind::Local(slot).at(span);
            let (value, if_present) = match f.spread {
                None => {
                    if self.ctx().lookup_local(&f.name).is_none() {
                        continue;
                    }
                    (self.lower_name(&f.name, None, None, span), false)
                }
                Some(i) if f.optional => (local(spreads[i]), true),
                Some(i) => {
                    let module = Box::new(local(spreads[i]));
                    (IrExprKind::GetField { module, name: f.name.clone() }.at(span), false)
                }
            };
            fields.push(IrField { name: f.name, value, if_present });
        }
        self.ctx().scopes.pop();
        let module = IrExprKind::MakeModule(fields).at(span);
        if stmts.is_empty() {
            return module;
        }
        let id: BlockId = self.fresh_block();
        IrExprKind::Block { id, stmts, result: Box::new(module) }.at(span)
    }

    fn group_members<'a>(&mut self, literal: &'a [ModuleMember]) -> Vec<Member<'a>> {
        let mut members: Vec<Member<'a>> = Vec::new();
        for m in literal {
            let (names, span, private, kind) = match m {
                ModuleMember::Spread(..) => continue,
                // It matters only to the types.
                ModuleMember::Type { ctor: false, .. } | ModuleMember::Type { private: true, .. } => continue,
                ModuleMember::Type { name, global, .. } => {
                    // Two of them are reported as duplicate constructors.
                    if !members.iter().any(|m| m.names[0].name == name.name) {
                        let value = Expr { kind: ExprKind::UpperIdent(global.clone()), span: name.span };
                        members.push(Member { names: vec![name.clone()], span: name.span, private: false, kind: Kind::Ctor(value) });
                    }
                    continue;
                }
                ModuleMember::Pun { name, path, span } => {
                    (vec![name.clone()], *span, false, Kind::Pun(pun_expr(path)))
                }
                ModuleMember::Item(item) => match &item.kind {
                    ItemKind::Def(def) => {
                        let name = match &def.lhs {
                            DefLhs::Name(name) => name,
                            DefLhs::Pat(pat) => {
                                let kind = Kind::Pattern(pat, def);
                                self.add_member(&mut members, bound_idents(pat), item.span, is_private(item), kind);
                                continue;
                            }
                            DefLhs::Op(..) => {
                                self.error("$unsupportedM2", "operator definitions are not yet supported", item.span);
                                continue;
                            }
                        };
                        if !def.is_function() {
                            (vec![name.clone()], item.span, is_private(item), Kind::Value(&def.body))
                        } else {
                            if let Some(Member { names: last, kind: Kind::Fn(clauses), .. }) = members.last_mut() {
                                if last[0].name == name.name && !def.params.is_empty() {
                                    let (first, first_span) = (clauses[0].0, clauses[0].1);
                                    if first.params.len() == def.params.len() {
                                        clauses.push((def, item.span));
                                    } else {
                                        self.clause_arity(name, def.params.len(), first.params.len(), item.span, first_span);
                                    }
                                    continue;
                                }
                            }
                            (vec![name.clone()], item.span, is_private(item), Kind::Fn(vec![(def, item.span)]))
                        }
                    }
                    ItemKind::Decl { .. } => continue,
                    _ => {
                        self.error("$unsupportedM2", "this isn't supported in a module yet", item.span);
                        continue;
                    }
                },
            };
            self.add_member(&mut members, names, span, private, kind);
        }
        members
    }

    /// Adds a member, unless one of its names is taken.
    fn add_member<'a>(&mut self, members: &mut Vec<Member<'a>>, names: Vec<Ident>, span: Span, private: bool, kind: Kind<'a>) {
        for name in &names {
            let taken = members.iter().find_map(|m| Some((m, m.names.iter().find(|id| id.name == name.name)?)));
            let Some((before, id)) = taken else { continue };
            let mut d = Diagnostic::error("$duplicateDefinition", format!("this module defines `{}` twice", name.name), name.span)
                .with_label("defined again here")
                .with_secondary(id.span, "first defined here");
            if matches!(kind, Kind::Fn(_)) && before.is_fn() {
                d = d.with_help("the clauses of a function go right after each other");
            }
            self.emit_diag(d);
            return;
        }
        members.push(Member { names, span, private, kind });
    }

    fn clause_arity(&mut self, name: &Ident, found: usize, expected: usize, span: Span, first: Span) {
        let name = &name.name;
        self.emit_diag(
            Diagnostic::error("$arityMismatch", format!("clause for `{name}` has {found} parameter(s), expected {expected}"), span)
                .with_label(format!("expected {expected} parameter(s), found {found}"))
                .with_secondary(first, format!("first clause of `{name}` has {expected} parameter(s)")),
        );
    }

    /// Functions that call each other. They get the same captures, so each can make the others
    /// (`IrExprKind::Sibling`) without pointing back at them.
    fn lower_member_fns(&mut self, group: Vec<&Member<'_>>, stmts: &mut Vec<IrStmt>) {
        let mut siblings: Vec<(String, FnId)> = Vec::new();
        let mut ids: Vec<FnId> = Vec::new();
        for m in &group {
            let Kind::Fn(clauses) = &m.kind else { unreachable!("only functions") };
            let id = FnId(self.functions.len() as u32);
            let takes = self.takes_of_def(clauses[0].0);
            self.note_takes(id, takes);
            self.functions.push(IrFn {
                id,
                name: m.name().name.clone(),
                arity: (takes.implicit + takes.params) as u16,
                num_locals: 0,
                body: IrExprKind::Unit.at(m.span),
                span: m.span,
            });
            siblings.push((m.name().name.clone(), id));
            siblings.extend(self.evidence_key(m.name()).map(|key| (key, id)));
            ids.push(id);
        }
        let mut captures: Vec<(String, CaptureSource)> = Vec::new();
        for (m, id) in group.iter().zip(&ids) {
            let Kind::Fn(clauses) = &m.kind else { unreachable!("only functions") };
            let clauses = self.clauses_of(clauses);
            let (num_locals, body, all) = self.lower_fn_clauses(siblings.clone(), captures, &clauses);
            captures = all;
            let f = &mut self.functions[id.0 as usize];
            (f.num_locals, f.body) = (num_locals, body);
        }
        let captures = sources(captures);
        for (m, fn_id) in group.iter().zip(ids) {
            let slot = self.ctx().alloc_local(Some(m.name().name.clone()));
            self.note_local(m.name(), slot, fn_id);
            let value = IrExprKind::MakeClosure { fn_id, captures: captures.clone() }.at(m.span);
            stmts.push(IrStmt::StoreLocal { slot, value });
        }
    }

    /// Members that need each other, with a value among them.
    fn report_member_cycle(&mut self, members: &[Member<'_>], reads: &[Vec<(usize, Span)>], group: &[usize]) {
        let start = *group.iter().find(|i| !members[**i].is_fn()).expect("a value is in the cycle");
        // The shortest way back to it.
        let mut came_by: HashMap<usize, (usize, Span)> = HashMap::new();
        let mut queue = VecDeque::from([start]);
        while let Some(at) = queue.pop_front() {
            for (to, span) in &reads[at] {
                if !came_by.contains_key(to) {
                    came_by.insert(*to, (at, *span));
                    queue.push_back(*to);
                }
            }
        }
        let mut path: Vec<(usize, usize, Span)> = Vec::new();
        let mut at = start;
        let mut seen = HashSet::new();
        while seen.insert(at) {
            let (from, span) = came_by[&at];
            path.push((from, at, span));
            at = from;
        }
        path.reverse();
        // What a pattern defines has several names.
        let name = |i: usize| members[i].names.iter().map(|id| id.name.as_str()).collect::<Vec<_>>().join(", ");
        let mut d = Diagnostic::error("$cyclicValue", format!("the value of `{}` depends on itself", name(start)), path[0].2);
        for (i, (from, to, span)) in path.iter().enumerate() {
            let label = format!("`{}` needs `{}`", name(*from), name(*to));
            d = if i == 0 { d.with_label(label) } else { d.with_secondary(*span, label) };
        }
        self.emit_diag(
            d.with_note("a module's members are made one by one, each after the ones it mentions")
                .with_help("make one of the values a function (`name () := …`), or compute both from a third value"),
        );
    }
}
