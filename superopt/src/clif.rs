//! What a function costs as machine code: it becomes Cranelift IR, is optimized and compiled.
//!
//! This is for code on its own, with every argument in a register: an `Int` is an `i64`, a `Bool`
//! an `i8`, and everything else a pointer to a cell with a word for what it is and one for each
//! part. Making a cell calls `cell`, as the native backend does when it can't use one again. What
//! the real backend adds around it (kinds, counting owners) isn't here.

use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{types, AbiParam, Block, BlockArg, FuncRef, GlobalValue, InstBuilder, MemFlagsData, Opcode, Signature, TrapCode, Type, UserFuncName, Value};
use cranelift_codegen::isa::CallConv;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::Context;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{default_libcall_names, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};
use serde_json::{json, Value as Json};
use std::collections::HashMap;
use std::path::PathBuf;

const I64: Type = types::I64;

struct Lower<'a> {
    b: FunctionBuilder<'a>,
    cell: FuncRef,
    /// A word for each constructor without parts, which has its number.
    ctors: GlobalValue,
    /// The fields of the modules that were made here, or are arguments.
    fields: HashMap<Value, Vec<String>>,
    locals: HashMap<u64, Value>,
    cells: usize,
}

type Out = Result<Value, String>;

fn list(x: &Json) -> &[Json] {
    x.as_array().map_or(&[], |v| v)
}

fn args(vs: &[Value]) -> Vec<BlockArg> {
    vs.iter().map(|v| BlockArg::Value(*v)).collect()
}

