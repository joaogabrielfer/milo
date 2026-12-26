//! Types in modules, sealing and types that take types (M4, slice 4.3).

use milo_driver::{compile_file, render_diagnostics, run_file, test_file, type_at, InMemoryDb};
use milo_vm::BufferedIo;
use std::path::{Path, PathBuf};
use std::{env, fs};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().to_path_buf()
}

fn assert_golden(rel_path: &str, actual: &str) {
    let path = repo_root().join("tests/golden").join(rel_path);
    if env::var("UPDATE_GOLDEN").is_ok() {
        fs::write(&path, actual).unwrap();
        return;
    }
    let expected = fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("missing golden `{}`; run with UPDATE_GOLDEN=1", path.display()));
    assert_eq!(actual, expected, "golden mismatch in `{}` (UPDATE_GOLDEN=1 to update)", path.display());
}

fn diagnostics(name: &str, src: &str) -> String {
    let mut db = InMemoryDb::new();
    let id = db.add_file(name, src);
    render_diagnostics(&db, &compile_file(&db, id).diagnostics)
}

fn assert_program_passes(rel: &str, expected: usize) {
    let src = fs::read_to_string(repo_root().join(rel)).unwrap();
    let mut db = InMemoryDb::new();
    let id = db.add_file(rel, src);
    let report = test_file(&db, id);
    assert!(report.diagnostics.is_empty(), "{}", render_diagnostics(&db, &report.diagnostics));
    assert_eq!(report.results.len(), expected);
    for r in &report.results {
        assert!(r.passed, "failed {}: {:?}", r.name, r.detail);
    }
}

fn output(src: &str) -> String {
    let mut db = InMemoryDb::new();
    let id = db.add_file("run.milo", src);
    let mut io = BufferedIo::default();
    if let Err(e) = run_file(&db, id, &mut io) {
        panic!("{e:?}\n{}", render_diagnostics(&db, &compile_file(&db, id).diagnostics));
    }
    io.out
}

const COMPONENT: &str = "Component :: { State: Type; state: State; step: State -> State; out: State -> Int }
make (n: Int) :> Component = { State :: Int; state = n; step s = s + n; out s = s }
";

#[test]
fn module_type_programs_check_and_run() {
    assert_program_passes("tests/programs/module_types.milo", 39);
}

#[test]
fn sealing_programs_check_and_run() {
    assert_program_passes("tests/programs/sealing.milo", 24);
}

/// Types leave nothing behind, and constructors print without their module.
#[test]
fn types_are_erased_and_constructors_print_their_own_name() {
    let src = "m := { T :: Int; S ::= A Int | B deriving Showable; x := A 1 }\nuse implicit m\nmain () := (println (show m.x); println (show [m.B, m.A 2]))\n";
    assert_eq!(output(src), "A 1\n[B, A 2]\n");
}

