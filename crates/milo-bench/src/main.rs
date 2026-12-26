//! How long Milo takes: to check and compile programs, and to run them.
//!
//! `cargo run --release -p milo-bench` measures everything and compares it with
//! `bench/baseline.tsv`. See `bench/README.md`.
//!
//! Each program runs in a process of its own with a limit on time and memory, so one that goes
//! wrong is a line in the table and not the end of the machine.

use milo_driver::{compile_stages, render_diagnostics, InMemoryDb};
use milo_native::Native;
use milo_opt::Passes;
use milo_vm::{BufferedIo, RuntimeError, Value, Vm};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use std::{env, fs};

const SECONDS: u32 = 120;
const KILOBYTES: u32 = 4_000_000;
/// A difference smaller than this is noise.
const NOISE: f64 = 0.10;

/// The benchmarks of the compiler: a name, the source, and which part of it each is about.
fn compile_benchmarks(root: &Path) -> Vec<(String, String)> {
    let unit = fs::read_to_string(root.join("compile/unit.milo")).expect("bench/compile/unit.milo");
    let copies = |n: usize| {
        let mut src = String::from("total0 n := n\n");
        for i in 1..=n {
            src.push_str(&unit.replace("@i", &i.to_string()).replace("@p", &(i - 1).to_string()));
        }
        src.push_str(&format!("main () := report{n} ()\n"));
        src
    };
    let list = |n: usize| {
        let items: Vec<String> = (0..n).map(|i| format!("    ({i}, \"item {i}\"),\n")).collect();
        format!("table := [\n{}]\nmain () := ()\n", items.concat())
    };
    vec![
        // Twice the size should take twice the time.
        ("file-2k-lines".into(), copies(25)),
        ("file-8k-lines".into(), copies(100)),
        ("interpreter".into(), fs::read_to_string(root.join("programs/cases.milo")).expect("cases.milo")),
        ("table".into(), list(1_000)),
    ]
}

/// Times by stage, the smallest of several runs of each.
type Times = BTreeMap<String, Duration>;

