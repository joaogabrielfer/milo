//! Runtime values. A `Value` is 16 bytes: the VM moves them all the time.

use milo_ir::{BuiltinId, CtorId, FnId, IrTypeTag, CTOR_CONS, CTOR_NIL};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

// ---- Names -------------------------------------------------------------------------------------

/// A constructor: its id in the program and its name. The prelude's have the number of their id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Tag(pub u32);

/// An atom, or the name of a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name(pub u32);

/// Constructors and names by number, so that values are small and comparing them is too. A
/// value can't leave its thread, so each thread has its own.
struct Names {
    tags: Vec<(CtorId, Rc<str>)>,
    tag_ids: HashMap<(CtorId, Rc<str>), Tag>,
    names: Vec<Rc<str>>,
    name_ids: HashMap<Rc<str>, Name>,
}

thread_local! {
    static NAMES: RefCell<Names> = RefCell::new({
        let mut names = Names { tags: Vec::new(), tag_ids: HashMap::new(), names: Vec::new(), name_ids: HashMap::new() };
        for c in milo_ir::prelude_ctors() {
            names.tag(c.id, &c.name);
        }
        names
    });
}

impl Names {
    fn tag(&mut self, id: CtorId, name: &str) -> Tag {
        let key = (id, Rc::from(name));
        if let Some(t) = self.tag_ids.get(&key) {
            return *t;
        }
        let t = Tag(self.tags.len() as u32);
        self.tags.push(key.clone());
        self.tag_ids.insert(key, t);
        t
    }
}

pub const NIL: Tag = Tag(CTOR_NIL.0);
pub const CONS: Tag = Tag(CTOR_CONS.0);

impl Tag {
    pub fn new(id: CtorId, name: &str) -> Tag {
        NAMES.with_borrow_mut(|n| n.tag(id, name))
    }

    pub fn id(self) -> CtorId {
        NAMES.with_borrow(|n| n.tags[self.0 as usize].0)
    }

    pub fn name(self) -> Rc<str> {
        NAMES.with_borrow(|n| n.tags[self.0 as usize].1.clone())
    }
}

impl Name {
    pub fn new(name: &str) -> Name {
        NAMES.with_borrow_mut(|n| {
            if let Some(i) = n.name_ids.get(name) {
                return *i;
            }
            let (i, name): (Name, Rc<str>) = (Name(n.names.len() as u32), Rc::from(name));
            n.names.push(name.clone());
            n.name_ids.insert(name, i);
            i
        })
    }

    pub fn text(self) -> Rc<str> {
        NAMES.with_borrow(|n| n.names[self.0 as usize].clone())
    }
}

/// Every constructor and every name so far, by number. A program that was compiled before has the
/// numbers in it.
pub fn numbered() -> (Vec<(CtorId, Rc<str>)>, Vec<Rc<str>>) {
    NAMES.with_borrow(|n| (n.tags.clone(), n.names.clone()))
}

// ---- Values ------------------------------------------------------------------------------------

/// A value.
///
/// `milo-native` reads and writes them in machine code: the kind is in the first 4 bytes, a `Tag`,
/// a `Name` or a `Bool` in the next 4, and everything else in the last 8.
#[derive(Debug, Clone, Default)]
#[repr(u32)]
pub enum Value {
    #[default]
    Unit,
    Int(i64),
    Float(f64),
    Bool(bool),
    Atom(Name),
    /// A constructor with no payload.
    Ctor0(Tag),
    /// A constructor as a function.
    CtorFn(Tag, u16),
    Builtin(BuiltinId),
    // The ones above are only these 16 bytes. Being next to each other makes `is_shared` fast.
    String(Rc<String>),
    Ctor1(Tag, Rc<Fields<1>>),
    Ctor2(Tag, Rc<Fields<2>>),
    Ctor3(Tag, Rc<Fields<3>>),
    Ctor4(Tag, Rc<Fields<4>>),
    /// Five or more.
    CtorN(Tag, Rc<ManyFields>),
    Tuple2(Rc<Fields<2>>),
    Tuple3(Rc<Fields<3>>),
    Tuple4(Rc<Fields<4>>),
    TupleN(Rc<ManyFields>),
    Range(Rc<RangeObj>),
    Module(Rc<ModuleObj>),
    Closure(Rc<ClosureObj>),
    /// What the VM keeps in a local for itself. Programs never see it.
    Internal(Box<Internal>),
}

