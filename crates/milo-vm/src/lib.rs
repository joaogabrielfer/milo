use milo_ir::{
    BlockId, BuiltinId, CaptureSource, CtorId, FnId, IrBinOp, IrExpr, IrExprKind, IrPat,
    IrPatField, IrPatFieldKind, IrProgram, IrStmt, IrTypeTag, IrUnaryOp, CTOR_CONS, CTOR_NIL,
    CTOR_NONE, CTOR_SOME,
};
use std::fmt;
use std::rc::Rc;

// ---- Runtime Values ---------------------------------------------------------

#[derive(Debug, Clone)]
pub enum Value {
    Int(i64),
    Float(f64),
    Bool(bool),
    String(Rc<str>),
    Atom(Rc<str>),
    Unit,
    Tuple(Rc<[Value]>),
    Ctor {
        id: CtorId,
        name: Rc<str>,
        fields: Rc<[Value]>,
    },
    CtorFn {
        id: CtorId,
        name: Rc<str>,
        arity: u16,
    },
    Range {
        start: i64,
        end: i64,
        inclusive: bool,
    },
    Module(Rc<ModuleObj>),
    Closure(Rc<ClosureObj>),
    Builtin(BuiltinId),
    /// Internal VM iterator state (never escapes to user code).
    IterRange {
        cur: i64,
        end: i64,
        inclusive: bool,
        done: bool,
    },
    IterList(Box<Value>),
    IterString {
        text: Rc<str>,
        byte_idx: usize,
    },
}

/// The fields of a module, without their values. Modules made at one place share it.
#[derive(Debug)]
pub struct Shape {
    /// In the order they are printed.
    names: Vec<Rc<str>>,
    /// Indices into `names`, sorted by name.
    sorted: Vec<u16>,
}

impl Shape {
    fn new(names: Vec<Rc<str>>) -> Self {
        let mut sorted: Vec<u16> = (0..names.len() as u16).collect();
        sorted.sort_by(|a, b| names[*a as usize].cmp(&names[*b as usize]));
        Self { names, sorted }
    }

    fn index(&self, name: &str) -> Option<usize> {
        let at = self.sorted.binary_search_by(|i| (*self.names[*i as usize]).cmp(name)).ok()?;
        Some(self.sorted[at] as usize)
    }
}

#[derive(Debug)]
pub struct ModuleObj {
    shape: Rc<Shape>,
    values: Vec<Value>,
}

impl ModuleObj {
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.shape.index(name).map(|i| &self.values[i])
    }

    pub fn fields(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.shape.names.iter().map(|n| &**n).zip(&self.values)
    }
}

impl PartialEq for ModuleObj {
    fn eq(&self, other: &Self) -> bool {
        self.values.len() == other.values.len() && self.fields().all(|(n, v)| other.get(n) == Some(v))
    }
}

#[derive(Debug)]
pub struct ClosureObj {
    pub fn_id: FnId,
    pub captures: Rc<[Value]>,
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::String(a), Value::String(b)) => a == b,
            (Value::Atom(a), Value::Atom(b)) => a == b,
            (Value::Unit, Value::Unit) => true,
            (Value::Tuple(a), Value::Tuple(b)) => a == b,
            (
                Value::Ctor {
                    id: id1,
                    fields: f1,
                    ..
                },
                Value::Ctor {
                    id: id2,
                    fields: f2,
                    ..
                },
            ) => id1 == id2 && f1 == f2,
            (Value::Module(a), Value::Module(b)) => a == b,
            (Value::Module(m), r @ Value::Range { .. }) | (r @ Value::Range { .. }, Value::Module(m)) => {
                m.values.len() == 2 && m.fields().all(|(n, v)| r.field(n).as_ref() == Some(v))
            }
            (
                Value::Range {
                    start: s1,
                    end: e1,
                    inclusive: i1,
                },
                Value::Range {
                    start: s2,
                    end: e2,
                    inclusive: i2,
                },
            ) => s1 == s2 && last(*e1, *i1) == last(*e2, *i2),
            _ => false,
        }
    }
}

/// The last number of a range, as in `Range :: { first: Int; last: Int }`.
fn last(end: i64, inclusive: bool) -> i64 {
    if inclusive { end } else { end.saturating_sub(1) }
}

impl Value {
    fn field(&self, name: &str) -> Option<Value> {
        match self {
            Value::Module(m) => m.get(name).cloned(),
            Value::Range { start, .. } if name == "first" => Some(Value::Int(*start)),
            Value::Range { end, inclusive, .. } if name == "last" => Some(Value::Int(last(*end, *inclusive))),
            _ => None,
        }
    }

    /// Collects elements if `self` is a proper `List` (`Nil` / `Cons` chain ending in `Nil`).
    pub fn as_proper_list(&self) -> Option<Vec<&Value>> {
        let mut items = Vec::new();
        let mut cur = self;
        loop {
            match cur {
                Value::Ctor { id, fields, .. } if *id == CTOR_NIL && fields.is_empty() => {
                    return Some(items);
                }
                Value::Ctor { id, fields, .. } if *id == CTOR_CONS && fields.len() == 2 => {
                    items.push(&fields[0]);
                    cur = &fields[1];
                }
                _ => return None,
            }
        }
    }

    fn show_nested(&self) -> String {
        match self {
            Value::Ctor { id, fields, .. }
                if !fields.is_empty() && !(*id == CTOR_CONS && self.as_proper_list().is_some()) =>
            {
                format!("({})", self.show_text())
            }
            _ => self.show_text(),
        }
    }

    /// Formatting used by `show` and string interpolation (`Showable String` is identity).
    pub fn show_text(&self) -> String {
        match self {
            Value::Int(n) => n.to_string(),
            Value::Float(x) => {
                if x.fract() == 0.0 && x.is_finite() {
                    format!("{x:.1}")
                } else {
                    x.to_string()
                }
            }
            Value::Bool(b) => if *b { "True" } else { "False" }.into(),
            Value::String(s) => s.to_string(),
            Value::Atom(a) => format!("${a}"),
            Value::Unit => "()".into(),
            Value::Tuple(items) => {
                let parts: Vec<_> = items.iter().map(Value::show_text).collect();
                format!("({})", parts.join(", "))
            }
            Value::Ctor { name, fields, .. } => {
                if let Some(elems) = self.as_proper_list() {
                    let parts: Vec<_> = elems.iter().map(|v| v.show_text()).collect();
                    return format!("[{}]", parts.join(", "));
                }
                if fields.is_empty() {
                    name.to_string()
                } else {
                    let parts: Vec<_> = fields.iter().map(Value::show_nested).collect();
                    format!("{name} {}", parts.join(" "))
                }
            }
            Value::CtorFn { name, .. } => format!("<ctor:{name}>"),
            Value::Range {
                start,
                end,
                inclusive,
            } => {
                let op = if *inclusive { "..=" } else { "..<" };
                format!("{start}{op}{end}")
            }
            Value::Module(m) if m.values.is_empty() => "{}".into(),
            Value::Module(m) => {
                let parts: Vec<_> = m.fields().map(|(n, v)| format!("{n} = {}", v.show_text())).collect();
                format!("{{ {} }}", parts.join("; "))
            }
            Value::Closure(c) => format!("<fn#{}>", c.fn_id.0),
            Value::Builtin(b) => format!("<builtin:{}>", b.name()),
            Value::IterRange { .. } | Value::IterList(_) | Value::IterString { .. } => {
                "<iter>".into()
            }
        }
    }

