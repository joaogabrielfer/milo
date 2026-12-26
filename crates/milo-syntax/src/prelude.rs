//! The prelude, `std/prelude.milo`: a file outside of every file.
//!
//! It is parsed and linked once in each thread. A program gets the parts that it may use, and the
//! type checker only checks the ones that it does use. Its types and constructors have plain names,
//! as the built-in ones do. Its values start with `~prelude`.

use crate::ast::{Attr, CtorParam, Def, DefLhs, Item, ItemKind, TypeKind};
use crate::free::{free_names, reads_of_def, reads_of_types};
use crate::lift::{declared, is_private};
use crate::link::link_prelude;
use crate::derive::{DERIVABLE, DERIVED_PRELUDE_FILE, DERIVED_TUPLES_FILE, PARTS};
use crate::names::{PRELUDE, PRELUDE_VALUES};
use crate::parser::parse;
use crate::span::FileId;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The file that the spans of the prelude are in.
pub const PRELUDE_FILE: FileId = FileId(u32::MAX - 1);
/// The same for its instances of tuples, which are made for the sizes that a program has.
pub const TUPLES_FILE: FileId = FileId(u32::MAX - 5);
pub const PRELUDE_PATH: &str = "std/prelude.milo";
pub const PRELUDE_SOURCE: &str = include_str!("../../../std/prelude.milo");

/// The signatures that it has implicits of, each with a member that only it has.
const SIGNATURES: &[(&str, &str)] =
    &[("Eq", "eq"), ("Ord", "compare"), ("Hash", "hash"), ("Showable", "show"), ("Error", "error"), ("Writes", "write"), ("Logs", "log"), ("Sequence", "uncons"), ("Try", "split"), ("Applicative", "apply"), ("Functor", "map")];

/// The signatures of the operators that give a result of another type, each with its member. The
/// operators only look for modules of the ones that a program names: without another module, only
/// numbers, strings and lists fit.
pub const ARITHMETIC: &[(&str, &str)] =
    &[("Add", "add"), ("Sub", "sub"), ("Mul", "mul"), ("Div", "div"), ("Rem", "rem"), ("Concat", "concat"), ("Neg", "neg")];

/// The implicit of the prelude that a program has if it names `signature`, one of `ARITHMETIC`.
pub fn arithmetic_instance(signature: &str) -> String {
    let of = if signature == "Concat" { "string" } else { "int" };
    format!("{PRELUDE}.{}_{of}", signature.to_lowercase())
}

/// What the root gives, which the type checker looks for by this name.
pub const ROOT: &str = "~prelude.root";
/// The effects that it gives by itself, each with its member.
const BASE: &[(&str, &str)] =
    &[("Terminal", "print"), ("Reads", "read_line"), ("Args", "args"), ("Clock", "now"), ("Entropy", "entropy"), ("Panics", "panic")];

/// The functions that what is derived for `signature` uses, by their names in a program.
fn parts(signature: &str) -> impl Iterator<Item = String> {
    PARTS.iter().filter(move |(s, _)| *s == signature).flat_map(|(_, names)| *names).map(|n| format!("{PRELUDE}.{n}"))
}

/// Functions of the runtime that only the prelude uses.
pub(crate) const PRIMITIVE_PARTS: &[&str] = &["hash_of", "quoted", "first_piece", "print_out", "print_err", "stop", "next_line", "given_args", "time_now", "random_bits"];

struct Prelude {
    items: Vec<Item>,
    /// The items of each name.
    by_name: HashMap<String, Vec<usize>>,
    /// The names that each item needs.
    reads: Vec<Vec<String>>,
    /// The implicits of each signature.
    implicits: HashMap<String, Vec<usize>>,
    /// The implicits for a type that the prelude declares, and that type. A program that doesn't use
    /// the type has no use for them.
    about: HashMap<usize, String>,
    /// Whether an item takes implicit arguments.
    takes: Vec<bool>,
    /// The names that programs can't use, because they are `@private`.
    private: HashSet<String>,
}

fn prelude() -> Rc<Prelude> {
    thread_local! {
        static PRELUDE: Rc<Prelude> = Rc::new(Prelude::read());
    }
    PRELUDE.with(Rc::clone)
}

