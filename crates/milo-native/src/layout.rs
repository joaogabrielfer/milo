//! How values are in memory. `Value` has a fixed layout (`repr(u32)`); what the standard library
//! decides is looked at once, in `check`, so a change there is an error and not a wrong program.

use milo_vm::value::{ClosureObj, Fields, Internal, ManyFields, ModuleObj, RangeObj, Shape, Tag, Value};
use std::mem::{offset_of, transmute, ManuallyDrop, MaybeUninit};
use std::rc::Rc;

// The kinds, in the order of `Value`.
pub const UNIT: u32 = 0;
pub const INT: u32 = 1;
pub const FLOAT: u32 = 2;
pub const BOOL: u32 = 3;
pub const ATOM: u32 = 4;
pub const CTOR0: u32 = 5;
pub const CTOR_FN: u32 = 6;
pub const BUILTIN: u32 = 7;
/// The first one that has more than its 16 bytes.
pub const STRING: u32 = 8;
pub const CTOR1: u32 = 9;
pub const CTOR2: u32 = 10;
pub const CTOR3: u32 = 11;
pub const CTOR4: u32 = 12;
pub const CTOR_N: u32 = 13;
pub const TUPLE2: u32 = 14;
pub const TUPLE3: u32 = 15;
pub const TUPLE4: u32 = 16;
pub const TUPLE_N: u32 = 17;
pub const RANGE: u32 = 18;
pub const MODULE: u32 = 19;
pub const CLOSURE: u32 = 20;
pub const INTERNAL: u32 = 21;

// What is in the place of a kind when there is no value.
/// The end of a `for`, or a field that isn't there.
pub const NOTHING: u32 = 253;
/// A top-level value that isn't computed yet.
pub const NOT_READY: u32 = 254;
/// The program has stopped with an error.
pub const STOPPED: u32 = 255;

/// The two words of a value. A kind that doesn't use all of them leaves the rest as it was.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Raw(pub MaybeUninit<u64>, pub MaybeUninit<u64>);

impl Raw {
    pub fn mark(kind: u32) -> Raw {
        Raw(MaybeUninit::new(u64::from(kind)), MaybeUninit::new(0))
    }

    pub fn kind(self) -> u32 {
        // SAFETY: every value starts with 4 bytes for its kind, and so does a mark.
        unsafe { *self.0.as_ptr().cast::<u32>() }
    }

    /// The second word, if it is a pointer.
    pub fn pointer(self) -> usize {
        assert!((STRING..=INTERNAL).contains(&self.kind()), "a value with a pointer");
        // SAFETY: it has one, as `Value` says.
        unsafe { self.1.assume_init() as usize }
    }
}

pub fn raw(v: Value) -> Raw {
    // SAFETY: both are 16 bytes, and `Raw` may have any bytes.
    unsafe { transmute(v) }
}

/// Takes a value from machine code.
///
/// # Safety
/// They are the words of a value that whoever gives them doesn't use again.
pub unsafe fn own(w: Raw) -> Value {
    unsafe { transmute(w) }
}

/// Looks at a value that machine code keeps.
///
/// # Safety
/// They are the words of a value.
pub unsafe fn see(w0: u64, w1: u64) -> ManuallyDrop<Value> {
    ManuallyDrop::new(unsafe { transmute::<[u64; 2], Value>([w0, w1]) })
}

/// The words of a constant, without bytes that mean nothing. The second is `None` if it is a
/// pointer.
pub fn words(v: &Value) -> (u64, Option<u64>) {
    let word = |kind: u32, rest: u32| u64::from(kind) | u64::from(rest) << 32;
    let (w0, w1) = match v {
        Value::Unit => (word(UNIT, 0), 0),
        Value::Int(n) => (word(INT, 0), *n as u64),
        Value::Float(x) => (word(FLOAT, 0), x.to_bits()),
        Value::Bool(b) => (word(BOOL, u32::from(*b)), 0),
        Value::Atom(n) => (word(ATOM, n.0), 0),
        Value::Ctor0(t) => (word(CTOR0, t.0), 0),
        Value::CtorFn(t, n) => (word(CTOR_FN, t.0), u64::from(*n)),
        // SAFETY: an enum without payloads is a byte.
        Value::Builtin(b) => (word(BUILTIN, u32::from(unsafe { transmute::<milo_ir::BuiltinId, u8>(*b) })), 0),
        _ => {
            let tag = v.tag().map_or(0, |t| t.0);
            return (word(kind_of(v), tag), None);
        }
    };
    (w0, Some(w1))
}

/// Where a value with a pointer keeps the rest.
pub fn pointer(v: &Value) -> usize {
    assert!(kind_of(v) >= STRING, "`{v}` has no pointer");
    // SAFETY: these kinds have a pointer in their last 8 bytes.
    unsafe { *std::ptr::from_ref(v).cast::<usize>().add(1) }
}

pub fn kind_of(v: &Value) -> u32 {
    // SAFETY: `repr(u32)`.
    unsafe { *std::ptr::from_ref(v).cast::<u32>() }
}

// ---- Behind the pointers -----------------------------------------------------------------------

/// An `Rc` points to the number of owners. What is owned comes after another number.
pub const OWNED: i32 = 16;
/// From an `Rc<ManyFields>` to the pointer to its values.
pub const MANY: i32 = OWNED;
/// How many there are.
pub const MANY_COUNT: i32 = OWNED + 8;

