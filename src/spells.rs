//! Lua AST spell miner powered by `full_moon`.
//!
//! Recognizes Noita spell tables anywhere in a Lua file (including mod helper factories) by the
//! structural `{ id, type, action }` table signature, then inspects the `action` function body
//! (inline or local/global reference) for mutations to `c.*`, `shot_effects.*`, globals,
//! `SetValueNumber`/`SetValueInteger`, and `add_projectile*` calls.

use full_moon::ast::{
    self, BinOp, Block, Expression, Field, FunctionArgs, LastStmt, Stmt, Suffix,
    TableConstructor, UnOp, Var,
};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

/// A stat or variable mutation observed inside a spell's `action` block.
#[derive(Debug, Clone)]
pub struct Effect {
    pub scope: String,
    pub key: String,
    pub op: String,
    pub value_num: Option<f64>,
    pub value_text: Option<String>,
    pub conditional: bool,
}

#[derive(Debug, Clone)]
pub struct ProjectileLink {
    pub kind: String,
    pub entity_file: Option<String>,
    pub draw_count: Option<i64>,
    pub delay_frames: Option<i64>,
    pub expression: String,
}

#[derive(Debug, Clone)]
pub struct Spell {
    pub action_id: String,
    pub source_origin: String,
    pub properties: BTreeMap<String, String>,
    pub related_projectiles: Vec<(String, Option<i64>)>,
    pub related_extra_entities: Vec<String>,
    pub effects: Vec<Effect>,
    pub projectiles: Vec<ProjectileLink>,
    pub extra_entities: Vec<String>,
}

/// Default property values initialized by Noita for every spell entry when omitted in Lua.
pub const SPELL_PROPERTY_DEFAULTS: &[(&str, &str)] = &[
    ("id", ""),
    ("name", ""),
    ("description", ""),
    ("sprite", ""),
    (
        "sprite_unidentified",
        "data/ui_gfx/gun_actions/unidentified.png",
    ),
    ("type", "ACTION_TYPE_PROJECTILE"),
    ("spawn_level", ""),
    ("spawn_probability", ""),
    ("spawn_requires_flag", ""),
    ("spawn_manual_unlock", "false"),
    ("max_uses", "-1"),
    ("custom_xml_file", ""),
    ("mana", "10"),
    ("is_dangerous_blast", "false"),
    ("draw_many_count", "0"),
    ("ai_never_uses", "false"),
    ("never_unlimited", "false"),
];

/// Inserts any omitted Noita spell properties using [`SPELL_PROPERTY_DEFAULTS`].
pub fn apply_spell_defaults(properties: &mut BTreeMap<String, String>) {
    for &(key, default_val) in SPELL_PROPERTY_DEFAULTS {
        properties
            .entry(key.to_string())
            .or_insert_with(|| default_val.to_string());
    }
    if properties
        .get("type")
        .map(|s| s.trim().is_empty())
        .unwrap_or(true)
    {
        properties.insert("type".to_string(), "ACTION_TYPE_PROJECTILE".to_string());
    }
}

/// Parses a Lua file and extracts all spell definitions found in its AST.
pub fn load_spells_from_lua(path: &Path, source_origin: &str) -> Result<Vec<Spell>, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed reading {}: {e}", path.display()))?;
    let parsed = full_moon::parse(&raw)
        .map_err(|errs| format!("Lua parse error in {}: {:?}", path.display(), errs))?;

    let mut named_funcs = HashMap::new();
    collect_named_funcs_in_block(parsed.nodes(), &mut named_funcs);

    let mut spells = Vec::new();
    collect_spells_in_block(parsed.nodes(), source_origin, &named_funcs, &mut spells);
    Ok(spells)
}

