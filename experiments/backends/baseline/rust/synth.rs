// Same search as synth.ml / synth.hvm.
use std::rc::Rc;
enum E { X, One, Two, Add(Rc<E>, Rc<E>), Mul(Rc<E>, Rc<E>) }
fn eval(e: &E, x: u32) -> u32 {
    match e {
        E::X => x, E::One => 1, E::Two => 2,
        E::Add(a, b) => eval(a, x).wrapping_add(eval(b, x)),
        E::Mul(a, b) => eval(a, x).wrapping_mul(eval(b, x)),
    }
}
fn gen(d: u32, k: &mut dyn FnMut(Rc<E>)) {
    for leaf in [E::X, E::One, E::Two] { k(Rc::new(leaf)); }
    if d > 0 {
        gen(d - 1, &mut |a: Rc<E>| gen(d - 1, &mut |b: Rc<E>| k(Rc::new(E::Add(a.clone(), b)))));
        gen(d - 1, &mut |a: Rc<E>| gen(d - 1, &mut |b: Rc<E>| k(Rc::new(E::Mul(a.clone(), b)))));
    }
}
fn main() {
    let d: u32 = std::env::args().nth(1).unwrap().parse().unwrap();
    let (mut tried, mut found) = (0u64, 0u64);
    gen(d, &mut |e: Rc<E>| {
        tried += 1;
        if eval(&e, 2) == 13 && eval(&e, 3) == 34 && eval(&e, 4) == 73 { found += 1; }
    });
    println!("tried {tried}, found {found}");
}
