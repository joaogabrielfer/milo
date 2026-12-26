//! The tokens of the model for functions that it can express, from their JSON.

use core_lang::ast::int_literal_index;
use core_lang::Type;
use milo_bridge::{lift_core_to_milo, lower_milo_fn, MiloFn, MiloParam, MiloTarget};
use serde_json::{json, Value as Json};
use std::collections::HashMap;

use crate::regions;

const FIRST_CONSTANT: u16 = 5000;
/// Names that the tokens have room for.
const MOST_NAMES: usize = 16;

/// Each entry is a list of functions with the same arguments. Numbers that aren't in the
/// vocabulary become arguments, the same ones for all of them.
pub fn tokens(all: &[Json]) -> Vec<Json> {
    all.iter().map(|e| together(e).unwrap_or(Json::Null)).collect()
}

fn together(entry: &Json) -> Option<Json> {
    let mut constants = Vec::new();
    let mut functions = Vec::new();
    for f in entry.as_array()? {
        let mut f = f.clone();
        lift(&mut f["body"], &mut constants);
        functions.push(serde_json::from_value::<MiloFn>(f).ok()?);
    }
    let mut out = Vec::new();
    let mut types = None;
    for mut f in functions {
        f.params.extend((0..constants.len()).map(|i| MiloParam { slot: FIRST_CONSTANT + i as u16, name: format!("n{i}"), ty: Type::Int }));
        if f.params.len() > MOST_NAMES {
            return None;
        }
        let l = lower_milo_fn(&f).ok()?;
        if types.get_or_insert_with(|| l.type_tokens.clone()) != &l.type_tokens {
            return None;
        }
        // The bridge gives the wrong part of a tuple in a tuple, so it has to come back the same.
        let core = core_lang::detokenize_ids(&l.core_tokens).ok()?;
        let back = lift_core_to_milo(&core, &l, MiloTarget::CraneliftNative).ok()?;
        let given = regions::inputs(&f.params);
        let answers = |f: &MiloFn| Some(regions::run(f, &given)?.into_iter().map(|(v, _)| v).collect::<Vec<_>>());
        (answers(&f)? == answers(&back)?).then_some(())?;
        out.push(l.core_tokens);
    }
    Some(json!({ "tokens": out, "type_tokens": types?, "constants": constants }))
}

fn lift(e: &mut Json, constants: &mut Vec<i64>) {
    if let Some(n) = e.get("Int").and_then(Json::as_i64) {
        if int_literal_index(n).is_none() {
            let i = constants.iter().position(|c| *c == n).unwrap_or_else(|| {
                constants.push(n);
                constants.len() - 1
            });
            *e = json!({ "Local": FIRST_CONSTANT + i as u16 });
        }
        return;
    }
    match e {
        Json::Array(all) => all.iter_mut().for_each(|x| lift(x, constants)),
        Json::Object(all) => all.values_mut().for_each(|x| lift(x, constants)),
        _ => {}
    }
}

/// The versions that `proven` has for a harvest, as pairs, with the operations that Cranelift has and
/// the VM doesn't.
pub fn versions(all: &[Json], proven: &HashMap<Vec<u8>, Vec<(String, Vec<u8>)>>) -> Vec<Json> {
    let mut out = Vec::new();
    for e in all {
        let Ok(f) = serde_json::from_value::<MiloFn>(e["milo_fn"].clone()) else { continue };
        let Some(lowered) = regions::lower(&f) else { continue };
        for (by, tokens) in proven.get(&lowered.core_tokens).into_iter().flatten() {
            let Ok(core) = core_lang::detokenize_ids(tokens) else { continue };
            // Not those with vectors, which Milo doesn't have.
            let Ok(after) = lift_core_to_milo(&core, &lowered, MiloTarget::CraneliftNative) else { continue };
            out.push(json!({ "milo_before": f, "milo_after": after, "by": by, "runs": e["runs"], "samples": e["samples"], "show": e["show"], "tokens": lowered.core_tokens, "after": tokens }));
        }
    }
    out
}
