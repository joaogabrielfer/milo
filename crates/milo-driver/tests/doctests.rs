use milo_driver::{render_diagnostics, run_file, test_file, InMemoryDb, RunFailure};
use milo_vm::BufferedIo;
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

fn extract_milo_blocks(md: &str) -> Vec<(usize, String)> {
    let mut blocks = Vec::new();
    let mut in_block = false;
    let mut start_line = 0;
    let mut buf = String::new();

    for (idx, line) in md.lines().enumerate() {
        let trimmed = line.trim();
        if !in_block {
            if trimmed == "```milo" {
                in_block = true;
                start_line = idx + 2;
                buf.clear();
            }
        } else if trimmed == "```" {
            in_block = false;
            blocks.push((start_line, buf.clone()));
        } else {
            buf.push_str(line);
            buf.push('\n');
        }
    }
    blocks
}

/// Every ```milo block in `reference/*.md` is compiled, tested (`@expect`/`@test`), and executed!
#[test]
fn reference_doctests_pass() {
    let ref_dir = repo_root().join("reference");
    let mut md_files: Vec<_> = fs::read_dir(&ref_dir)
        .expect("reference/ directory must exist")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
        .collect();
    md_files.sort();

    let mut total_blocks = 0usize;
    let mut total_checks = 0usize;

    for md_path in md_files {
        let md = fs::read_to_string(&md_path).unwrap();
        let file_label = md_path
            .strip_prefix(repo_root())
            .unwrap()
            .display()
            .to_string();

        for (line_no, code) in extract_milo_blocks(&md) {
            total_blocks += 1;
            let name = format!("{file_label}:{line_no}");
            let mut db = InMemoryDb::new();
            let id = db.add_file(&name, code);

            let report = test_file(&db, id);
            if !report.diagnostics.is_empty() {
                panic!(
                    "doctest {name} failed to compile:\n{}",
                    render_diagnostics(&db, &report.diagnostics)
                );
            }
            for r in &report.results {
                total_checks += 1;
                if !r.passed {
                    panic!(
                        "doctest {name} failed `{}`: {}",
                        r.name,
                        r.detail.as_deref().unwrap_or("")
                    );
                }
            }

            let mut io = BufferedIo::default();
            if let Err(err) = run_file(&db, id, &mut io) {
                match err {
                    RunFailure::Compile(d) => panic!(
                        "doctest {name} compile error:\n{}",
                        render_diagnostics(&db, &d)
                    ),
                    RunFailure::Runtime(e) => panic!("doctest {name} runtime error: {e}"),
                }
            }
        }
    }

    assert!(total_blocks >= 8, "expected doctest blocks in reference/, found {total_blocks}");
    assert!(total_checks >= 15, "expected @expect/@test checks in reference/, found {total_checks}");
}
