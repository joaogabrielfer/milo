//! The bytecode: instructions that read and write the registers of a function.

use crate::value::{Name, Shape, Tag, Test, Value};
use milo_ir::BuiltinId;
use std::cell::Cell;
use std::rc::Rc;

/// A register: an index into the ones of the function that runs.
pub(crate) type Reg = u32;

/// Where an instruction reads a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Src(pub(crate) u32);

impl Src {
    const KIND: u32 = 30;
    pub(crate) const COPY: u32 = 0;
    pub(crate) const TAKE: u32 = 1;
    pub(crate) const CONST: u32 = 2;

    fn new(kind: u32, index: usize) -> Src {
        assert!(index < 1 << Self::KIND, "a function is too big");
        Src(kind << Self::KIND | index as u32)
    }

    /// A register that is still needed.
    pub(crate) fn copy(r: Reg) -> Src {
        Src::new(Self::COPY, r as usize)
    }

    /// A register that nobody reads later, so the value can move out of it.
    pub(crate) fn take(r: Reg) -> Src {
        Src::new(Self::TAKE, r as usize)
    }

    /// An index into `Chunk::consts`.
    pub(crate) fn constant(i: usize) -> Src {
        Src::new(Self::CONST, i)
    }

    /// An index into the captures of the closure that runs.
    pub(crate) fn capture(i: u16) -> Src {
        Src::new(3, i as usize)
    }

    #[inline(always)]
    pub(crate) fn kind(self) -> u32 {
        self.0 >> Self::KIND
    }

    #[inline(always)]
    pub(crate) fn index(self) -> usize {
        (self.0 & ((1 << Self::KIND) - 1)) as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// An instruction. `to` is the register for the result, or the instruction to jump to when it is
/// called `at`. `first` is the first of some registers in a row.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Op {
    Move { to: Reg, from: Src },
    Global { to: Reg, slot: u32 },
    /// A function that has the captures of the one that runs.
    Sibling { to: Reg, id: u32 },
    Closure { to: Reg, id: u32, first: Reg, count: u16 },

    Make1 { to: Reg, tag: Tag, a: Src },
    Make2 { to: Reg, tag: u16, a: Src, b: Src },
    Make { to: Reg, tag: Tag, first: Reg, count: u16 },
    Tuple2 { to: Reg, a: Src, b: Src },
    Tuple { to: Reg, first: Reg, count: u32 },
    /// `spec` is an index into `Chunk::modules`.
    Module { to: Reg, spec: u32, first: Reg },
    Range { to: Reg, start: Src, end: Src, inclusive: bool },
    /// A long list literal, element by element.
    ListStart { list: Reg },
    ListPush { list: Reg, item: Src },
    ListEnd { to: Reg, list: Reg, tail: Src },

    TupleGet { to: Reg, tuple: Src, index: u32 },
    /// `field` is an index into `Chunk::fields`.
    GetField { to: Reg, module: Src, field: u32 },
    /// A part of a tuple or constructor that a pattern has tested.
    Part { to: Reg, of: Reg, index: u32 },
    /// Moves the parts in `mask` to registers in a row, from a value that nobody reads later. If
    /// nothing else has it, its cell stays in `of`, empty, for a value of the same size.
    Unpack { of: Reg, first: Reg, mask: u32 },

    JumpNotTuple { value: Reg, len: u32, at: u32 },
    JumpNotCtor { value: Reg, tag: Tag, at: u32 },
    /// `test` is an index into `Chunk::tests`.
    JumpNotType { value: Reg, test: u32, at: u32 },
    JumpNotModule { value: Reg, at: u32 },
    JumpField { value: Reg, field: u32, has: bool, at: u32 },
    /// The bounds are in `first` and the next one.
    JumpNotInRange { value: Reg, first: Reg, inclusive: bool, at: u32 },
    /// Jumps by constructor, with one of `Chunk::tables`.
    Switch { value: Reg, table: u32 },

    IterInit { to: Reg, source: Src },
    IterNext { iter: Reg, to: Reg, at: u32 },
    ConcatAll { to: Reg, first: Reg, count: u32 },
    MatchFail,

    Neg { to: Reg, a: Src },
    Not { to: Reg, a: Src },
    Add { to: Reg, a: Src, b: Src },
    Sub { to: Reg, a: Src, b: Src },
    Mul { to: Reg, a: Src, b: Src },
    Div { to: Reg, a: Src, b: Src },
    Rem { to: Reg, a: Src, b: Src },
    Concat { to: Reg, a: Src, b: Src },
    Compare { cmp: Cmp, to: Reg, a: Src, b: Src },

    Jump { at: u32 },
    /// Jumps if `value` is `when`. `not` says that the program has a `not` there, for the error.
    JumpBool { value: Src, when: bool, not: bool, at: u32 },
    /// Jumps if the comparison gives `when`.
    JumpCompare { cmp: Cmp, when: bool, a: Src, b: Src, at: u32 },

    /// The arguments are in a row, and become the first registers of the callee.
    Call { to: Reg, callee: Src, first: Reg, count: u16 },
    /// Calls of functions that are known, with the right number of arguments.
    CallFn { to: Reg, id: u32, first: Reg },
    CallSibling { to: Reg, id: u32, first: Reg },
    CallBuiltin { to: Reg, builtin: BuiltinId, arg: Src },
    TailCall { callee: Src, first: Reg, count: u16 },
    TailFn { id: u32, first: Reg },
    TailSibling { id: u32, first: Reg },
    Return { value: Src },
    Todo,
    TodoText { text: Src },
}

const _: () = assert!(std::mem::size_of::<Op>() == 16);

/// The code of a function, or of a top-level value.
#[derive(Debug)]
pub(crate) struct Chunk {
    pub(crate) name: String,
    pub(crate) arity: u16,
    /// How many registers it needs.
    pub(crate) regs: u32,
    pub(crate) code: Vec<Op>,
    pub(crate) consts: Vec<Value>,
    pub(crate) tests: Vec<Test>,
    pub(crate) fields: Vec<FieldUse>,
    pub(crate) modules: Vec<ModuleSpec>,
    pub(crate) tables: Vec<Table>,
}

/// A place in the program that reads a field.
#[derive(Debug)]
pub(crate) struct FieldUse {
    pub(crate) name: Name,
    /// The shape of the last module seen here, and where the field is in it.
    pub(crate) seen: Cell<(u32, u32)>,
}

#[derive(Debug)]
pub(crate) struct ModuleSpec {
    pub(crate) shape: Rc<Shape>,
    /// The fields to copy from a module that may not have them; empty if there are none.
    pub(crate) if_present: Vec<bool>,
}

/// Where to go for each constructor.
#[derive(Debug)]
pub(crate) struct Table {
    /// The tag of the first of `at`.
    pub(crate) first: u32,
    pub(crate) at: Vec<u32>,
    pub(crate) other: u32,
}
