//! The standard library: Milo files that the compiler has inside it (`docs/02`, "`std` and
//! Prelude").
//!
//! `std` is a name outside of every file, and `std.list` is an alias for `std/list.milo`. A program
//! loads the files that it names, and `link.rs` keeps what it uses of them.

use crate::span::FileId;

/// Each file, with its path in the repository. The ones that `std/std.milo` has are modules of `std`.
const FILES: &[(&str, &str)] = &[
    ("std/atom.milo", include_str!("../../../std/atom.milo")),
    ("std/clock.milo", include_str!("../../../std/clock.milo")),
    ("std/css.milo", include_str!("../../../std/css.milo")),
    ("std/float.milo", include_str!("../../../std/float.milo")),
    ("std/html.milo", include_str!("../../../std/html.milo")),
    ("std/int.milo", include_str!("../../../std/int.milo")),
    ("std/io.milo", include_str!("../../../std/io.milo")),
    ("std/list.milo", include_str!("../../../std/list.milo")),
    ("std/log.milo", include_str!("../../../std/log.milo")),
    ("std/math.milo", include_str!("../../../std/math.milo")),
    ("std/option.milo", include_str!("../../../std/option.milo")),
    ("std/queue/impl/banker.milo", include_str!("../../../std/queue/impl/banker.milo")),
    ("std/queue/impl/two_lists.milo", include_str!("../../../std/queue/impl/two_lists.milo")),
    ("std/queue/queue.milo", include_str!("../../../std/queue/queue.milo")),
    ("std/random.milo", include_str!("../../../std/random.milo")),
    ("std/range.milo", include_str!("../../../std/range.milo")),
    ("std/sequence.milo", include_str!("../../../std/sequence.milo")),
    ("std/string.milo", include_str!("../../../std/string.milo")),
];

/// The modules that are only drafts, or planned.
const PLANNED: &[&str] = &[
    "fs", "inspect", "json", "memory", "milo", "repl", "show", "slot", "trace", "web",
];

/// The id of the first file.
const FIRST: u32 = u32::MAX - 1000;

fn index(file: FileId) -> Option<usize> {
    let i = file.0.checked_sub(FIRST)? as usize;
    (i < FILES.len()).then_some(i)
}

pub fn is_std(file: FileId) -> bool {
    index(file).is_some()
}

/// The path and the text of a file of the standard library.
pub fn std_file(file: FileId) -> Option<(&'static str, &'static str)> {
    index(file).map(|i| FILES[i])
}

/// The file of the standard library with this path.
pub fn find_std(path: &str) -> Option<FileId> {
    FILES.iter().position(|(p, _)| *p == path).map(|i| FileId(FIRST + i as u32))
}

/// The file that `std.name` is.
pub fn std_module(name: &str) -> Option<FileId> {
    find_std(&format!("std/{name}.milo")).or_else(|| find_std(&format!("std/{name}/{name}.milo")))
}

/// The names of the modules of `std`.
pub fn std_modules() -> impl Iterator<Item = &'static str> {
    FILES.iter().filter_map(|(path, _)| {
        let name = path.rsplit('/').next()?.strip_suffix(".milo")?;
        std_module(name).and_then(std_file).filter(|(p, _)| p == path).map(|_| name)
    })
}

/// Whether `std.name` will be there.
pub(crate) fn is_planned(name: &str) -> bool {
    PLANNED.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{Def, DefLhs, ExprKind, ItemKind};

    #[test]
    fn the_root_has_the_same_modules() {
        let root = crate::parse(FileId(0), include_str!("../../../std/std.milo"));
        assert!(root.diagnostics.is_empty(), "{:?}", root.diagnostics);
        let mut written: Vec<(String, String)> = Vec::new();
        for item in &root.file.items {
            let ItemKind::Def(Def { lhs: DefLhs::Name(id), body, .. }) = &item.kind else { continue };
            let ExprKind::Import(path) = &body.kind else { continue };
            written.push((id.name.clone(), path.replace("./", "std/")));
        }
        let mut here: Vec<(String, String)> = std_modules().map(|n| (n.into(), std_file(std_module(n).unwrap()).unwrap().0.into())).collect();
        written.sort();
        here.sort();
        assert_eq!(written, here);
        assert!(std_modules().all(|n| !is_planned(n)));
    }

    #[test]
    fn files_are_found_by_their_paths() {
        let queue = std_module("queue").unwrap();
        assert_eq!(std_file(queue).unwrap().0, "std/queue/queue.milo");
        assert!(is_std(queue) && !is_std(FileId(0)) && !is_std(crate::PRELUDE_FILE));
        assert_eq!(std_module("banker"), None);
        assert_eq!(std_module("prelude"), None);
    }
}
