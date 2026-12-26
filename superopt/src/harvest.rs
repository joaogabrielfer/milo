//! Training data from real programs: the code of every region, what it was given while the program
//! ran, what it answered, and how often. And pairs of the same code before and after the
//! compiler's own passes.

use crate::regions::{find, inside, pair, show, watch, Pair, Region, Types};
use milo_ir::IrProgram;
use milo_vm::{RuntimeIo, Vm};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

/// How many different inputs to keep for a region.
const SAMPLES: usize = 32;

#[derive(Default, Clone)]
struct Seen {
    runs: u64,
    /// Each is the arguments, and then the answer.
    samples: Vec<Vec<Value>>,
    /// The smallest and the largest of each argument that is a number.
    ranges: Vec<Option<(i64, i64)>>,
}

/// Gets what `watch` writes. The program's own output goes nowhere.
struct Watcher {
    seen: Vec<Seen>,
    until: Instant,
    random: u64,
}

/// Starts the lines of `watch`, so that they aren't taken for the program's own.
pub const MARK: char = '\u{1}';

impl Watcher {
    fn note(&mut self, text: &str) {
        let Some(line) = text.strip_prefix(MARK) else { return };
        let mut parts = line.trim_end_matches('\n').split(MARK);
        let id: usize = parts.next().and_then(|n| n.parse().ok()).expect("written by `watch`");
        let values: Vec<Value> = parts.map(value).collect();
        let s = &mut self.seen[id];
        s.runs += 1;
        s.ranges.resize(values.len() - 1, None);
        for (r, v) in s.ranges.iter_mut().zip(&values) {
            if let Some(n) = v.as_i64() {
                *r = Some(r.map_or((n, n), |(a, b)| (a.min(n), b.max(n))));
            }
        }
        self.random = self.random.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        if !s.samples.contains(&values) {
            let at = (self.random >> 33) % s.runs;
            if s.samples.len() < SAMPLES {
                s.samples.push(values);
            } else if (at as usize) < SAMPLES {
                s.samples[at as usize] = values;
            }
        }
        if self.random >> 54 == 0 && Instant::now() > self.until {
            resume_unwind(Box::new(()));
        }
    }
}

impl RuntimeIo for Watcher {
    fn write_out(&mut self, _: &str) -> std::io::Result<()> {
        Ok(())
    }

    fn write_err(&mut self, text: &str) -> std::io::Result<()> {
        self.note(text);
        Ok(())
    }

    fn read_line(&mut self) -> std::io::Result<Option<String>> {
        Ok(None)
    }

    fn args(&self) -> Vec<String> {
        Vec::new()
    }

    fn now(&self) -> i64 {
        0
    }

    fn entropy(&mut self) -> i64 {
        0
    }
}

/// What `show` writes, as JSON: numbers, booleans, `[a, b]` for a pair, and `null` or `{"some": x}`.
fn value(text: &str) -> Value {
    fn go<'a>(t: &'a str) -> (Value, &'a str) {
        let t = t.trim_start();
        if let Some(t) = t.strip_prefix('(') {
            let (a, t) = go(t);
            let Some(t) = t.trim_start().strip_prefix(',') else { return (a, t.trim_start().strip_prefix(')').unwrap_or(t)) };
            let (b, t) = go(t);
            return (json!([a, b]), t.trim_start().strip_prefix(')').unwrap_or(t));
        }
        if let Some(t) = t.strip_prefix("Some") {
            let (a, t) = go(t);
            return (json!({ "some": a }), t);
        }
        let end = t.find([',', ')', ' ']).unwrap_or(t.len());
        let v = match &t[..end] {
            "None" => Value::Null,
            "True" => json!(true),
            "False" => json!(false),
            n => n.parse::<i64>().map_or_else(|_| json!(n), |n| json!(n)),
        };
        (v, &t[end..])
    }
    go(text).0
}

#[derive(Default)]
pub struct Harvest {
    functions: HashMap<Vec<u8>, (Value, Vec<String>, u64)>,
    order: Vec<Vec<u8>>,
    pub pairs: Vec<Value>,
}

impl Harvest {
    fn add(&mut self, program: &str, r: &Region, seen: &Seen, stage: &str) {
        let key = r.lowered.core_tokens.clone();
        let make = || {
            json!({
                "milo_fn": r.milo, "core_tokens": r.lowered.core_tokens, "type_tokens": r.lowered.type_tokens,
                "show": show(&r.milo.body), "stage": stage,
                "ranges": seen.ranges, "samples": seen.samples,
            })
        };
        if let Some((entry, programs, runs)) = self.functions.get_mut(&key) {
            // The code and its samples go together: names and constants can differ between two
            // places with the same tokens.
            if *runs == 0 && seen.runs > 0 {
                *entry = make();
            }
            *runs += seen.runs;
            if !programs.iter().any(|p| p == program) {
                programs.push(program.to_string());
            }
            return;
        }
        self.order.push(key.clone());
        self.functions.insert(key, (make(), vec![program.to_string()], seen.runs));
    }

    /// `raw` is the program before any pass, and `program` after them.
    pub fn read(&mut self, name: &str, raw: &IrProgram, program: &IrProgram, types: &Types, limit: Duration) {
        let regions = find(program, types);
        let watched = watch(program, types);
        let mut io = Watcher { seen: vec![Seen::default(); regions.len()], until: Instant::now() + limit, random: 1 };
        let mut vm = Vm::compile(&watched);
        let whole = catch_unwind(AssertUnwindSafe(|| vm.run_main(&mut io).is_ok()));
        for (r, s) in regions.iter().zip(&io.seen) {
            self.add(name, r, s, "after the passes");
        }
        let before = find(raw, types);
        for r in &before {
            self.add(name, r, &Seen::default(), "before the passes");
        }
        for r in inside(program, types) {
            self.add(name, &r, &Seen::default(), "inside of a larger one");
        }
        let pairs = pair(&before, &regions);
        println!(
            "{name}: {} parts, {} of them ran, {} times in all{}; {} pairs from the passes",
            regions.len(),
            io.seen.iter().filter(|s| s.runs > 0).count(),
            io.seen.iter().map(|s| s.runs).sum::<u64>(),
            if whole.is_err() { " (stopped by the time limit)" } else { "" },
            pairs.len()
        );
        self.pairs.extend(pairs.iter().filter(|p| p.exact).map(|p| entry(name, p)));
    }

    pub fn functions(&self) -> Vec<Value> {
        let mut all: Vec<_> = self.order.iter().map(|k| &self.functions[k]).collect();
        all.sort_by_key(|(_, _, runs)| std::cmp::Reverse(*runs));
        all.into_iter()
            .map(|(entry, programs, runs)| {
                let mut e = entry.clone();
                e["runs"] = json!(runs);
                e["programs"] = json!(programs);
                e
            })
            .collect()
    }
}

/// A pair, as JSON.
pub fn entry(program: &str, p: &Pair) -> Value {
    let a = p.before;
    json!({ "program": program, "before": a.lowered.core_tokens, "after": p.tokens, "type_tokens": a.lowered.type_tokens,
        "show_before": show(&a.milo.body), "show_after": p.show,
        "checked": if p.exact { "the same on 96 inputs, not proven" } else { "the same on 96 inputs, except where the first stops" } })
}
