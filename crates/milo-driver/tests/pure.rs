//! `milo dump pure-ir`: pure functions, pure parts of others, and the values that they had.

use milo_driver::{compile_file, pure_as_json, values_seen, EffectsOf, InMemoryDb, Passes};
use milo_ir::{BlockId, CaptureSource, FnId, IrExpr, IrExprKind, IrProgram, IrStmt};
use milo_vm::watch::Call;
use milo_vm::{BufferedIo, Vm};
use std::fs;

fn compiled(name: &str, src: &str) -> Option<IrProgram> {
    let mut db = InMemoryDb::new();
    let file = db.add_file(name, src);
    compile_file(&db, file).program
}

/// The lines for the functions of `src`, without the ones of the prelude.
fn dump(src: &str) -> Vec<String> {
    let program = compiled("test.milo", src).unwrap_or_else(|| panic!("{src}\ndoesn't compile"));
    pure_as_json(program, &Passes::default(), false).lines().skip(1).map(str::to_string).collect()
}

fn line<'a>(lines: &'a [String], name: &str) -> &'a str {
    let name = format!("\"name\":\"{name}\"");
    lines.iter().find(|l| l.contains(&name)).unwrap_or_else(|| panic!("no {name} in {lines:#?}"))
}

/// The expression that makes `c` again. What a closure has comes from locals.
fn again(c: &Call) -> IrExpr {
    let at = |k: IrExprKind| k.at(Default::default());
    let store = |(slot, v): (u16, &IrExpr)| IrStmt::StoreLocal { slot, value: v.clone() };
    let callee = at(IrExprKind::MakeClosure {
        fn_id: FnId(c.function as u32),
        captures: (0..c.captures.len()).map(|i| CaptureSource::Local(i as u16)).collect(),
    });
    let call = at(IrExprKind::Call { callee: Box::new(callee), args: c.args.clone(), is_tail: false });
    at(IrExprKind::Block { id: BlockId(u32::MAX), stmts: (0..).zip(&c.captures).map(store).collect(), result: Box::new(call) })
}

fn output(program: &IrProgram) -> (String, Result<String, String>) {
    let mut io = BufferedIo::default();
    let result = Vm::compile(program).run_main(&mut io);
    (io.out, result.map(|v| v.to_string()).map_err(|e| e.message))
}

/// Everything that is said about a program is true: its parts do what the whole did, and each
/// function gives the same for the same arguments, whenever it is called.
#[test]
fn calls_can_be_made_again() {
    calls_are_true(Passes::default());
}

#[test]
fn calls_can_be_made_again_without_passes() {
    calls_are_true(Passes::without("all").unwrap());
}

fn calls_are_true(passes: Passes) {
    let mut checked = 0;
    for entry in fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/programs")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "milo") {
            continue;
        }
        // One that imports others isn't for this test.
        let Some(mut program) = compiled("test.milo", &fs::read_to_string(&path).unwrap()) else { continue };
        milo_opt::optimize(&mut program, &passes);
        let whole = output(&program);
        milo_opt::split(&mut program);
        milo_opt::check(&program).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(output(&program), whole, "{}", path.display());

        let effects = EffectsOf::new(&program);
        let mut vm = Vm::compile(&program);
        vm.initialize(&mut BufferedIo::default()).unwrap();
        for c in values_seen(&program, |id| effects.function(id).is_pure()) {
            let name = &program.functions[c.function].name;
            let mut io = BufferedIo::default();
            let got = vm.eval_expr(&again(&c), &mut io).map(|v| v.to_string()).map_err(|e| e.message);
            let result = c.result.clone().map(|v| vm.eval_expr(&v, &mut io).unwrap().to_string());
            assert_eq!(got, result, "{}: {name}", path.display());
            assert!(io.out.is_empty() && io.err.is_empty(), "{}: {name} writes", path.display());
            checked += 1;
        }
    }
    assert!(checked > 1000, "only {checked} calls were checked");
}

