//! A program that is compiled: its machine code, and what that needs. It has no addresses, so it can
//! be saved and run by another process.
//!
//! The format is only for the same version of Milo: `milo build` puts it behind a copy of itself.

use milo_ir::{BuiltinId, CtorId, FnId};
use milo_vm::code::{Chunk, FieldUse, ModuleSpec};
use milo_vm::compile::function;
use milo_vm::value::{list, numbered, Name, Shape, Tag, Test, CONS};
use milo_vm::Value;
use std::cell::Cell;
use std::rc::Rc;

/// Something whose address is only known when the program runs. The numbers without another meaning
/// are places in the lists of the function's `Chunk`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Address {
    Runtime,
    /// Where each function is.
    Entries,
    /// The lowest one that the stack may grow to.
    StackEnd,
    /// A top-level value, by slot.
    Global(u32),
    /// What a top-level function points to, by slot.
    Closure(u32),
    /// What a constant points to.
    Const(u32),
    Field(u32),
    /// `FieldUse::seen`.
    Seen(u32),
    Module(u32),
    Test(u32),
    /// A function of `runtime.rs`.
    Helper(u32),
}

/// What goes in a hole.
#[derive(Debug, Clone, Copy)]
pub enum Target {
    Function(u32),
    Wrapper(u32),
    Address(Address),
}

/// A place in machine code for an address.
#[derive(Debug, Clone, Copy)]
pub struct Hole {
    pub offset: u32,
    pub kind: Reloc,
    pub of: Target,
    pub addend: i64,
}

/// The machine code of a function.
#[derive(Debug)]
pub struct Code {
    pub bytes: Vec<u8>,
    pub alignment: u64,
    pub holes: Vec<Hole>,
}

#[derive(Debug)]
pub struct Image {
    /// Functions, then top-level values, then what `@expect` compares with. In one that was loaded,
    /// they don't have their bytecode.
    pub chunks: Vec<Chunk>,
    /// For each chunk, if it is used, and then what `emit_entry` makes for 0 and 1 arguments.
    pub code: Vec<Option<Code>>,
    /// The name of each top-level definition, and its function if it is one.
    pub globals: Vec<(String, Option<FnId>)>,
    /// The top-level values in the order they are computed, with the chunk for each.
    pub values: Vec<(u16, usize)>,
    pub main: Option<FnId>,
    /// The chunk that computes the first `@expect`.
    pub expects: usize,
}

/// The kinds of holes for functions, by number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Reloc {
    Abs8 = 0,
    X86PCRel4 = 1,
    X86CallPCRel4 = 2,
    Arm64Call = 3,
}

impl Reloc {
    pub fn from_cranelift(r: cranelift_codegen::binemit::Reloc) -> Self {
        match r {
            cranelift_codegen::binemit::Reloc::Abs8 => Self::Abs8,
            cranelift_codegen::binemit::Reloc::X86PCRel4 => Self::X86PCRel4,
            cranelift_codegen::binemit::Reloc::X86CallPCRel4 => Self::X86CallPCRel4,
            cranelift_codegen::binemit::Reloc::Arm64Call => Self::Arm64Call,
            other => panic!("no number for {other:?}"),
        }
    }

    fn from_u8(n: u8) -> Self {
        match n {
            0 => Self::Abs8,
            1 => Self::X86PCRel4,
            2 => Self::X86CallPCRel4,
            3 => Self::Arm64Call,
            _ => panic!("unknown relocation kind {n}"),
        }
    }
}

impl Image {
    pub fn save(&self) -> Vec<u8> {
        let mut w = Writer(Vec::new());
        // Constructors and names are numbers in the code.
        let (tags, names) = numbered();
        w.all(&tags, |w, (id, name)| {
            w.u32(id.0);
            w.text(name);
        });
        w.all(&names, |w, name| w.text(name));
        w.all(&self.globals, |w, (name, id)| {
            w.text(name);
            w.function(*id);
        });
        w.all(&self.values, |w, (slot, chunk)| {
            w.u32(u32::from(*slot));
            w.size(*chunk);
        });
        w.function(self.main);
        w.size(self.expects);
        w.all(&self.chunks, |w, c| {
            w.text(&c.name);
            w.u32(u32::from(c.arity));
        });
        for (i, code) in self.code.iter().enumerate() {
            w.bool(code.is_some());
            let Some(code) = code else { continue };
            w.code(code);
            if let Some(c) = self.chunks.get(i) {
                w.all(&c.consts, Writer::value);
                w.all(&c.tests, Writer::test);
                w.all(&c.fields, |w, f| w.u32(f.name.0));
                w.all(&c.modules, |w, m| {
                    w.all(&m.shape.names, |w, n| w.u32(n.0));
                    w.all(&m.if_present, |w, b| w.bool(*b));
                });
            }
        }
        w.0
    }

