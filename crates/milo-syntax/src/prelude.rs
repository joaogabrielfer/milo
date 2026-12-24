//! The prelude, `std/prelude.milo`: a file outside of every file.
//!
//! It is parsed and linked once in each thread. A program gets the parts that it uses, so a
//! program without implicits pays nothing for it. Its types and constructors have plain names,
//! as the built-in ones do. Its values start with `~prelude`.

use crate::ast::{Attr, CtorParam, Def, DefLhs, Item, ItemKind};
use crate::free::{free_names, reads_of_def, reads_of_types};
use crate::lift::declared;
use crate::link::link_prelude;
use crate::names::{PRELUDE, PRELUDE_VALUES};
use crate::parser::parse;
use crate::span::FileId;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The file that the spans of the prelude are in.
pub const PRELUDE_FILE: FileId = FileId(u32::MAX - 1);
pub const PRELUDE_PATH: &str = "std/prelude.milo";
pub const PRELUDE_SOURCE: &str = include_str!("../../../std/prelude.milo");

struct Prelude {
    items: Vec<Item>,
    /// The items of each name.
    by_name: HashMap<String, Vec<usize>>,
    /// The names that each item needs.
    reads: Vec<Vec<String>>,
    implicits: Vec<usize>,
    /// Whether an item takes implicit arguments.
    takes: Vec<bool>,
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
        let mut items = link_prelude(parsed.file);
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
        let implicits = all.iter().filter(is_implicit).copied().collect();
        let takes = items.iter().map(|i| matches!(&i.kind, ItemKind::Def(d) if !d.implicits.is_empty())).collect();
        let reads = items.iter().map(reads_of_item).collect();
        Self { items, by_name, reads, implicits, takes }
    }
}

fn reads_of_item(item: &Item) -> Vec<String> {
    let reads = match &item.kind {
        ItemKind::Def(def) => reads_of_def(def),
        ItemKind::Decl { ty, .. } | ItemKind::TypeDef { body: ty, .. } => reads_of_types([ty]),
        ItemKind::QuickEnum { variants, .. } => reads_of_types(variants.iter().flat_map(|v| &v.params).filter_map(|p| match p {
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
    prelude().by_name.contains_key(&global).then_some(global)
}

/// The functions that every file sees, as a file writes them.
pub fn prelude_values() -> Vec<String> {
    let start = format!("{PRELUDE}.");
    let written = prelude().by_name.keys().filter_map(|n| n.strip_prefix(&start)).map(str::to_string).collect::<Vec<_>>();
    PRELUDE_VALUES.iter().map(|n| n.to_string()).chain(written).collect()
}

/// What a program needs of the prelude.
#[derive(Default)]
pub(crate) struct Wanted {
    /// The prelude itself is being linked.
    pub is_prelude: bool,
    /// The names that no file defines.
    pub names: HashSet<String>,
    /// Something takes implicit arguments, so any implicit may be what fits.
    pub implicits: bool,
}

impl Wanted {
    /// The items to put before the ones of the program.
    pub fn items(&self) -> Vec<Item> {
        if self.names.is_empty() && !self.implicits {
            return Vec::new();
        }
        let p = prelude();
        let mut needed = vec![false; p.items.len()];
        let mut waiting: Vec<usize> = self.names.iter().filter_map(|n| p.by_name.get(n)).flatten().copied().collect();
        let mut implicits = self.implicits;
        if implicits {
            waiting.extend(&p.implicits);
        }
        while let Some(i) = waiting.pop() {
            if std::mem::replace(&mut needed[i], true) {
                continue;
            }
            waiting.extend(p.reads[i].iter().filter_map(|n| p.by_name.get(n)).flatten());
            if p.takes[i] && !std::mem::replace(&mut implicits, true) {
                waiting.extend(&p.implicits);
            }
        }
        p.items.iter().zip(needed).filter(|(_, needed)| *needed).map(|(item, _)| item.clone()).collect()
    }
}
