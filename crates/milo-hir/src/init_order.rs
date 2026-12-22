//! The order top-level values are evaluated in, and the cycles that have none (docs/01,
//! Scope and Recursion).
//!
//! References are split in two:
//!
//! - **needed**: evaluating the value reads it. A value named outside a lambda, and
//!   everything the body of a *called* function needs.
//! - **mentioned**: also everything reachable through functions that are only passed along
//!   or stored (`table := [step]`), which may or may not run during initialization.
//!
//! A cycle of needed references is an error. Mentions only decide the order: a value comes
//! after what it mentions, unless that contradicts what is needed.

use milo_ir::{FnId, IrExpr, IrExprKind, IrFn, IrGlobal};
use milo_syntax::{Diagnostic, FileId, Span};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Node {
    Value(u16),
    Fn(FnId),
}

#[derive(Debug, Clone, Copy)]
struct Reference {
    to: Node,
    needed: bool,
    span: Span,
}

struct Graph<'a> {
    globals: &'a [IrGlobal],
    refs: HashMap<Node, Vec<Reference>>,
}

/// The slots of the top-level values in evaluation order, or an error for each cycle.
pub fn init_order(globals: &[IrGlobal], functions: &[IrFn]) -> (Vec<u16>, Vec<Diagnostic>) {
    let mut graph = Graph { globals, refs: HashMap::new() };
    for g in globals {
        if let Some(init) = &g.init {
            let refs = graph.references(init);
            graph.refs.insert(Node::Value(g.slot), refs);
        }
    }
    for f in functions {
        let refs = graph.references(&f.body);
        graph.refs.insert(Node::Fn(f.id), refs);
    }

    let values: Vec<u16> = globals.iter().filter(|g| g.init.is_some()).map(|g| g.slot).collect();
    let needed: HashMap<u16, HashSet<u16>> =
        values.iter().map(|&v| (v, graph.reachable(v, true))).collect();
    let diagnostics = graph.cycles(&values, &needed);
    let mentioned: HashMap<u16, HashSet<u16>> =
        values.iter().map(|&v| (v, &graph.reachable(v, false) | &HashSet::from([v]))).collect();

    // Both sets are transitive, so counting is enough to sort: a value that mentions another
    // one mentions everything that one does, and itself. Ties are values that mention each
    // other (ordered by what they need) or have nothing to do with each other (file order).
    // A file only mentions the ones before it, and all of its values come after theirs.
    let mut files: Vec<FileId> = Vec::new();
    for g in globals {
        if !files.contains(&g.span.file) {
            files.push(g.span.file);
        }
    }
    let file = |v: &u16| files.iter().position(|f| *f == globals[*v as usize].span.file);
    let mut order = values;
    order.sort_by_key(|v| (file(v), mentioned[v].len(), needed[v].len()));
    (order, diagnostics)
}

impl Graph<'_> {
    fn references(&self, expr: &IrExpr) -> Vec<Reference> {
        let mut out = Vec::new();
        self.collect(expr, false, &mut out);
        out
    }

    fn collect(&self, expr: &IrExpr, called: bool, out: &mut Vec<Reference>) {
        match &expr.kind {
            IrExprKind::Global(slot) => {
                let (to, needed) = match self.globals[*slot as usize].fn_id {
                    Some(id) => (Node::Fn(id), called),
                    None => (Node::Value(*slot), true),
                };
                out.push(Reference { to, needed, span: expr.span });
            }
            IrExprKind::MakeClosure { fn_id, .. } | IrExprKind::Sibling(fn_id) => {
                out.push(Reference { to: Node::Fn(*fn_id), needed: called, span: expr.span });
            }
            IrExprKind::Call { callee, args, .. } => {
                self.collect(callee, true, out);
                for a in args {
                    self.collect(a, false, out);
                }
            }
            _ => expr.for_each_child(&mut |child| self.collect(child, false, out)),
        }
    }

    /// The values reachable from `from`, through functions and other values.
    fn reachable(&self, from: u16, needed_only: bool) -> HashSet<u16> {
        let mut seen = HashSet::new();
        let mut work = vec![Node::Value(from)];
        while let Some(node) = work.pop() {
            for r in self.refs.get(&node).into_iter().flatten() {
                if (r.needed || !needed_only) && seen.insert(r.to) {
                    work.push(r.to);
                }
            }
        }
        seen.into_iter()
            .filter_map(|n| match n {
                Node::Value(v) => Some(v),
                Node::Fn(_) => None,
            })
            .collect()
    }

    /// One error per group of values that need each other, on the first one in the file.
    fn cycles(&self, values: &[u16], needed: &HashMap<u16, HashSet<u16>>) -> Vec<Diagnostic> {
        let mut reported: HashSet<u16> = HashSet::new();
        let mut out = Vec::new();
        for &v in values {
            if !needed[&v].contains(&v) || reported.contains(&v) {
                continue;
            }
            reported.extend(needed[&v].iter().filter(|w| needed[w].contains(&v)));
            out.push(self.cycle_error(v));
        }
        out
    }

    fn cycle_error(&self, start: u16) -> Diagnostic {
        let path = self.shortest_cycle(start);
        let name = &self.globals[start as usize].name;
        let mut from = name.clone();
        let mut diag = Diagnostic::error(
            "$cyclicValue",
            format!("the value of `{name}` depends on itself"),
            path[0].span,
        );
        for (i, step) in path.iter().enumerate() {
            let to = self.name(step.to);
            let verb = if matches!(step.to, Node::Fn(_)) { "calls" } else { "needs" };
            // A lambda called on the spot has no name of its own.
            let label = match &to {
                Some(to) => format!("`{from}` {verb} `{to}`"),
                None => format!("`{from}` calls this lambda"),
            };
            diag = if i == 0 { diag.with_label(label) } else { diag.with_secondary(step.span, label) };
            if let Some(to) = to {
                from = to;
            }
        }
        diag.with_note("top-level values are evaluated once, each after the values it needs")
            .with_help("make one of them a function (`name () := …`), or compute both from a third value")
    }

    fn name(&self, node: Node) -> Option<String> {
        match node {
            Node::Value(v) => Some(self.globals[v as usize].name.clone()),
            Node::Fn(id) => self.globals.iter().find(|g| g.fn_id == Some(id)).map(|g| g.name.clone()),
        }
    }

    /// The needed references that lead from `start` back to it.
    fn shortest_cycle(&self, start: u16) -> Vec<Reference> {
        let start = Node::Value(start);
        let mut came_by: HashMap<Node, (Node, Reference)> = HashMap::new();
        let mut queue = VecDeque::from([start]);
        while let Some(node) = queue.pop_front() {
            for r in self.refs.get(&node).into_iter().flatten().filter(|r| r.needed) {
                if came_by.contains_key(&r.to) {
                    continue;
                }
                came_by.insert(r.to, (node, *r));
                if r.to == start {
                    let mut path = Vec::new();
                    let mut at = start;
                    loop {
                        let (prev, step) = came_by[&at];
                        path.push(step);
                        at = prev;
                        if at == start {
                            path.reverse();
                            return path;
                        }
                    }
                }
                queue.push_back(r.to);
            }
        }
        unreachable!("only called for a value that needs itself")
    }
}