    /// What `save` gave. Its numbers for names have to be free, so this comes first in its thread.
    pub fn load(bytes: &[u8]) -> Self {
        let mut r = Reader(bytes);
        let count = r.u32();
        for i in 0..count {
            let id = CtorId(r.u32());
            assert_eq!(Tag::new(id, r.text()).0, i, "a new thread loads the program");
        }
        let count = r.u32();
        for i in 0..count {
            assert_eq!(Name::new(r.text()).0, i, "a new thread loads the program");
        }
        let globals = r.all(|r| (r.text().to_string(), r.function()));
        let values = r.all(|r| (r.u32() as u16, r.size()));
        let main = r.function();
        let expects = r.size();
        let mut chunks = r.all(|r| Chunk {
            name: r.text().to_string(),
            arity: r.u32() as u16,
            regs: 0,
            code: Vec::new(),
            consts: Vec::new(),
            tests: Vec::new(),
            fields: Vec::new(),
            modules: Vec::new(),
            tables: Vec::new(),
        });
        let mut code = Vec::new();
        while !r.0.is_empty() {
            let i = code.len();
            code.push(r.bool().then(|| r.code()));
            if let Some(c) = chunks.get_mut(i).filter(|_| code[i].is_some()) {
                c.consts = r.all(Reader::value);
                c.tests = r.all(Reader::test);
                c.fields = r.all(|r| FieldUse { name: Name(r.u32()), seen: Cell::new([0, 0]) });
                c.modules = r.all(|r| ModuleSpec {
                    shape: Rc::new(Shape::new(r.all(|r| Name(r.u32())))),
                    if_present: r.all(Reader::bool),
                });
            }
        }
        Self { chunks, code, globals, values, main, expects }
    }
}

struct Writer(Vec<u8>);

impl Writer {
    fn u8(&mut self, n: u8) {
        self.0.push(n);
    }

    fn u32(&mut self, n: u32) {
        self.0.extend(n.to_le_bytes());
    }

    fn u64(&mut self, n: u64) {
        self.0.extend(n.to_le_bytes());
    }

    fn size(&mut self, n: usize) {
        self.u32(u32::try_from(n).expect("fewer than 2^32 of anything"));
    }

    fn bool(&mut self, b: bool) {
        self.u8(b.into());
    }

    fn text(&mut self, s: &str) {
        self.size(s.len());
        self.0.extend(s.as_bytes());
    }

    fn all<T>(&mut self, items: &[T], mut write: impl FnMut(&mut Self, &T)) {
        self.size(items.len());
        items.iter().for_each(|i| write(self, i));
    }

    fn function(&mut self, id: Option<FnId>) {
        self.u32(id.map_or(u32::MAX, |id| id.0));
    }

    fn code(&mut self, c: &Code) {
        self.size(c.bytes.len());
        self.0.extend(&c.bytes);
        self.u64(c.alignment);
        self.all(&c.holes, |w, h| {
            w.u32(h.offset);
            w.u8(h.kind as u8);
            w.u64(h.addend as u64);
            let (kind, n) = match h.of {
                Target::Function(n) => (0, n),
                Target::Wrapper(n) => (12, n),
                Target::Address(a) => match a {
                    Address::Runtime => (1, 0),
                    Address::Entries => (2, 0),
                    Address::StackEnd => (3, 0),
                    Address::Global(n) => (4, n),
                    Address::Closure(n) => (5, n),
                    Address::Const(n) => (6, n),
                    Address::Field(n) => (7, n),
                    Address::Seen(n) => (8, n),
                    Address::Module(n) => (9, n),
                    Address::Test(n) => (10, n),
                    Address::Helper(n) => (11, n),
                },
            };
            w.u8(kind);
            w.u32(n);
        });
    }

    fn value(&mut self, v: &Value) {
        match v {
            Value::Unit => self.u8(0),
            Value::Int(n) => {
                self.u8(1);
                self.u64(*n as u64);
            }
            Value::Float(x) => {
                self.u8(2);
                self.u64(x.to_bits());
            }
            Value::Bool(b) => {
                self.u8(3);
                self.bool(*b);
            }
            Value::Atom(n) => {
                self.u8(4);
                self.u32(n.0);
            }
            Value::CtorFn(t, n) => {
                self.u8(5);
                self.u32(t.0);
                self.u32(u32::from(*n));
            }
            Value::Builtin(b) => {
                self.u8(6);
                self.text(b.name());
            }
            Value::String(s) => {
                self.u8(7);
                self.text(s);
            }
            Value::Closure(c) if c.captures.is_none() => {
                self.u8(8);
                self.u32(c.fn_id.0);
            }
            // A list may be longer than the stack is deep.
            Value::Ctor2(CONS, _) => {
                let (mut items, mut rest) = (Vec::new(), v);
                while let Some([item, next]) = rest.as_cons() {
                    items.push(item);
                    rest = next;
                }
                self.u8(9);
                self.all(&items, |w, v| w.value(v));
                self.value(rest);
            }
            _ => match (v.tagged(), v.as_tuple()) {
                (Some((tag, fields)), _) => {
                    self.u8(10);
                    self.u32(tag.0);
                    self.all(fields, Self::value);
                }
                (_, Some(fields)) => {
                    self.u8(11);
                    self.all(fields, Self::value);
                }
                _ => panic!("`{v}` is not a constant"),
            },
        }
    }