const _: () = assert!(std::mem::size_of::<Value>() == 16);

/// The payload of a constructor or a tuple.
#[derive(Debug)]
#[repr(transparent)]
pub struct Fields<const N: usize>(pub [Value; N]);

/// A payload of any other size.
#[derive(Debug)]
pub struct ManyFields(pub Box<[Value]>);

#[derive(Debug, Clone, Copy)]
pub struct RangeObj {
    pub start: i64,
    pub end: i64,
    pub inclusive: bool,
}

#[derive(Debug, Clone)]
pub enum Internal {
    /// The rest of a range in a `for`.
    Numbers { next: i64, end: i64, inclusive: bool, done: bool },
    List(Value),
    Text { text: Rc<String>, at: usize },
    /// The elements of a long list literal, so far.
    Elements(Vec<Value>),
}

/// The fields of a module, without their values. Modules made at one place share it.
#[derive(Debug)]
pub struct Shape {
    /// No two shapes have the same.
    pub id: u32,
    /// In the order they are printed.
    pub names: Vec<Name>,
    /// How many of them the source gave a name. The others are implicits, which don't show.
    pub named: usize,
}

impl Shape {
    pub fn new(names: Vec<Name>) -> Self {
        thread_local! {
            static LAST: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
        }
        let id = LAST.get().checked_add(1).expect("fewer than 2^32 module shapes");
        LAST.set(id);
        let named = names.iter().filter(|n| !n.text().starts_with(milo_syntax::IMPLICIT)).count();
        Self { id, names, named }
    }

    pub fn index(&self, name: Name) -> Option<usize> {
        self.names.iter().position(|n| *n == name)
    }
}

#[derive(Debug)]
pub struct ModuleObj {
    pub shape: Rc<Shape>,
    pub values: ManyFields,
}

impl ModuleObj {
    fn get(&self, name: Name) -> Option<&Value> {
        self.shape.index(name).map(|i| &self.values.0[i])
    }

    fn fields(&self) -> impl DoubleEndedIterator<Item = (Name, &Value)> + ExactSizeIterator {
        self.shape.names.iter().copied().zip(&self.values.0)
    }

    /// The fields that have a name in the source.
    fn named(&self) -> impl DoubleEndedIterator<Item = (Name, &Value)> {
        let all = self.shape.named == self.shape.names.len();
        self.fields().filter(move |(n, _)| all || !n.text().starts_with(milo_syntax::IMPLICIT))
    }
}

#[derive(Debug)]
pub struct ClosureObj {
    pub fn_id: FnId,
    /// `None` if there are none.
    pub captures: Captures,
}

pub type Captures = Option<Rc<ManyFields>>;

// ---- Freeing -----------------------------------------------------------------------------------

impl<const N: usize> Drop for Fields<N> {
    #[inline]
    fn drop(&mut self) {
        // Most payloads hold only plain values, which need no walking.
        if self.0.iter().any(Value::has_values) {
            free(&mut self.0);
        }
    }
}

impl Drop for ManyFields {
    #[inline]
    fn drop(&mut self) {
        if self.0.iter().any(Value::has_values) {
            free(&mut self.0);
        }
    }
}

/// Frees what `fields` hold. If each value freed the ones inside it, a long list would need as
/// many stack frames as it has elements.
fn free(fields: &mut [Value]) {
    let mut found = Unfreed::new();
    found.take_from(fields);
    while let Some(v) = found.next.take().or_else(|| found.pop_more()) {
        // Each of these is freed here if nothing else has it, with nothing left inside.
        match v {
            Value::Ctor1(_, f) => found.take_fields(f),
            Value::Ctor2(_, f) | Value::Tuple2(f) => found.take_fields(f),
            Value::Ctor3(_, f) | Value::Tuple3(f) => found.take_fields(f),
            Value::Ctor4(_, f) | Value::Tuple4(f) => found.take_fields(f),
            Value::CtorN(_, f) | Value::TupleN(f) => found.take_many(f),
            Value::Module(m) => found.take_module(m),
            Value::Closure(c) => {
                if let Some(captures) = Rc::into_inner(c).and_then(|c| c.captures) {
                    found.take_many(captures);
                }
            }
            _ => {}
        }
    }
}

