// Same program as tree_sum.ml / .hvm / .bend: build a depth-D tree, sum its leaves (u32, wrapping).
enum Tree { Leaf(u32), Node(Box<Tree>, Box<Tree>) }
fn gen(d: u32, x: u32) -> Tree {
    if d == 0 { Tree::Leaf(x) }
    else { Tree::Node(Box::new(gen(d - 1, x.wrapping_mul(2))), Box::new(gen(d - 1, x.wrapping_mul(2).wrapping_add(1)))) }
}
fn sum(t: &Tree) -> u32 {
    match t { Tree::Leaf(x) => *x, Tree::Node(l, r) => sum(l).wrapping_add(sum(r)) }
}
fn main() {
    let d: u32 = std::env::args().nth(1).unwrap().parse().unwrap();
    println!("{}", sum(&gen(d, 0)));
}