fn collect_named_funcs_in_block<'a>(block: &'a Block, out: &mut HashMap<String, &'a Block>) {
    for stmt in block.stmts() {
        match stmt {
            Stmt::LocalFunction(lf) => {
                let name = lf.name().to_string().trim().to_string();
                if !name.is_empty() {
                    out.insert(name, lf.body().block());
                }
                collect_named_funcs_in_block(lf.body().block(), out);
            }
            Stmt::FunctionDeclaration(fd) => {
                let name = fd.name().to_string().trim().to_string();
                if !name.is_empty() {
                    out.insert(name, fd.body().block());
                }
                collect_named_funcs_in_block(fd.body().block(), out);
            }
            Stmt::LocalAssignment(assign) => {
                for (name, expr) in assign.names().iter().zip(assign.expressions().iter()) {
                    if let Expression::Function(anon) = strip_parens(expr) {
                        let key = name.token().to_string().trim().to_string();
                        if !key.is_empty() {
                            out.insert(key, anon.body().block());
                        }
                    }
                }
            }
            Stmt::Assignment(assign) => {
                for (var, expr) in assign.variables().iter().zip(assign.expressions().iter()) {
                    if let Expression::Function(anon) = strip_parens(expr) {
                        let key = var.to_string().trim().to_string();
                        if !key.is_empty() {
                            out.insert(key, anon.body().block());
                        }
                    }
                }
            }
            Stmt::If(if_stmt) => {
                collect_named_funcs_in_block(if_stmt.block(), out);
                if let Some(else_ifs) = if_stmt.else_if() {
                    for ei in else_ifs {
                        collect_named_funcs_in_block(ei.block(), out);
                    }
                }
                if let Some(eb) = if_stmt.else_block() {
                    collect_named_funcs_in_block(eb, out);
                }
            }
            Stmt::Do(d) => collect_named_funcs_in_block(d.block(), out),
            Stmt::NumericFor(nf) => collect_named_funcs_in_block(nf.block(), out),
            Stmt::GenericFor(gf) => collect_named_funcs_in_block(gf.block(), out),
            Stmt::While(w) => collect_named_funcs_in_block(w.block(), out),
            Stmt::Repeat(r) => collect_named_funcs_in_block(r.block(), out),
            _ => {}
        }
    }
}

fn field_key_and_value(field: &Field) -> Option<(String, &Expression)> {
    match field {
        Field::NameKey { key, value, .. } => {
            Some((key.token().to_string().trim().to_string(), value))
        }
        Field::ExpressionKey { key, value, .. } => {
            eval_string_literal(key).map(|k| (k.trim().to_string(), value))
        }
        _ => None,
    }
}

fn looks_like_spell_table(tbl: &TableConstructor) -> bool {
    let mut has_id = false;
    let mut has_type = false;
    let mut has_action = false;

    for field in tbl.fields() {
        if let Some((key_name, _)) = field_key_and_value(field) {
            match key_name.as_str() {
                "id" => has_id = true,
                "type" => has_type = true,
                "action" => has_action = true,
                _ => {}
            }
        }
    }

    has_id && has_type && has_action
}

