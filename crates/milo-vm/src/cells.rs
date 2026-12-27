//! Reuse in place: a value that nothing else has gives its memory to the next one of its size.
//!
//! `compile.rs` decides where that can help. Whether it happens is decided here, by the number of
//! owners. If there are others, everything goes as if this didn't exist: the parts are copied, and
//! the new value gets memory of its own. So nobody sees a value change.

use crate::code::ModuleSpec;
use crate::value::{Fields, ManyFields, Tag, Value};
use std::mem::take;
use std::rc::Rc;

#[cfg(debug_assertions)]
thread_local! {
    static REUSED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many values this thread has built in the memory of an old one. Tests ask for it.
#[cfg(debug_assertions)]
pub fn reused_cells() -> usize {
    REUSED.get()
}

#[inline(always)]
fn reused() {
    #[cfg(debug_assertions)]
    REUSED.set(REUSED.get() + 1);
}

/// Writes a register. Most of the time there is nothing to free in it, and then this is only a
/// test and a store.
#[inline(always)]
pub fn set(r: &mut Value, v: Value) {
    if r.is_shared() {
        *r = v;
    } else {
        std::mem::forget(std::mem::replace(r, v));
    }
}

/// Moves the values out of registers in a row.
pub fn row(regs: &mut [Value], first: u32, count: u32) -> impl ExactSizeIterator<Item = Value> {
    regs[first as usize..(first + count) as usize].iter_mut().map(take)
}

// ---- Building ----------------------------------------------------------------------------------

/// A cell with `fields`: `old` if nothing else has it.
#[inline(always)]
fn fill<const N: usize>(mut old: Rc<Fields<N>>, fields: [Value; N]) -> Rc<Fields<N>> {
    let Some(cell) = Rc::get_mut(&mut old) else { return Rc::new(Fields(fields)) };
    cell.0.iter_mut().zip(fields).for_each(|(x, v)| set(x, v));
    reused();
    old
}

/// The same for more fields, if there are as many as `old` has.
fn fill_many(mut old: Rc<ManyFields>, fields: impl ExactSizeIterator<Item = Value>) -> Rc<ManyFields> {
    match Rc::get_mut(&mut old) {
        Some(cell) if cell.0.len() == fields.len() => {
            cell.0.iter_mut().zip(fields).for_each(|(x, v)| set(x, v));
            reused();
            old
        }
        _ => Rc::new(ManyFields(fields.collect())),
    }
}

/// Puts a constructor in a register, in the cell that is there if it can.
#[inline(always)]
pub fn ctor1(to: &mut Value, tag: Tag, fields: [Value; 1]) {
    let cell = match take(to) {
        Value::Ctor1(_, old) => fill(old, fields),
        _ => Rc::new(Fields(fields)),
    };
    set(to, Value::Ctor1(tag, cell));
}

#[inline(always)]
fn cell2(to: &mut Value, fields: [Value; 2]) -> Rc<Fields<2>> {
    match take(to) {
        Value::Ctor2(_, old) | Value::Tuple2(old) => fill(old, fields),
        _ => Rc::new(Fields(fields)),
    }
}

#[inline(always)]
pub fn ctor2(to: &mut Value, tag: Tag, fields: [Value; 2]) {
    let cell = cell2(to, fields);
    set(to, Value::Ctor2(tag, cell));
}

#[inline(always)]
pub fn tuple2(to: &mut Value, fields: [Value; 2]) {
    let cell = cell2(to, fields);
    set(to, Value::Tuple2(cell));
}

/// A constructor or a tuple with its fields in registers in a row.
#[inline]
pub fn make(regs: &mut [Value], to: u32, tag: Option<Tag>, first: u32, count: u32) {
    let old = take(&mut regs[to as usize]);
    let new = if let Some([a, b, c, d]) = regs[first as usize..(first + count) as usize].as_mut_array() {
        let fields = [take(a), take(b), take(c), take(d)];
        let cell = match old {
            Value::Ctor4(_, old) | Value::Tuple4(old) => fill(old, fields),
            _ => Rc::new(Fields(fields)),
        };
        match tag {
            Some(tag) => Value::Ctor4(tag, cell),
            None => Value::Tuple4(cell),
        }
    } else if let Some([a, b, c]) = regs[first as usize..(first + count) as usize].as_mut_array() {
        let fields = [take(a), take(b), take(c)];
        let cell = match old {
            Value::Ctor3(_, old) | Value::Tuple3(old) => fill(old, fields),
            _ => Rc::new(Fields(fields)),
        };
        match tag {
            Some(tag) => Value::Ctor3(tag, cell),
            None => Value::Tuple3(cell),
        }
    } else {
        make_other(old, tag, row(regs, first, count))
    };
    set(&mut regs[to as usize], new);
}

pub fn make_other(old: Value, tag: Option<Tag>, fields: impl ExactSizeIterator<Item = Value>) -> Value {
    match (old, tag) {
        (Value::CtorN(_, old) | Value::TupleN(old), Some(tag)) if fields.len() > 4 => Value::CtorN(tag, fill_many(old, fields)),
        (Value::CtorN(_, old) | Value::TupleN(old), None) if fields.len() > 4 => Value::TupleN(fill_many(old, fields)),
        (_, Some(tag)) => Value::ctor(tag, fields),
        (_, None) => Value::tuple(fields),
    }
}

/// Moves the fields from registers in a row to `old`, if it is a module that nothing else has and
/// it has as many of them.
pub fn refill_module(old: &mut Value, spec: &ModuleSpec, regs: &mut [Value], first: u32) -> bool {
    let Value::Module(m) = old else { return false };
    let Some(m) = Rc::get_mut(m) else { return false };
    let count = spec.shape.names.len();
    if !spec.if_present.is_empty() || m.values.0.len() != count {
        return false;
    }
    m.values.0.iter_mut().zip(row(regs, first, count as u32)).for_each(|(x, v)| set(x, v));
    if m.shape.id != spec.shape.id {
        m.shape = spec.shape.clone();
    }
    reused();
    true
}

// ---- Taking apart ------------------------------------------------------------------------------

/// Moves the parts in `mask` from the value in `of` to the registers from `first` on, and frees
/// the others. The cell stays in `of` if nothing else has it.
#[inline(always)]
pub fn unpack(regs: &mut [Value], of: u32, first: u32, mask: u32) {
    let mut v = take(&mut regs[of as usize]);
    let to = &mut regs[first as usize..];
    let empty = match &mut v {
        Value::Ctor1(_, f) => parts(Rc::get_mut(f).map(|f| &mut f.0[..]), to, mask),
        Value::Ctor2(_, f) | Value::Tuple2(f) => parts(Rc::get_mut(f).map(|f| &mut f.0[..]), to, mask),
        Value::Ctor3(_, f) | Value::Tuple3(f) => parts(Rc::get_mut(f).map(|f| &mut f.0[..]), to, mask),
        Value::Ctor4(_, f) | Value::Tuple4(f) => parts(Rc::get_mut(f).map(|f| &mut f.0[..]), to, mask),
        Value::CtorN(_, f) | Value::TupleN(f) => parts(Rc::get_mut(f).map(|f| &mut f.0[..]), to, mask),
        // It has moved out already.
        _ => return,
    };
    if empty {
        return set(&mut regs[of as usize], v);
    }
    for (i, part) in v.payload().into_iter().flatten().enumerate() {
        if mask >> i & 1 == 1 {
            set(&mut to[i], part.clone());
        }
    }
}

/// Empties a cell, if this is its only owner.
#[inline(always)]
fn parts(own: Option<&mut [Value]>, to: &mut [Value], mask: u32) -> bool {
    let Some(own) = own else { return false };
    for (i, part) in own.iter_mut().enumerate() {
        let part = take(part);
        if mask >> i & 1 == 1 {
            set(&mut to[i], part);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(a: i64, b: i64) -> Value {
        Value::tuple([Value::Int(a), Value::Int(b)].into_iter())
    }

    fn address(v: &Value) -> *const Value {
        v.payload().expect("it has parts").as_ptr()
    }

    #[test]
    fn a_value_with_one_owner_gives_its_cell() {
        let mut regs = vec![pair(1, 2), Value::Unit, Value::Unit];
        let at = address(&regs[0]);
        unpack(&mut regs, 0, 1, 0b11);
        assert_eq!(regs[1..], [Value::Int(1), Value::Int(2)]);
        tuple2(&mut regs[0], [Value::Int(3), Value::Int(4)]);
        assert_eq!(regs[0], pair(3, 4));
        assert_eq!(address(&regs[0]), at);
    }

    #[test]
    fn a_value_with_two_owners_stays_as_it_is() {
        let mut regs = vec![pair(1, 2), Value::Unit, Value::Unit];
        let other = regs[0].clone();
        unpack(&mut regs, 0, 1, 0b10);
        assert_eq!(regs, [Value::Unit, Value::Unit, Value::Int(2)]);
        tuple2(&mut regs[0], [Value::Int(3), Value::Int(4)]);
        assert_eq!((&regs[0], &other), (&pair(3, 4), &pair(1, 2)));
    }

    fn quad(values: [i64; 4]) -> Value {
        Value::tuple(values.map(Value::Int).into_iter())
    }

    #[test]
    fn a_four_field_value_gives_its_cell() {
        let mut regs = vec![quad([1, 2, 3, 4]), Value::Unit, Value::Unit, Value::Unit, Value::Unit];
        let at = address(&regs[0]);
        unpack(&mut regs, 0, 1, 0b1111);
        assert_eq!(regs[1..], [Value::Int(1), Value::Int(2), Value::Int(3), Value::Int(4)]);
        for (r, v) in regs[1..].iter_mut().zip([5, 6, 7, 8].map(Value::Int)) {
            *r = v;
        }
        make(&mut regs, 0, None, 1, 4);
        assert_eq!(regs[0], quad([5, 6, 7, 8]));
        assert_eq!(address(&regs[0]), at);
    }

    #[test]
    fn the_size_has_to_be_the_same() {
        let ints = |n: i64, count: i64| (n..n + count).map(Value::Int).collect::<Vec<_>>().into_iter();
        let mut regs = vec![Value::tuple(ints(0, 5))];
        regs.extend(ints(10, 5));
        let at = address(&regs[0]);
        make(&mut regs, 0, None, 1, 4);
        assert_eq!(regs[0], Value::tuple(ints(10, 4)));
        assert_ne!(address(&regs[0]), at);
    }
}
