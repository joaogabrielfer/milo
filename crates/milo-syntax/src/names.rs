//! How names look inside the compiler, and how to show them.
//!
//! `link` gives every top-level name of a program one name that means the same everywhere. In the
//! file that is run, a name stays as it is. The others get the name of their file:
//! `geometry~.area`. What a module literal declares gets the name of the module: `geo.Shape`.
//!
//! Nobody can write a `~`, so these names can't be taken for what the source says. Diagnostics
//! and types are made with them, and `Names::show` turns them into what the file at hand calls
//! them, once, when everything else is done.

use crate::diag::{closest_match, Diagnostic};
use crate::span::{FileId, Span};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The functions that every file sees.
pub const PRELUDE_VALUES: &[&str] = &["println", "eprintln", "panic", "show", "derive"];

/// What the names of the prelude's own values start with. Nothing is shown for it.
pub const PRELUDE: &str = "~prelude";

/// The types and constructors that every file sees, with the ones that are only planned.
pub const PRELUDE_TYPES: &[&str] = &[
    "Add", "Any", "Applicative", "Args", "Atom", "Bool", "Break", "Clock", "Concat", "Cons", "Continue", "ControlFlow",
    "Div", "Entropy", "Eq", "Equal", "Err", "Error", "F64", "Fallible", "False", "Files", "Float", "Functor", "Greater",
    "Hash", "I64", "Int", "Interacts", "IoError", "NotFound", "AlreadyExists", "PermissionDenied", "IsDirectory", "NotEmpty", "BrokenPipe", "Closed", "Other", "Less", "List", "Logs", "Mul", "Neg", "Nil", "None", "Nullable",
    "Number", "Ok", "Option", "Ord", "Ordering", "Panics", "Place", "Pure", "Range", "Reads", "Rem", "Result", "Sequence", "Showable",
    "Some", "Status", "String", "Sub", "Terminal", "True", "Try", "Type", "Void", "Writes",
];

/// The body of the implicits that `deriving` stands for, and what `derive` is once it is known to
/// be the prelude's. `derive.rs` replaces it.
pub const DERIVE: &str = "~derive";

/// The end of a name that means nothing in its file. No definition has such a name, so another
/// file's can't be taken for it.
pub const UNBOUND: &str = "~unbound";

/// Marks a path that starts at a top-level value, whatever its name means where it is used.
pub const TOP: char = '^';

/// What the name of an `implicit T = …` starts with, which has none in the source.
pub const IMPLICIT: &str = "implicit~";

/// The same for `implicit e`, which only counts from where it is.
pub const IMPLICIT_FROM: &str = "implicit~from~";

/// The same for one that `use` activates.
pub const IMPLICIT_USED: &str = "implicit~used~";

/// A name for the definition of `name` at `span` that nothing else has. Evidence is passed by it,
/// because another definition may hide `name` where it is needed.
pub fn evidence_name(name: &str, span: Span) -> String {
    format!("{name}~at~{}~{}", span.file.0, span.start)
}

/// Why a name that people may expect to exist doesn't.
pub fn unbound_note(name: &str) -> Option<&'static str> {
    match name {
        "std" => Some("the standard library isn't part of the compiler yet"),
        "module" => Some("`module` only says what a file is, as in `module :> S = …`; it isn't a value"),
        _ => None,
    }
}

/// A name as it is written: `geo.Shape` for `geo~2.Shape~private`.
pub fn shown_name(name: &str) -> String {
    let plain = |s: &str| s.split('~').next().unwrap_or(s).trim_start_matches(TOP).to_string();
    let mut parts: Vec<String> = name.split('.').map(plain).collect();
    // `module.` and `block.` stand for a place without a name.
    if parts.len() > 1 && matches!(parts[0].as_str(), "module" | "block") {
        parts.remove(0);
    }
    parts.retain(|p| !p.is_empty());
    parts.join(".")
}

/// Its name where it is declared: `Shape`.
pub fn declared_name(name: &str) -> &str {
    let last = name.rsplit('.').next().unwrap_or(name);
    last.split('~').next().unwrap_or(last)
}