impl Lower<'_> {
    fn trap(&mut self, when: Value) {
        self.b.ins().trapnz(when, TrapCode::INTEGER_OVERFLOW);
    }

    fn ty(&self, v: Value) -> Type {
        self.b.func.dfg.value_type(v)
    }

    /// Two values as the same type: a boolean from a cell is a word.
    fn alike(&mut self, a: Value, b: Value) -> (Value, Value) {
        match (self.ty(a), self.ty(b)) {
            (types::I8, I64) => (self.b.ins().uextend(I64, a), b),
            (I64, types::I8) => (a, self.b.ins().uextend(I64, b)),
            _ => (a, b),
        }
    }

    fn word(&mut self, v: Value) -> Value {
        if self.ty(v) == types::I8 { self.b.ins().uextend(I64, v) } else { v }
    }

    fn make(&mut self, tag: i64, parts: Vec<Value>) -> Value {
        self.cells += 1;
        let size = self.b.ins().iconst(I64, 8 * (parts.len() as i64 + 1));
        let call = self.b.ins().call(self.cell, &[size]);
        let at = self.b.inst_results(call)[0];
        let tag = self.b.ins().iconst(I64, tag);
        self.b.ins().store(MemFlagsData::trusted(), tag, at, 0);
        for (i, p) in parts.into_iter().enumerate() {
            let p = self.word(p);
            self.b.ins().store(MemFlagsData::trusted(), p, at, 8 * (i as i32 + 1));
        }
        at
    }

    fn part(&mut self, of: Value, i: usize) -> Value {
        self.b.ins().load(I64, MemFlagsData::trusted(), of, 8 * (i as i32 + 1))
    }

    fn all(&mut self, xs: &[Json]) -> Result<Vec<Value>, String> {
        xs.iter().map(|x| self.expr(x)).collect()
    }

    fn expr(&mut self, x: &Json) -> Out {
        let (kind, x) = x.as_object().and_then(|o| o.iter().next()).ok_or("not an expression")?;
        Ok(match kind.as_str() {
            "Int" => self.b.ins().iconst(I64, x.as_i64().ok_or("a number that doesn't fit")?),
            "Bool" => self.b.ins().iconst(types::I8, x.as_bool().ok_or("not a boolean")? as i64),
            "Local" => *x.as_u64().and_then(|s| self.locals.get(&s)).ok_or("a local that isn't there")?,
            "Unary" => {
                let v = self.expr(&x["expr"])?;
                match x["op"].as_str() {
                    Some("Neg") => {
                        let zero = self.b.ins().iconst(I64, 0);
                        let (v, o) = self.b.ins().ssub_overflow(zero, v);
                        self.trap(o);
                        v
                    }
                    Some("Not") => self.b.ins().bxor_imm_s(v, 1),
                    Some("Abs") => {
                        // Of the smallest `Int` it stays negative.
                        let v = self.b.ins().iabs(v);
                        let zero = self.b.ins().iconst(I64, 0);
                        let o = self.b.ins().icmp(IntCC::SignedLessThan, v, zero);
                        self.trap(o);
                        v
                    }
                    op => return Err(format!("{op:?}")),
                }
            }
            "Binary" => self.binary(x)?,
            // How the parts for the first model have `/` and `%` by a number.
            "OpaqueCall" => {
                let (op, by) = x["callee"].as_str().and_then(|c| c.split_once('#')).ok_or("OpaqueCall")?;
                let op = if op == "div" { "Div" } else { "Rem" };
                self.binary(&json!({ "op": op, "lhs": x["arg"], "rhs": { "Int": by.parse::<i64>().map_err(|_| "OpaqueCall")? } }))?
            }
            // Both sides are computed.
            "Select" => {
                let c = self.expr(&x["cond"])?;
                let (a, b) = (self.expr(&x["then_branch"])?, self.expr(&x["else_branch"])?);
                let (a, b) = self.alike(a, b);
                self.b.ins().select(c, a, b)
            }
            "If" => {
                let c = self.expr(&x["cond"])?;
                let (yes, no) = (self.b.create_block(), self.b.create_block());
                self.b.ins().brif(c, yes, &[], no, &[]);
                self.join(&[(yes, &x["then_branch"]), (no, &x["else_branch"])])?
            }
            "Tuple" if list(x).is_empty() => self.b.ins().iconst(I64, 0),
            "Tuple" => {
                let parts = self.all(list(x))?;
                self.make(0, parts)
            }
            "TupleGet" => {
                let v = self.expr(&x["tuple"])?;
                self.part(v, x["index"].as_u64().ok_or("no index")? as usize)
            }
            "MakeRecord" => {
                // The parts of a module are in the order of their names.
                let mut fields: Vec<(&str, Value)> = Vec::new();
                for f in list(x) {
                    fields.push((f[0].as_str().ok_or("no name")?, self.expr(&f[1])?));
                }
                fields.sort_by_key(|f| f.0.to_string());
                let names = fields.iter().map(|f| f.0.to_string()).collect();
                let v = self.make(0, fields.into_iter().map(|f| f.1).collect());
                self.fields.insert(v, names);
                v
            }
            // One load, wherever it is.
            "GetField" => {
                let v = self.expr(&x["record"])?;
                let at = self.fields.get(&v).and_then(|f| f.iter().position(|n| x["name"] == n.as_str())).unwrap_or(0);
                self.part(v, at)
            }
            "MakeCtor" => {
                let parts = self.all(list(&x["args"]))?;
                let id = x["ctor_id"].as_i64().ok_or("no constructor")?;
                // One without parts is always there already.
                if parts.is_empty() {
                    let at = self.b.ins().symbol_value(I64, self.ctors);
                    self.b.ins().iadd_imm_s(at, 8 * id)
                } else {
                    self.make(id, parts)
                }
            }
            "Block" => {
                for s in list(&x["stmts"]) {
                    let s = &s["StoreLocal"];
                    let v = self.expr(&s["value"])?;
                    self.locals.insert(s["slot"].as_u64().ok_or("no slot")?, v);
                }
                self.expr(&x["result"])?
            }
            "Case" => self.case(x)?,
            other => return Err(other.to_string()),
        })
    }

    fn binary(&mut self, x: &Json) -> Out {
        let (a, b) = (self.expr(&x["lhs"])?, self.expr(&x["rhs"])?);
        let (a, b) = self.alike(a, b);
        let op = x["op"].as_str().unwrap_or("");
        let number = x["rhs"]["Int"].as_i64();
        let compare = match op {
            "Eq" => Some(IntCC::Equal),
            "Ne" => Some(IntCC::NotEqual),
            "Lt" => Some(IntCC::SignedLessThan),
            "Le" => Some(IntCC::SignedLessThanOrEqual),
            "Gt" => Some(IntCC::SignedGreaterThan),
            "Ge" => Some(IntCC::SignedGreaterThanOrEqual),
            _ => None,
        };
        if let Some(c) = compare {
            return Ok(self.b.ins().icmp(c, a, b));
        }
        Ok(match op {
            "Add" | "Sub" | "Mul" => {
                let (v, o) = match op {
                    "Add" => self.b.ins().sadd_overflow(a, b),
                    "Sub" => self.b.ins().ssub_overflow(a, b),
                    _ => self.b.ins().smul_overflow(a, b),
                };
                self.trap(o);
                v
            }
            "Div" | "Rem" => {
                match number {
                    Some(0) => {
                        let is_zero = self.b.ins().icmp_imm_s(IntCC::Equal, b, 0);
                        self.trap(is_zero);
                    }
                    Some(-1) => {
                        let is_min = self.b.ins().icmp_imm_s(IntCC::Equal, a, i64::MIN);
                        self.trap(is_min);
                    }
                    None => {
                        let is_zero = self.b.ins().icmp_imm_s(IntCC::Equal, b, 0);
                        let is_neg1 = self.b.ins().icmp_imm_s(IntCC::Equal, b, -1);
                        let is_min = self.b.ins().icmp_imm_s(IntCC::Equal, a, i64::MIN);
                        let overflow = self.b.ins().band(is_neg1, is_min);
                        let bad = self.b.ins().bor(is_zero, overflow);
                        self.trap(bad);
                    }
                    Some(_) => {}
                }
                if op == "Div" { self.b.ins().sdiv(a, b) } else { self.b.ins().srem(a, b) }
            }
            "Min" => self.b.ins().smin(a, b),
            "Max" => self.b.ins().smax(a, b),
            "BitAnd" => self.b.ins().band(a, b),
            "BitOr" => self.b.ins().bor(a, b),
            "BitXor" => self.b.ins().bxor(a, b),
            "Shl" => self.b.ins().ishl(a, b),
            "Shr" => self.b.ins().sshr(a, b),
            _ => return Err(op.to_string()),
        })
    }

    /// Goes on after all of these, with the value of the one that ran.
    fn join(&mut self, arms: &[(Block, &Json)]) -> Out {
        let end = self.b.create_block();
        let mut param = None;
        for (block, x) in arms {
            self.b.switch_to_block(*block);
            let mut v = self.expr(x)?;
            let ty = self.ty(v);
            let p = *param.get_or_insert_with(|| self.b.append_block_param(end, ty));
            match (self.ty(p), ty) {
                (I64, types::I8) => v = self.word(v),
                (types::I8, I64) => v = self.b.ins().ireduce(types::I8, v),
                _ => {}
            }
            self.b.ins().jump(end, &args(&[v]));
        }
        self.b.switch_to_block(end);
        param.ok_or("nothing to choose from".into())
    }

    fn case(&mut self, x: &Json) -> Out {
        let v = self.expr(&x["scrutinee"])?;
        let end = self.b.create_block();
        let mut param = None;
        let mut tags = HashMap::new();
        for b in list(&x["branches"]) {
            let other = self.b.create_block();
            self.test(&b["pat"], v, other, &mut tags)?;
            if !b["guard"].is_null() {
                let c = self.expr(&b["guard"])?;
                let next = self.b.create_block();
                self.b.ins().brif(c, next, &[], other, &[]);
                self.b.switch_to_block(next);
            }
            let mut out = self.expr(&b["body"])?;
            let ty = self.ty(out);
            let p = *param.get_or_insert_with(|| self.b.append_block_param(end, ty));
            match (self.ty(p), ty) {
                (I64, types::I8) => out = self.word(out),
                (types::I8, I64) => out = self.b.ins().ireduce(types::I8, out),
                _ => {}
            }
            self.b.ins().jump(end, &args(&[out]));
            self.b.switch_to_block(other);
        }
        // The checker made sure that one of them fits.
        self.b.ins().trap(TrapCode::unwrap_user(1));
        self.b.switch_to_block(end);
        param.ok_or("no branches".into())
    }

    /// Goes to `other` unless `v` fits. `tags` has what was loaded for the value of a `case`.
    fn test(&mut self, p: &Json, v: Value, other: Block, tags: &mut HashMap<Value, Value>) -> Result<(), String> {
        if p == "Wild" {
            return Ok(());
        }
        let (kind, x) = p.as_object().and_then(|o| o.iter().next()).ok_or("not a pattern")?;
        let check = |l: &mut Self, c: Value| {
            let next = l.b.create_block();
            l.b.ins().brif(c, next, &[], other, &[]);
            l.b.switch_to_block(next);
        };
        match kind.as_str() {
            "Bind" => {
                self.locals.insert(x.as_u64().ok_or("no slot")?, v);
            }
            "Int" => {
                let n = x.as_i64().ok_or("a number that doesn't fit")?;
                let n = self.b.ins().iconst(I64, n);
                let c = self.b.ins().icmp(IntCC::Equal, v, n);
                check(self, c);
            }
            "Bool" => {
                let c = if x == true { v } else { self.b.ins().bxor_imm_s(v, 1) };
                check(self, c);
            }
            "Range" => {
                for (n, c) in [(&x[0], IntCC::SignedGreaterThanOrEqual), (&x[1], IntCC::SignedLessThanOrEqual)] {
                    let n = self.b.ins().iconst(I64, n.as_i64().ok_or("a number that doesn't fit")?);
                    let c = self.b.ins().icmp(c, v, n);
                    check(self, c);
                }
            }
            "As" => {
                self.locals.insert(x["slot"].as_u64().ok_or("no slot")?, v);
                self.test(&x["pat"], v, other, tags)?;
            }
            "Tuple" => {
                for (i, p) in list(x).iter().enumerate().filter(|(_, p)| *p != "Wild") {
                    let part = self.part(v, i);
                    self.test(p, part, other, tags)?;
                }
            }
            "Ctor" => {
                // The first test of a value is before all others, so what it loads is there for them.
                let tag = match tags.get(&v) {
                    Some(t) => *t,
                    None => {
                        let t = self.b.ins().load(I64, MemFlagsData::trusted(), v, 0);
                        tags.insert(v, t);
                        t
                    }
                };
                let id = x["ctor_id"].as_i64().ok_or("no constructor")?;
                let c = self.b.ins().icmp_imm_s(IntCC::Equal, tag, id);
                check(self, c);
                for (i, p) in list(&x["args"]).iter().enumerate().filter(|(_, p)| *p != "Wild") {
                    let part = self.part(v, i);
                    self.test(p, part, other, tags)?;
                }
            }
            "Or" => {
                let next = self.b.create_block();
                for p in list(x) {
                    let more = self.b.create_block();
                    self.test(p, v, more, &mut tags.clone())?;
                    self.b.ins().jump(next, &[]);
                    self.b.switch_to_block(more);
                }
                self.b.ins().jump(other, &[]);
                self.b.switch_to_block(next);
            }
            other => return Err(other.to_string()),
        }
        Ok(())
    }
}