/// Values that may have others inside. A list only ever needs `next`.
struct Unfreed {
    next: Option<Value>,
    more: Vec<Value>,
}

impl Unfreed {
    fn new() -> Self {
        Self { next: None, more: Vec::new() }
    }

    fn pop_more(&mut self) -> Option<Value> {
        self.more.pop()
    }

    #[inline(always)]
    fn push(&mut self, v: Value) {
        match self.next {
            None => self.next = Some(v),
            Some(_) => self.more.push(v),
        }
    }

    /// Takes one value out: one that nothing else has is queued, a shared cell is only counted
    /// down here without going through the queue, and plain values need nothing.
    #[inline(always)]
    fn take_value(&mut self, v: Value) {
        match v {
            Value::Ctor1(tag, f) => {
                if Rc::strong_count(&f) == 1 {
                    self.push(Value::Ctor1(tag, f));
                } else {
                    drop(f);
                }
            }
            Value::Ctor2(tag, f) => {
                if Rc::strong_count(&f) == 1 {
                    self.push(Value::Ctor2(tag, f));
                } else {
                    drop(f);
                }
            }
            Value::Ctor3(tag, f) => {
                if Rc::strong_count(&f) == 1 {
                    self.push(Value::Ctor3(tag, f));
                } else {
                    drop(f);
                }
            }
            Value::Ctor4(tag, f) => {
                if Rc::strong_count(&f) == 1 {
                    self.push(Value::Ctor4(tag, f));
                } else {
                    drop(f);
                }
            }
            Value::CtorN(tag, f) => {
                if Rc::strong_count(&f) == 1 {
                    self.push(Value::CtorN(tag, f));
                } else {
                    drop(f);
                }
            }
            Value::Tuple2(f) => {
                if Rc::strong_count(&f) == 1 {
                    self.push(Value::Tuple2(f));
                } else {
                    drop(f);
                }
            }
            Value::Tuple3(f) => {
                if Rc::strong_count(&f) == 1 {
                    self.push(Value::Tuple3(f));
                } else {
                    drop(f);
                }
            }
            Value::Tuple4(f) => {
                if Rc::strong_count(&f) == 1 {
                    self.push(Value::Tuple4(f));
                } else {
                    drop(f);
                }
            }
            Value::TupleN(f) => {
                if Rc::strong_count(&f) == 1 {
                    self.push(Value::TupleN(f));
                } else {
                    drop(f);
                }
            }
            Value::Module(m) => {
                if Rc::strong_count(&m) == 1 {
                    self.push(Value::Module(m));
                } else {
                    drop(m);
                }
            }
            Value::Closure(c) => {
                if Rc::strong_count(&c) == 1 {
                    self.push(Value::Closure(c));
                } else {
                    drop(c);
                }
            }
            Value::String(_) | Value::Range(_) | Value::Internal(_) => drop(v),
            _ => std::mem::forget(v),
        }
    }

    /// Takes every value out of `fields`, so the container is left with `Unit`s.
    fn take_from(&mut self, fields: &mut [Value]) {
        for v in fields {
            let v = std::mem::replace(v, Value::Unit);
            self.take_value(v);
        }
    }

    /// Like `take_from`, for a `Fields` that is then forgotten: every value is taken out and
    /// dropped, so nothing is left to drop twice.
    #[inline(always)]
    fn take_all<const N: usize>(&mut self, fields: &mut [Value; N]) {
        for v in fields {
            let v = std::mem::replace(v, Value::Unit);
            self.take_value(v);
        }
    }

    #[inline(always)]
    fn take_fields<const N: usize>(&mut self, rc: Rc<Fields<N>>) {
        if let Some(mut last) = Rc::into_inner(rc) {
            self.take_all(&mut last.0);
            // Every field is `Unit` now.
            std::mem::forget(last);
        }
    }

    fn take_many(&mut self, rc: Rc<ManyFields>) {
        if let Some(mut last) = Rc::into_inner(rc) {
            self.take_from(&mut last.0);
        }
    }