    fn matches_type_tag(&self, tag: &IrTypeTag) -> bool {
        match tag {
            IrTypeTag::Any => true,
            IrTypeTag::Int => matches!(self, Value::Int(_)),
            IrTypeTag::Float => matches!(self, Value::Float(_)),
            IrTypeTag::Number => matches!(self, Value::Int(_) | Value::Float(_)),
            IrTypeTag::Bool => matches!(self, Value::Bool(_)),
            IrTypeTag::BoolLit(b) => matches!(self, Value::Bool(v) if v == b),
            IrTypeTag::String => matches!(self, Value::String(_)),
            IrTypeTag::Atom => matches!(self, Value::Atom(_)),
            IrTypeTag::AtomLit(a) => matches!(self, Value::Atom(v) if v.as_ref() == a.as_str()),
            IrTypeTag::IntLit(n) => matches!(self, Value::Int(v) if v == n),
            IrTypeTag::FloatLit(x) => matches!(self, Value::Float(v) if v == x),
            IrTypeTag::StringLit(s) => {
                matches!(self, Value::String(v) if v.as_ref() == s.as_str())
            }
            IrTypeTag::Unit => matches!(self, Value::Unit),
            IrTypeTag::List => matches!(self, Value::Ctor { id, .. } if *id == CTOR_NIL || *id == CTOR_CONS),
            IrTypeTag::Fn => matches!(
                self,
                Value::Closure(_) | Value::Builtin(_) | Value::CtorFn { .. }
            ),
            IrTypeTag::Ctor(cid) => matches!(self, Value::Ctor { id, .. } if id == cid),
            IrTypeTag::CtorOf(cid, tags) => match self {
                Value::Ctor { id, fields, .. } if id == cid && fields.len() == tags.len() => fields
                    .iter()
                    .zip(tags)
                    .all(|(v, t)| v.matches_type_tag(t)),
                _ => false,
            },
            IrTypeTag::Tuple(tags) => match self {
                Value::Tuple(elems) if elems.len() == tags.len() => elems
                    .iter()
                    .zip(tags.iter())
                    .all(|(v, t)| v.matches_type_tag(t)),
                _ => false,
            },
            IrTypeTag::Module(fields) => {
                matches!(self, Value::Module(_) | Value::Range { .. })
                    && fields.iter().all(|(name, optional, tag)| match self.field(name) {
                        Some(v) => v.matches_type_tag(tag),
                        None => *optional,
                    })
            }
            IrTypeTag::Union(tags) => tags.iter().any(|t| self.matches_type_tag(t)),
            IrTypeTag::All(tags) => tags.iter().all(|t| self.matches_type_tag(t)),
            IrTypeTag::Not(tag) => !self.matches_type_tag(tag),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.show_text())
    }
}

// ---- Host I/O Trait (real CLI stdout/stderr vs. fake `@test` / Wasm buffer) -

pub trait RuntimeIo {
    fn write_out(&mut self, text: &str);
    fn write_err(&mut self, text: &str);
}

#[derive(Default)]
pub struct StdIo;

impl RuntimeIo for StdIo {
    fn write_out(&mut self, text: &str) {
        print!("{text}");
    }
    fn write_err(&mut self, text: &str) {
        eprint!("{text}");
    }
}

#[derive(Debug, Default, Clone)]
pub struct BufferedIo {
    pub out: String,
    pub err: String,
}

impl RuntimeIo for BufferedIo {
    fn write_out(&mut self, text: &str) {
        self.out.push_str(text);
    }
    fn write_err(&mut self, text: &str) {
        self.err.push_str(text);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeError {
    pub message: String,
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "runtime error: {}", self.message)
    }
}

// ---- Bytecode ---------------------------------------------------------------

#[derive(Debug, Clone)]
enum Const {
    Int(i64),
    Float(f64),
    String(Rc<str>),
    Atom(Rc<str>),
}

#[derive(Debug, Clone)]
struct CtorInfo {
    name: Rc<str>,
    arity: u16,
}

#[derive(Debug, Clone, Copy)]
enum Op {
    Const(u32),
    True,
    False,
    Unit,
    LoadLocal(u16),
    StoreLocal(u16),
    LoadCapture(u16),
    /// The closure of a function that shares this frame's captures.
    LoadSibling(u32),
    LoadGlobal(u16),
    LoadBuiltin(BuiltinId),
    Pop,
    MakeClosure(u32, u16),
    MakeCtor(u32, u16),
    LoadCtorFn(u32),
    MakeTuple(u16),
    TupleGet(u16),
    /// Makes a module from the values of its fields, using `Chunk::modules`.
    MakeModule(u32),
    /// Reads the field named by a constant.
    GetField(u32),
    CtorGet(u16),
    TestTuple(u16),
    TestCtor(u32),
    TestType(u32),
    /// Whether a module has the field.
    HasField(u32),
    InRange(bool),
    MakeRange(bool),
    IterInit,
    IterNext(u16, u16),
    ConcatAll(u16),
    MatchFail,
    Neg,
    Not,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Concat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Jump(i32),
    JumpIfFalse(i32),
    Call(u16),
    TailCall(u16),
    Return,
    PushBlock(u32),
    PopBlock,
    BreakBlock(u32, i32),
    Todo(bool),
}

#[derive(Debug, Clone)]
struct Chunk {
    name: String,
    arity: u16,
    num_locals: u16,
    code: Vec<Op>,
    constants: Vec<Const>,
    type_tags: Vec<IrTypeTag>,
    modules: Vec<ModuleSpec>,
}

#[derive(Debug, Clone)]
struct ModuleSpec {
    shape: Rc<Shape>,
    /// The fields to copy from a module that may not have them; empty if there are none.
    if_present: Vec<bool>,
}

impl Chunk {
    fn new(name: String, arity: u16, num_locals: u16) -> Self {
        Self {
            name,
            arity,
            num_locals,
            code: Vec::new(),
            constants: Vec::new(),
            type_tags: Vec::new(),
            modules: Vec::new(),
        }
    }

    fn alloc_temp(&mut self) -> u16 {
        let slot = self.num_locals;
        self.num_locals += 1;
        slot
    }

    fn emit(&mut self, op: Op) -> usize {
        let idx = self.code.len();
        self.code.push(op);
        idx
    }

    fn add_const(&mut self, c: Const) -> u32 {
        let idx = self.constants.len() as u32;
        self.constants.push(c);
        idx
    }

    fn add_type_tag(&mut self, tag: IrTypeTag) -> u32 {
        let idx = self.type_tags.len() as u32;
        self.type_tags.push(tag);
        idx
    }

    fn patch_jump(&mut self, at: usize) {
        let target = self.code.len() as i32;
        let offset = target - (at as i32) - 1;
        match &mut self.code[at] {
            Op::Jump(o) | Op::JumpIfFalse(o) | Op::BreakBlock(_, o) => *o = offset,
            _ => unreachable!(),
        }
    }

    fn emit_jump_to(&mut self, target: usize) {
        let at = self.code.len() as i32;
        let offset = (target as i32) - at - 1;
        self.emit(Op::Jump(offset));
    }
}

/// Computes the exclusive upper bound (`max_slot + 1`) of all HIR local slots
/// referenced in `expr`, so temporary VM slots never collide with HIR locals.
fn min_locals_for_expr(expr: &IrExpr) -> u16 {
    let mut m = match &expr.kind {
        IrExprKind::Local(s) => *s + 1,
        IrExprKind::Block { stmts, .. } => {
            let stored = |s: &IrStmt| if let IrStmt::StoreLocal { slot, .. } = s { *slot + 1 } else { 0 };
            stmts.iter().map(stored).max().unwrap_or(0)
        }
        IrExprKind::For { pat, .. } => min_locals_for_pat(pat),
        IrExprKind::Case { branches, .. } => branches.iter().map(|b| min_locals_for_pat(&b.pat)).max().unwrap_or(0),
        _ => 0,
    };
    expr.for_each_child(&mut |e| m = m.max(min_locals_for_expr(e)));
    m
}

fn expr_targets_block(expr: &IrExpr, bid: BlockId) -> bool {
    let mut found = matches!(&expr.kind, IrExprKind::EarlyReturn { target, .. } if *target == Some(bid));
    expr.for_each_child(&mut |e| found = found || expr_targets_block(e, bid));
    found
}