#[test]
fn functions_with_the_values_that_they_had() {
    let lines = dump("sum xs acc := case xs of\n  | [] => acc\n  | [x, ..rest] => sum rest (acc + x)\n@expect = 5\nfive := sum [2, 3] 0\nsay x := println (sum [x] 1)\nmain () := say 4\n");
    let sum = line(&lines, "sum");
    // The calls that ended first are first. All of them ended with the same result.
    assert!(sum.contains(r#""effects":["may stop","may not end"]"#), "{sum}");
    assert!(sum.contains(r#"{"args":[["MakeCtor",0,[]],["Int",5]],"captures":[],"result":["Int",5]}"#), "{sum}");
    assert!(sum.contains(r#"{"args":[["List",[["Int",2],["Int",3]],["MakeCtor",0,[]]],["Int",0]],"captures":[],"result":["Int",5]}"#), "{sum}");
    // Also what only `main ()` calls, which writes.
    assert!(sum.contains(r#""args":[["List",[["Int",4]],["MakeCtor",0,[]]],["Int",1]]"#), "{sum}");
    assert!(!lines.iter().any(|l| l.contains(r#""name":"main""#)), "{lines:#?}");
}

#[test]
fn pure_parts_of_functions_that_write() {
    let lines = dump("main () := (\n    (a, b) := (6, [1]);\n    for n in 1..=2 => (\n        println \"start\";\n        println (show (n * n + a));\n        add := \\y => y + n + a;\n        println (show (add 1, b))\n    )\n)\n");
    let parts: Vec<&String> = lines.iter().filter(|l| l.contains(r#""part_of":"main""#)).collect();
    let square = parts.iter().find(|l| l.contains("Mul")).unwrap_or_else(|| panic!("{lines:#?}"));
    assert!(square.contains(r#""result":["String","7"]"#) && square.contains(r#""result":["String","10"]"#), "{square}");
    // A string that is only written isn't a part.
    assert!(!lines.iter().any(|l| l.contains("start")), "{lines:#?}");
}

#[test]
fn calls_that_stop_the_program() {
    let lines = dump("inverse n := if n == 0 then panic \"no inverse\" else (if n > 9 then inverse (n - 10) else 100 / n)\n@test\nstops () := inverse 20 == 1\nmain () := println (inverse 5)\n");
    let f = line(&lines, "inverse");
    assert!(f.contains(r#"{"args":[["Int",20]],"captures":[],"error":"panic: no inverse"}"#), "{f}");
    assert!(f.contains(r#"{"args":[["Int",5]],"captures":[],"result":["Int",20]}"#), "{f}");

    // Too many calls is about where a function is called, not about its arguments.
    let lines = dump("deep n := if n == 0 then 0 else 1 + deep (n - 1)\nmain () := println (deep 2_000_000)\n");
    assert!(!line(&lines, "deep").contains("error"), "{}", line(&lines, "deep"));
}

/// A loop has too many calls to keep them all, and some values are too large.
#[test]
fn only_some_of_many_calls() {
    let lines = dump("count n acc := if n == 0 then acc else count (n - 1) (acc + n)\nlast xs k := case xs of\n  | [] => k\n  | [x, ..rest] => last rest x\nbuild n acc := if n == 0 then acc else build (n - 1) [n, ..acc]\nmain () := println (show (count 100_000 0 + last (build 1000 []) 0))\n");
    let calls = line(&lines, "count").matches("\"args\"").count();
    assert!((17..40).contains(&calls), "{calls}");
    assert!(lines.iter().all(|l| l.len() < 200_000));
    // The first calls had the whole list, so only later ones are there.
    let last = line(&lines, "last");
    assert!(last.contains(r#""result":["Int",1000]"#) && !last.contains(r#"["Int",1],["Int",2]"#), "{last}");
}

/// How long a call takes isn't the same every time, but everything else is.
#[test]
fn functions_with_what_they_cost() {
    let src = "area w h := w * h + 1\nshifted n := (add := \\y => y + n; add)\nmain () := (\n    println (show (area 3 4));\n    println (show ((shifted 1) 2))\n)\n";
    let program = compiled("test.milo", src).unwrap();
    let lines: Vec<String> = pure_as_json(program, &Passes::without("all").unwrap(), true).lines().skip(1).map(str::to_string).collect();
    let area = line(&lines, "area");
    assert!(area.contains(r#""bytecode":{"Add":1,"Mul":1,"Return":1},"machine_code":"#), "{area}");
    let time = area.split("\"ns\":").nth(1).and_then(|s| s.split('}').next()).unwrap();
    assert!(time.parse::<f64>().is_ok_and(|ns| (0.0..1e6).contains(&ns)), "{area}");
    // Making a closure would be a part of the time, so there is none.
    assert!(lines.iter().any(|l| l.contains(r#""captures":[["Int",1]],"result":["Int",3],"ns":null"#)), "{lines:#?}");
}