/// For each entry with a `milo_fn` (or a list of them) its costs, or `null`. With `object`, the
/// code also goes there, as `f0`, `f1`, and so on.
pub fn costs(all: &[Json], object: Option<PathBuf>) -> Vec<Json> {
    let mut flags = settings::builder();
    let mut set = |name: &str, value: &str| flags.set(name, value).expect("a setting of Cranelift");
    set("opt_level", "speed");
    set("is_pic", "true");
    set("enable_verifier", "true");
    let isa = cranelift_native::builder().expect("Cranelift knows this machine");
    let isa = isa.finish(settings::Flags::new(flags)).expect("the settings fit the machine");
    let mut module = ObjectModule::new(ObjectBuilder::new(isa, "regions", default_libcall_names()).expect("an object file"));
    let mut sig = Signature::new(CallConv::SystemV);
    sig.params.push(AbiParam::new(I64));
    sig.returns.push(AbiParam::new(I64));
    let cell = module.declare_function("cell", Linkage::Import, &sig).expect("a new function");
    let ctors = module.declare_data("ctors", Linkage::Import, false, false).expect("new data");
    let config = module.target_config();
    let mut builder = FunctionBuilderContext::new();
    let mut out = Vec::new();
    for (i, e) in all.iter().enumerate() {
        let f = if e["milo_fn"].is_null() { e } else { &e["milo_fn"] };
        let mut ctx = Context::new();
        ctx.func.signature = Signature::new(CallConv::SystemV);
        ctx.func.name = UserFuncName::user(0, i as u32);
        for p in list(&f["params"]) {
            ctx.func.signature.params.push(AbiParam::new(if p["ty"] == "Bool" { types::I8 } else { I64 }));
        }
        ctx.func.signature.returns.push(AbiParam::new(I64));
        let cell = module.declare_func_in_func(cell, &mut ctx.func);
        let ctors = module.declare_data_in_func(ctors, &mut ctx.func);
        let mut l = Lower { b: FunctionBuilder::new(&mut ctx.func, &mut builder), cell, ctors, fields: HashMap::new(), locals: HashMap::new(), cells: 0 };
        let entry = l.b.create_block();
        l.b.append_block_params_for_function_params(entry);
        l.b.switch_to_block(entry);
        for (k, p) in list(&f["params"]).iter().enumerate() {
            let v = l.b.block_params(entry)[k];
            l.locals.insert(p["slot"].as_u64().unwrap_or(k as u64), v);
            if !p["ty"]["Record"].is_null() {
                l.fields.insert(v, list(&p["ty"]["Record"]).iter().filter_map(|f| f[0].as_str().map(str::to_string)).collect());
            }
        }
        let done = l.expr(&f["body"]).map(|v| {
            let v = l.word(v);
            l.b.ins().return_(&[v]);
        });
        let cells = l.cells;
        if let Err(what) = done {
            // What was begun has to be ended before the next one.
            drop(l);
            builder = FunctionBuilderContext::new();
            out.push(json!({ "error": what }));
            continue;
        }
        l.b.seal_all_blocks();
        l.b.finalize(config);
        let id = module.declare_function(&format!("f{i}"), Linkage::Export, &ctx.func.signature).expect("a new function");
        if let Err(e) = module.define_function_with_control_plane(id, &mut ctx, &mut ControlPlane::default()) {
            out.push(json!({ "error": format!("{e:?}").chars().take(300).collect::<String>() }));
            continue;
        }
        let ops: usize = ctx.func.layout.blocks().map(|b| ctx.func.layout.block_insts(b).count()).sum();
        let bytes = ctx.compiled_code().map_or(0, |c| c.code_buffer().len());
        // About how long each takes until its result is there, in cycles.
        let cycles: u32 = ctx.func.layout.blocks().flat_map(|b| ctx.func.layout.block_insts(b)).map(|i| match ctx.func.dfg.insts[i].opcode() {
            Opcode::Iconst | Opcode::Jump | Opcode::Return => 0,
            Opcode::Sdiv | Opcode::Srem | Opcode::Udiv | Opcode::Urem => 14,
            Opcode::Imul | Opcode::Umulhi | Opcode::Smulhi | Opcode::SmulOverflow => 3,
            Opcode::Load => 4,
            Opcode::Call => 20,
            _ => 1,
        }).sum();
        out.push(json!({ "clif_ops": ops, "clif_cycles": cycles, "native_bytes": bytes, "cells": cells }));
    }
    if let Some(to) = object {
        std::fs::write(&to, module.finish().emit().expect("an object file")).unwrap_or_else(|e| crate::fail(e));
    }
    out
}