fn collect_spells_in_block(
    block: &Block,
    source_origin: &str,
    named_funcs: &HashMap<String, &Block>,
    out: &mut Vec<Spell>,
) {
    for stmt in block.stmts() {
        match stmt {
            Stmt::Assignment(assign) => {
                for var in assign.variables() {
                    collect_spells_in_var(var, source_origin, named_funcs, out);
                }
                for expr in assign.expressions() {
                    collect_spells_in_expr(expr, source_origin, named_funcs, out);
                }
            }
            Stmt::LocalAssignment(assign) => {
                for expr in assign.expressions() {
                    collect_spells_in_expr(expr, source_origin, named_funcs, out);
                }
            }
            Stmt::FunctionCall(call) => {
                collect_spells_in_call(call, source_origin, named_funcs, out);
            }
            Stmt::If(if_stmt) => {
                collect_spells_in_expr(if_stmt.condition(), source_origin, named_funcs, out);
                collect_spells_in_block(if_stmt.block(), source_origin, named_funcs, out);
                if let Some(else_ifs) = if_stmt.else_if() {
                    for ei in else_ifs {
                        collect_spells_in_expr(ei.condition(), source_origin, named_funcs, out);
                        collect_spells_in_block(ei.block(), source_origin, named_funcs, out);
                    }
                }
                if let Some(eb) = if_stmt.else_block() {
                    collect_spells_in_block(eb, source_origin, named_funcs, out);
                }
            }
            Stmt::NumericFor(nf) => {
                collect_spells_in_expr(nf.start(), source_origin, named_funcs, out);
                collect_spells_in_expr(nf.end(), source_origin, named_funcs, out);
                if let Some(step) = nf.step() {
                    collect_spells_in_expr(step, source_origin, named_funcs, out);
                }
                collect_spells_in_block(nf.block(), source_origin, named_funcs, out);
            }
            Stmt::GenericFor(gf) => {
                for expr in gf.expressions() {
                    collect_spells_in_expr(expr, source_origin, named_funcs, out);
                }
                collect_spells_in_block(gf.block(), source_origin, named_funcs, out);
            }
            Stmt::While(w) => {
                collect_spells_in_expr(w.condition(), source_origin, named_funcs, out);
                collect_spells_in_block(w.block(), source_origin, named_funcs, out);
            }
            Stmt::Repeat(r) => {
                collect_spells_in_block(r.block(), source_origin, named_funcs, out);
                collect_spells_in_expr(r.until(), source_origin, named_funcs, out);
            }
            Stmt::Do(d) => {
                collect_spells_in_block(d.block(), source_origin, named_funcs, out);
            }
            Stmt::LocalFunction(lf) => {
                collect_spells_in_block(lf.body().block(), source_origin, named_funcs, out);
            }
            Stmt::FunctionDeclaration(fd) => {
                collect_spells_in_block(fd.body().block(), source_origin, named_funcs, out);
            }
            _ => {}
        }
    }

    if let Some(LastStmt::Return(ret)) = block.last_stmt() {
        for expr in ret.returns() {
            collect_spells_in_expr(expr, source_origin, named_funcs, out);
        }
    }
}

fn collect_spells_in_table(
    tbl: &TableConstructor,
    source_origin: &str,
    named_funcs: &HashMap<String, &Block>,
    out: &mut Vec<Spell>,
) {
    if looks_like_spell_table(tbl) {
        out.push(read_spell_entry(tbl, source_origin, named_funcs));
        return;
    }

    for field in tbl.fields() {
        match field {
            Field::NoKey(expr) => {
                collect_spells_in_expr(expr, source_origin, named_funcs, out);
            }
            Field::NameKey { value, .. } => {
                collect_spells_in_expr(value, source_origin, named_funcs, out);
            }
            Field::ExpressionKey { key, value, .. } => {
                collect_spells_in_expr(key, source_origin, named_funcs, out);
                collect_spells_in_expr(value, source_origin, named_funcs, out);
            }
            _ => {}
        }
    }
}

fn collect_spells_in_expr(
    expr: &Expression,
    source_origin: &str,
    named_funcs: &HashMap<String, &Block>,
    out: &mut Vec<Spell>,
) {
    match expr {
        Expression::TableConstructor(tbl) => {
            collect_spells_in_table(tbl, source_origin, named_funcs, out);
        }
        Expression::Function(anon) => {
            collect_spells_in_block(anon.body().block(), source_origin, named_funcs, out);
        }
        Expression::FunctionCall(fc) => {
            collect_spells_in_call(fc, source_origin, named_funcs, out);
        }
        Expression::BinaryOperator { lhs, rhs, .. } => {
            collect_spells_in_expr(lhs, source_origin, named_funcs, out);
            collect_spells_in_expr(rhs, source_origin, named_funcs, out);
        }
        Expression::UnaryOperator { expression, .. }
        | Expression::Parentheses { expression, .. } => {
            collect_spells_in_expr(expression, source_origin, named_funcs, out);
        }
        Expression::Var(var) => {
            collect_spells_in_var(var, source_origin, named_funcs, out);
        }
        _ => {}
    }
}