fn min_locals_for_pat(pat: &IrPat) -> u16 {
    match pat {
        IrPat::Bind(s) => *s + 1,
        IrPat::Tuple(ps) | IrPat::Ctor { args: ps, .. } | IrPat::Or(ps) => {
            ps.iter().map(min_locals_for_pat).max().unwrap_or(0)
        }
        IrPat::TypeTest { pat, .. } => min_locals_for_pat(pat),
        IrPat::Range { start, end, .. } => {
            min_locals_for_expr(start).max(min_locals_for_expr(end))
        }
        IrPat::As { pat, slot } => min_locals_for_pat(pat).max(*slot + 1),
        IrPat::Module(fields) => {
            let mut m = fields.iter().map(|f| f.slot + 1).max().unwrap_or(0);
            pat.for_each_expr(&mut |e| m = m.max(min_locals_for_expr(e)));
            m
        }
        _ => 0,
    }
}

/// A field with a default, and the slot of the module that may have it.
type PendingDefault<'a> = (u16, &'a IrPatField, &'a IrExpr);

/// Jumps to one of `on_fail` if the pattern doesn't match.
fn compile_pat(
    chunk: &mut Chunk,
    val_slot: u16,
    pat: &IrPat,
    on_fail: &mut Vec<usize>,
    block_exits: &mut Vec<(BlockId, Vec<usize>)>,
) {
    let mut defaults = Vec::new();
    compile_tests(chunk, val_slot, pat, &mut defaults, on_fail, block_exits);
    compile_defaults(chunk, &mut defaults, block_exits);
}

/// Evaluates the defaults of the fields that are absent. They can do anything, so they wait
/// until nothing else can make the pattern fail.
fn compile_defaults(chunk: &mut Chunk, defaults: &mut Vec<PendingDefault<'_>>, block_exits: &mut Vec<(BlockId, Vec<usize>)>) {
    for (module, field, value) in defaults.drain(..) {
        let name = chunk.add_const(Const::String(Rc::from(field.name.as_str())));
        chunk.emit(Op::LoadLocal(module));
        chunk.emit(Op::HasField(name));
        let absent = chunk.emit(Op::JumpIfFalse(0));
        let present = chunk.emit(Op::Jump(0));
        chunk.patch_jump(absent);
        compile_expr(chunk, value, block_exits);
        chunk.emit(Op::StoreLocal(field.slot));
        chunk.patch_jump(present);
    }
}

/// Tests a value and binds what doesn't need a default.
fn compile_tests<'a>(
    chunk: &mut Chunk,
    val_slot: u16,
    pat: &'a IrPat,
    defaults: &mut Vec<PendingDefault<'a>>,
    on_fail: &mut Vec<usize>,
    block_exits: &mut Vec<(BlockId, Vec<usize>)>,
) {
    match pat {
        IrPat::Wild => {}
        IrPat::Bind(slot) => {
            chunk.emit(Op::LoadLocal(val_slot));
            chunk.emit(Op::StoreLocal(*slot));
        }
        IrPat::Int(n) => {
            chunk.emit(Op::LoadLocal(val_slot));
            let c = chunk.add_const(Const::Int(*n));
            chunk.emit(Op::Const(c));
            chunk.emit(Op::Eq);
            on_fail.push(chunk.emit(Op::JumpIfFalse(0)));
        }
        IrPat::Float(x) => {
            chunk.emit(Op::LoadLocal(val_slot));
            let c = chunk.add_const(Const::Float(*x));
            chunk.emit(Op::Const(c));
            chunk.emit(Op::Eq);
            on_fail.push(chunk.emit(Op::JumpIfFalse(0)));
        }
        IrPat::Bool(b) => {
            chunk.emit(Op::LoadLocal(val_slot));
            chunk.emit(if *b { Op::True } else { Op::False });
            chunk.emit(Op::Eq);
            on_fail.push(chunk.emit(Op::JumpIfFalse(0)));
        }
        IrPat::String(s) => {
            chunk.emit(Op::LoadLocal(val_slot));
            let c = chunk.add_const(Const::String(Rc::from(s.as_str())));
            chunk.emit(Op::Const(c));
            chunk.emit(Op::Eq);
            on_fail.push(chunk.emit(Op::JumpIfFalse(0)));
        }
        IrPat::Atom(a) => {
            chunk.emit(Op::LoadLocal(val_slot));
            let c = chunk.add_const(Const::Atom(Rc::from(a.as_str())));
            chunk.emit(Op::Const(c));
            chunk.emit(Op::Eq);
            on_fail.push(chunk.emit(Op::JumpIfFalse(0)));
        }
        IrPat::Unit => {
            chunk.emit(Op::LoadLocal(val_slot));
            chunk.emit(Op::Unit);
            chunk.emit(Op::Eq);
            on_fail.push(chunk.emit(Op::JumpIfFalse(0)));
        }
        IrPat::Tuple(elems) => {
            chunk.emit(Op::LoadLocal(val_slot));
            chunk.emit(Op::TestTuple(elems.len() as u16));
            on_fail.push(chunk.emit(Op::JumpIfFalse(0)));
            for (i, elem) in elems.iter().enumerate() {
                if matches!(elem, IrPat::Wild) {
                    continue;
                }
                let elem_slot = chunk.alloc_temp();
                chunk.emit(Op::LoadLocal(val_slot));
                chunk.emit(Op::TupleGet(i as u16));
                chunk.emit(Op::StoreLocal(elem_slot));
                compile_tests(chunk, elem_slot, elem, defaults, on_fail, block_exits);
            }
        }
        IrPat::Ctor { ctor_id, args } => {
            chunk.emit(Op::LoadLocal(val_slot));
            chunk.emit(Op::TestCtor(ctor_id.0));
            on_fail.push(chunk.emit(Op::JumpIfFalse(0)));
            for (i, arg) in args.iter().enumerate() {
                if matches!(arg, IrPat::Wild) {
                    continue;
                }
                let arg_slot = chunk.alloc_temp();
                chunk.emit(Op::LoadLocal(val_slot));
                chunk.emit(Op::CtorGet(i as u16));
                chunk.emit(Op::StoreLocal(arg_slot));
                compile_tests(chunk, arg_slot, arg, defaults, on_fail, block_exits);
            }
        }
        IrPat::TypeTest { pat: inner, tag } => {
            let tag_idx = chunk.add_type_tag(tag.clone());
            chunk.emit(Op::LoadLocal(val_slot));
            chunk.emit(Op::TestType(tag_idx));
            on_fail.push(chunk.emit(Op::JumpIfFalse(0)));
            compile_tests(chunk, val_slot, inner, defaults, on_fail, block_exits);
        }
        IrPat::Range {
            inclusive,
            start,
            end,
        } => {
            // The bounds may use a name with a default.
            compile_defaults(chunk, defaults, block_exits);
            chunk.emit(Op::LoadLocal(val_slot));
            compile_expr(chunk, start, block_exits);
            compile_expr(chunk, end, block_exits);
            chunk.emit(Op::InRange(*inclusive));
            on_fail.push(chunk.emit(Op::JumpIfFalse(0)));
        }
        IrPat::As { pat: inner, slot } => {
            compile_tests(chunk, val_slot, inner, defaults, on_fail, block_exits);
            chunk.emit(Op::LoadLocal(val_slot));
            chunk.emit(Op::StoreLocal(*slot));
        }
        IrPat::Module(fields) => {
            let module = chunk.add_type_tag(IrTypeTag::Module(Vec::new()));
            chunk.emit(Op::LoadLocal(val_slot));
            chunk.emit(Op::TestType(module));
            on_fail.push(chunk.emit(Op::JumpIfFalse(0)));
            for f in fields {
                let name = chunk.add_const(Const::String(Rc::from(f.name.as_str())));
                chunk.emit(Op::LoadLocal(val_slot));
                chunk.emit(Op::HasField(name));
                let absent = chunk.emit(Op::JumpIfFalse(0));
                chunk.emit(Op::LoadLocal(val_slot));
                chunk.emit(Op::GetField(name));
                chunk.emit(Op::StoreLocal(f.slot));
                if let Some(tag) = &f.tag {
                    let tag = chunk.add_type_tag(tag.clone());
                    chunk.emit(Op::LoadLocal(f.slot));
                    chunk.emit(Op::TestType(tag));
                    on_fail.push(chunk.emit(Op::JumpIfFalse(0)));
                }
                match &f.kind {
                    IrPatFieldKind::Required => on_fail.push(absent),
                    IrPatFieldKind::Default(value) => {
                        chunk.patch_jump(absent);
                        defaults.push((val_slot, f, value));
                    }
                    IrPatFieldKind::Optional => {
                        chunk.emit(Op::LoadLocal(f.slot));
                        chunk.emit(Op::MakeCtor(CTOR_SOME.0, 1));
                        let done = chunk.emit(Op::Jump(0));
                        chunk.patch_jump(absent);
                        chunk.emit(Op::MakeCtor(CTOR_NONE.0, 0));
                        chunk.patch_jump(done);
                        chunk.emit(Op::StoreLocal(f.slot));
                    }
                }
            }
        }
        IrPat::Or(alts) => {
            if alts.is_empty() {
                return;
            }
            let mut succeed_jumps = Vec::new();
            for alt in &alts[..alts.len() - 1] {
                let mut alt_fails = Vec::new();
                compile_pat(chunk, val_slot, alt, &mut alt_fails, block_exits);
                succeed_jumps.push(chunk.emit(Op::Jump(0)));
                for f in alt_fails {
                    chunk.patch_jump(f);
                }
            }
            compile_pat(chunk, val_slot, alts.last().unwrap(), on_fail, block_exits);
            for s in succeed_jumps {
                chunk.patch_jump(s);
            }
        }
    }
}