/// What the names of a program are called in one of its files.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FileNames {
    /// What its own names start with: `geometry~`, or nothing in the file that is run.
    pub prefix: String,
    /// What this file writes for a name, or for the start of one: `geometry~` may be `geo` here,
    /// and `geometry~.Shape` just `Shape`.
    pub written: BTreeMap<String, String>,
}

/// The names of all files.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Names {
    pub files: HashMap<FileId, FileNames>,
    /// What the names of each file start with, if there are several. In the file that is run, only
    /// those that hide a name of the prelude do.
    pub stems: Vec<String>,
    /// The names of files that no other file can see.
    pub private: HashSet<String>,
}

impl Names {
    /// How `file` writes `name`, if it can.
    pub fn written(&self, name: &str, file: FileId) -> Option<String> {
        let bare = name.trim_start_matches(TOP);
        if let Some(names) = self.files.get(&file) {
            let mut end = bare.len();
            loop {
                if let Some(start) = names.written.get(&bare[..end]) {
                    return Some(shown_name(&format!("{start}{}", &bare[end..])));
                }
                match bare[..end].rfind('.') {
                    Some(dot) => end = dot,
                    None => break,
                }
            }
        }
        (!self.is_stem(first(bare))).then(|| shown_name(name))
    }

    fn is_stem(&self, name: &str) -> bool {
        self.stems.iter().any(|s| s == name)
    }

    /// `text` with every name as `file` writes it.
    pub fn show(&self, text: &str, file: FileId) -> String {
        let nameless = |n: &str| ["module.", "block."].iter().any(|p| n.strip_prefix(p).is_some_and(|n| n.starts_with(char::is_uppercase)));
        replace_names(text, &mut |name| {
            let made_up = name.contains(['~', TOP]) || nameless(name);
            made_up.then(|| self.written(name, file).unwrap_or_else(|| shown_name(name)))
        })
    }

    /// Makes `d` speak of names as its file writes them.
    pub fn show_in(&self, d: &mut Diagnostic) {
        let file = d.span.file;
        let show = |s: &mut String| *s = self.show(s, file);
        show(&mut d.message);
        d.primary_label.iter_mut().for_each(show);
        d.labels.iter_mut().filter_map(|l| l.message.as_mut()).for_each(show);
        d.help.iter_mut().chain(&mut d.notes).for_each(show);
        for s in &mut d.suggestions {
            show(&mut s.message);
            show(&mut s.replacement);
        }
    }

    /// The one of `names` that someone who wrote `wanted` at `span` may have meant.
    pub fn suggest<'a>(&self, wanted: &str, span: Span, names: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
        let prefix = self.files.get(&span.file).map_or("", |f| f.prefix.as_str());
        // What has no name of its own can't be written, nor what is private to another file.
        let can_write = |n: &str| {
            let (stem, own) = n.split_once('.').filter(|(first, _)| self.is_stem(first)).unwrap_or(("", n));
            !own.contains('~') && !matches!(first(own), "module" | "block") && (stem == prefix || !self.private.contains(n))
        };
        let mut known: Vec<(String, &str)> =
            names.into_iter().filter(|n| can_write(n)).filter_map(|n| Some((self.written(n, span.file)?, n))).collect();
        known.sort_unstable();
        let shown = suggest_name(shown_name(wanted).as_str(), known.iter().map(|(n, _)| n.as_str()))?.to_string();
        known.into_iter().find(|(n, _)| *n == shown).map(|(_, n)| n)
    }
}

/// `geometry~` for `geometry~.Shape`.
fn first(name: &str) -> &str {
    name.split('.').next().unwrap_or(name)
}

/// `text` with other words for some of its names and paths. What is between double quotes stays.
pub fn replace_names(text: &str, word: &mut dyn FnMut(&str) -> Option<String>) -> String {
    let in_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '~' | TOP);
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let len = match c {
            '"' => rest[1..].find('"').map_or(rest.len(), |end| end + 2),
            c if in_name(c) => rest.find(|c| !in_name(c)).unwrap_or(rest.len()),
            c => c.len_utf8(),
        };
        let (part, after) = rest.split_at(len);
        let name = part.trim_end_matches('.');
        match if in_name(c) { word(name) } else { None } {
            Some(new) => {
                out.push_str(&new);
                out.push_str(&part[name.len()..]);
            }
            None => out.push_str(part),
        }
        rest = after;
    }
    out
}