    fn take_module(&mut self, rc: Rc<ModuleObj>) {
        if let Some(mut last) = Rc::into_inner(rc) {
            self.take_from(&mut last.values.0);
        }
    }
}

// ---- Looking inside ----------------------------------------------------------------------------

impl Value {
    pub fn string(text: impl Into<String>) -> Value {
        Value::String(Rc::new(text.into()))
    }

    pub fn ctor(tag: Tag, fields: impl ExactSizeIterator<Item = Value>) -> Value {
        match fields.len() {
            0 => Value::Ctor0(tag),
            1 => Value::Ctor1(tag, Rc::new(Fields(array(fields)))),
            2 => Value::Ctor2(tag, Rc::new(Fields(array(fields)))),
            3 => Value::Ctor3(tag, Rc::new(Fields(array(fields)))),
            4 => Value::Ctor4(tag, Rc::new(Fields(array(fields)))),
            _ => Value::CtorN(tag, Rc::new(ManyFields(fields.collect()))),
        }
    }

    pub fn tuple(fields: impl ExactSizeIterator<Item = Value>) -> Value {
        match fields.len() {
            2 => Value::Tuple2(Rc::new(Fields(array(fields)))),
            3 => Value::Tuple3(Rc::new(Fields(array(fields)))),
            4 => Value::Tuple4(Rc::new(Fields(array(fields)))),
            _ => Value::TupleN(Rc::new(ManyFields(fields.collect()))),
        }
    }

    /// Whether it is more than the 16 bytes at hand.
    #[inline(always)]
    pub fn is_shared(&self) -> bool {
        use Value::*;
        !matches!(self, Unit | Int(_) | Float(_) | Bool(_) | Atom(_) | Ctor0(_) | CtorFn(..) | Builtin(_))
    }

    /// Whether freeing it can free other values.
    #[inline(always)]
    fn has_values(&self) -> bool {
        use Value::*;
        matches!(self, Ctor1(..) | Ctor2(..) | Ctor3(..) | Ctor4(..) | CtorN(..) | Tuple2(_) | Tuple3(_) | Tuple4(_) | TupleN(_) | Module(_) | Closure(_))
    }

    /// The constructor of a value, and its payload.
    pub fn as_ctor(&self) -> Option<(CtorId, &[Value])> {
        self.tagged().map(|(tag, fields)| (tag.id(), fields))
    }

    #[inline]
    pub fn tag(&self) -> Option<Tag> {
        match self {
            Value::Ctor0(t) | Value::Ctor1(t, _) | Value::Ctor2(t, _) | Value::Ctor3(t, _) | Value::Ctor4(t, _) | Value::CtorN(t, _) => Some(*t),
            _ => None,
        }
    }

    pub fn tagged(&self) -> Option<(Tag, &[Value])> {
        Some((self.tag()?, self.payload()?))
    }

    /// The fields of a constructor or a tuple.
    #[inline]
    pub fn payload(&self) -> Option<&[Value]> {
        match self {
            Value::Ctor0(_) => Some(&[]),
            Value::Ctor1(_, f) => Some(&f.0),
            Value::Ctor2(_, f) | Value::Tuple2(f) => Some(&f.0),
            Value::Ctor3(_, f) | Value::Tuple3(f) => Some(&f.0),
            Value::Ctor4(_, f) | Value::Tuple4(f) => Some(&f.0),
            Value::CtorN(_, f) | Value::TupleN(f) => Some(&f.0),
            _ => None,
        }
    }

    pub fn as_tuple(&self) -> Option<&[Value]> {
        match self {
            Value::Tuple2(_) | Value::Tuple3(_) | Value::Tuple4(_) | Value::TupleN(_) => self.payload(),
            _ => None,
        }
    }

    pub fn as_cons(&self) -> Option<&[Value; 2]> {
        match self {
            Value::Ctor2(CONS, f) => Some(&f.0),
            _ => None,
        }
    }

    pub fn field(&self, name: Name) -> Option<Value> {
        match self {
            Value::Module(m) => m.get(name).cloned(),
            Value::Range(r) => match &*name.text() {
                "first" => Some(Value::Int(r.start)),
                "last" => Some(Value::Int(last(r.end, r.inclusive))),
                _ => None,
            },
            _ => None,
        }
    }