pub const MODULE_SHAPE: i32 = OWNED + offset_of!(ModuleObj, shape) as i32;
/// The pointer to its values.
pub const MODULE_VALUES: i32 = OWNED + offset_of!(ModuleObj, values) as i32;
/// From an `Rc<Shape>`.
pub const SHAPE_ID: i32 = OWNED + offset_of!(Shape, id) as i32;
pub const CLOSURE_FN: i32 = OWNED + offset_of!(ClosureObj, fn_id) as i32;
/// 0 if there are none.
pub const CLOSURE_CAPTURES: i32 = OWNED + offset_of!(ClosureObj, captures) as i32;

/// Stops if the standard library has another layout than the one above.
pub fn check() {
    let same = |what: &str, ok: bool| assert!(ok, "milo-native doesn't know the memory layout of {what}");
    // SAFETY: only reads the 8 bytes of a pointer, and those that it points to.
    unsafe {
        let cell = Rc::new(Fields([Value::Int(1), Value::Int(2)]));
        let other = cell.clone();
        let at = transmute::<Rc<Fields<2>>, usize>(other);
        same("Rc", *(at as *const usize) == 2 && Rc::as_ptr(&cell) as usize == at + OWNED as usize);
        *(at as *mut usize) -= 1;
        same("Rc", Rc::strong_count(&cell) == 1);

        let many = Rc::new(ManyFields(vec![Value::Int(7), Value::Unit].into()));
        let at = Rc::as_ptr(&many).cast::<usize>();
        same("Box<[T]>", *at == many.0.as_ptr() as usize && *at.add(1) == many.0.len());

        same("Option<Rc>", transmute::<Option<Rc<ManyFields>>, usize>(None) == 0);
        let many_cell = || Rc::new(ManyFields(vec![Value::Unit].into()));
        let kinds = [
            (Value::Unit, UNIT),
            (Value::Int(0), INT),
            (Value::Float(0.0), FLOAT),
            (Value::Bool(false), BOOL),
            (Value::Atom(milo_vm::value::Name(0)), ATOM),
            (Value::Ctor0(Tag(0)), CTOR0),
            (Value::CtorFn(Tag(0), 0), CTOR_FN),
            (Value::Builtin(milo_ir::BuiltinId::Show), BUILTIN),
            (Value::String(Rc::new(String::new())), STRING),
            (Value::Ctor1(Tag(0), Rc::new(Fields([Value::Unit]))), CTOR1),
            (Value::Ctor2(Tag(0), Rc::new(Fields([Value::Unit, Value::Unit]))), CTOR2),
            (Value::Ctor3(Tag(0), Rc::new(Fields([Value::Unit, Value::Unit, Value::Unit]))), CTOR3),
            (Value::Ctor4(Tag(0), Rc::new(Fields([Value::Unit, Value::Unit, Value::Unit, Value::Unit]))), CTOR4),
            (Value::CtorN(Tag(0), many_cell()), CTOR_N),
            (Value::Tuple2(Rc::new(Fields([Value::Unit, Value::Unit]))), TUPLE2),
            (Value::Tuple3(Rc::new(Fields([Value::Unit, Value::Unit, Value::Unit]))), TUPLE3),
            (Value::Tuple4(Rc::new(Fields([Value::Unit, Value::Unit, Value::Unit, Value::Unit]))), TUPLE4),
            (Value::TupleN(many_cell()), TUPLE_N),
            (Value::Range(Rc::new(RangeObj { start: 0, end: 0, inclusive: false })), RANGE),
            (Value::Module(Rc::new(ModuleObj { shape: Rc::new(Shape::new(Vec::new())), values: ManyFields(vec![].into()) })), MODULE),
            (Value::Closure(Rc::new(ClosureObj { fn_id: milo_ir::FnId(0), captures: None })), CLOSURE),
            (Value::Internal(Box::new(Internal::Numbers { next: 0, end: 0, inclusive: false, done: true })), INTERNAL),
        ];
        for (v, kind) in &kinds {
            same("Value", kind_of(v) == *kind);
        }
        same("Value", kind_of(&Value::Closure(Rc::new(ClosureObj { fn_id: milo_ir::FnId(0), captures: None }))) == CLOSURE);
        same("Value", kind_of(&Value::Builtin(milo_ir::BuiltinId::Show)) == BUILTIN);
        let v = Value::Ctor2(Tag(9), cell);
        same("Value", *std::ptr::from_ref(&v).cast::<u32>().add(1) == 9 && words(&v).0 == u64::from(CTOR2) | 9 << 32);
        let quad = Rc::new(Fields([Value::Int(1), Value::Int(2), Value::Int(3), Value::Int(4)]));
        let v4 = Value::Ctor4(Tag(9), quad);
        same("Value", *std::ptr::from_ref(&v4).cast::<u32>().add(1) == 9 && words(&v4).0 == u64::from(CTOR4) | 9 << 32);
        let t4 = Value::Tuple4(Rc::new(Fields([Value::Int(1), Value::Int(2), Value::Int(3), Value::Int(4)])));
        same("Value", kind_of(&t4) == TUPLE4 && words(&t4).0 == u64::from(TUPLE4));
    }
}