fn compile_expr(
    chunk: &mut Chunk,
    expr: &IrExpr,
    block_exits: &mut Vec<(BlockId, Vec<usize>)>,
) {
    match &expr.kind {
        IrExprKind::Int(n) => {
            let c = chunk.add_const(Const::Int(*n));
            chunk.emit(Op::Const(c));
        }
        IrExprKind::Float(x) => {
            let c = chunk.add_const(Const::Float(*x));
            chunk.emit(Op::Const(c));
        }
        IrExprKind::Bool(true) => {
            chunk.emit(Op::True);
        }
        IrExprKind::Bool(false) => {
            chunk.emit(Op::False);
        }
        IrExprKind::String(s) => {
            let c = chunk.add_const(Const::String(Rc::from(s.as_str())));
            chunk.emit(Op::Const(c));
        }
        IrExprKind::Atom(a) => {
            let c = chunk.add_const(Const::Atom(Rc::from(a.as_str())));
            chunk.emit(Op::Const(c));
        }
        IrExprKind::Unit => {
            chunk.emit(Op::Unit);
        }
        IrExprKind::Local(s) => {
            chunk.num_locals = chunk.num_locals.max(*s + 1);
            chunk.emit(Op::LoadLocal(*s));
        }
        IrExprKind::Capture(c) => {
            chunk.emit(Op::LoadCapture(*c));
        }
        IrExprKind::Sibling(id) => {
            chunk.emit(Op::LoadSibling(id.0));
        }
        IrExprKind::Global(g) => {
            chunk.emit(Op::LoadGlobal(*g));
        }
        IrExprKind::Builtin(b) => {
            chunk.emit(Op::LoadBuiltin(*b));
        }
        IrExprKind::MakeClosure { fn_id, captures } => {
            for src in captures {
                match src {
                    CaptureSource::Local(s) => {
                        chunk.emit(Op::LoadLocal(*s));
                    }
                    CaptureSource::Capture(c) => {
                        chunk.emit(Op::LoadCapture(*c));
                    }
                    CaptureSource::Sibling(id) => {
                        chunk.emit(Op::LoadSibling(id.0));
                    }
                }
            }
            chunk.emit(Op::MakeClosure(fn_id.0, captures.len() as u16));
        }
        IrExprKind::MakeCtor { ctor_id, args } => {
            for arg in args {
                compile_expr(chunk, arg, block_exits);
            }
            chunk.emit(Op::MakeCtor(ctor_id.0, args.len() as u16));
        }
        IrExprKind::CtorFn(ctor_id) => {
            chunk.emit(Op::LoadCtorFn(ctor_id.0));
        }
        IrExprKind::ConcatAll(parts) => {
            for p in parts {
                compile_expr(chunk, p, block_exits);
            }
            chunk.emit(Op::ConcatAll(parts.len() as u16));
        }
        IrExprKind::Range {
            inclusive,
            start,
            end,
        } => {
            compile_expr(chunk, start, block_exits);
            compile_expr(chunk, end, block_exits);
            chunk.emit(Op::MakeRange(*inclusive));
        }
        IrExprKind::For { pat, source, body } => {
            let iter_slot = chunk.alloc_temp();
            let elem_slot = chunk.alloc_temp();
            compile_expr(chunk, source, block_exits);
            chunk.emit(Op::IterInit);
            chunk.emit(Op::StoreLocal(iter_slot));

            let loop_start = chunk.code.len();
            chunk.emit(Op::IterNext(iter_slot, elem_slot));
            let j_done = chunk.emit(Op::JumpIfFalse(0));

            let mut fail_jumps = Vec::new();
            compile_pat(chunk, elem_slot, pat, &mut fail_jumps, block_exits);
            if !fail_jumps.is_empty() {
                let j_ok = chunk.emit(Op::Jump(0));
                for f in fail_jumps {
                    chunk.patch_jump(f);
                }
                chunk.emit(Op::MatchFail);
                chunk.patch_jump(j_ok);
            }

            compile_expr(chunk, body, block_exits);
            chunk.emit(Op::Pop);
            chunk.emit_jump_to(loop_start);

            chunk.patch_jump(j_done);
            chunk.emit(Op::Unit);
        }
        IrExprKind::Case {
            scrutinee,
            branches,
            pass_through,
        } => {
            let scrut_slot = chunk.alloc_temp();
            compile_expr(chunk, scrutinee, block_exits);
            chunk.emit(Op::StoreLocal(scrut_slot));

            let mut end_jumps = Vec::with_capacity(branches.len());
            for branch in branches {
                let mut fail_jumps = Vec::new();
                compile_pat(chunk, scrut_slot, &branch.pat, &mut fail_jumps, block_exits);
                if let Some(guard) = &branch.guard {
                    compile_expr(chunk, guard, block_exits);
                    fail_jumps.push(chunk.emit(Op::JumpIfFalse(0)));
                }
                compile_expr(chunk, &branch.body, block_exits);
                end_jumps.push(chunk.emit(Op::Jump(0)));
                for f in fail_jumps {
                    chunk.patch_jump(f);
                }
            }

            if *pass_through {
                chunk.emit(Op::LoadLocal(scrut_slot));
            } else {
                chunk.emit(Op::MatchFail);
            }

            for j in end_jumps {
                chunk.patch_jump(j);
            }
        }
        IrExprKind::Tuple(items) => {
            for item in items {
                compile_expr(chunk, item, block_exits);
            }
            chunk.emit(Op::MakeTuple(items.len() as u16));
        }
        IrExprKind::TupleGet { tuple, index } => {
            compile_expr(chunk, tuple, block_exits);
            chunk.emit(Op::TupleGet(*index));
        }
        IrExprKind::MakeModule(fields) => {
            for f in fields {
                compile_expr(chunk, &f.value, block_exits);
            }
            let any = fields.iter().any(|f| f.if_present);
            let spec = ModuleSpec {
                shape: Rc::new(Shape::new(fields.iter().map(|f| Rc::from(f.name.as_str())).collect())),
                if_present: if any { fields.iter().map(|f| f.if_present).collect() } else { Vec::new() },
            };
            chunk.modules.push(spec);
            chunk.emit(Op::MakeModule(chunk.modules.len() as u32 - 1));
        }
        IrExprKind::GetField { module, name } => {
            compile_expr(chunk, module, block_exits);
            let c = chunk.add_const(Const::String(Rc::from(name.as_str())));
            chunk.emit(Op::GetField(c));
        }
        IrExprKind::Unary { op, expr } => {
            compile_expr(chunk, expr, block_exits);
            match op {
                IrUnaryOp::Neg => chunk.emit(Op::Neg),
                IrUnaryOp::Not => chunk.emit(Op::Not),
            };
        }
        IrExprKind::Binary { op, lhs, rhs } => {
            compile_expr(chunk, lhs, block_exits);
            compile_expr(chunk, rhs, block_exits);
            match op {
                IrBinOp::Add => chunk.emit(Op::Add),
                IrBinOp::Sub => chunk.emit(Op::Sub),
                IrBinOp::Mul => chunk.emit(Op::Mul),
                IrBinOp::Div => chunk.emit(Op::Div),
                IrBinOp::Rem => chunk.emit(Op::Rem),
                IrBinOp::Concat => chunk.emit(Op::Concat),
                IrBinOp::Eq => chunk.emit(Op::Eq),
                IrBinOp::Ne => chunk.emit(Op::Ne),
                IrBinOp::Lt => chunk.emit(Op::Lt),
                IrBinOp::Le => chunk.emit(Op::Le),
                IrBinOp::Gt => chunk.emit(Op::Gt),
                IrBinOp::Ge => chunk.emit(Op::Ge),
            };
        }
        IrExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            compile_expr(chunk, cond, block_exits);
            let j_else = chunk.emit(Op::JumpIfFalse(0));
            compile_expr(chunk, then_branch, block_exits);
            let j_end = chunk.emit(Op::Jump(0));
            chunk.patch_jump(j_else);
            compile_expr(chunk, else_branch, block_exits);
            chunk.patch_jump(j_end);
        }
        IrExprKind::Block { id, stmts, result } => {
            let needs_mark = expr_targets_block(expr, *id);
            if needs_mark {
                chunk.emit(Op::PushBlock(id.0));
                block_exits.push((*id, Vec::new()));
            }
            for stmt in stmts {
                match stmt {
                    IrStmt::StoreLocal { slot, value } => {
                        chunk.num_locals = chunk.num_locals.max(*slot + 1);
                        compile_expr(chunk, value, block_exits);
                        chunk.emit(Op::StoreLocal(*slot));
                    }
                    IrStmt::Expr(e) => {
                        compile_expr(chunk, e, block_exits);
                        chunk.emit(Op::Pop);
                    }
                }
            }
            compile_expr(chunk, result, block_exits);
            if needs_mark {
                chunk.emit(Op::PopBlock);
                let (_, breaks) = block_exits.pop().unwrap();
                for j in breaks {
                    chunk.patch_jump(j);
                }
            }
        }
        IrExprKind::Call {
            callee,
            args,
            is_tail,
        } => {
            compile_expr(chunk, callee, block_exits);
            for arg in args {
                compile_expr(chunk, arg, block_exits);
            }
            if *is_tail {
                chunk.emit(Op::TailCall(args.len() as u16));
            } else {
                chunk.emit(Op::Call(args.len() as u16));
            }
        }
        IrExprKind::Todo(msg) => {
            if let Some(m) = msg {
                compile_expr(chunk, m, block_exits);
                chunk.emit(Op::Todo(true));
            } else {
                chunk.emit(Op::Todo(false));
            }
        }
        IrExprKind::EarlyReturn { target, value } => {
            compile_expr(chunk, value, block_exits);
            if let Some(bid) = target {
                let jump_idx = chunk.emit(Op::BreakBlock(bid.0, 0));
                if let Some((_, list)) = block_exits.iter_mut().rev().find(|(id, _)| *id == *bid) {
                    list.push(jump_idx);
                } else {
                    // Fallback: return from enclosing function if block was elided
                    chunk.code[jump_idx] = Op::Return;
                }
            } else {
                chunk.emit(Op::Return);
            }
        }
    }
}