fn collect_spells_in_var(
    var: &Var,
    source_origin: &str,
    named_funcs: &HashMap<String, &Block>,
    out: &mut Vec<Spell>,
) {
    if let Var::Expression(ve) = var {
        if let ast::Prefix::Expression(expr) = ve.prefix() {
            collect_spells_in_expr(expr, source_origin, named_funcs, out);
        }
        for suffix in ve.suffixes() {
            collect_spells_in_suffix(suffix, source_origin, named_funcs, out);
        }
    }
}

fn collect_spells_in_call(
    call: &ast::FunctionCall,
    source_origin: &str,
    named_funcs: &HashMap<String, &Block>,
    out: &mut Vec<Spell>,
) {
    if let ast::Prefix::Expression(expr) = call.prefix() {
        collect_spells_in_expr(expr, source_origin, named_funcs, out);
    }
    for suffix in call.suffixes() {
        collect_spells_in_suffix(suffix, source_origin, named_funcs, out);
    }
}

fn collect_spells_in_suffix(
    suffix: &Suffix,
    source_origin: &str,
    named_funcs: &HashMap<String, &Block>,
    out: &mut Vec<Spell>,
) {
    match suffix {
        Suffix::Call(ast::Call::AnonymousCall(args)) => {
            collect_spells_in_args(args, source_origin, named_funcs, out);
        }
        Suffix::Call(ast::Call::MethodCall(mc)) => {
            collect_spells_in_args(mc.args(), source_origin, named_funcs, out);
        }
        Suffix::Index(ast::Index::Brackets { expression, .. }) => {
            collect_spells_in_expr(expression, source_origin, named_funcs, out);
        }
        _ => {}
    }
}

fn collect_spells_in_args(
    args: &FunctionArgs,
    source_origin: &str,
    named_funcs: &HashMap<String, &Block>,
    out: &mut Vec<Spell>,
) {
    match args {
        FunctionArgs::Parentheses { arguments, .. } => {
            for expr in arguments {
                collect_spells_in_expr(expr, source_origin, named_funcs, out);
            }
        }
        FunctionArgs::TableConstructor(tbl) => {
            collect_spells_in_table(tbl, source_origin, named_funcs, out);
        }
        _ => {}
    }
}

fn read_spell_entry(
    tbl: &TableConstructor,
    source_origin: &str,
    named_funcs: &HashMap<String, &Block>,
) -> Spell {
    let mut properties = BTreeMap::new();
    let mut related_projectiles = Vec::new();
    let mut related_extra_entities = Vec::new();
    let mut effects = Vec::new();
    let mut projectiles = Vec::new();
    let mut extra_entities = Vec::new();

    for field in tbl.fields() {
        if let Some((key_name, value)) = field_key_and_value(field) {
            if key_name == "action" {
                match strip_parens(value) {
                    Expression::Function(anon) => {
                        mine_action_block(
                            anon.body().block(),
                            false,
                            &mut effects,
                            &mut projectiles,
                            &mut extra_entities,
                        );
                    }
                    Expression::Var(v) => {
                        let fn_name = v.to_string().trim().to_string();
                        if let Some(block) = named_funcs.get(&fn_name) {
                            mine_action_block(
                                block,
                                false,
                                &mut effects,
                                &mut projectiles,
                                &mut extra_entities,
                            );
                        }
                    }
                    _ => {}
                }
                continue;
            }
            if key_name == "related_projectiles" {
                if let Expression::TableConstructor(list_tbl) = strip_parens(value) {
                    let items: Vec<&Expression> = list_tbl
                        .fields()
                        .iter()
                        .filter_map(|f| match f {
                            Field::NoKey(e) => Some(e),
                            _ => None,
                        })
                        .collect();
                    let mut i = 0;
                    while i < items.len() {
                        if let Some(s) = eval_string_literal(items[i]) {
                            let count_opt = items
                                .get(i + 1)
                                .and_then(|e| eval_number(e))
                                .map(|n| n as i64);
                            related_projectiles.push((s, count_opt));
                            i += if count_opt.is_some() { 2 } else { 1 };
                        } else {
                            i += 1;
                        }
                    }
                }
                continue;
            }
            if key_name == "related_extra_entities" {
                if let Expression::TableConstructor(list_tbl) = strip_parens(value) {
                    for f in list_tbl.fields() {
                        if let Field::NoKey(e) = f {
                            if let Some(s) = eval_string_literal(e) {
                                related_extra_entities.push(s);
                            }
                        }
                    }
                }
                continue;
            }

            if let Some(s) = eval_literal_to_string(value) {
                properties.insert(key_name, s);
            } else if key_name == "id" {
                let fallback = value.to_string().trim().to_string();
                if !fallback.is_empty() {
                    properties.insert(key_name, fallback);
                }
            }
        }
    }

    apply_spell_defaults(&mut properties);
    let action_id = properties.get("id").cloned().unwrap_or_default();

    Spell {
        action_id,
        source_origin: source_origin.to_string(),
        properties,
        related_projectiles,
        related_extra_entities,
        effects,
        projectiles,
        extra_entities,
    }
}

