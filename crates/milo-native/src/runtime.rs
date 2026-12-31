//! What machine code calls for everything that isn't worth making machine code of. These do what
//! the VM does, with the same functions.
//!
//! A value comes as its two words. Unless it says otherwise, machine code keeps it.

// An `Rc` is a pointer, which `layout::check` looks at.
#![allow(improper_ctypes_definitions)]

use crate::layout::{own, raw, see, Raw, INTERNAL, NOTHING, STOPPED, STRING};
use milo_ir::{BuiltinId, FnId};
use milo_vm::code::{Cmp, FieldUse, ModuleSpec};
use milo_vm::machine;
use milo_vm::value::{list, Captures, ClosureObj, Fields, Internal, ManyFields, RangeObj, Tag, Test, Value};
use milo_vm::{cells, RuntimeError, RuntimeIo};
use std::mem::{take, transmute, MaybeUninit};
use std::rc::Rc;

type Result<T> = std::result::Result<T, RuntimeError>;

/// Where a function is, for calls of closures.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Entry {
    pub code: *const u8,
    pub arity: u64,
}

/// What machine code and these functions share. It doesn't move while there is code.
/// Its layout is fixed, because `milo` makes the code and `milo-runtime` runs it.
#[repr(C)]
pub struct Runtime {
    /// Two words for each. They are values, or `NOT_READY`.
    pub globals: Vec<Raw>,
    pub global_names: Vec<String>,
    pub entries: Vec<Entry>,
    pub names: Vec<String>,
    /// Why the program stopped.
    pub error: Option<RuntimeError>,
    /// Whether a `TryFn` has failed: the next ones aren't tried (`Vm::failed`). Machine code reads
    /// it.
    pub failed: bool,
    /// Where it writes, while it runs.
    pub io: Option<*mut dyn RuntimeIo>,
}

impl Runtime {
    fn give(&mut self, v: Result<Value>) -> Raw {
        match v {
            Ok(v) => raw(v),
            Err(e) => {
                self.error = Some(e);
                Raw::mark(STOPPED)
            }
        }
    }

    fn io(&mut self) -> &mut dyn RuntimeIo {
        // SAFETY: `Native::enter` sets it to what it borrows until the code returns, and nothing
        // else uses it in the meantime.
        unsafe { &mut *self.io.expect("the program runs") }
    }
}

macro_rules! helpers {
    ($($name:ident)*) => {
        /// The functions that machine code calls, by number.
        #[allow(non_camel_case_types)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[repr(u32)]
        pub enum Helper { $($name),* }

        /// Where each is in this process.
        pub fn helper(n: u32) -> usize {
            [$($name as *const () as usize),*][n as usize]
        }

        const HELPER_NAMES: &[&str] = &[$(stringify!($name)),*];
    };
}