    fn test(&mut self, t: &Test) {
        let simple = [
            Test::Any, Test::Int, Test::Float, Test::Number, Test::Bool, Test::String, Test::Atom, Test::Unit, Test::List, Test::Fn,
        ];
        if let Some(i) = simple.iter().position(|s| std::mem::discriminant(s) == std::mem::discriminant(t)) {
            return self.u8(i as u8);
        }
        match t {
            Test::Is(v) => {
                self.u8(10);
                self.value(v);
            }
            Test::Ctor(tag) => {
                self.u8(11);
                self.u32(tag.0);
            }
            Test::CtorOf(tag, ts) => {
                self.u8(12);
                self.u32(tag.0);
                self.all(ts, Self::test);
            }
            Test::Tuple(ts) => {
                self.u8(13);
                self.all(ts, Self::test);
            }
            Test::Module(fields) => {
                self.u8(14);
                self.all(fields, |w, (name, optional, t)| {
                    w.u32(name.0);
                    w.bool(*optional);
                    w.test(t);
                });
            }
            Test::Union(ts) => {
                self.u8(15);
                self.all(ts, Self::test);
            }
            Test::All(ts) => {
                self.u8(16);
                self.all(ts, Self::test);
            }
            Test::Not(t) => {
                self.u8(17);
                self.test(t);
            }
            _ => unreachable!("in `simple`"),
        }
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, count: usize) -> &'a [u8] {
        let (first, rest) = self.0.split_at_checked(count).expect("a program that `milo build` made");
        self.0 = rest;
        first
    }

    fn u8(&mut self) -> u8 {
        self.bytes(1)[0]
    }

    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.bytes(4).try_into().expect("4 bytes"))
    }

    fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.bytes(8).try_into().expect("8 bytes"))
    }

    fn size(&mut self) -> usize {
        self.u32() as usize
    }

    fn bool(&mut self) -> bool {
        self.u8() != 0
    }

    fn text(&mut self) -> &'a str {
        let count = self.size();
        std::str::from_utf8(self.bytes(count)).expect("a program that `milo build` made")
    }

    fn all<T>(&mut self, mut read: impl FnMut(&mut Self) -> T) -> Vec<T> {
        let count = self.size();
        (0..count).map(|_| read(self)).collect()
    }

    fn function(&mut self) -> Option<FnId> {
        Some(self.u32()).filter(|n| *n != u32::MAX).map(FnId)
    }

    fn code(&mut self) -> Code {
        let count = self.size();
        let bytes = self.bytes(count).to_vec();
        let alignment = self.u64();
        let holes = self.all(|r| Hole {
            offset: r.u32(),
            kind: Reloc::from_u8(r.u8()),
            addend: r.u64() as i64,
            of: match (r.u8(), r.u32()) {
                (0, n) => Target::Function(n),
                (12, n) => Target::Wrapper(n),
                (kind, n) => Target::Address(match kind {
                    1 => Address::Runtime,
                    2 => Address::Entries,
                    3 => Address::StackEnd,
                    4 => Address::Global(n),
                    5 => Address::Closure(n),
                    6 => Address::Const(n),
                    7 => Address::Field(n),
                    8 => Address::Seen(n),
                    9 => Address::Module(n),
                    10 => Address::Test(n),
                    _ => Address::Helper(n),
                }),
            },
        });
        Code { bytes, alignment, holes }
    }

    fn value(&mut self) -> Value {
        match self.u8() {
            0 => Value::Unit,
            1 => Value::Int(self.u64() as i64),
            2 => Value::Float(f64::from_bits(self.u64())),
            3 => Value::Bool(self.bool()),
            4 => Value::Atom(Name(self.u32())),
            5 => Value::CtorFn(Tag(self.u32()), self.u32() as u16),
            6 => {
                let name = self.text();
                Value::Builtin(BuiltinId::ALL.into_iter().find(|b| b.name() == name).expect("a builtin"))
            }
            7 => Value::string(self.text()),
            8 => function(FnId(self.u32())),
            9 => {
                let items = self.all(Self::value);
                let rest = self.value();
                list(items, rest)
            }
            10 => {
                let tag = Tag(self.u32());
                Value::ctor(tag, self.all(Self::value).into_iter())
            }
            _ => Value::tuple(self.all(Self::value).into_iter()),
        }
    }

    fn test(&mut self) -> Test {
        match self.u8() {
            0 => Test::Any,
            1 => Test::Int,
            2 => Test::Float,
            3 => Test::Number,
            4 => Test::Bool,
            5 => Test::String,
            6 => Test::Atom,
            7 => Test::Unit,
            8 => Test::List,
            9 => Test::Fn,
            10 => Test::Is(self.value()),
            11 => Test::Ctor(Tag(self.u32())),
            12 => {
                let tag = Tag(self.u32());
                Test::CtorOf(tag, self.all(Self::test))
            }
            13 => Test::Tuple(self.all(Self::test)),
            14 => Test::Module(self.all(|r| (Name(r.u32()), r.bool(), r.test()))),
            15 => Test::Union(self.all(Self::test)),
            16 => Test::All(self.all(Self::test)),
            _ => Test::Not(Box::new(self.test())),
        }
    }
}