/// Repeats `measure` for a while. The load of the machine only ever makes a run slower.
fn smallest(mut measure: impl FnMut() -> Vec<(&'static str, Duration)>) -> Times {
    let mut best = Times::new();
    let start = Instant::now();
    for round in 0.. {
        if round >= 3 && (start.elapsed() > Duration::from_millis(1500) || round >= 30) {
            break;
        }
        for (stage, time) in measure() {
            best.entry(stage.to_string()).and_modify(|t| *t = time.min(*t)).or_insert(time);
        }
    }
    best
}

fn compile(name: &str, src: &str) -> (Vec<(&'static str, Duration)>, Vm, Native) {
    let mut db = InMemoryDb::new();
    let id = db.add_file(name, src);
    let (out, mut stages) = compile_stages(&db, id);
    let mut program = out.program.unwrap_or_else(|| panic!("{}", render_diagnostics(&db, &out.diagnostics)));
    let start = Instant::now();
    milo_opt::optimize(&mut program, &Passes::default());
    stages.push(("optimize", start.elapsed()));
    let start = Instant::now();
    let vm = Vm::compile(&program);
    stages.push(("bytecode", start.elapsed()));
    let start = Instant::now();
    let native = Native::compile(&program);
    stages.push(("native", start.elapsed()));
    (stages, vm, native)
}

/// Runs one benchmark in this process and prints its times.
fn measure(root: &Path, name: &str) {
    let times = match name.strip_prefix("compile/") {
        Some(name) => {
            let (_, src) = compile_benchmarks(root).into_iter().find(|(n, _)| n == name).expect("a benchmark");
            smallest(|| compile(name, &src).0)
        }
        None => {
            let path = root.join(format!("{name}.milo").replace("run/", "programs/"));
            let src = fs::read_to_string(&path).expect("a program");
            let expected = src.lines().find_map(|l| l.strip_prefix("// prints: ")).expect("a line `// prints: …`");
            smallest(|| {
                let (_, mut vm, mut native) = compile(name, &src);
                let time = |run: &mut dyn FnMut(&mut BufferedIo) -> Result<Value, RuntimeError>| {
                    let mut io = BufferedIo::default();
                    let start = Instant::now();
                    let result = run(&mut io);
                    let time = start.elapsed();
                    assert!(result.is_ok(), "{result:?}");
                    assert_eq!(io.out.trim_end(), expected, "wrong output");
                    time
                };
                vec![("run", time(&mut |io| vm.run_main(io))), ("native", time(&mut |io| native.run_main(io)))]
            })
        }
    };
    for (stage, time) in times {
        println!("{name}\t{stage}\t{}", time.as_nanos() / 1000);
    }
}

fn names(root: &Path) -> Vec<String> {
    let mut programs: Vec<String> = fs::read_dir(root.join("programs"))
        .expect("bench/programs")
        .filter_map(|f| Some(f.ok()?.path().file_stem()?.to_str()?.to_string()))
        .map(|n| format!("run/{n}"))
        .collect();
    programs.sort();
    programs.extend(compile_benchmarks(root).into_iter().map(|(n, _)| format!("compile/{n}")));
    programs
}

/// Lines of `name`, `stage` and microseconds.
fn read_times(text: &str) -> BTreeMap<(String, String), f64> {
    let line = |l: &str| {
        let mut parts = l.split('\t');
        Some(((parts.next()?.to_string(), parts.next()?.to_string()), parts.next()?.parse().ok()?))
    };
    text.lines().filter_map(line).collect()
}

fn milliseconds(us: f64) -> String {
    if us < 10_000.0 { format!("{:.2} ms", us / 1000.0) } else { format!("{:.0} ms", us / 1000.0) }
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../bench");
    let args: Vec<String> = env::args().skip(1).collect();
    if let [flag, name] = &args[..] {
        if flag == "--one" {
            return measure(&root, name);
        }
    }
    let save = args.iter().any(|a| a == "--save");
    let wanted: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    if let Some(unknown) = args.iter().find(|a| a.starts_with("--") && *a != "--save") {
        eprintln!("error: unknown option `{unknown}`\nusage: milo-bench [--save] [name…]");
        std::process::exit(2);
    }
    if cfg!(debug_assertions) {
        eprintln!("warning: this is a debug build; use `cargo run --release -p milo-bench`");
    }

    let baseline = root.join("baseline.tsv");
    let mut saved = read_times(&fs::read_to_string(&baseline).unwrap_or_default());
    let this = env::current_exe().expect("this program has a path");
    let mut failed = false;
    println!("{:<24} {:<10} {:>10} {:>10}", "", "", "now", "baseline");
    for name in names(&root) {
        if !wanted.is_empty() && !wanted.iter().any(|w| name.contains(w.as_str())) {
            continue;
        }
        let limits = format!("ulimit -v {KILOBYTES}; ulimit -c 0; ulimit -t {SECONDS}; exec \"$0\" --one \"$1\"");
        let out = Command::new("sh").arg("-c").arg(limits).arg(&this).arg(&name).output().expect("`sh` runs");
        if !out.status.success() {
            failed = true;
            println!("{name:<24} FAILED ({})", out.status);
            eprintln!("{}", String::from_utf8_lossy(&out.stderr).trim_end());
            continue;
        }
        let times = read_times(&String::from_utf8_lossy(&out.stdout));
        // The VM doesn't need machine code.
        let total: f64 = times.iter().filter(|((_, stage), _)| stage != "native").map(|(_, us)| us).sum();
        for ((name, stage), us) in &times {
            let before = saved.get(&(name.clone(), stage.clone())).copied();
            let ratio = before.map_or(1.0, |b| us / b);
            let change = match before {
                None => "new".to_string(),
                // Under a tenth of a millisecond, only the clock is measured.
                Some(b) if us.max(b) < 100.0 || (ratio - 1.0).abs() < NOISE => String::new(),
                Some(_) if ratio < 1.0 => format!("{:.2}x faster", 1.0 / ratio),
                Some(_) => format!("{ratio:.2}x SLOWER"),
            };
            let before = before.map_or("-".to_string(), milliseconds);
            println!("{name:<24} {stage:<10} {:>10} {before:>10}  {change}", milliseconds(*us));
        }
        // The two ways to run a program aren't parts of something.
        if name.starts_with("compile/") {
            println!("{name:<24} {:<10} {:>10}", "= total", milliseconds(total));
        }
        saved.extend(times);
    }
    if save && !failed {
        let lines: Vec<String> = saved.iter().map(|((n, s), us)| format!("{n}\t{s}\t{us}\n")).collect();
        fs::write(&baseline, lines.concat()).expect("bench/baseline.tsv can be written");
        println!("saved {}", baseline.display());
    }
    if failed {
        std::process::exit(1);
    }
}
