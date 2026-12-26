//! What functions capture, and what is said when that has to be pure (see DESIGN.md, "Purity").

use super::implicits::Requirement;
use super::packages::expr_path;
use super::*;
use crate::packages::defines;

/// A function being inferred, with what it uses from outside.
pub(super) struct Frame {
    /// How many scopes are around it.
    scope: usize,
    /// If it is a definition: which of the ones inferred together, and how many such groups there
    /// are.
    own: Option<(usize, usize)>,
    caught: Vec<Capture>,
}

/// Definitions being inferred together, for the functions inside them.
#[derive(Default)]
pub(super) struct Together {
    /// Their names. Empty for a value, which doesn't see itself.
    names: Vec<String>,
    /// Where they are bound, as a number of scopes.
    depth: usize,
    /// The level outside of them.
    level: u32,
    /// What holds what each one captures, once something asks.
    purity: Vec<Option<Ty>>,
}

/// For a function that is given a module: how many scopes are around it, and the variable that
/// gets the module's type.
pub(super) type Carried = Vec<(usize, Ty)>;

/// Something that holds this and nothing else. That is all that matters for what is captured.
fn holding_only(t: &Ty, holds: &Holds) -> Ty {
    mk_holding(TyKind::Prim(Prim::Unit), t.prov, holds.clone())
}

/// What is kept of `t`, which a function captures. Its parameters and its result would make the
/// type of that function larger, and those of the ones that capture it in turn.
fn what_it_holds(t: &Ty) -> Ty {
    match (&t.kind, &t.holds) {
        // A message may show the whole type when what it captures has no name.
        (TyKind::Fn(..) | TyKind::Needs(..), Holds::Only(cs)) if cs.iter().all(|c| !c.name.is_empty()) => holding_only(t, &t.holds),
        _ => t.clone(),
    }
}

fn hold_the_same(a: &Ty, b: &Ty) -> bool {
    matches!((&a.kind, &b.kind), (TyKind::Prim(_), TyKind::Prim(_))) && matches!((&a.holds, &b.holds), (Holds::Only(x), Holds::Only(y)) if Rc::ptr_eq(x, y))
}

impl Checker {
    // ---- Functions -----------------------------------------------------------------------

    /// Starts on a function. `defined`: it is a definition, which can use itself.
    pub(super) fn enter_function(&mut self, defined: bool) {
        let own = defined.then(|| self.defined_now());
        self.frames.push(Frame { scope: self.scopes.len(), own, caught: Vec::new() });
    }

    /// Ends it, and says what it captured.
    pub(super) fn leave_function(&mut self) -> Holds {
        let caught = self.frames.pop().map_or_else(Vec::new, |f| f.caught);
        if caught.is_empty() { Holds::Only(self.nothing.clone()) } else { Holds::Only(caught.into()) }
    }

    /// Notes that the functions inside `depth` scopes use `name` from outside of them.
    pub(super) fn catch(&mut self, name: &str, at: Span, t: &Ty, depth: usize) {
        if self.frames.last().is_none_or(|f| f.scope < depth) || !self.s.may_carry(t) {
            return;
        }
        let defined = self.together.iter().enumerate().rev().find_map(|(g, r)| {
            let k = if r.depth == depth { r.names.iter().position(|n| n == name)? } else { return None };
            Some((g, k))
        });
        for i in 0..self.frames.len() {
            if self.frames[i].scope < depth {
                continue;
            }
            let ty = match defined {
                // A function is as pure as the rest of what it uses.
                Some((g, k)) if self.frames[i].own == Some((g + 1, k)) => continue,
                Some((g, k)) => self.purity_of(g, k, at),
                None => what_it_holds(t),
            };
            let caught = &mut self.frames[i].caught;
            if !caught.iter().any(|c| Rc::ptr_eq(&c.ty, &ty) || &*c.name == name && hold_the_same(&c.ty, &ty)) {
                caught.push(Capture { name: Rc::from(name), at, ty, effect: None });
            }
        }
    }

    /// Which definition is being inferred.
    fn defined_now(&self) -> (usize, usize) {
        (self.together.len(), self.defining)
    }

    fn purity_of(&mut self, group: usize, k: usize, at: Span) -> Ty {
        if let Some(t) = &self.together[group].purity[k] {
            return t.clone();
        }
        let t = self.s.fresh(self.together[group].level, at);
        self.together[group].purity[k] = Some(t.clone());
        t
    }