// ---- VM Execution -----------------------------------------------------------

struct Frame {
    fn_id: usize,
    ip: usize,
    base: usize,
    captures: Rc<[Value]>,
    block_sps: Vec<(u32, usize)>,
}

pub struct Vm {
    ctors: Vec<CtorInfo>,
    chunks: Vec<Chunk>,
    globals: Vec<Value>,
    global_names: Vec<Rc<str>>,
    /// Which globals have a value yet. Only checked until initialization ends.
    global_ready: Vec<bool>,
    initialized: bool,
    /// The top-level values in evaluation order, with the chunk that computes each.
    value_inits: Vec<(u16, usize)>,
    main_fn: Option<FnId>,
    max_frame_depth: usize,
}

impl Vm {
    pub fn compile(program: &IrProgram) -> Self {
        let ctors: Vec<CtorInfo> = program
            .constructors
            .iter()
            .map(|c| CtorInfo {
                name: Rc::from(c.name.as_str()),
                arity: c.arity,
            })
            .collect();

        let mut chunks = Vec::with_capacity(program.functions.len() + 1);
        for f in &program.functions {
            let base_locals = f.num_locals.max(min_locals_for_expr(&f.body));
            let mut chunk = Chunk::new(f.name.clone(), f.arity, base_locals);
            let mut block_exits = Vec::new();
            compile_expr(&mut chunk, &f.body, &mut block_exits);
            chunk.emit(Op::Return);
            chunks.push(chunk);
        }

        // One chunk per top-level value.
        let mut value_inits = Vec::with_capacity(program.init_order.len());
        for &slot in &program.init_order {
            let g = &program.globals[slot as usize];
            let init = g.init.as_ref().expect("only values are listed in `init_order`");
            let mut chunk = Chunk::new(g.name.clone(), 0, min_locals_for_expr(init));
            compile_expr(&mut chunk, init, &mut Vec::new());
            chunk.emit(Op::Return);
            value_inits.push((slot, chunks.len()));
            chunks.push(chunk);
        }

        // Functions are ready from the start: a value may call one defined further down.
        let mut globals = vec![Value::Unit; program.globals.len()];
        let mut global_ready = vec![false; program.globals.len()];
        for g in &program.globals {
            if let Some(fn_id) = g.fn_id {
                globals[g.slot as usize] =
                    Value::Closure(Rc::new(ClosureObj { fn_id, captures: Rc::from([]) }));
                global_ready[g.slot as usize] = true;
            }
        }
        Self {
            ctors,
            chunks,
            globals,
            global_names: program.globals.iter().map(|g| Rc::from(g.name.as_str())).collect(),
            global_ready,
            initialized: false,
            value_inits,
            main_fn: program.main_fn,
            max_frame_depth: 0,
        }
    }

    /// Maximum call-frame depth reached during execution (verifies constant-stack tail calls!).
    pub fn max_frame_depth(&self) -> usize {
        self.max_frame_depth
    }

    pub fn initialize(&mut self, io: &mut dyn RuntimeIo) -> Result<(), RuntimeError> {
        for (slot, chunk) in self.value_inits.clone() {
            self.globals[slot as usize] = self.call_chunk(chunk, Vec::new(), Rc::from([]), io)?;
            self.global_ready[slot as usize] = true;
        }
        self.initialized = true;
        Ok(())
    }

    pub fn run_main(&mut self, io: &mut dyn RuntimeIo) -> Result<Value, RuntimeError> {
        self.initialize(io)?;
        let Some(main_id) = self.main_fn else {
            return Ok(Value::Unit);
        };
        let arity = self.chunks[main_id.0 as usize].arity;
        let args = if arity == 1 {
            vec![Value::Unit]
        } else {
            Vec::new()
        };
        self.call_chunk(main_id.0 as usize, args, Rc::from([]), io)
    }

    pub fn eval_expr(
        &mut self,
        expr: &IrExpr,
        io: &mut dyn RuntimeIo,
    ) -> Result<Value, RuntimeError> {
        let base_locals = min_locals_for_expr(expr);
        let mut chunk = Chunk::new("<eval>".into(), 0, base_locals);
        let mut block_exits = Vec::new();
        compile_expr(&mut chunk, expr, &mut block_exits);
        chunk.emit(Op::Return);
        let idx = self.chunks.len();
        self.chunks.push(chunk);
        self.call_chunk(idx, Vec::new(), Rc::from([]), io)
    }

    pub fn call_fn(
        &mut self,
        fn_id: FnId,
        args: Vec<Value>,
        io: &mut dyn RuntimeIo,
    ) -> Result<Value, RuntimeError> {
        self.call_chunk(fn_id.0 as usize, args, Rc::from([]), io)
    }