fn mine_action_block(
    block: &Block,
    conditional: bool,
    effects: &mut Vec<Effect>,
    projectiles: &mut Vec<ProjectileLink>,
    extra_entities: &mut Vec<String>,
) {
    for stmt in block.stmts() {
        match stmt {
            Stmt::Assignment(assign) => {
                for (var, expr) in assign.variables().iter().zip(assign.expressions().iter()) {
                    handle_assignment(var, expr, conditional, effects, extra_entities);
                }
            }
            Stmt::FunctionCall(call) => {
                handle_call(call, conditional, effects, projectiles);
            }
            Stmt::If(if_stmt) => {
                mine_action_block(if_stmt.block(), true, effects, projectiles, extra_entities);
                if let Some(else_ifs) = if_stmt.else_if() {
                    for ei in else_ifs {
                        mine_action_block(ei.block(), true, effects, projectiles, extra_entities);
                    }
                }
                if let Some(eb) = if_stmt.else_block() {
                    mine_action_block(eb, true, effects, projectiles, extra_entities);
                }
            }
            Stmt::NumericFor(nf) => {
                mine_action_block(nf.block(), true, effects, projectiles, extra_entities);
            }
            Stmt::GenericFor(gf) => {
                mine_action_block(gf.block(), true, effects, projectiles, extra_entities);
            }
            Stmt::While(w) => {
                mine_action_block(w.block(), true, effects, projectiles, extra_entities);
            }
            Stmt::Repeat(r) => {
                mine_action_block(r.block(), true, effects, projectiles, extra_entities);
            }
            Stmt::Do(d) => {
                mine_action_block(d.block(), conditional, effects, projectiles, extra_entities);
            }
            _ => {}
        }
    }
}

fn handle_assignment(
    var: &Var,
    expr: &Expression,
    conditional: bool,
    effects: &mut Vec<Effect>,
    extra_entities: &mut Vec<String>,
) {
    let target_name = var.to_string().trim().to_string();
    let (scope, key) = if let Some(rest) = target_name.strip_prefix("c.") {
        ("c".to_string(), rest.to_string())
    } else if let Some(rest) = target_name.strip_prefix("shot_effects.") {
        ("shot_effects".to_string(), rest.to_string())
    } else if !target_name.contains('.') && !target_name.contains('[') {
        ("global".to_string(), target_name.clone())
    } else {
        return;
    };

    if scope == "c" && key == "extra_entities" {
        extract_xml_paths_from_expr(expr, extra_entities);
    }

    let (op, num, text) = decompose_mutation(&target_name, expr);
    effects.push(Effect {
        scope,
        key,
        op,
        value_num: num,
        value_text: text,
        conditional,
    });
}