/// Fingerprint of the runtime ABI embedded in `milo-runtime` so `milo build` never pairs a built
/// program with an out-of-date stub.
pub const ABI_MARK: [u8; 24] = {
    const fn mix_byte(mut h: u64, b: u8) -> u64 {
        h ^= b as u64;
        h.wrapping_mul(0x0000_0100_0000_01b3)
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < HELPER_NAMES.len() {
        let bytes = HELPER_NAMES[i].as_bytes();
        let mut j = 0;
        while j < bytes.len() {
            h = mix_byte(h, bytes[j]);
            j += 1;
        }
        h = mix_byte(h, 0);
        i += 1;
    }
    let layout_nums: [i32; 8] = [
        crate::layout::OWNED,
        crate::layout::MANY,
        crate::layout::MANY_COUNT,
        crate::layout::MODULE_SHAPE,
        crate::layout::MODULE_VALUES,
        crate::layout::SHAPE_ID,
        crate::layout::CLOSURE_FN,
        crate::layout::CLOSURE_CAPTURES,
    ];
    let mut k = 0;
    while k < layout_nums.len() {
        let bytes = layout_nums[k].to_le_bytes();
        let mut j = 0;
        while j < bytes.len() {
            h = mix_byte(h, bytes[j]);
            j += 1;
        }
        k += 1;
    }
    let prefix = b"MILO_RUNTIME_ABI";
    let hash = h.to_le_bytes();
    let mut out = [0u8; 24];
    let mut p = 0;
    while p < 16 {
        out[p] = prefix[p];
        p += 1;
    }
    let mut q = 0;
    while q < 8 {
        out[16 + q] = hash[q];
        q += 1;
    }
    out
};

helpers! {
    drop_value drop_last drop_captures drop_any drop_captures_any empty_fields cell1 cell2 cell3 cell4 many
    module closure sibling range list_start list_push list_end tuple_get
    get_field get_field_borrowed has_field part part_borrowed unpack passes iterator next
    arithmetic negate not_bool compare concat concat_all apply builtin
    wrong_arity too_deep not_ready match_fail todo todo_text attempt_failed
}

type Rt<'a> = &'a mut Runtime;

/// The values that machine code left in a row, which are now of whoever takes them.
///
/// # Safety
/// There are `count` values at `at`, and machine code doesn't use them again.
unsafe fn row<'a>(at: *mut Value, count: u64) -> &'a mut [Value] {
    unsafe { std::slice::from_raw_parts_mut(at, count as usize) }
}

// SAFETY, for all of these: only the code of `emit.rs` calls them, with words of values and with
// pointers to what lives as long as the code.

/// Takes a value that has one owner.
pub unsafe extern "C" fn drop_value(w: Raw) {
    drop(unsafe { own(w) });
}

/// Frees a value whose number of owners is already 0.
pub unsafe extern "C" fn drop_last(w: Raw) {
    unsafe {
        *(w.1.assume_init() as *mut usize) = 1;
        drop(own(w));
    }
}

/// Frees captures whose number of owners is already 0.
pub unsafe extern "C" fn drop_captures(at: *mut usize) {
    // SAFETY: an `Rc<ManyFields>` points to its number of owners.
    unsafe {
        *at = 1;
        drop(transmute::<*mut usize, Rc<ManyFields>>(at));
    }
}

/// Drops one owner of a value if it has one, for cold stop paths (one call per register).
pub unsafe extern "C" fn drop_any(w0: u64, w1: u64) {
    let raw = Raw(MaybeUninit::new(w0), MaybeUninit::new(w1));
    let kind = raw.kind();
    if (STRING..=INTERNAL).contains(&kind) {
        drop(unsafe { own(raw) });
    }
}

/// Releases one owner of a function's captures on a cold stop path.
pub unsafe extern "C" fn drop_captures_any(at: *mut usize) {
    if at.is_null() {
        return;
    }
    unsafe {
        let fewer = (*at).wrapping_sub(1);
        *at = fewer;
        if fewer == 0 {
            *at = 1;
            drop(transmute::<*mut usize, Rc<ManyFields>>(at));
        }
    }
}

/// Takes the fields of a cell, and leaves nothing in them.
pub unsafe extern "C" fn empty_fields(at: *mut Value, count: u64) {
    unsafe { row(at, count) }.iter_mut().for_each(|v| *v = Value::Unit);
}

// ---- Building ----------------------------------------------------------------------------------

pub unsafe extern "C" fn cell1(a: Raw) -> Rc<Fields<1>> {
    Rc::new(Fields([unsafe { own(a) }]))
}

pub unsafe extern "C" fn cell2(a: Raw, b: Raw) -> Rc<Fields<2>> {
    Rc::new(Fields(unsafe { [own(a), own(b)] }))
}

pub unsafe extern "C" fn cell3(at: *mut Value) -> Rc<Fields<3>> {
    let v = unsafe { row(at, 3) };
    Rc::new(Fields([take(&mut v[0]), take(&mut v[1]), take(&mut v[2])]))
}

pub unsafe extern "C" fn cell4(at: *mut Value) -> Rc<Fields<4>> {
    let v = unsafe { row(at, 4) };
    Rc::new(Fields([take(&mut v[0]), take(&mut v[1]), take(&mut v[2]), take(&mut v[3])]))
}

/// A constructor of five or more, or a tuple if `tag` is `u32::MAX`. Takes `old`, for its cell.
pub unsafe extern "C" fn many(tag: u64, at: *mut Value, count: u64, old: Raw) -> Raw {
    let tag = (tag != u64::from(u32::MAX)).then_some(Tag(tag as u32));
    raw(cells::make_other(unsafe { own(old) }, tag, unsafe { row(at, count) }.iter_mut().map(take)))
}

/// Takes `old`, for its memory.
pub unsafe extern "C" fn module(spec: &ModuleSpec, at: *mut Value, old: Raw) -> Raw {
    let mut v = unsafe { own(old) };
    let regs = unsafe { row(at, spec.shape.names.len() as u64) };
    if !cells::refill_module(&mut v, spec, regs, 0) {
        v = machine::module(spec, regs.iter_mut().map(take));
    }
    raw(v)
}

pub unsafe extern "C" fn closure(id: u64, at: *mut Value, count: u64) -> Rc<ClosureObj> {
    let captures = ManyFields(unsafe { row(at, count) }.iter_mut().map(take).collect());
    Rc::new(ClosureObj { fn_id: FnId(id as u32), captures: Some(Rc::new(captures)) })
}

/// Takes the captures.
pub unsafe extern "C" fn sibling(id: u64, captures: Captures) -> Rc<ClosureObj> {
    Rc::new(ClosureObj { fn_id: FnId(id as u32), captures })
}

pub unsafe extern "C" fn range(rt: Rt, a0: u64, a1: u64, b0: u64, b1: u64, inclusive: u64) -> Raw {
    let (start, end) = unsafe { (see(a0, a1), see(b0, b1)) };
    rt.give(match (&*start, &*end) {
        (Value::Int(start), Value::Int(end)) => {
            Ok(Value::Range(Rc::new(RangeObj { start: *start, end: *end, inclusive: inclusive != 0 })))
        }
        (s, e) => machine::fail(format!("range bounds must be Int, got `{s}` and `{e}`")),
    })
}

pub unsafe extern "C" fn list_start() -> Raw {
    raw(Value::Internal(Box::new(Internal::Elements(Vec::new()))))
}

/// Takes the item.
pub unsafe extern "C" fn list_push(list: &mut Internal, item: Raw) {
    if let Internal::Elements(items) = list {
        items.push(unsafe { own(item) });
    }
}

/// Takes both.
pub unsafe extern "C" fn list_end(from: Raw, tail: Raw) -> Raw {
    let (from, tail) = unsafe { (own(from), own(tail)) };
    let Value::Internal(i) = from else { unreachable!("made by `list_start`") };
    let Internal::Elements(items) = *i else { unreachable!("made by `list_start`") };
    raw(list(items, tail))
}

// ---- Taking apart ------------------------------------------------------------------------------

pub unsafe extern "C" fn tuple_get(rt: Rt, w0: u64, w1: u64, index: u64) -> Raw {
    let tuple = unsafe { see(w0, w1) };
    rt.give(match tuple.as_tuple() {
        Some(items) => Ok(items[index as usize].clone()),
        None => machine::fail(format!("cannot destructure non-tuple `{}`", *tuple)),
    })
}

pub unsafe extern "C" fn get_field(rt: Rt, w0: u64, w1: u64, field: &FieldUse) -> Raw {
    let from = unsafe { see(w0, w1) };
    rt.give(match machine::field_of(&from, field) {
        Some(v) => Ok(v),
        None => machine::fail(format!("`{}` has no field `{}`", *from, field.name.text())),
    })
}

/// Like `get_field`, returning a borrowed copy without incrementing the field's refcount.
pub unsafe extern "C" fn get_field_borrowed(rt: Rt, w0: u64, w1: u64, field: &FieldUse) -> Raw {
    let from = unsafe { see(w0, w1) };
    if let Value::Module(m) = &*from {
        let [shape, at] = field.seen.get();
        let idx = if shape == m.shape.id {
            Some(at as usize)
        } else {
            m.shape.index(field.name).inspect(|&i| field.seen.set([m.shape.id, i as u32]))
        };
        if let Some(i) = idx {
            // SAFETY: `m` is borrowed from the caller for the duration of the call; returning
            // the raw words without cloning creates a borrowed view of the field.
            return unsafe { std::ptr::read(std::ptr::from_ref(&m.values.0[i]).cast::<Raw>()) };
        }
        return rt.give(machine::fail(format!("`{}` has no field `{}`", *from, field.name.text())));
    }
    // Non-module fields (e.g. `Range.first`/`last`) are plain `Int`s with no refcount.
    rt.give(match from.field(field.name) {
        Some(v) => Ok(v),
        None => machine::fail(format!("`{}` has no field `{}`", *from, field.name.text())),
    })
}

pub unsafe extern "C" fn has_field(w0: u64, w1: u64, field: &FieldUse) -> u64 {
    let v = unsafe { see(w0, w1) };
    u64::from(machine::field_of(&v, field).is_some())
}

pub unsafe extern "C" fn part(w0: u64, w1: u64, index: u64) -> Raw {
    let v = unsafe { see(w0, w1) };
    raw(v.payload().expect("a pattern has tested it")[index as usize].clone())
}

/// Like `part`, returning a borrowed view without incrementing the field's refcount.
pub unsafe extern "C" fn part_borrowed(w0: u64, w1: u64, index: u64) -> Raw {
    let v = unsafe { see(w0, w1) };
    let field = &v.payload().expect("a pattern has tested it")[index as usize];
    // SAFETY: `v` is borrowed for the duration of the call; returning raw words creates a
    // borrowed view without bumping the refcount.
    unsafe { std::ptr::read(std::ptr::from_ref(field).cast::<Raw>()) }
}

/// `cells::unpack` for any value: takes it, puts its parts at `to`, and gives back what stays.
pub unsafe extern "C" fn unpack(w: Raw, to: *mut Value, count: u64, mask: u64) -> Raw {
    let to = unsafe { row(to, count) };
    to[0] = unsafe { own(w) };
    cells::unpack(to, 0, 1, mask as u32);
    raw(take(&mut to[0]))
}

pub unsafe extern "C" fn passes(test: &Test, w0: u64, w1: u64) -> u64 {
    u64::from(test.passes(&*unsafe { see(w0, w1) }))
}

// ---- `for` -------------------------------------------------------------------------------------

/// Takes the source.
pub unsafe extern "C" fn iterator(rt: Rt, source: Raw) -> Raw {
    rt.give(machine::iterator(unsafe { own(source) }))
}

pub unsafe extern "C" fn next(rt: Rt, i: &mut Internal) -> Raw {
    match machine::next(i) {
        Ok(None) => Raw::mark(NOTHING),
        Ok(Some(v)) => raw(v),
        Err(e) => rt.give(Err(e)),
    }
}

// ---- Operators ---------------------------------------------------------------------------------

/// Everything but two `Int`s that fit, and also those. `op` is one of `+-*/%`.
pub unsafe extern "C" fn arithmetic(rt: Rt, op: u64, a0: u64, a1: u64, b0: u64, b1: u64) -> Raw {
    let (a, b) = unsafe { (see(a0, a1), see(b0, b1)) };
    let v = match (&*a, &*b, op as u8) {
        // Of these, only what can't be done comes here.
        (a, b, b'&') => machine::wrong_operands("a bit operation", a, b),
        (Value::Int(_), Value::Int(0), b'/') => machine::fail("integer division by zero"),
        (Value::Int(_), Value::Int(0), b'%') => machine::fail("integer remainder by zero"),
        (Value::Int(x), Value::Int(y), op) => {
            let (v, op) = match op {
                b'+' => (x.checked_add(*y), "+"),
                b'-' => (x.checked_sub(*y), "-"),
                b'*' => (x.checked_mul(*y), "*"),
                b'/' => (x.checked_div(*y), "/"),
                _ => (x.checked_rem(*y), "%"),
            };
            v.map_or_else(|| machine::overflow(*x, op, *y), |v| Ok(Value::Int(v)))
        }
        (Value::Float(x), Value::Float(y), op) => Ok(Value::Float(match op {
            b'+' => x + y,
            b'-' => x - y,
            b'*' => x * y,
            b'/' => x / y,
            _ => x % y,
        })),
        (a, b, op) => machine::wrong_operands(
            match op {
                b'+' => "+",
                b'-' => "-",
                b'*' => "*",
                b'/' => "/",
                _ => "%",
            },
            a,
            b,
        ),
    };
    rt.give(v)
}

pub unsafe extern "C" fn negate(rt: Rt, w0: u64, w1: u64) -> Raw {
    rt.give(match &*unsafe { see(w0, w1) } {
        Value::Int(n) => n.checked_neg().map_or_else(|| machine::fail("integer overflow in unary negation"), |n| Ok(Value::Int(n))),
        Value::Float(x) => Ok(Value::Float(-x)),
        other => machine::fail(format!("cannot negate `{other}`")),
    })
}

pub unsafe extern "C" fn not_bool(rt: Rt, w0: u64, w1: u64, not: u64) {
    let e: Result<Value> = machine::not_bool(&*unsafe { see(w0, w1) }, not != 0);
    rt.give(e);
}

/// 0 or 1, or 2 if the program stopped.
pub unsafe extern "C" fn compare(rt: Rt, cmp: u64, a0: u64, a1: u64, b0: u64, b1: u64) -> u64 {
    let cmp = [Cmp::Eq, Cmp::Ne, Cmp::Lt, Cmp::Le, Cmp::Gt, Cmp::Ge][cmp as usize];
    let (a, b) = unsafe { (see(a0, a1), see(b0, b1)) };
    match machine::compare(cmp, &a, &b) {
        Ok(b) => u64::from(b),
        Err(e) => {
            rt.give(Err(e));
            2
        }
    }
}

/// Takes `a`.
pub unsafe extern "C" fn concat(rt: Rt, a: Raw, b0: u64, b1: u64) -> Raw {
    let v = machine::concat(unsafe { own(a) }, &*unsafe { see(b0, b1) });
    rt.give(v)
}

pub unsafe extern "C" fn concat_all(rt: Rt, at: *mut Value, count: u64) -> Raw {
    let v = machine::concat_all(unsafe { row(at, count) });
    rt.give(v)
}

// ---- Calls -------------------------------------------------------------------------------------

/// Calls something that isn't a closure. Takes the arguments.
pub unsafe extern "C" fn apply(rt: Rt, w0: u64, w1: u64, at: *mut Value, count: u64) -> Raw {
    let callee = Value::clone(&*unsafe { see(w0, w1) });
    let args = unsafe { row(at, count) }.iter_mut().map(take).collect();
    let v = machine::apply(callee, args, rt.io());
    rt.give(v)
}

pub unsafe extern "C" fn builtin(rt: Rt, id: u64, w0: u64, w1: u64) -> Raw {
    // SAFETY: a byte that was made from one.
    let id: BuiltinId = unsafe { transmute(id as u8) };
    let v = machine::run_builtin(id, &*unsafe { see(w0, w1) }, rt.io());
    rt.give(v)
}

pub unsafe extern "C" fn wrong_arity(rt: Rt, id: u64, count: u64) {
    let e = machine::wrong_arity(&rt.names[id as usize], rt.entries[id as usize].arity as u16, count as usize);
    rt.give(e);
}

pub unsafe extern "C" fn too_deep(rt: Rt, calls: u64) {
    let e = machine::too_deep(calls as usize);
    rt.give(e);
}

// ---- Errors ------------------------------------------------------------------------------------

pub unsafe extern "C" fn not_ready(rt: Rt, slot: u64) {
    let e = machine::fail(format!("`{}` is used before it has a value", rt.global_names[slot as usize]));
    rt.give(e);
}

/// What stopped the program doesn't: it goes on another way.
pub unsafe extern "C" fn attempt_failed(rt: Rt) {
    rt.error = None;
    rt.failed = true;
}

pub unsafe extern "C" fn match_fail(rt: Rt) {
    rt.give(machine::fail("non-exhaustive pattern match"));
}

pub unsafe extern "C" fn todo(rt: Rt) {
    rt.give(machine::fail("todo: not yet implemented"));
}

pub unsafe extern "C" fn todo_text(rt: Rt, w0: u64, w1: u64) {
    let text = unsafe { see(w0, w1) };
    rt.give(machine::fail(format!("todo: {}", *text)));
}
