use milo_driver::{parse_file, render_diagnostics, InMemoryDb};
use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn collect_milo_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if !dir.exists() {
        return;
    }
    let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_milo_files(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("milo") {
            out.push(path);
        }
    }
}

/// Every Core v0 `.milo` file in `examples/`, `std/`, and `site/` must parse with zero errors.
/// (`examples/json.milo` and `examples/rc.milo` are exploratory personal sketches, excluded here.)
#[test]
fn parses_entire_core_v0_corpus() {
    let root = repo_root();
    let mut files = vec![
        root.join("examples/fizzbuzz.milo"),
        root.join("examples/vm_test.milo"),
        root.join("examples/m1_showcase.milo"),
    ];
    collect_milo_files(&root.join("std"), &mut files);
    collect_milo_files(&root.join("site"), &mut files);

    assert!(files.len() >= 22, "expected at least 22 corpus files, found {}", files.len());

    let mut failures = Vec::new();
    for path in &files {
        let rel = path.strip_prefix(&root).unwrap().display().to_string();
        let src = fs::read_to_string(path).unwrap();
        let mut db = InMemoryDb::new();
        let id = db.add_file(&rel, src);
        let res = parse_file(&db, id);
        if !res.diagnostics.is_empty() {
            failures.push(format!(
                "=== {} ===\n{}",
                rel,
                render_diagnostics(&db, &res.diagnostics)
            ));
        }
    }

    if !failures.is_empty() {
        panic!(
            "{} corpus file(s) failed to parse:\n\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
}