fn handle_call(
    call: &ast::FunctionCall,
    conditional: bool,
    effects: &mut Vec<Effect>,
    projectiles: &mut Vec<ProjectileLink>,
) {
    let name = call.prefix().to_string().trim().to_string();
    let Some(args) = first_call_args(call) else {
        return;
    };
    if matches!(
        name.as_str(),
        "add_projectile"
            | "add_projectile_trigger_timer"
            | "add_projectile_trigger_hit_world"
            | "add_projectile_trigger_death"
    ) {
        let entity_file = args.first().and_then(|e| eval_string_literal(e));
        let expr_str = args
            .first()
            .map(|e| e.to_string().trim().to_string())
            .unwrap_or_default();
        let (delay_frames, draw_count) = match name.as_str() {
            "add_projectile_trigger_timer" => (
                args.get(1).and_then(|e| eval_number(e)).map(|n| n as i64),
                args.get(2).and_then(|e| eval_number(e)).map(|n| n as i64),
            ),
            "add_projectile_trigger_hit_world" | "add_projectile_trigger_death" => (
                None,
                args.get(1).and_then(|e| eval_number(e)).map(|n| n as i64),
            ),
            _ => (None, None),
        };
        projectiles.push(ProjectileLink {
            kind: name,
            entity_file,
            draw_count,
            delay_frames,
            expression: expr_str,
        });
        return;
    }

    if name == "SetValueNumber" || name == "SetValueInteger" {
        if let (Some(k), Some(v)) = (
            args.first().and_then(|e| eval_string_literal(e)),
            args.get(1).and_then(|e| eval_number(e)),
        ) {
            effects.push(Effect {
                scope: "global".to_string(),
                key: k,
                op: "set".to_string(),
                value_num: Some(v),
                value_text: None,
                conditional,
            });
        }
    }
}

fn first_call_args(call: &ast::FunctionCall) -> Option<Vec<&Expression>> {
    for suffix in call.suffixes() {
        if let Suffix::Call(ast::Call::AnonymousCall(FunctionArgs::Parentheses {
            arguments,
            ..
        })) = suffix
        {
            return Some(arguments.iter().collect());
        }
    }
    None
}

fn decompose_mutation(target: &str, expr: &Expression) -> (String, Option<f64>, Option<String>) {
    let e = strip_parens(expr);
    if let Expression::BinaryOperator { lhs, binop, rhs } = e {
        let l_str = lhs.to_string().trim().to_string();
        let r_str = rhs.to_string().trim().to_string();
        match binop {
            BinOp::Plus(_) if l_str == target => {
                if let Some(n) = eval_number(rhs) {
                    return ("add".to_string(), Some(n), None);
                }
            }
            BinOp::Plus(_) if r_str == target => {
                if let Some(n) = eval_number(lhs) {
                    return ("add".to_string(), Some(n), None);
                }
            }
            BinOp::Minus(_) if l_str == target => {
                if let Some(n) = eval_number(rhs) {
                    return ("add".to_string(), Some(-n), None);
                }
            }
            BinOp::Star(_) if l_str == target => {
                if let Some(n) = eval_number(rhs) {
                    return ("mul".to_string(), Some(n), None);
                }
            }
            BinOp::Star(_) if r_str == target => {
                if let Some(n) = eval_number(lhs) {
                    return ("mul".to_string(), Some(n), None);
                }
            }
            BinOp::TwoDots(_) if l_str == target => {
                if let Some(s) = eval_string_literal(rhs) {
                    return ("concat".to_string(), None, Some(s));
                }
            }
            _ => {}
        }
    }

    if let Expression::FunctionCall(fc) = e {
        let fn_name = fc.prefix().to_string().trim().to_string();
        if fn_name == "math.min" || fn_name == "math.max" {
            if let Some(args) = first_call_args(fc) {
                if args.len() == 2 {
                    let a0 = args[0].to_string().trim().to_string();
                    let a1 = args[1].to_string().trim().to_string();
                    let other = if a0 == target {
                        Some(args[1])
                    } else if a1 == target {
                        Some(args[0])
                    } else {
                        None
                    };
                    if let Some(val_expr) = other {
                        if let Some(n) = eval_number(val_expr) {
                            let op = if fn_name == "math.min" { "min" } else { "max" };
                            return (op.to_string(), Some(n), None);
                        }
                    }
                }
            }
        }
    }

    if let Some(n) = eval_number(e) {
        return ("set".to_string(), Some(n), None);
    }
    if let Some(s) = eval_string_literal(e) {
        return ("set".to_string(), None, Some(s));
    }
    if let Expression::Symbol(tok) = e {
        let s = tok.to_string().trim().to_string();
        if s == "true" {
            return ("set".to_string(), Some(1.0), Some("true".to_string()));
        }
        if s == "false" {
            return ("set".to_string(), Some(0.0), Some("false".to_string()));
        }
    }
    ("expr".to_string(), None, Some(e.to_string().trim().to_string()))
}