impl Prelude {
    fn read() -> Self {
        let parsed = parse(PRELUDE_FILE, PRELUDE_SOURCE);
        assert!(parsed.diagnostics.is_empty(), "the prelude has mistakes: {:?}", parsed.diagnostics);
        let mut items = link_prelude(parsed.file, DERIVED_PRELUDE_FILE);
        items.iter_mut().for_each(|i| i.attrs.retain(|a| !a.is_doc_comment));
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, item) in items.iter().enumerate() {
            let values = match &item.kind {
                ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) | ItemKind::Decl { name: id, .. } => Some(id),
                _ => None,
            };
            for id in values.into_iter().chain(declared(item).into_iter().map(|(id, _)| id)) {
                by_name.entry(id.name.clone()).or_default().push(i);
            }
        }
        let is_implicit = |i: &&usize| items[**i].attrs.iter().any(|a: &Attr| a.is("implicit"));
        let all: Vec<usize> = (0..items.len()).collect();
        let mut implicits: HashMap<String, Vec<usize>> = HashMap::new();
        let mut about = HashMap::new();
        for i in all.iter().filter(is_implicit) {
            let ItemKind::Def(Def { ret: Some((_, ty)), .. }) = &items[*i].kind else { panic!("an implicit without a type") };
            let TypeKind::Named { path, args } = &ty.kind else { panic!("an implicit for no signature") };
            if let Some(TypeKind::Named { path, .. }) = args.first().map(|a| &a.kind) {
                if by_name.contains_key(&path[0].name) {
                    about.insert(*i, path[0].name.clone());
                }
            }
            implicits.entry(path[0].name.clone()).or_default().push(*i);
        }
        let takes = items.iter().map(|i| matches!(&i.kind, ItemKind::Def(d) if !d.implicits.is_empty())).collect();
        let reads = items.iter().map(reads_of_item).collect();
        let private = by_name.iter().filter(|(_, of)| of.iter().any(|i| is_private(&items[*i]))).map(|(n, _)| n.clone()).collect();
        Self { private, items, by_name, reads, implicits, about, takes }
    }
}

pub(crate) fn reads_of_item(item: &Item) -> Vec<String> {
    let reads = match &item.kind {
        ItemKind::Def(def) => reads_of_def(def),
        ItemKind::Decl { ty, .. } | ItemKind::TypeDef { body: ty, .. } => reads_of_types([ty]),
        ItemKind::QuickEnum { variants, .. } => reads_of_types(variants.iter().flat_map(|v| &v.params).filter_map(|p| match p {
            CtorParam::Type(ty) | CtorParam::Named { ty, .. } => Some(ty),
            CtorParam::Untyped(_) => None,
        })),
        ItemKind::CtorHead(decl) => reads_of_types(decl.params.iter().filter_map(|p| match p {
            CtorParam::Type(ty) | CtorParam::Named { ty, .. } => Some(ty),
            CtorParam::Untyped(_) => None,
        })),
        _ => return Vec::new(),
    };
    let attrs = item.attrs.iter().filter_map(|a| a.value.as_ref()).flat_map(free_names);
    reads.values.into_iter().chain(attrs).map(|(n, _)| n).chain(reads.types).collect()
}

/// What `name` of the prelude is called in a program, if it is a value that is written in Milo.
pub(crate) fn prelude_value(name: &str) -> Option<String> {
    let global = format!("{PRELUDE}.{name}");
    let p = prelude();
    (p.by_name.contains_key(&global) && !p.private.contains(&global)).then_some(global)
}

/// The functions that every file sees, as a file writes them.
pub fn prelude_values() -> Vec<String> {
    let start = format!("{PRELUDE}.");
    let p = prelude();
    let written = p.by_name.keys().filter(|n| !p.private.contains(*n)).filter_map(|n| n.strip_prefix(&start)).map(str::to_string).collect::<Vec<_>>();
    PRELUDE_VALUES.iter().map(|n| n.to_string()).chain(written).collect()
}

/// What a program needs of the prelude.
#[derive(Default)]
pub(crate) struct Wanted {
    /// The prelude itself is being linked.
    pub is_prelude: bool,
    /// The names that no file defines.
    pub names: HashSet<String>,
    /// The ones that only the types of `@expect_type` have.
    pub mentioned: HashSet<String>,
    /// Something takes implicit arguments, so any implicit may be what fits.
    pub implicits: bool,
    /// A `for` may be over something with a `Sequence`.
    walks: bool,
    /// The sizes of its tuples, as bits.
    tuples: u128,
}

impl Wanted {
    pub fn tuple(&mut self, size: usize) {
        self.tuples |= 1u128.checked_shl(size as u32).unwrap_or(0);
    }

    /// What is derived for `signature` uses the prelude.
    pub fn derived(&mut self, signature: &str) {
        self.implicits = true;
        self.names.extend(parts(signature));
    }

    /// `println` and `panic` ask for `signature`, and the root may give it.
    pub fn effect(&mut self, signature: &str) {
        self.implicits = true;
        self.names.extend([signature.to_string(), ROOT.to_string()]);
    }

    /// `!!`, `main` and tests show the errors that end them.
    pub fn shows_errors(&mut self) {
        self.implicits = true;
        self.names.insert("Error".to_string());
    }

    /// `==`, `<` and `show` can be for anything. The type checker leaves out what isn't used.
    pub fn operators(&mut self) {
        self.implicits = true;
        self.names.extend(["Eq", "Ord", "Showable"].map(str::to_string));
    }

    /// `for` can be over any type that has a `Sequence`.
    pub fn sequence(&mut self) {
        if !self.is_prelude {
            self.walks = true;
        }
    }