    /// `infer_field`, where a path like `geo.area` is what is captured, and not all of `geo`.
    pub(super) fn infer_field(&mut self, target: &Expr, field: &Ident) -> Ty {
        let path = match self.frames.is_empty() {
            true => None,
            false => expr_path(target),
        };
        let Some(path) = path else { return self.read_field(target, field) };
        let before: Vec<usize> = self.frames.iter().map(|f| f.caught.len()).collect();
        let t = self.read_field(target, field);
        let carries = self.s.may_carry(&t);
        for (f, n) in self.frames.iter_mut().zip(before) {
            if f.caught.len() == n + 1 {
                f.caught.truncate(n);
                if carries {
                    let name = Rc::from(format!("{path}.{}", field.name));
                    f.caught.push(Capture { name, at: Span { end: field.span.end, ..target.span }, ty: what_it_holds(&t), effect: None });
                }
            }
        }
        t
    }

    // ---- Definitions ---------------------------------------------------------------------

    /// Starts on definitions that are bound where `depth` scopes are open.
    pub(super) fn enter_together(&mut self, names: Vec<String>, depth: usize) {
        let purity = vec![None; names.len()];
        self.together.push(Together { names, depth, level: self.s.level - 1, purity });
    }

    /// Ends it. `types` are what they were inferred to be.
    pub(super) fn leave_together(&mut self, types: &[Ty], at: Span) {
        let group = self.together.pop().expect("`enter_together` was called");
        for (known, t) in group.purity.into_iter().zip(types) {
            let Some(known) = known else { continue };
            let t = match &t.holds {
                Holds::Unsaid => t.clone(),
                holds => holding_only(t, holds),
            };
            self.check(&t, &known, at, Ctx::Plain);
        }
    }

    /// Notes which types are behind the abstract ones of `sealed`, a module made from a `found`.
    pub(super) fn note_behind(&mut self, found: &Ty, sealed: &Ty) {
        let (Some(has), Some(r)) = (self.module_of(found), record(sealed)) else { return };
        for m in &r.types {
            if let (Some(id), Some(behind)) = (defines(m), has.get_type(&m.name)) {
                self.s.packages.behind.insert(id, behind.clone());
            }
        }
    }

    // ---- Modules that functions are given --------------------------------------------------

    /// Variables for the types of the module that `what` is given for `need` here: one for each
    /// function around it.
    pub(super) fn carry(&mut self, need: &Need, what: &Rc<str>, at: Span) -> Carried {
        if self.frames.is_empty() || !self.s.may_carry(&need.ty) {
            return Vec::new();
        }
        let effect: Rc<str> = Rc::from(self.s.display_need(need));
        let mut carried = Vec::new();
        for i in 0..self.frames.len() {
            let ty = self.fresh(at);
            carried.push((self.frames[i].scope, ty.clone()));
            self.frames[i].caught.push(Capture { name: what.clone(), at, ty, effect: Some(effect.clone()) });
        }
        carried
    }

    /// The same for a use of a function inside its own definition, which may turn out to take
    /// something. It is bound where `depth` scopes are open.
    pub(super) fn carry_own(&mut self, what: &str, at: Span, depth: usize) -> Carried {
        let mut carried = Vec::new();
        for i in 0..self.frames.len() {
            if self.frames[i].scope <= depth {
                continue;
            }
            let ty = self.fresh(at);
            carried.push((self.frames[i].scope, ty.clone()));
            self.frames[i].caught.push(Capture { name: Rc::from(what), at, ty, effect: None });
        }
        carried
    }

    /// Says that the module for `r` has the type `t`, and comes from where `depth` scopes are open.
    pub(super) fn carries(&mut self, r: &Requirement, t: &Ty, depth: usize) {
        for (scope, known) in &r.carried {
            if *scope < depth {
                continue;
            }
            if let Err(m) = self.s.constrain(t, known) {
                let MismatchKind::Impure(mut trail) = m.kind.clone() else { continue };
                let effect = Some(Rc::from(self.s.display_need(&r.need)));
                trail.insert(0, Capture { name: r.what.clone(), at: r.at, ty: t.clone(), effect });
                self.report_impure(&m, &trail, None, r.at, Ctx::Plain);
                return;
            }
        }
    }

    // ---- Messages --------------------------------------------------------------------------

