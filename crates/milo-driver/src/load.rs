//! Finds the files that a program is made of (`docs/02`, "`import` and `use`").

use crate::{has_errors, without_expect_errors, SourceDb};
use milo_syntax::ast::File;
use milo_syntax::{find_std, parse, std_file, std_module, stem_of, Diagnostic, FileId, Source, Span};
use std::collections::{BTreeMap, HashMap};

pub(crate) struct Loaded {
    /// Each file after the ones that it imports, and the one that is run last.
    pub sources: Vec<Source>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Loads `root`, and every file that it leads to once.
pub(crate) fn load(db: &dyn SourceDb, root: File) -> Loaded {
    let id = root.span.file;
    let mut loader = Loader { db, loaded: HashMap::new(), open: Vec::new(), out: Loaded { sources: Vec::new(), diagnostics: Vec::new() } };
    loader.add(id, root);
    loader.out
}

/// The files that `file` imports, whether they are there or not.
pub fn imported_files(db: &dyn SourceDb, file: FileId) -> Vec<String> {
    let imports = parse(file, db.source(file)).file.imports;
    imports.iter().filter(|(path, _)| is_relative(path)).map(|(path, _)| beside(db.file_name(file), path)).collect()
}

struct Loader<'a> {
    db: &'a dyn SourceDb,
    /// Where each file is in `sources`. `None` if it has syntax errors.
    loaded: HashMap<FileId, Option<usize>>,
    /// The files that are being loaded, each imported by the one before.
    open: Vec<FileId>,
    out: Loaded,
}

impl Loader<'_> {
    fn name(&self, id: FileId) -> &str {
        std_file(id).map_or_else(|| self.db.file_name(id), |(path, _)| path)
    }

    fn source(&self, id: FileId) -> &str {
        std_file(id).map_or_else(|| self.db.source(id), |(_, text)| text)
    }

    fn add(&mut self, id: FileId, file: File) {
        self.open.push(id);
        let mut imports = HashMap::new();
        for (path, span) in &file.imports {
            if let Some(i) = self.import(path, *span) {
                imports.insert(path.clone(), i);
            }
        }
        let mut std = BTreeMap::new();
        for name in &file.std {
            // One that isn't there is reported where it is used, unless `std` is something else.
            let Some(id) = std_module(name).filter(|id| !self.open.contains(id)) else { continue };
            if let Some(i) = self.load(id) {
                std.insert(name.clone(), i);
            }
        }
        self.open.pop();
        self.loaded.insert(id, Some(self.out.sources.len()));
        let stem = stem_of(self.name(id));
        self.out.sources.push(Source { file, stem, imports, std });
    }

    fn import(&mut self, path: &str, span: Span) -> Option<usize> {
        let id = match self.find(path, span) {
            Ok(id) => id,
            Err(d) => {
                self.out.diagnostics.push(*d);
                return None;
            }
        };
        if let Some(start) = self.open.iter().position(|f| *f == id) {
            self.out.diagnostics.push(self.cycle(start, id, span));
            return None;
        }
        self.load(id)
    }

    /// Where the file is in `sources`.
    fn load(&mut self, id: FileId) -> Option<usize> {
        if let Some(done) = self.loaded.get(&id) {
            return *done;
        }
        let parsed = parse(id, self.source(id));
        let failed = has_errors(&parsed.diagnostics);
        self.out.diagnostics.extend(parsed.diagnostics);
        if failed {
            self.loaded.insert(id, None);
        } else {
            // Only the file that is run is tested.
            self.add(id, without_expect_errors(&parsed.file));
        }
        self.loaded[&id]
    }

    fn find(&self, path: &str, span: Span) -> Result<FileId, Box<Diagnostic>> {
        // Inside the quotes.
        let inside = Span { start: span.start + 1, end: span.end - 1, ..span };
        if !is_relative(path) {
            let d = Diagnostic::error("$invalidImportPath", "a path to a file starts with `./` or `../`", span)
                .with_label("relative to what?")
                .with_note("paths start at the directory of the file that has the `import`");
            let is_plain = !path.is_empty() && !path.starts_with('/');
            return Err(Box::new(if is_plain { d.with_suggestion(inside, format!("./{path}"), "for a file in the same directory") } else { d }));
        }
        let name = beside(self.name(span.file), path);
        let found = if std_file(span.file).is_some() { find_std(&name) } else { self.db.find(&name) };
        found.ok_or_else(|| {
            let d = Diagnostic::error("$fileNotFound", format!("there is no file `{name}`"), span).with_label("not found");
            let with_ending = format!("{path}.milo");
            Box::new(match self.db.find(&format!("{name}.milo")) {
                Some(_) => d.with_suggestion(inside, with_ending, "a path has the file's ending"),
                None => d,
            })
        })
    }

    fn cycle(&self, start: usize, id: FileId, span: Span) -> Diagnostic {
        let name = |f: &FileId| format!("`{}`", self.name(*f));
        let d = Diagnostic::error("$cyclicImport", format!("{} imports itself", name(&id)), span);
        let around = &self.open[start..];
        if around.len() == 1 {
            return d.with_label("this is the same file");
        }
        let steps: Vec<String> = around.iter().chain([&id]).map(name).collect();
        d.with_label("this file is still being loaded")
            .with_note(format!("each of these imports the next: {}", steps.join(", ")))
            .with_help("move what both need to a file that imports neither")
    }
}

fn is_relative(path: &str) -> bool {
    path.starts_with("./") || path.starts_with("../")
}

/// The file at `path`, which `file` imports.
fn beside(file: &str, path: &str) -> String {
    let dir = file.rfind('/').map_or("", |i| &file[..=i]);
    normal(&format!("{dir}{path}"))
}

/// A path without `.`, and with `..` only at the start.
pub(crate) fn normal(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let root = if path.starts_with('/') { "/" } else { "" };
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => drop(parts.pop()),
            // Nothing is above `/`.
            ".." if !root.is_empty() => {}
            _ => parts.push(part),
        }
    }
    format!("{root}{}", parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_start_at_the_file_that_has_them() {
        for (file, path, found) in [
            ("main.milo", "./a.milo", "a.milo"),
            ("src/main.milo", "./lib/a.milo", "src/lib/a.milo"),
            ("src/lib/a.milo", "../b.milo", "src/b.milo"),
            ("main.milo", "../../b.milo", "../../b.milo"),
            ("/home/main.milo", "../../../b.milo", "/b.milo"),
            ("./main.milo", ".//a/./b.milo", "a/b.milo"),
        ] {
            assert_eq!(beside(file, path), found, "{path} from {file}");
        }
    }
}
