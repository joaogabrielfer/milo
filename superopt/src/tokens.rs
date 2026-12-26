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

/// The code of versions from the model: each entry has the function as `milo_fn`, as it went to
/// `tokens`, its `constants`, and `versions` as tokens. Those that can't be code become `null`.
pub fn lift_all(all: &[Json]) -> Vec<Json> {
    let one = |e: &Json| -> Option<Json> {
        let mut f = e["milo_fn"].clone();
        let mut constants = Vec::new();
        lift(&mut f["body"], &mut constants);
        let mut f: MiloFn = serde_json::from_value(f).ok()?;
        f.params.extend((0..constants.len()).map(|i| MiloParam { slot: FIRST_CONSTANT + i as u16, name: format!("n{i}"), ty: Type::Int }));
        let l = lower_milo_fn(&f).ok()?;
        let version = |t: &Json| -> Option<Json> {
            let tokens: Vec<u8> = serde_json::from_value(t.clone()).ok()?;
            let core = core_lang::detokenize_ids(&tokens).ok()?;
            let mut body = serde_json::to_value(lift_core_to_milo(&core, &l, MiloTarget::CraneliftNative).ok()?.body).ok()?;
            numbers(&mut body, &constants);
            Some(body)
        };
        Some(e["versions"].as_array()?.iter().map(|t| version(t).unwrap_or(Json::Null)).collect())
    };
    all.iter().map(|e| one(e).unwrap_or(Json::Null)).collect()
}

/// The numbers back in the place of their arguments.
fn numbers(e: &mut Json, constants: &[i64]) {
    if let Some(n) = e.get("Local").and_then(Json::as_u64).and_then(|s| s.checked_sub(FIRST_CONSTANT.into())).and_then(|i| constants.get(i as usize)) {
        *e = json!({ "Int": n });
        return;
    }
    match e {
        Json::Array(all) => all.iter_mut().for_each(|x| numbers(x, constants)),
        Json::Object(all) => all.values_mut().for_each(|x| numbers(x, constants)),
        _ => {}
    }
}