/// The name (or path) that someone who wrote `wanted` may have meant.
pub fn suggest_name<'a>(wanted: &str, names: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let hidden = |n: &str| n.starts_with("module.") || n.starts_with("block.") || n.contains('~');
    let mut names: Vec<&str> = names.into_iter().filter(|n| !hidden(n)).collect();
    names.sort_unstable();
    if let Some(path) = names.iter().find(|n| n.contains('.') && declared_name(n) == wanted) {
        return Some(path);
    }
    let best = closest_match(wanted, names.iter().map(|n| declared_name(n)))?;
    // The one that needs no path first.
    names.iter().find(|n| **n == best).or_else(|| names.iter().find(|n| declared_name(n) == best)).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_tells_names_apart_is_not_shown() {
        for (name, shown, declared) in [
            ("area", "area", "area"),
            ("geo.Shape", "geo.Shape", "Shape"),
            ("module.T~2", "T", "T"),
            ("a.b.T~private", "a.b.T", "T"),
            ("utils~2.add", "utils.add", "add"),
            ("~module.Queue", "Queue", "Queue"),
            ("^queue~.~module.Queue", "queue.Queue", "Queue"),
            ("foo~unbound", "foo", "foo"),
        ] {
            assert_eq!((shown_name(name).as_str(), declared_name(name)), (shown, declared), "{name}");
        }
    }

    #[test]
    fn suggests_a_path_or_a_close_name() {
        assert_eq!(suggest_name("Circle", ["geo.Circle", "Cicle"]), Some("geo.Circle"));
        assert_eq!(suggest_name("Circel", ["geo.Circle", "Circle"]), Some("Circle"));
        assert_eq!(suggest_name("Circle", ["module.Circle", "a.Circle~2"]), None);
    }

    fn names() -> Names {
        let written = |prefix: &str, pairs: &[(&str, &str)]| FileNames {
            prefix: prefix.into(),
            written: pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        };
        let main = written("", &[("geometry~", "geo"), ("geometry~.Dot", "Dot")]);
        Names {
            files: [(FileId(0), main), (FileId(1), written("geometry~", &[("geometry~", "")]))].into(),
            stems: vec!["geometry~".into(), "hidden~".into()],
            private: ["geometry~.secret", "main"].map(str::to_string).into(),
        }
    }

    #[test]
    fn a_file_writes_names_its_own_way() {
        let (main, lib) = (FileId(0), FileId(1));
        let names = names();
        for (file, text, shown) in [
            (main, "geometry~.Shape -> Int", "geo.Shape -> Int"),
            (main, "[^geometry~.inner.T~2].", "[geo.inner.T]."),
            (main, "Option geometry~.Dot", "Option Dot"),
            (lib, "(geometry~.Shape, module.T)", "(Shape, T)"),
            (lib, "geometry~.~module.Queue", "Queue"),
            // Nothing in the first file leads to it.
            (main, "hidden~.T", "hidden.T"),
            // What nobody but the source could say.
            (main, "geometry.x + module.size é \"module.T~2\"", "geometry.x + module.size é \"module.T~2\""),
        ] {
            assert_eq!(names.show(text, file), shown, "{text}");
        }
    }

    #[test]
    fn suggests_what_a_file_can_write() {
        let names = names();
        let suggest = |file, wanted| {
            let all = ["geometry~.Shape", "geometry~.secret", "hidden~.Shap", "geometry~.T~2", "main", "local"];
            names.suggest(wanted, Span::new(FileId(file), 0, 1), all)
        };
        assert_eq!(suggest(0, "Shap"), Some("geometry~.Shape"));
        assert_eq!(suggest(0, "secret"), None);
        assert_eq!(suggest(1, "secre"), Some("geometry~.secret"));
        assert_eq!(suggest(1, "secre~unbound"), Some("geometry~.secret"));
        assert_eq!(suggest(0, "mian"), Some("main"));
        assert_eq!(suggest(1, "mian"), None);
        assert_eq!(suggest(1, "loca"), Some("local"));
    }
}