    /// Notes a member of a signature, because one of the prelude's fits any with the same members.
    pub fn member(&mut self, name: &str) {
        // `split` is a name that much else has: see `arithmetic`.
        if let Some((signature, _)) = SIGNATURES.iter().find(|(s, member)| *member == name && *s != "Try") {
            self.names.insert(signature.to_string());
        }
        if BASE.iter().any(|(_, member)| *member == name) {
            self.names.insert(ROOT.to_string());
        }
    }

    /// Notes the members of a signature that is for an operator, as `Mul` and `Try` in the prelude are.
    pub fn arithmetic(&mut self, members: &[&str]) {
        if ["split", "Value", "Failure"].iter().all(|m| members.contains(m)) {
            self.names.insert("Try".to_string());
        }
        for (signature, member) in ARITHMETIC {
            if members.contains(member) && (*signature == "Neg" || members.contains(&"R")) {
                self.names.insert(signature.to_string());
            }
        }
    }

    /// Whether the program names `Sequence` or has a module like it.
    pub fn names_sequence(&self) -> bool {
        self.names.contains("Sequence")
    }

    /// The same for `Try`.
    pub fn names_try(&self) -> bool {
        self.names.contains("Try")
    }

    /// Whether the program has signatures of the prelude whose modules say a type. One that only
    /// has loops has no use for what the type checker does for those.
    pub fn names_types(&self) -> bool {
        self.names_sequence() || self.names_try() || ARITHMETIC.iter().any(|(s, _)| self.names.contains(*s))
    }

    /// The items to put before the ones of the program.
    pub fn items(&self) -> Vec<Item> {
        if self.names.is_empty() && self.mentioned.is_empty() && !self.implicits && !self.walks {
            return Vec::new();
        }
        let p = prelude();
        let mut needed = vec![false; p.items.len()];
        let of = |name: &str| p.by_name.get(name).into_iter().flatten().copied();
        let mut waiting: Vec<usize> = self.names.iter().chain(&self.mentioned).map(String::as_str).chain(self.walks.then_some("Sequence")).flat_map(of).collect();
        let mut implicits = self.implicits || self.walks || self.names_types();
        // Only what mentions a signature can need a module of it.
        let mut signatures: Vec<&str> = Vec::new();
        let mut about: Vec<usize> = Vec::new();
        loop {
            while let Some(i) = waiting.pop() {
                if !std::mem::replace(&mut needed[i], true) {
                    waiting.extend(p.reads[i].iter().flat_map(|n| of(n)));
                    implicits |= p.takes[i];
                }
            }
            for (name, _) in SIGNATURES.iter().chain(ARITHMETIC) {
                if implicits && !signatures.contains(name) && of(name).any(|i| needed[i]) {
                    signatures.push(name);
                    let of_all = p.implicits.get(*name).into_iter().flatten();
                    let (later, now): (Vec<usize>, Vec<usize>) = of_all.partition(|i| p.about.contains_key(i));
                    waiting.extend(now);
                    about.extend(later);
                    if self.tuples != 0 && DERIVABLE.contains(name) {
                        waiting.extend(parts(name).flat_map(|n| of(&n).collect::<Vec<_>>()));
                    }
                }
            }
            // A function that asks for one gets it from the root in the end.
            if BASE.iter().any(|(name, _)| of(name).any(|i| needed[i])) {
                waiting.extend(of(ROOT).filter(|i| !needed[*i]));
            }
            // A module for `Applicative` is one for `Functor`.
            if signatures.contains(&"Functor") {
                waiting.extend(of("Applicative").filter(|i| !needed[*i]));
            }
            about.retain(|i| {
                let is_used = of(&p.about[i]).any(|t| needed[t]);
                if is_used {
                    waiting.push(*i);
                }
                !is_used
            });
            if waiting.is_empty() {
                break;
            }
        }
        let mut items: Vec<Item> = p.items.iter().zip(needed).filter(|(_, needed)| *needed).map(|(item, _)| item.clone()).collect();
        signatures.retain(|s| DERIVABLE.contains(s));
        if self.tuples != 0 && !signatures.is_empty() {
            items.extend(tuple_instances((2..128).filter(|n| self.tuples >> n & 1 == 1), &signatures));
        }
        items
    }
}

/// `Eq ('A * 'B)` and the others, for tuples of these sizes.
fn tuple_instances(sizes: impl Iterator<Item = usize>, signatures: &[&str]) -> Vec<Item> {
    let mut text = String::new();
    for n in sizes {
        for signature in signatures {
            let asked = (1..=n).map(|i| format!("S{i}: {signature} 'T{i}")).collect::<Vec<_>>().join("; ");
            let of = (1..=n).map(|i| format!("'T{i}")).collect::<Vec<_>>().join(" * ");
            text += &format!("@implicit tuple{n}_{} .{{{asked}}} -> {signature} ({of}) = derive\n", signature.to_lowercase());
        }
    }
    let parsed = parse(TUPLES_FILE, &text);
    assert!(parsed.diagnostics.is_empty(), "the tuples have mistakes: {:?}", parsed.diagnostics);
    link_prelude(parsed.file, DERIVED_TUPLES_FILE)
}