#[test]
fn golden_types_of_modules() {
    let src = format!(
        "{COMPONENT}{}",
        "geo := { Shape ::= Circle Float | Sq Float; Pt :: { x: Int }; mk n := { x := n } }
circle := geo.Circle 1.0
r s := case s of | geo.Circle r => r | geo.Sq r => r
c := make 1
state := c.state
stepped (c: Component) := { ..c; state := c.step c.state }
leaked (c: Component) := c.state
either (b: Bool) := if b then make 1 else make 2
wrap (c: Component) := { State :: c.State; first := c.state }
Q :: { Queue: Type -> Type; empty: Queue 'T }
q :> Q = { Queue :: List; empty = [] }
known: Q = { Queue :: List; empty = [] }
again := { Mine :: q.Queue; e := q.empty }
exact: { Pair A B :: B * A; Queue T :: List T; one: Pair Int String } = { Pair A B :: B * A; Queue :: List; one = (\"a\", 1) }
"
    );
    let mut db = InMemoryDb::new();
    let id = db.add_file("module_types.milo", src);
    let types = milo_driver::infer_types(&db, id).unwrap_or_else(|d| panic!("{}", render_diagnostics(&db, &d)));
    let shown: String = types.iter().map(|b| format!("{} : {}\n", b.name, b.ty)).collect();
    assert_golden("types_module_types.golden", &shown);
}

#[test]
fn hovering_shows_the_path_of_an_abstract_type() {
    let src = "S :: { T: Type; new: Int -> T }\nm :> S = { T :: Int; new n = n }\nf (x: m.T) := x\n";
    let mut db = InMemoryDb::new();
    let id = db.add_file("t.milo", src);
    let at = src.find("x\n").unwrap() as u32;
    let found = type_at(&db, id, at).expect("a type here");
    assert_eq!(found.ty, "m.T");
}

#[test]
fn golden_ir_module_types() {
    let src = r#"geo := { Shape ::= Circle Float | Dot; Pt :: { x: Int }; mk n := Circle n }
named: { Pt: Type; Dot :: geo.Dot } = geo
f (v: Any) := case v of
    | geo.Circle r => r
    | (p: geo.Pt) => 1.0
    | named.Dot => 0.0
    | _ => 2.0
"#;
    let mut db = InMemoryDb::new();
    let id = db.add_file("module_types.milo", src);
    let compiled = compile_file(&db, id);
    assert!(compiled.diagnostics.is_empty(), "{}", render_diagnostics(&db, &compiled.diagnostics));
    assert_golden("ir_module_types.golden", &compiled.program.unwrap().dump());
}

/// Nothing before the function mentions a type that is hidden.
#[test]
fn the_first_function_that_opens_a_module_keeps_its_types() {
    for src in [
        "W :: { S: Type; s: S; out: S -> Int }\nf (w: W) s := w.out s\n",
        "f (w: { S: Type; s: S; out: S -> Int }) s := w.out s\n",
        "f s := (w :> { S: Type; out: S -> Int } = { S :: Int; out n = n }; w.out s)\n",
    ] {
        let text = diagnostics("t.milo", src);
        assert!(text.contains("$escapingType"), "{src}: {text}");
    }
}

/// What `milo-hir` and the lifting pass reject, before types.
#[test]
fn golden_local_constructor_diagnostics() {
    let src = "f () := (S ::= A | B; A)
g x := { T ::= C Int; v := C x }
p := { T :: Int; T :: String }
q := { A ::= B; B Int }
";
    assert_golden("diag_local_constructors.golden", &diagnostics("local_constructors.milo", src));
}

#[test]
fn golden_type_path_diagnostics() {
    let src = "geo := {
    Shape ::= Circle Float | Sq Float
    Pt :: { x: Int }

    @private
    Hidden :: Int
    inner := { Deep ::= D Int | E }

    @private
    Secret ::= Key Int
}
p: geo.Pt = { x = 1 }
s: geo.Shape = geo.Sq 1.0
a: geo.Shap = 1
b: geo.shape = 1
c: geoo.Shape = 1
d: geo.iner.Deep = 1
e: p.Pt = 1
f: geo.mk.T = 1
g: geo.Hidden = 1
h (geo.Circl n) := n
i (geoo.Circle n) := n
j (p.Circle n) := n
k := geo.Squ 1.0
l := case s of | geo.Circle _ => 1
n: geo.Shape Int = s
number := 1
o: number.T = 1
q x (y: x.T) := y
r := s is geo.Pt
t (x: geo.Secret) := x
u (geo.Key n) := n
v := geo.Key 1
";
    let arity = "geo := { Shape ::= Circle Float | Sq Float }
other: { Shape :: geo.Shape; Circle :: geo.Circle; mk: Float -> Shape }
other = { ..geo; mk n = geo.Sq n }
a (s: geo.Shape) := case s of | geo.Circle => 1 | _ => 2
";
    // This path is only known with types.
    let through_signature = "geo := { Shape ::= Circle Float | Sq Float }
other: { Shape :: geo.Shape; Circle :: geo.Circle }
other = geo
a (s: geo.Shape) := case s of | other.Circle a b => 1 | _ => 2
b (s: geo.Shape) := case s of | other.Circle => 1 | _ => 2
c (s: geo.Shape) := case s of | other.Shape => 1
";
    let all = [
        diagnostics("type_paths.milo", src),
        diagnostics("path_arity.milo", arity),
        diagnostics("through_signature.milo", through_signature),
    ];
    assert_golden("diag_type_paths.golden", &all.join("\n"));
}

#[test]
fn golden_signature_type_diagnostics() {
    let src = "A :: { T: Int }
B :: { T: Type; T: Type }
C :: { D :: E; E :: D }
D :: { T?: Type }
S :: { T: Type; F: Type -> Type; new: Int -> T; get: T -> Int }
a: S = { T :: Int; new n = n; get n = n }
b: S = { T :: Int; F :: List; new n = \"s\"; get n = n }
c: S = { T :: Int; F :: Int; new n = n; get n = n }
d: S = {
    @private
    T :: Int
    F :: List
    new n = n
    get n = n
}
e: S & { T :: String } = { T :: Int; F :: List; new n = n; get n = n }
f: S & { T :: String } & { T :: Int } = { T :: Int; F :: List; new n = n; get n = n }
g (x: { T: Type; v: T }) := x
h := g { v = 1 }
i := g { T :: String; v = 1 }
known := { T :: Int; v := 1 }
j (x: { T :: String }) := x
k := j known
l := j { v := 1 }
m := j { ..{ v := 1 } }
";
    assert_golden("diag_signature_types.golden", &diagnostics("signature_types.milo", src));
}

#[test]
fn golden_signature_type_parameter_diagnostics() {
    let syntax = "A :: { Queue T: Type }
B :: { Map K V?: Type }
C :: { Queue T ::= Empty | Full T; x: Int }
D :: {
    Shape ::= Circle Float
        | Dot
    x: Int
}
";
    let src = "A :: { Queue T T :: List T }
B :: { Queue T :: List T; a: Queue; b: Queue Int Int }
C :: { Queue T :: Queue T; a: Queue Int }
D :: { Ap (F: Type -> Type) :: F Int }
E :: { Queue T :: List U }
S :: { Queue T :: List T; empty: Queue 'T }
a: S = { Queue T :: Option T; empty = None }
b: S = { Queue :: Int; empty = [] }
c: S = { empty = [] }
Pair A A :: A * A
Or A A ::= Left A
";
    let all = [diagnostics("syntax.milo", syntax), diagnostics("type_parameters.milo", src)];
    assert_golden("diag_signature_type_parameters.golden", &all.join("\n"));
}

#[test]
fn golden_sealing_diagnostics() {
    let src = "CounterSig :: { Counter: Type; new: Int -> Counter; value: Counter -> Int }
counter :> CounterSig = { Counter :: { count: Int }; new n = { count := n }; value c = c.count }
c := counter.new 5
a := c.count
b := counter.value { count := 5 }
d := counter.value 5
e := c + 1
f: Int = counter.new 1
g: counter.Couner = c
h := counter.helper 1
i := c 1
j (v: Any) := v is counter.Counter
k := case c of | { count } => count | _ => 0
fresh () :> CounterSig = { Counter :: Int; new n = n; value n = n }
one := fresh ()
two := fresh ()
l := one.value (two.new 1)
m :> Int = 3
n := (3 :> Int)
o := (counter :> { Counter: Type; reset: Counter })
Stack :: { Stack: Type; push: (Stack, Int) -> Stack }
stack :> Stack = { Stack ::= Empty | Push Int Stack; push s n = Push n s }
p := stack.Empty
q (stack.Push n _) := n
r: List counter.Counter = [1]
s := (fresh ()).value ((fresh ()).new 1)
t := stack.Stack 1
";
    assert_golden("diag_sealing.golden", &diagnostics("sealing.milo", src));
}

#[test]
fn golden_escaping_type_diagnostics() {
    let src = format!(
        "{COMPONENT}{}",
        "a (c: Component) (s: Int) := c.step s
b (c: Component) s := c.step s
c (c: Component) (d: Component) := c.out d.state
d (c: Component) (s: c.State) := c.step s
e (c: Component) := \\s => c.out s
f (c: Component) := { get () := c.state; eat s := c.out s }
g := \\(c: Component) => c.out
h x := (c := make 1; c.out x)
leak (c: Component) := c.state
i := (make 1).out (leak (make 1))
j: List Component = [{ State :: Int; state := 1 }]
"
    );
    assert_golden("diag_escaping_types.golden", &diagnostics("escaping_types.milo", &src));
}

#[test]
fn golden_kind_diagnostics() {
    let src = "Functor (F: Type -> Type) :: { map: (F 'A, 'A -> 'B) -> F 'B }
A F :: { x: F Int }
B (F: Int) :: { x: Int }
C (F: Type -> Type) ::= C (F Int)
a (x: Functor Int) := x
b (x: Functor (List Int)) := x
c (x: Functor Result) := x
d (x: Functor Lits) := x
e (x: Functor List Int) := x
f (x: List) := x
Stack :: List
g (x: Stack) := x
h: Functor List = { map xs f = xs }
Node (P: Type -> Type) :: { value: Int; next: P (Node P) }
Left (P: Type -> Type) :: { right: P (Right P) }
Right (P: Type -> Type) :: { left: P (Left P) }
i (x: Node List) := x.next
";
    assert_golden("diag_kinds.golden", &diagnostics("kinds.milo", src));
}

#[test]
fn golden_spread_type_diagnostics() {
    let src = "a := { T :: Int; x := 1 }
b := { T :: String; y := 1 }
c := { T :: Int; z := 1 }
d := { ..a; ..b }
same := { ..a; ..c }
picked := { ..a; ..b; T :: b.T }
e: picked.T = 1
";
    assert_golden("diag_spread_types.golden", &diagnostics("spread_types.milo", src));
}
