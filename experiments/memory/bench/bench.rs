//! What each way of holding memory costs in native code. This is Rust doing what a Milo compiler
//! would emit, since there is no native Milo backend yet. Run it with ./run.sh.
use std::hint::black_box;
use std::rc::Rc;
use std::time::Instant;

fn best(name: &str, base: &mut Option<f64>, mut f: impl FnMut() -> f64) {
    let mut ms = f64::MAX;
    for _ in 0..5 {
        let t = Instant::now();
        black_box(f());
        ms = ms.min(t.elapsed().as_secs_f64() * 1e3);
    }
    let base = *base.get_or_insert(ms);
    println!("  {name:<44} {ms:>8.1} ms   {:>5.1}x", base / ms);
}

// ---- 1. Every particle moves a little, many times ------------------------------------------------

#[derive(Clone, Copy)]
struct P { x: f64, y: f64, vx: f64, vy: f64 }

fn step(p: P) -> P {
    let vy = p.vy - 0.01;
    P { x: p.x + p.vx * 0.01, y: p.y + vy * 0.01, vx: p.vx, vy }
}
fn particle(i: usize) -> P { P { x: i as f64, y: 0.0, vx: 1.0, vy: (i % 7) as f64 } }

enum List { Nil, Cons(Rc<P>, Rc<List>) }

fn from_vec(items: Vec<Rc<P>>) -> Rc<List> {
    items.into_iter().rev().fold(Rc::new(List::Nil), |rest, p| Rc::new(List::Cons(p, rest)))
}
/// `map` with an accumulator: a new cell and a new particle for each old one. The order turns
/// around, which doesn't matter here.
fn map_new(mut list: &Rc<List>) -> Rc<List> {
    let mut out = Rc::new(List::Nil);
    while let List::Cons(p, rest) = &**list {
        out = Rc::new(List::Cons(Rc::new(step(**p)), out));
        list = rest;
    }
    out
}
/// The same `map`, when nobody else holds the list: each cell is checked and used again.
fn map_reuse(list: &mut Rc<List>) {
    let mut at = list;
    while let Some(List::Cons(p, rest)) = Rc::get_mut(at) {
        let p = Rc::get_mut(p).expect("unique");
        *p = step(*p);
        at = rest;
    }
}
fn free(mut list: Rc<List>) {
    while let Ok(List::Cons(_, rest)) = Rc::try_unwrap(list) { list = rest }
}
fn sum(mut list: &Rc<List>) -> f64 {
    let mut s = 0.0;
    while let List::Cons(p, rest) = &**list { s += p.y; list = rest }
    s
}

// ---- 2. Many small changes in a large sequence -----------------------------------------------------

/// A persistent vector with 32 children per node, as in Clojure and Scala.
#[derive(Clone)]
enum Trie { Leaf([i64; 32]), Node([Option<Rc<Trie>>; 32]) }

fn trie(levels: u32) -> Rc<Trie> {
    if levels == 0 { return Rc::new(Trie::Leaf([0; 32])) }
    Rc::new(Trie::Node(std::array::from_fn(|_| Some(trie(levels - 1)))))
}
fn trie_add(t: &Rc<Trie>, levels: u32, i: usize) -> Rc<Trie> {
    let k = (i >> (5 * levels)) & 31;
    let mut copy = (**t).clone();
    match &mut copy {
        Trie::Leaf(xs) => xs[k] += 1,
        Trie::Node(cs) => { let new = trie_add(cs[k].as_ref().unwrap(), levels - 1, i); cs[k] = Some(new) }
    }
    Rc::new(copy)
}
/// The same, copying only nodes that somebody else holds.
fn trie_add_reuse(t: &mut Rc<Trie>, levels: u32, i: usize) {
    let k = (i >> (5 * levels)) & 31;
    match Rc::make_mut(t) {
        Trie::Leaf(xs) => xs[k] += 1,
        Trie::Node(cs) => trie_add_reuse(cs[k].as_mut().unwrap(), levels - 1, i),
    }
}
fn next(seed: &mut u64) -> usize {
    *seed ^= *seed << 13; *seed ^= *seed >> 7; *seed ^= *seed << 17;
    (*seed >> 20) as usize & 0xfffff
}

// ---- 3. Build a tree, walk it, forget it -------------------------------------------------------------

enum Tree { Leaf, Node(Rc<Tree>, i64, Rc<Tree>) }
fn grow(d: u32) -> Rc<Tree> {
    if d == 0 { Rc::new(Tree::Leaf) } else { Rc::new(Tree::Node(grow(d - 1), d as i64, grow(d - 1))) }
}
fn walk(t: &Tree) -> i64 {
    match t { Tree::Leaf => 1, Tree::Node(l, x, r) => walk(l) + x + walk(r) }
}
struct Cell { left: u32, value: i64, right: u32 }
fn grow_in(heap: &mut Vec<Cell>, d: u32) -> u32 {
    if d == 0 { heap.push(Cell { left: 0, value: 0, right: 0 }) } else {
        let (left, right) = (grow_in(heap, d - 1), grow_in(heap, d - 1));
        heap.push(Cell { left, value: d as i64, right })
    }
    heap.len() as u32
}
fn walk_in(heap: &[Cell], p: u32) -> i64 {
    let c = &heap[p as usize - 1];
    if c.left == 0 { 1 } else { walk_in(heap, c.left) + c.value + walk_in(heap, c.right) }
}

fn main() {
    let (n, steps) = (100_000, 50);
    println!("1. Move {n} particles, {steps} times");
    let mut b = None;
    best("managed list, a new one each time", &mut b, || {
        let mut l = from_vec((0..n).map(|i| Rc::new(particle(i))).collect());
        for _ in 0..steps { let new = map_new(&l); free(std::mem::replace(&mut l, new)) }
        let s = sum(&l); free(l); s
    });
    best("the same list, reused in place", &mut b, || {
        let mut l = from_vec((0..n).map(|i| Rc::new(particle(i))).collect());
        for _ in 0..steps { map_reuse(&mut l) }
        let s = sum(&l); free(l); s
    });
    best("array, changed in place", &mut b, || {
        let mut xs: Vec<P> = (0..n).map(particle).collect();
        for _ in 0..steps { for p in &mut xs { *p = step(*p) } black_box(&mut xs); }
        xs.iter().map(|p| p.y).sum()
    });

    let changes = 1_000_000;
    println!("2. {changes} changes at random places of 1,048,576 numbers");
    let mut b = None;
    let start = trie(3);
    best("managed vector, a new path each time", &mut b, || {
        let (mut t, mut s) = (start.clone(), 7);
        for _ in 0..changes { t = trie_add(&t, 3, next(&mut s)) }
        Rc::strong_count(&t) as f64
    });
    let mut own = trie(3);
    best("the same vector, reused in place", &mut b, || {
        let mut s = 7;
        for _ in 0..changes { trie_add_reuse(&mut own, 3, next(&mut s)) }
        Rc::strong_count(&own) as f64
    });
    let mut xs = vec![0i64; 1 << 20];
    best("array, changed in place", &mut b, || {
        let mut s = 7;
        for _ in 0..changes { xs[next(&mut s)] += 1 }
        xs[0] as f64
    });

    println!("3. Build a tree of 2,097,151 nodes, walk it, free it");
    let mut b = None;
    best("managed", &mut b, || walk(&grow(20)) as f64);
    best("arena, freed at once", &mut b, || {
        let mut heap = Vec::new();
        let root = grow_in(&mut heap, 20);
        walk_in(&heap, root) as f64
    });
}