    /// Collects elements if `self` is a proper `List` (`Nil` / `Cons` chain ending in `Nil`).
    pub fn as_proper_list(&self) -> Option<Vec<&Value>> {
        let mut items = Vec::new();
        let mut cur = self;
        while let Some([head, tail]) = cur.as_cons() {
            items.push(head);
            cur = tail;
        }
        matches!(cur, Value::Ctor0(NIL)).then_some(items)
    }
}

/// A list of `items`, and then `rest`.
pub fn list(items: impl IntoIterator<Item = Value, IntoIter: DoubleEndedIterator>, rest: Value) -> Value {
    items.into_iter().rev().fold(rest, |tail, head| Value::Ctor2(CONS, Rc::new(Fields([head, tail]))))
}

fn array<const N: usize>(mut from: impl Iterator<Item = Value>) -> [Value; N] {
    std::array::from_fn(|_| from.next().expect("as many as its length"))
}

/// The last number of a range, as in `Range :: { first: Int; last: Int }`.
pub fn last(end: i64, inclusive: bool) -> i64 {
    if inclusive { end } else { end.saturating_sub(1) }
}

// ---- Equality ----------------------------------------------------------------------------------

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        // What is still to compare. The first field comes next, so this has the rest of a list,
        // and not all of its elements.
        let mut more: Vec<(&Value, &Value)> = Vec::new();
        let mut next = Some((self, other));
        while let Some((a, b)) = next.take().or_else(|| more.pop()) {
            let equal = match (a, b) {
                (Value::Int(a), Value::Int(b)) => a == b,
                (Value::Float(a), Value::Float(b)) => a == b,
                (Value::Bool(a), Value::Bool(b)) => a == b,
                (Value::String(a), Value::String(b)) => a == b,
                (Value::Atom(a), Value::Atom(b)) => a == b,
                (Value::Unit, Value::Unit) => true,
                (Value::Module(a), Value::Module(b)) => {
                    let mut same = a.shape.named == b.shape.named;
                    for (n, v) in a.named() {
                        match b.get(n) {
                            Some(w) => more.push((v, w)),
                            None => same = false,
                        }
                    }
                    same
                }
                (Value::Module(m), r @ Value::Range(_)) | (r @ Value::Range(_), Value::Module(m)) => {
                    m.shape.named == 2 && m.named().all(|(n, v)| r.field(n).as_ref() == Some(v))
                }
                (Value::Range(a), Value::Range(b)) => {
                    a.start == b.start && last(a.end, a.inclusive) == last(b.end, b.inclusive)
                }
                _ => match (a.payload(), b.payload()) {
                    (Some(xs), Some(ys)) if a.tag() == b.tag() && xs.len() == ys.len() => {
                        let mut pairs = xs.iter().zip(ys);
                        next = pairs.next();
                        more.extend(pairs.rev());
                        true
                    }
                    _ => false,
                },
            };
            if !equal {
                return false;
            }
        }
        true
    }
}

// ---- Showing -----------------------------------------------------------------------------------