    /// Reports something that isn't pure. `trail` is what captures it, the outermost first.
    pub(super) fn report_impure(&mut self, m: &Mismatch, trail: &[Capture], whole: Option<&Ty>, span: Span, ctx: Ctx<'_>) {
        let found = self.s.display(&m.found, true);
        let needs = |c: &Checker| {
            let shown = |t: &Ty| c.s.display(t, false);
            match ctx {
                Ctx::Arg(Some(name), _) => whole.map(|t| match t.kind {
                    TyKind::Fn(..) | TyKind::Needs(..) => format!("`{name}` needs a pure function"),
                    TyKind::Pure | TyKind::Inter(_) | TyKind::Var(_) => format!("`{name}` needs a pure value"),
                    _ => format!("`{name}` needs a `{}`", shown(t)),
                }),
                Ctx::Declaration(_) | Ctx::Annotation(_) => whole.map(|t| format!("it is declared as a `{}`", shown(t))),
                _ => None,
            }
        };
        let why = match &m.found.kind {
            TyKind::Fn(..) | TyKind::Needs(..) => "an ordinary function may carry effects".to_string(),
            TyKind::Any => "an `Any` can be something that carries effects".to_string(),
            _ => format!("a `{found}` may carry effects"),
        };
        let field = if m.path.is_empty() { String::new() } else { format!(" in the field `{}`", m.path.join(".")) };
        let Some(first) = trail.first() else {
            let mut d = Diagnostic::error("$impureValue", "this value must be pure", span).with_label(format!("{why}{field}"));
            match ctx {
                Ctx::Annotation(s) | Ctx::Declaration(s) if s != span => d = d.with_secondary(s, "declared here"),
                _ => {}
            }
            if let Some(note) = needs(self) {
                d = d.with_note(note);
            }
            self.push_once(d.with_help(self.ask_for_pure(&m.found, None)));
            return;
        };
        let last = trail.last().expect("there is a first");
        let what = |c: &Capture| match &c.effect {
            Some(e) => format!("the `{e}` that `{}` needs", c.name),
            None => format!("`{}`", c.name),
        };
        // Something made elsewhere is reported where it is used.
        let is_inside = |s: Span| s.file == first.at.file && s.start <= first.at.start && first.at.end <= s.end;
        let elsewhere = !is_inside(span) && !matches!(ctx, Ctx::Declaration(_) | Ctx::Annotation(_));
        let message = format!("this function must be pure, but it captures {}", what(first));
        let mut d = match elsewhere {
            true => Diagnostic::error("$impureCapture", message, span)
                .with_label("used here")
                .with_secondary(first.at, "captured here"),
            false => Diagnostic::error("$impureCapture", message, first.at).with_label("captured here"),
        };
        for (by, c) in trail.iter().zip(&trail[1..]) {
            d = d.with_secondary(c.at, format!("`{}` captures {} here", by.name, what(c)));
        }
        let origin = m.found.prov;
        let outside = |s: Span| s.file == first.at.file && !trail.iter().any(|c| c.at.start <= s.start && s.end <= c.at.end);
        if last.effect.is_none() && origin != DUMMY && outside(origin) {
            d = d.with_secondary(origin, format!("{why}{field}"));
        } else if last.effect.is_none() {
            d = d.with_note(format!("{why}{field}"));
        }
        if let Some(note) = needs(self) {
            d = d.with_note(note);
        }
        d = d.with_help(match &last.effect {
            Some(e) => format!("end the effect inside the function, or let it take the module as a parameter: `.{{{}}}`", named_need(e)),
            // It can be a parameter of a function that made this one.
            None if elsewhere => self.ask_for_pure(&m.found, None),
            None if matches!(last.ty.kind, TyKind::Var(_)) => self.ask_for_pure(&m.found, Some(&last.name)),
            None => self.ask_for_pure(&last.ty, Some(&last.name)),
        });
        self.push_once(d);
    }

    fn ask_for_pure(&self, found: &Ty, name: Option<&str>) -> String {
        let shown = self.s.display(&self.s.pure(found), true);
        match name.filter(|n| !n.contains('.')) {
            Some(n) => format!("if it is a parameter, ask for a pure value: `{n}: {shown}`"),
            None => format!("say that it is pure where it comes from: `{shown}`"),
        }
    }
}

/// `L: Logs` for `Logs`, whose full name can start with the file that it is from.
fn named_need(effect: &str) -> String {
    let path = effect.split(' ').next().unwrap_or(effect);
    let name = path.rsplit(|c: char| !c.is_alphanumeric()).next().unwrap_or(path);
    let letter: String = name.chars().take(1).collect();
    format!("{letter}: {effect}")
}