fn extract_xml_paths_from_expr(expr: &Expression, out: &mut Vec<String>) {
    if let Some(s) = eval_string_literal(expr) {
        for part in s.split(',') {
            let p = part.trim();
            if p.ends_with(".xml") && !out.contains(&p.to_string()) {
                out.push(p.to_string());
            }
        }
        return;
    }
    if let Expression::BinaryOperator { lhs, rhs, .. } = strip_parens(expr) {
        extract_xml_paths_from_expr(lhs, out);
        extract_xml_paths_from_expr(rhs, out);
    }
}

fn strip_parens<'a>(mut expr: &'a Expression) -> &'a Expression {
    while let Expression::Parentheses { expression, .. } = expr {
        expr = expression.as_ref();
    }
    expr
}

fn eval_number(expr: &Expression) -> Option<f64> {
    match strip_parens(expr) {
        Expression::Number(tok) => tok.to_string().trim().parse::<f64>().ok(),
        Expression::UnaryOperator {
            unop: UnOp::Minus(_),
            expression,
        } => eval_number(expression).map(|v| -v),
        _ => None,
    }
}

fn eval_string_literal(expr: &Expression) -> Option<String> {
    match strip_parens(expr) {
        Expression::String(tok) => {
            let raw = tok.to_string();
            let t = raw.trim();
            if (t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')) {
                return Some(t[1..t.len() - 1].to_string());
            }
            if t.starts_with("[[") && t.ends_with("]]") {
                return Some(t[2..t.len() - 2].to_string());
            }
        }
        Expression::BinaryOperator {
            lhs,
            binop: BinOp::TwoDots(_),
            rhs,
        } => {
            let l = eval_string_literal(lhs).or_else(|| eval_number(lhs).map(|n| n.to_string()))?;
            let r = eval_string_literal(rhs).or_else(|| eval_number(rhs).map(|n| n.to_string()))?;
            return Some(format!("{l}{r}"));
        }
        _ => {}
    }
    None
}

fn eval_literal_to_string(expr: &Expression) -> Option<String> {
    if let Some(s) = eval_string_literal(expr) {
        return Some(s);
    }
    if let Some(n) = eval_number(expr) {
        return Some(n.to_string());
    }
    match strip_parens(expr) {
        Expression::Symbol(tok) => {
            let s = tok.to_string().trim().to_string();
            if s == "true" || s == "false" {
                return Some(s);
            }
        }
        Expression::Var(Var::Name(tok)) => {
            let s = tok.to_string().trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
        Expression::Var(v) => {
            let s = v.to_string().trim().to_string();
            if !s.is_empty() && !s.contains('(') {
                return Some(s);
            }
        }
        _ => {}
    }
    None
}