/// What is left to write of a value.
enum Part<'a> {
    Value(&'a Value),
    /// Between commas, where strings have quotes.
    Item(&'a Value),
    /// After a constructor. The same, and in parentheses if it has more than one part.
    Argument(&'a Value),
    Name(Name),
    Text(&'static str),
}

impl Value {
    /// Formatting used by `show` and string interpolation (`Showable String` is identity).
    pub fn show_text(&self) -> String {
        let mut out = String::new();
        self.write_text(&mut out);
        out
    }

    pub fn write_text(&self, out: &mut String) {
        use fmt::Write;
        let mut left = vec![Part::Value(self)];
        while let Some(part) = left.pop() {
            let v = match part {
                Part::Text(s) => {
                    out.push_str(s);
                    continue;
                }
                Part::Name(n) => {
                    out.push_str(&n.text());
                    continue;
                }
                Part::Item(Value::String(s)) | Part::Argument(Value::String(s)) => {
                    write_quoted(s, out);
                    continue;
                }
                Part::Argument(v) => {
                    let parts = match v {
                        Value::Int(n) => *n < 0,
                        Value::Float(x) => *x < 0.0,
                        Value::Range(_) => true,
                        _ => v.tagged().is_some_and(|(_, f)| !f.is_empty()) && v.as_proper_list().is_none(),
                    };
                    if parts {
                        out.push('(');
                        left.push(Part::Text(")"));
                    }
                    v
                }
                Part::Value(v) | Part::Item(v) => v,
            };
            let _ = match v {
                Value::Int(n) => write!(out, "{n}"),
                Value::Float(x) if x.fract() == 0.0 && x.is_finite() => write!(out, "{x:.1}"),
                Value::Float(x) => write!(out, "{x}"),
                Value::Bool(b) => out.write_str(if *b { "True" } else { "False" }),
                Value::String(s) => out.write_str(s),
                Value::Atom(a) => write!(out, "${}", a.text()),
                Value::Unit => out.write_str("()"),
                Value::Tuple2(_) | Value::Tuple3(_) | Value::Tuple4(_) | Value::TupleN(_) => {
                    left.push(Part::Text(")"));
                    push_all(&mut left, v.as_tuple().unwrap_or(&[]).iter().map(Part::Item), ", ");
                    out.write_str("(")
                }
                Value::Ctor0(_) | Value::Ctor1(..) | Value::Ctor2(..) | Value::Ctor3(..) | Value::Ctor4(..) | Value::CtorN(..) => {
                    let (tag, fields) = v.tagged().expect("a constructor has a tag");
                    match v.as_proper_list() {
                        Some(items) => {
                            left.push(Part::Text("]"));
                            push_all(&mut left, items.into_iter().map(Part::Item), ", ");
                            out.write_str("[")
                        }
                        None => {
                            push_all(&mut left, fields.iter().map(Part::Argument), " ");
                            if !fields.is_empty() {
                                left.push(Part::Text(" "));
                            }
                            out.write_str(&tag.name())
                        }
                    }
                }
                Value::CtorFn(tag, _) => write!(out, "<ctor:{}>", tag.name()),
                Value::Range(r) => write!(out, "{}{}{}", r.start, if r.inclusive { "..=" } else { "..<" }, r.end),
                Value::Module(m) if m.shape.named == 0 => out.write_str("{}"),
                Value::Module(m) => {
                    left.push(Part::Text(" }"));
                    for (i, (n, v)) in m.named().rev().enumerate() {
                        if i > 0 {
                            left.push(Part::Text("; "));
                        }
                        left.push(Part::Item(v));
                        left.push(Part::Text(" = "));
                        left.push(Part::Name(n));
                    }
                    out.write_str("{ ")
                }
                Value::Closure(c) => write!(out, "<fn#{}>", c.fn_id.0),
                Value::Builtin(b) => write!(out, "<builtin:{}>", b.name()),
                Value::Internal(_) => out.write_str("<iter>"),
            };
        }
    }
}

/// Writes `s` as the source does: `"a\"b"`.
pub(crate) fn write_quoted(s: &str, out: &mut String) {
    out.push('"');
    let mut rest = s.chars().peekable();
    while let Some(c) = rest.next() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            // `$(` would start an interpolation.
            '$' if rest.peek() == Some(&'(') => out.push_str("\\$"),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Puts `items` on the stack so that the first one comes out first, with `by` in between.
fn push_all<'a>(left: &mut Vec<Part<'a>>, items: impl DoubleEndedIterator<Item = Part<'a>>, by: &'static str) {
    let start = left.len();
    for p in items.rev() {
        if left.len() > start {
            left.push(Part::Text(by));
        }
        left.push(p);
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.show_text())
    }
}

// ---- Type tests --------------------------------------------------------------------------------

/// An `IrTypeTag` with its names looked up.
#[derive(Debug)]
pub enum Test {
    Any,
    Int,
    Float,
    Number,
    Bool,
    String,
    Atom,
    Unit,
    List,
    Fn,
    /// One value: a literal or an atom.
    Is(Value),
    Ctor(Tag),
    CtorOf(Tag, Vec<Test>),
    Tuple(Vec<Test>),
    Module(Vec<(Name, bool, Test)>),
    Union(Vec<Test>),
    All(Vec<Test>),
    Not(Box<Test>),
}

impl Test {
    pub fn new(tag: &IrTypeTag, ctors: &[(Tag, u16)]) -> Test {
        let all = |ts: &[IrTypeTag]| ts.iter().map(|t| Test::new(t, ctors)).collect();
        match tag {
            IrTypeTag::Any => Test::Any,
            IrTypeTag::Int => Test::Int,
            IrTypeTag::Float => Test::Float,
            IrTypeTag::Number => Test::Number,
            IrTypeTag::Bool => Test::Bool,
            IrTypeTag::String => Test::String,
            IrTypeTag::Atom => Test::Atom,
            IrTypeTag::Unit => Test::Unit,
            IrTypeTag::List => Test::List,
            IrTypeTag::Fn => Test::Fn,
            IrTypeTag::BoolLit(b) => Test::Is(Value::Bool(*b)),
            IrTypeTag::AtomLit(a) => Test::Is(Value::Atom(Name::new(a))),
            IrTypeTag::IntLit(n) => Test::Is(Value::Int(*n)),
            IrTypeTag::FloatLit(x) => Test::Is(Value::Float(*x)),
            IrTypeTag::StringLit(s) => Test::Is(Value::string(s.as_str())),
            IrTypeTag::Ctor(id) => Test::Ctor(ctors[id.0 as usize].0),
            IrTypeTag::CtorOf(id, ts) => Test::CtorOf(ctors[id.0 as usize].0, all(ts)),
            IrTypeTag::Tuple(ts) => Test::Tuple(all(ts)),
            IrTypeTag::Module(fs) => Test::Module(fs.iter().map(|(n, opt, t)| (Name::new(n), *opt, Test::new(t, ctors))).collect()),
            IrTypeTag::Union(ts) => Test::Union(all(ts)),
            IrTypeTag::All(ts) => Test::All(all(ts)),
            IrTypeTag::Not(t) => Test::Not(Box::new(Test::new(t, ctors))),
        }
    }

    pub fn passes(&self, v: &Value) -> bool {
        let each = |tests: &[Test], fields: &[Value]| {
            fields.len() == tests.len() && tests.iter().zip(fields).all(|(t, f)| t.passes(f))
        };
        match self {
            Test::Any => true,
            Test::Int => matches!(v, Value::Int(_)),
            Test::Float => matches!(v, Value::Float(_)),
            Test::Number => matches!(v, Value::Int(_) | Value::Float(_)),
            Test::Bool => matches!(v, Value::Bool(_)),
            Test::String => matches!(v, Value::String(_)),
            Test::Atom => matches!(v, Value::Atom(_)),
            Test::Unit => matches!(v, Value::Unit),
            Test::List => matches!(v.tag(), Some(NIL | CONS)),
            Test::Fn => matches!(v, Value::Closure(_) | Value::Builtin(_) | Value::CtorFn(..)),
            Test::Is(w) => v == w,
            Test::Ctor(tag) => v.tag() == Some(*tag),
            Test::CtorOf(tag, tests) => v.tagged().is_some_and(|(t, fields)| t == *tag && each(tests, fields)),
            Test::Tuple(tests) => v.as_tuple().is_some_and(|fields| each(tests, fields)),
            Test::Module(fields) => {
                matches!(v, Value::Module(_) | Value::Range(_))
                    && fields.iter().all(|(name, optional, t)| v.field(*name).map_or(*optional, |f| t.passes(&f)))
            }
            Test::Union(ts) => ts.iter().any(|t| t.passes(v)),
            Test::All(ts) => ts.iter().all(|t| t.passes(v)),
            Test::Not(t) => !t.passes(v),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use milo_ir::FnId;
    use std::rc::Rc;

    /// Runs `f` on a small stack, so freeing that recurses in Rust would overflow it.
    fn on_small_stack(f: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(f)
            .expect("a thread can start")
            .join()
            .expect("the test thread finished");
    }

    fn cons(head: Value, tail: Value) -> Value {
        Value::Ctor2(CONS, Rc::new(Fields([head, tail])))
    }

    #[test]
    fn frees_a_deep_tail_list() {
        on_small_stack(|| {
            const N: usize = 1_000_000;
            let mut v = Value::Ctor0(NIL);
            for i in 0..N {
                v = cons(Value::Int(i as i64), v);
            }
            drop(v);
        });
    }

    #[test]
    fn frees_a_deep_head_list() {
        on_small_stack(|| {
            const N: usize = 1_000_000;
            let mut v = Value::Ctor0(NIL);
            for _ in 0..N {
                v = cons(v, Value::Ctor0(NIL));
            }
            drop(v);
        });
    }

    #[test]
    fn frees_a_deep_tree() {
        on_small_stack(|| {
            const DEPTH: usize = 300_000;
            const TAG: Tag = Tag(700);
            let mut v = Value::Ctor0(NIL);
            for _ in 0..DEPTH {
                let side = Value::Tuple2(Rc::new(Fields([Value::Int(1), Value::Int(2)])));
                v = Value::Ctor3(TAG, Rc::new(Fields([v, side, Value::Int(3)])));
            }
            drop(v);
        });
    }

    #[test]
    fn frees_a_wide_tree() {
        on_small_stack(|| {
            const WIDE: usize = 100_000;
            const DEEP: usize = 10;
            let children: Vec<Value> = (0..WIDE)
                .map(|i| {
                    let mut chain = Value::Ctor0(NIL);
                    for j in 0..DEEP {
                        chain = cons(Value::Int((i + j) as i64), chain);
                    }
                    chain
                })
                .collect();
            let root = Value::CtorN(Tag(701), Rc::new(ManyFields(children.into_boxed_slice())));
            drop(root);
        });
    }

    #[test]
    fn frees_a_closure_chain() {
        on_small_stack(|| {
            const DEPTH: usize = 250_000;
            let mut v = Value::Closure(Rc::new(ClosureObj { fn_id: FnId(0), captures: None }));
            for _ in 0..DEPTH {
                let captures = Rc::new(ManyFields(Box::new([v])));
                v = Value::Closure(Rc::new(ClosureObj { fn_id: FnId(0), captures: Some(captures) }));
            }
            drop(v);
        });
    }

    #[test]
    fn keeps_shared_substructure_alive() {
        on_small_stack(|| {
            const N: usize = 500_000;
            let mut kept = Value::Ctor0(NIL);
            for i in 0..N {
                kept = cons(Value::Int(i as i64), kept);
            }
            let root = Value::Ctor3(
                Tag(702),
                Rc::new(Fields([
                    kept.clone(),
                    Value::Tuple2(Rc::new(Fields([kept.clone(), Value::Int(9)]))),
                    kept.clone(),
                ])),
            );
            drop(root);
            let mut cur = &kept;
            let mut count = 0;
            while let Some([_, tail]) = cur.as_cons() {
                count += 1;
                cur = tail;
            }
            assert_eq!(count, N);
            assert!(matches!(cur, Value::Ctor0(NIL)));
            let [head, _] = kept.as_cons().expect("the list is still there");
            assert_eq!(*head, Value::Int((N - 1) as i64));
            drop(kept);
        });
    }

    #[test]
    fn frees_module_cells() {
        on_small_stack(|| {
            const DEPTH: usize = 250_000;
            let shape = Rc::new(Shape::new(vec![Name::new("next"), Name::new("other")]));
            let mut v = Value::Ctor0(NIL);
            for i in 0..4 {
                v = cons(Value::Int(i), v);
            }
            for _ in 0..DEPTH {
                v = Value::Module(Rc::new(ModuleObj {
                    shape: shape.clone(),
                    values: ManyFields(Box::new([v, Value::Int(7)])),
                }));
            }
            assert_eq!(Rc::strong_count(&shape), DEPTH + 1);
            drop(v);
            assert_eq!(Rc::strong_count(&shape), 1);
            assert_eq!(shape.names.len(), 2);

            let names = (0..64).map(|i| Name::new(&format!("f{i}"))).collect();
            let wide_shape = Rc::new(Shape::new(names));
            let fields: Vec<Value> = (0..64)
                .map(|i| {
                    let mut chain = Value::Ctor0(NIL);
                    for j in 0..4 {
                        chain = cons(Value::Int(i * 4 + j), chain);
                    }
                    chain
                })
                .collect();
            let wide = Value::Module(Rc::new(ModuleObj {
                shape: wide_shape.clone(),
                values: ManyFields(fields.into_boxed_slice()),
            }));
            drop(wide);
            assert_eq!(Rc::strong_count(&wide_shape), 1);
            assert_eq!(wide_shape.names.len(), 64);
        });
    }
}