    pub fn get_global(&self, slot: u16) -> &Value {
        &self.globals[slot as usize]
    }

    fn call_chunk(
        &mut self,
        entry_fn: usize,
        args: Vec<Value>,
        captures: Rc<[Value]>,
        io: &mut dyn RuntimeIo,
    ) -> Result<Value, RuntimeError> {
        let mut stack: Vec<Value> = Vec::with_capacity(64);
        let mut frames: Vec<Frame> = Vec::with_capacity(32);

        let num_locals = self.chunks[entry_fn].num_locals as usize;
        let arity = self.chunks[entry_fn].arity as usize;
        if args.len() != arity {
            return Err(RuntimeError {
                message: format!(
                    "function `{}` expects {} argument(s), got {}",
                    self.chunks[entry_fn].name,
                    arity,
                    args.len()
                ),
            });
        }
        for a in args {
            stack.push(a);
        }
        for _ in arity..num_locals {
            stack.push(Value::Unit);
        }
        frames.push(Frame {
            fn_id: entry_fn,
            ip: 0,
            base: 0,
            captures,
            block_sps: Vec::new(),
        });
        self.max_frame_depth = self.max_frame_depth.max(frames.len());

        loop {
            let frame_idx = frames.len() - 1;
            let fn_id = frames[frame_idx].fn_id;
            let ip = frames[frame_idx].ip;
            let op = self.chunks[fn_id].code[ip];
            frames[frame_idx].ip += 1;

            match op {
                Op::Const(idx) => {
                    let val = match &self.chunks[fn_id].constants[idx as usize] {
                        Const::Int(n) => Value::Int(*n),
                        Const::Float(x) => Value::Float(*x),
                        Const::String(s) => Value::String(Rc::clone(s)),
                        Const::Atom(a) => Value::Atom(Rc::clone(a)),
                    };
                    stack.push(val);
                }
                Op::True => stack.push(Value::Bool(true)),
                Op::False => stack.push(Value::Bool(false)),
                Op::Unit => stack.push(Value::Unit),
                Op::LoadLocal(slot) => {
                    let base = frames[frame_idx].base;
                    stack.push(stack[base + slot as usize].clone());
                }
                Op::StoreLocal(slot) => {
                    let val = stack.pop().unwrap();
                    let base = frames[frame_idx].base;
                    stack[base + slot as usize] = val;
                }
                Op::LoadCapture(idx) => {
                    stack.push(frames[frame_idx].captures[idx as usize].clone());
                }
                Op::LoadSibling(id) => {
                    stack.push(Value::Closure(Rc::new(ClosureObj {
                        fn_id: FnId(id),
                        captures: Rc::clone(&frames[frame_idx].captures),
                    })));
                }
                Op::LoadGlobal(slot) => {
                    // A value stored in a function that runs too early, which the static
                    // check of `$cyclicValue` can't see.
                    if !self.initialized && !self.global_ready[slot as usize] {
                        return Err(RuntimeError {
                            message: format!(
                                "`{}` is used before it has a value",
                                self.global_names[slot as usize]
                            ),
                        });
                    }
                    stack.push(self.globals[slot as usize].clone());
                }
                Op::LoadBuiltin(b) => stack.push(Value::Builtin(b)),
                Op::Pop => {
                    stack.pop();
                }
                Op::MakeClosure(target_fn, cap_count) => {
                    let start = stack.len() - cap_count as usize;
                    let caps = stack.drain(start..).collect();
                    stack.push(Value::Closure(Rc::new(ClosureObj {
                        fn_id: FnId(target_fn),
                        captures: caps,
                    })));
                }
                Op::MakeCtor(cid, argc) => {
                    let start = stack.len() - argc as usize;
                    let fields: Vec<Value> = stack.drain(start..).collect();
                    let info = &self.ctors[cid as usize];
                    stack.push(Value::Ctor {
                        id: CtorId(cid),
                        name: Rc::clone(&info.name),
                        fields: Rc::from(fields),
                    });
                }
                Op::LoadCtorFn(cid) => {
                    let info = &self.ctors[cid as usize];
                    stack.push(Value::CtorFn {
                        id: CtorId(cid),
                        name: Rc::clone(&info.name),
                        arity: info.arity,
                    });
                }
                Op::MakeTuple(count) => {
                    let start = stack.len() - count as usize;
                    let elems: Vec<Value> = stack.drain(start..).collect();
                    stack.push(Value::Tuple(Rc::from(elems)));
                }
                Op::TupleGet(idx) => {
                    let val = stack.pop().unwrap();
                    match val {
                        Value::Tuple(elems) => stack.push(elems[idx as usize].clone()),
                        other => {
                            return Err(RuntimeError {
                                message: format!("cannot destructure non-tuple `{other}`"),
                            });
                        }
                    }
                }
                Op::MakeModule(idx) => {
                    let spec = &self.chunks[fn_id].modules[idx as usize];
                    let start = stack.len() - spec.shape.names.len();
                    let mut values: Vec<Value> = stack.drain(start..).collect();
                    let mut shape = Rc::clone(&spec.shape);
                    if !spec.if_present.is_empty() {
                        let mut names = Vec::new();
                        let mut found = Vec::new();
                        for ((v, name), copy) in values.into_iter().zip(&shape.names).zip(&spec.if_present) {
                            if let Some(v) = if *copy { v.field(name) } else { Some(v) } {
                                names.push(Rc::clone(name));
                                found.push(v);
                            }
                        }
                        shape = Rc::new(Shape::new(names));
                        values = found;
                    }
                    stack.push(Value::Module(Rc::new(ModuleObj { shape, values })));
                }
                Op::GetField(idx) => {
                    let val = stack.pop().unwrap();
                    let Const::String(name) = &self.chunks[fn_id].constants[idx as usize] else {
                        unreachable!("a field's name is a string");
                    };
                    match val.field(name) {
                        Some(v) => stack.push(v),
                        None => return Err(RuntimeError { message: format!("`{val}` has no field `{name}`") }),
                    }
                }
                Op::CtorGet(idx) => {
                    let val = stack.pop().unwrap();
                    match val {
                        Value::Ctor { fields, .. } => stack.push(fields[idx as usize].clone()),
                        other => {
                            return Err(RuntimeError {
                                message: format!("cannot extract field from non-constructor `{other}`"),
                            });
                        }
                    }
                }
                Op::TestTuple(expected_len) => {
                    let val = stack.pop().unwrap();
                    let ok = matches!(val, Value::Tuple(elems) if elems.len() == expected_len as usize);
                    stack.push(Value::Bool(ok));
                }
                Op::TestCtor(expected_id) => {
                    let val = stack.pop().unwrap();
                    let ok = matches!(val, Value::Ctor { id, .. } if id.0 == expected_id);
                    stack.push(Value::Bool(ok));
                }
                Op::TestType(tag_idx) => {
                    let val = stack.pop().unwrap();
                    let tag = &self.chunks[fn_id].type_tags[tag_idx as usize];
                    stack.push(Value::Bool(val.matches_type_tag(tag)));
                }
                Op::HasField(idx) => {
                    let val = stack.pop().unwrap();
                    let Const::String(name) = &self.chunks[fn_id].constants[idx as usize] else {
                        unreachable!("a field's name is a string");
                    };
                    stack.push(Value::Bool(val.field(name).is_some()));
                }
                Op::InRange(inclusive) => {
                    let end = stack.pop().unwrap();
                    let start = stack.pop().unwrap();
                    let val = stack.pop().unwrap();
                    let ok = match (val, start, end) {
                        (Value::Int(v), Value::Int(s), Value::Int(e)) => {
                            if inclusive {
                                v >= s && v <= e
                            } else {
                                v >= s && v < e
                            }
                        }
                        _ => false,
                    };
                    stack.push(Value::Bool(ok));
                }
                Op::MakeRange(inclusive) => {
                    let end = stack.pop().unwrap();
                    let start = stack.pop().unwrap();
                    match (start, end) {
                        (Value::Int(s), Value::Int(e)) => {
                            stack.push(Value::Range {
                                start: s,
                                end: e,
                                inclusive,
                            });
                        }
                        (s, e) => {
                            return Err(RuntimeError {
                                message: format!("range bounds must be Int, got `{s}` and `{e}`"),
                            });
                        }
                    }
                }
                Op::IterInit => {
                    let mut src = stack.pop().unwrap();
                    // A range that was written as a module.
                    if let (Value::Module(_), Some(Value::Int(start)), Some(Value::Int(end))) =
                        (&src, src.field("first"), src.field("last"))
                    {
                        src = Value::Range { start, end, inclusive: true };
                    }
                    let iter = match src {
                        Value::Range {
                            start,
                            end,
                            inclusive,
                        } => {
                            let empty = if inclusive { start > end } else { start >= end };
                            Value::IterRange {
                                cur: start,
                                end,
                                inclusive,
                                done: empty,
                            }
                        }
                        Value::Ctor { id, .. } if id == CTOR_NIL || id == CTOR_CONS => {
                            Value::IterList(Box::new(src))
                        }
                        Value::String(text) => Value::IterString { text, byte_idx: 0 },
                        other => {
                            return Err(RuntimeError {
                                message: format!("cannot iterate over `{other}` in `for`"),
                            });
                        }
                    };
                    stack.push(iter);
                }
                Op::IterNext(iter_slot, elem_slot) => {
                    let base = frames[frame_idx].base;
                    let iter_idx = base + iter_slot as usize;
                    let elem_idx = base + elem_slot as usize;

                    let next_item = match &mut stack[iter_idx] {
                        Value::IterRange {
                            cur,
                            end,
                            inclusive,
                            done,
                        } => {
                            if *done {
                                None
                            } else {
                                let v = *cur;
                                let at_end = if *inclusive { v == *end } else { v + 1 == *end };
                                if at_end {
                                    *done = true;
                                } else {
                                    *cur = v + 1;
                                }
                                Some(Value::Int(v))
                            }
                        }
                        Value::IterList(node) => match node.as_ref() {
                            Value::Ctor { id, fields, .. } if *id == CTOR_CONS && fields.len() == 2 => {
                                let head = fields[0].clone();
                                let tail = fields[1].clone();
                                **node = tail;
                                Some(head)
                            }
                            Value::Ctor { id, .. } if *id == CTOR_NIL => None,
                            other => {
                                return Err(RuntimeError {
                                    message: format!("malformed list tail `{other}` in `for`"),
                                });
                            }
                        },
                        Value::IterString { text, byte_idx } => {
                            if *byte_idx >= text.len() {
                                None
                            } else {
                                let ch = text[*byte_idx..].chars().next().unwrap();
                                *byte_idx += ch.len_utf8();
                                let mut buf = [0u8; 4];
                                let s = ch.encode_utf8(&mut buf);
                                Some(Value::String(Rc::from(s)))
                            }
                        }
                        _ => unreachable!("non-iterator in IterNext"),
                    };

                    if let Some(val) = next_item {
                        stack[elem_idx] = val;
                        stack.push(Value::Bool(true));
                    } else {
                        stack.push(Value::Bool(false));
                    }
                }
                Op::ConcatAll(count) => {
                    let start = stack.len() - count as usize;
                    let mut total_len = 0usize;
                    for v in &stack[start..] {
                        match v {
                            Value::String(s) => total_len += s.len(),
                            other => {
                                return Err(RuntimeError {
                                    message: format!("cannot interpolate non-string `{other}`"),
                                });
                            }
                        }
                    }
                    let mut out = String::with_capacity(total_len);
                    for v in stack.drain(start..) {
                        if let Value::String(s) = v {
                            out.push_str(&s);
                        }
                    }
                    stack.push(Value::String(Rc::from(out)));
                }
                Op::MatchFail => {
                    return Err(RuntimeError {
                        message: "non-exhaustive pattern match".into(),
                    });
                }
                Op::Neg => {
                    let val = stack.pop().unwrap();
                    match val {
                        Value::Int(n) => match n.checked_neg() {
                            Some(r) => stack.push(Value::Int(r)),
                            None => {
                                return Err(RuntimeError {
                                    message: "integer overflow in unary negation".into(),
                                });
                            }
                        },
                        Value::Float(x) => stack.push(Value::Float(-x)),
                        other => {
                            return Err(RuntimeError {
                                message: format!("cannot negate `{other}`"),
                            });
                        }
                    }
                }
                Op::Not => {
                    let val = stack.pop().unwrap();
                    match val {
                        Value::Bool(b) => stack.push(Value::Bool(!b)),
                        other => {
                            return Err(RuntimeError {
                                message: format!("`not` expects Bool, got `{other}`"),
                            });
                        }
                    }
                }
                Op::Add => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    match (a, b) {
                        (Value::Int(x), Value::Int(y)) => match x.checked_add(y) {
                            Some(r) => stack.push(Value::Int(r)),
                            None => {
                                return Err(RuntimeError {
                                    message: format!("integer overflow in `{x} + {y}`"),
                                });
                            }
                        },
                        (Value::Float(x), Value::Float(y)) => stack.push(Value::Float(x + y)),
                        (a, b) => {
                            return Err(RuntimeError {
                                message: format!("cannot add `{a}` and `{b}`"),
                            });
                        }
                    }
                }
                Op::Sub => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    match (a, b) {
                        (Value::Int(x), Value::Int(y)) => match x.checked_sub(y) {
                            Some(r) => stack.push(Value::Int(r)),
                            None => {
                                return Err(RuntimeError {
                                    message: format!("integer overflow in `{x} - {y}`"),
                                });
                            }
                        },
                        (Value::Float(x), Value::Float(y)) => stack.push(Value::Float(x - y)),
                        (a, b) => {
                            return Err(RuntimeError {
                                message: format!("cannot subtract `{a}` and `{b}`"),
                            });
                        }
                    }
                }
                Op::Mul => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    match (a, b) {
                        (Value::Int(x), Value::Int(y)) => match x.checked_mul(y) {
                            Some(r) => stack.push(Value::Int(r)),
                            None => {
                                return Err(RuntimeError {
                                    message: format!("integer overflow in `{x} * {y}`"),
                                });
                            }
                        },
                        (Value::Float(x), Value::Float(y)) => stack.push(Value::Float(x * y)),
                        (a, b) => {
                            return Err(RuntimeError {
                                message: format!("cannot multiply `{a}` and `{b}`"),
                            });
                        }
                    }
                }
                Op::Div => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    match (a, b) {
                        (Value::Int(_), Value::Int(0)) => {
                            return Err(RuntimeError {
                                message: "integer division by zero".into(),
                            });
                        }
                        (Value::Int(x), Value::Int(y)) => match x.checked_div(y) {
                            Some(r) => stack.push(Value::Int(r)),
                            None => {
                                return Err(RuntimeError {
                                    message: format!("integer overflow in `{x} / {y}`"),
                                });
                            }
                        },
                        (Value::Float(x), Value::Float(y)) => stack.push(Value::Float(x / y)),
                        (a, b) => {
                            return Err(RuntimeError {
                                message: format!("cannot divide `{a}` by `{b}`"),
                            });
                        }
                    }
                }
                Op::Rem => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    match (a, b) {
                        (Value::Int(_), Value::Int(0)) => {
                            return Err(RuntimeError {
                                message: "integer remainder by zero".into(),
                            });
                        }
                        (Value::Int(x), Value::Int(y)) => match x.checked_rem(y) {
                            Some(r) => stack.push(Value::Int(r)),
                            None => {
                                return Err(RuntimeError {
                                    message: format!("integer overflow in `{x} % {y}`"),
                                });
                            }
                        },
                        (Value::Float(x), Value::Float(y)) => stack.push(Value::Float(x % y)),
                        (a, b) => {
                            return Err(RuntimeError {
                                message: format!("cannot compute `{a} % {b}`"),
                            });
                        }
                    }
                }
                Op::Concat => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    match (&a, &b) {
                        (Value::String(x), Value::String(y)) => {
                            let mut s = String::with_capacity(x.len() + y.len());
                            s.push_str(x);
                            s.push_str(y);
                            stack.push(Value::String(Rc::from(s)));
                        }
                        _ => {
                            if let Some(left_elems) = a.as_proper_list() {
                                if b.as_proper_list().is_some() {
                                    let cons_name = Rc::clone(&self.ctors[CTOR_CONS.0 as usize].name);
                                    let mut acc = b;
                                    for item in left_elems.into_iter().rev() {
                                        acc = Value::Ctor {
                                            id: CTOR_CONS,
                                            name: Rc::clone(&cons_name),
                                            fields: Rc::from(vec![item.clone(), acc]),
                                        };
                                    }
                                    stack.push(acc);
                                    continue;
                                }
                            }
                            return Err(RuntimeError {
                                message: format!("cannot concatenate `{a}` and `{b}`"),
                            });
                        }
                    }
                }
                Op::Eq => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    stack.push(Value::Bool(a == b));
                }
                Op::Ne => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    stack.push(Value::Bool(a != b));
                }
                Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    let ord = match (a, b) {
                        (Value::Int(x), Value::Int(y)) => x.cmp(&y),
                        (Value::Float(x), Value::Float(y)) => x
                            .partial_cmp(&y)
                            .unwrap_or(std::cmp::Ordering::Equal),
                        (Value::String(x), Value::String(y)) => x.cmp(&y),
                        (a, b) => {
                            return Err(RuntimeError {
                                message: format!("cannot compare `{a}` and `{b}`"),
                            });
                        }
                    };
                    let res = match op {
                        Op::Lt => ord.is_lt(),
                        Op::Le => ord.is_le(),
                        Op::Gt => ord.is_gt(),
                        Op::Ge => ord.is_ge(),
                        _ => unreachable!(),
                    };
                    stack.push(Value::Bool(res));
                }
                Op::Jump(offset) => {
                    frames[frame_idx].ip = (frames[frame_idx].ip as i32 + offset) as usize;
                }
                Op::JumpIfFalse(offset) => {
                    let cond = stack.pop().unwrap();
                    match cond {
                        Value::Bool(true) => {}
                        Value::Bool(false) => {
                            frames[frame_idx].ip =
                                (frames[frame_idx].ip as i32 + offset) as usize;
                        }
                        other => {
                            return Err(RuntimeError {
                                message: format!("`if` condition expects Bool, got `{other}`"),
                            });
                        }
                    }
                }
                Op::Call(argc) | Op::TailCall(argc) => {
                    let is_tail = matches!(op, Op::TailCall(_));
                    let argc = argc as usize;
                    let callee_pos = stack.len() - argc - 1;
                    let callee = stack[callee_pos].clone();

                    match callee {
                        Value::Builtin(b) => {
                            let args: Vec<Value> = stack.drain(callee_pos + 1..).collect();
                            stack.pop(); // pop callee
                            let res = self.run_builtin(b, args, io)?;
                            if is_tail {
                                let base = frames[frame_idx].base;
                                frames.pop();
                                if frames.is_empty() {
                                    return Ok(res);
                                }
                                stack.truncate(base);
                                stack.push(res);
                            } else {
                                stack.push(res);
                            }
                        }
                        Value::CtorFn { id, name, arity } => {
                            let args: Vec<Value> = stack.drain(callee_pos + 1..).collect();
                            stack.pop(); // pop callee
                            if args.len() != arity as usize {
                                return Err(RuntimeError {
                                    message: format!(
                                        "constructor `{name}` expects {arity} argument(s), got {}",
                                        args.len()
                                    ),
                                });
                            }
                            let res = Value::Ctor {
                                id,
                                name,
                                fields: Rc::from(args),
                            };
                            if is_tail {
                                let base = frames[frame_idx].base;
                                frames.pop();
                                if frames.is_empty() {
                                    return Ok(res);
                                }
                                stack.truncate(base);
                                stack.push(res);
                            } else {
                                stack.push(res);
                            }
                        }
                        Value::Closure(closure) => {
                            let target_fn = closure.fn_id.0 as usize;
                            let expected_arity = self.chunks[target_fn].arity as usize;
                            let target_locals = self.chunks[target_fn].num_locals as usize;
                            if argc != expected_arity {
                                return Err(RuntimeError {
                                    message: format!(
                                        "function `{}` expects {} argument(s), got {}",
                                        self.chunks[target_fn].name, expected_arity, argc
                                    ),
                                });
                            }

                            if is_tail {
                                // Guaranteed O(1) tail-call frame reuse!
                                let base = frames[frame_idx].base;
                                let args: Vec<Value> = stack.drain(callee_pos + 1..).collect();
                                stack.truncate(base);
                                for a in args {
                                    stack.push(a);
                                }
                                for _ in argc..target_locals {
                                    stack.push(Value::Unit);
                                }
                                frames[frame_idx].fn_id = target_fn;
                                frames[frame_idx].ip = 0;
                                frames[frame_idx].captures = closure.captures.clone();
                                frames[frame_idx].block_sps.clear();
                            } else {
                                // Normal call: move args down over the callee slot to form the new frame base
                                let new_base = callee_pos;
                                stack.remove(callee_pos);
                                for _ in argc..target_locals {
                                    stack.push(Value::Unit);
                                }
                                frames.push(Frame {
                                    fn_id: target_fn,
                                    ip: 0,
                                    base: new_base,
                                    captures: closure.captures.clone(),
                                    block_sps: Vec::new(),
                                });
                                self.max_frame_depth = self.max_frame_depth.max(frames.len());
                            }
                        }
                        other => {
                            return Err(RuntimeError {
                                message: format!("cannot call non-function value `{other}`"),
                            });
                        }
                    }
                }
                Op::Return => {
                    let ret_val = stack.pop().unwrap();
                    let frame = frames.pop().unwrap();
                    if frames.is_empty() {
                        return Ok(ret_val);
                    }
                    stack.truncate(frame.base);
                    stack.push(ret_val);
                }
                Op::PushBlock(bid) => {
                    frames[frame_idx].block_sps.push((bid, stack.len()));
                }
                Op::PopBlock => {
                    frames[frame_idx].block_sps.pop();
                }
                Op::BreakBlock(bid, offset) => {
                    let val = stack.pop().unwrap();
                    while let Some((id, saved_sp)) = frames[frame_idx].block_sps.pop() {
                        if id == bid {
                            stack.truncate(saved_sp);
                            break;
                        }
                    }
                    stack.push(val);
                    frames[frame_idx].ip = (frames[frame_idx].ip as i32 + offset) as usize;
                }
                Op::Todo(has_msg) => {
                    let msg = if has_msg {
                        let v = stack.pop().unwrap();
                        format!("todo: {}", v.show_text())
                    } else {
                        "todo: not yet implemented".into()
                    };
                    return Err(RuntimeError { message: msg });
                }
            }
        }
    }

    fn run_builtin(
        &self,
        b: BuiltinId,
        args: Vec<Value>,
        io: &mut dyn RuntimeIo,
    ) -> Result<Value, RuntimeError> {
        match b {
            BuiltinId::Println => {
                if args.len() != 1 {
                    return Err(RuntimeError {
                        message: format!("`println` expects 1 argument, got {}", args.len()),
                    });
                }
                io.write_out(&format!("{}\n", args[0].show_text()));
                Ok(Value::Unit)
            }
            BuiltinId::Eprintln => {
                if args.len() != 1 {
                    return Err(RuntimeError {
                        message: format!("`eprintln` expects 1 argument, got {}", args.len()),
                    });
                }
                io.write_err(&format!("{}\n", args[0].show_text()));
                Ok(Value::Unit)
            }
            BuiltinId::Show => {
                if args.len() != 1 {
                    return Err(RuntimeError {
                        message: format!("`show` expects 1 argument, got {}", args.len()),
                    });
                }
                Ok(Value::String(Rc::from(args[0].show_text())))
            }
            BuiltinId::Panic => {
                if args.len() != 1 {
                    return Err(RuntimeError {
                        message: format!("`panic` expects 1 argument, got {}", args.len()),
                    });
                }
                Err(RuntimeError {
                    message: format!("panic: {}", args[0].show_text()),
                })
            }
        }
    }
}
