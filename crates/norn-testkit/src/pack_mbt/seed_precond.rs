//! Precondition-aware fixture seeding helpers for `pack_mbt` (#1656).
//!
//! Keeps [`super::seed`] focused on stamped-create and lifecycle fixture walks
//! while giving multi-slice, aggregate-reconciled, and `update_only` actions
//! clean, pack-agnostic fixture preparation.

use std::collections::{BTreeMap, BTreeSet};

use norn_kernel::cell_host::{JsonObject, JsonValue};
use norn_kernel::pack_mbt_support::{
    ActionEffectProgram, AggregateFunction, IrJsonValue, ObjectTypeDef, PropertyId, PropertyType,
    PropertyTypeDef, SliceKey, UpsertWriteMode, ZenExpression,
};
use norn_kernel::{ActionCall, ActionOutcome, DecisionTurn, TypeCatalog, World, commit_action};

use super::seed::{
    Seeder, fill_missing_action_input_fields, seed_create_links_and_slice_targets_with_visiting,
};

/// The DST id of slot `slot` of target type `type_idx`.
pub(crate) fn entity_id(type_idx: usize, slot: u8) -> String {
    format!("dst-t{type_idx}-s{slot}")
}

/// A DST step that must not have written: the ledger is still `before` long.
pub(crate) fn ensure_unchanged<H: PackHost>(
    host: &H,
    before: usize,
    context: &str,
) -> Result<(), String> {
    super::driver::assert_zero_ledger_writes(host, before, "dst", context)
}

pub(crate) fn encode_action_wire_input(
    schema: &BTreeMap<String, IrJsonValue>,
    values: &mut JsonObject,
) {
    let Some(props) = schema.get("properties").and_then(IrJsonValue::as_object) else {
        return;
    };
    values.retain(|k, _| props.contains_key(k));
    for (name, prop_schema) in props {
        let is_decimal = prop_schema
            .as_object()
            .and_then(|obj| obj.get("nornType"))
            .and_then(IrJsonValue::as_object)
            .and_then(|nt| nt.get("kind"))
            .and_then(IrJsonValue::as_string)
            == Some("decimal");
        if is_decimal && let Some(JsonValue::Number(dec)) = values.get(name) {
            values.insert(name.clone(), JsonValue::String(dec.to_string()));
        }
    }
}
use super::synth::synthesize_object;
use super::{AdmittedAction, AdmittedPack, PackHost};

/// Strips balanced outer parentheses around `text`, respecting string literals.
pub(super) fn strip_outer_parens(mut text: &str) -> &str {
    loop {
        let trimmed = text.trim();
        if !(trimmed.starts_with('(') && trimmed.ends_with(')')) {
            return trimmed;
        }
        let mut depth = 0_usize;
        let mut in_quote: Option<char> = None;
        let mut escaped = false;
        let mut wraps_whole = true;
        let last_idx = trimmed.len().saturating_sub(1);
        for (idx, ch) in trimmed.char_indices() {
            if let Some(q) = in_quote {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == q {
                    in_quote = None;
                }
                continue;
            }
            match ch {
                '\'' | '"' => in_quote = Some(ch),
                '(' => depth = depth.saturating_add(1),
                ')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 && idx < last_idx {
                        wraps_whole = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if wraps_whole && depth == 0 && in_quote.is_none() {
            let Some(inner) = trimmed.get(1..last_idx) else {
                return trimmed;
            };
            text = inner;
        } else {
            return trimmed;
        }
    }
}

const fn is_ident_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

/// Splits `text` on a top-level logical operator (`symbol` like `&&` or word
/// `word` like `and`) outside quotes and nested parentheses.
fn split_top_level_logic<'a>(text: &'a str, symbol: &str, word: &str) -> Vec<&'a str> {
    let mut parts = Vec::new();
    let mut start = 0_usize;
    let mut skip_until = 0_usize;
    let mut depth = 0_usize;
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in text.char_indices() {
        if idx < skip_until {
            continue;
        }
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => {
                in_quote = Some(ch);
                continue;
            }
            '(' => {
                depth = depth.saturating_add(1);
                continue;
            }
            ')' => {
                depth = depth.saturating_sub(1);
                continue;
            }
            _ => {}
        }
        if depth != 0 {
            continue;
        }
        let rest = text.get(idx..).unwrap_or("");
        let matched = if rest.starts_with(symbol) {
            Some(symbol.len())
        } else if rest.starts_with(word) {
            let prev_ok = text
                .get(..idx)
                .and_then(|before| before.chars().next_back())
                .is_some_and(|prev| !is_ident_char(prev));
            let next_ok = rest
                .get(word.len()..)
                .and_then(|after| after.chars().next())
                .is_some_and(|next| !is_ident_char(next));
            (prev_ok && next_ok).then_some(word.len())
        } else {
            None
        };
        if let Some(len) = matched {
            if let Some(part) = text.get(start..idx) {
                parts.push(part);
            }
            start = idx.saturating_add(len);
            skip_until = start;
        }
    }
    if let Some(tail) = text.get(start..) {
        parts.push(tail);
    }
    parts
}

/// Splits `text` on a single top-level `==` (ignoring `!=`, `<=`, `>=`, `===`,
/// quoted strings, and parenthesized sub-expressions).
fn split_top_level_eq(text: &str) -> Option<(&str, &str)> {
    let mut depth = 0_usize;
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in text.char_indices() {
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => in_quote = Some(ch),
            '(' => depth = depth.saturating_add(1),
            ')' => depth = depth.saturating_sub(1),
            '=' if depth == 0 => {
                let rest = text.get(idx..).unwrap_or("");
                let prev = text
                    .get(..idx)
                    .and_then(|before| before.chars().next_back());
                let after = rest.get(2..).and_then(|tail| tail.chars().next());
                if rest.starts_with("==")
                    && !matches!(prev, Some('!' | '=' | '<' | '>'))
                    && after != Some('=')
                {
                    let lhs = text.get(..idx)?;
                    let rhs = rest.get(2..)?;
                    return Some((lhs, rhs));
                }
            }
            _ => {}
        }
    }
    None
}

fn collect_top_level_conjuncts<'a>(text: &'a str, out: &mut Vec<&'a str>) {
    let mut stack = vec![text];
    let mut steps = 0_usize;
    while let Some(item) = stack.pop() {
        let stripped = strip_outer_parens(item);
        steps = steps.saturating_add(1);
        if steps > 4096 {
            out.push(stripped);
            continue;
        }
        let parts = split_top_level_logic(stripped, "&&", "and");
        if parts.len() <= 1 {
            out.push(stripped);
            continue;
        }
        for part in parts.into_iter().rev() {
            stack.push(part);
        }
    }
}

/// Each `==` conjunct of `preconditions` as its two sides, grouping trimmed;
/// of a disjunction, its first alternative (one way to satisfy it).
pub(super) fn precondition_equalities(preconditions: &[ZenExpression]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for expr in preconditions {
        let mut conjuncts = Vec::new();
        collect_top_level_conjuncts(expr.as_str(), &mut conjuncts);
        for conj in conjuncts {
            let first = split_top_level_logic(conj, "||", "or")
                .into_iter()
                .next()
                .unwrap_or(conj);
            let first = strip_outer_parens(first);
            if let Some((lhs, rhs)) = split_top_level_eq(first) {
                out.push((
                    strip_outer_parens(lhs).to_owned(),
                    strip_outer_parens(rhs).to_owned(),
                ));
            }
        }
    }
    out
}

/// A precondition literal as a value: quoted text, `null`, a boolean or an integer.
pub(super) fn literal(text: &str) -> Option<JsonValue> {
    let quoted = (text.starts_with('\'') && text.ends_with('\''))
        || (text.starts_with('"') && text.ends_with('"'));
    if quoted && text.len() >= 2 {
        return text
            .get(1..text.len().saturating_sub(1))
            .map(|inner| JsonValue::String(inner.to_owned()));
    }
    match text {
        "null" => Some(JsonValue::Null),
        "true" => Some(JsonValue::Bool(true)),
        "false" => Some(JsonValue::Bool(false)),
        _ => text.parse::<i64>().ok().map(JsonValue::from),
    }
}

/// The slice targets' states each precondition asks for: `slice.S.P == 'state'`.
pub(super) fn parse_slice_precondition_states(
    preconditions: &[ZenExpression],
) -> BTreeMap<String, (String, String)> {
    let mut out = BTreeMap::new();
    for (lhs, rhs) in precondition_equalities(preconditions) {
        let Some(rest) = lhs.strip_prefix("slice.") else {
            continue;
        };
        let mut parts = rest.split('.');
        if let (Some(slice_name), Some(prop_name), Some(JsonValue::String(desired))) =
            (parts.next(), parts.next(), literal(&rhs))
            && !desired.is_empty()
        {
            out.insert(slice_name.to_owned(), (prop_name.to_owned(), desired));
        }
    }
    out
}

/// Unwraps `timestamp(...)`, `date(...)`, and `(expr ?? fallback)` around a
/// precondition equality operand so slice/input bindings recognize wrapped
/// field references.
pub(super) fn unwrap_operand(side: &str) -> &str {
    let mut cur = strip_outer_parens(side);
    loop {
        if let Some(inner) = cur
            .strip_prefix("timestamp(")
            .and_then(|rest| rest.strip_suffix(')'))
        {
            cur = strip_outer_parens(inner);
            continue;
        }
        if let Some(inner) = cur
            .strip_prefix("date(")
            .and_then(|rest| rest.strip_suffix(')'))
        {
            cur = strip_outer_parens(inner);
            continue;
        }
        if let Some((before, _fallback)) = cur.split_once("??") {
            cur = strip_outer_parens(before);
            continue;
        }
        return cur;
    }
}

pub(super) fn is_plain_field(field: &str) -> bool {
    !field.is_empty() && field.chars().all(is_ident_char)
}

fn extract_mul_input_field(side: &str) -> Option<&str> {
    let cur = strip_outer_parens(side);
    let (lhs, _rhs) = cur.split_once('*')?;
    unwrap_operand(lhs)
        .strip_prefix("input.")
        .filter(|field| is_plain_field(field))
}

/// Binds `input.X == <literal>`, `input.X == aggregates.<name>`, and
/// `(input.X * input.Y) == aggregates.<name>` before slice targets are seeded.
/// In a fresh fixture cell with no unrelated aggregate rows, every sum/count
/// aggregate evaluates to zero.
pub(super) fn prebind_input_literals_and_aggregates(
    admitted: &AdmittedAction,
    input: &mut JsonObject,
) {
    for (raw_lhs, raw_rhs) in precondition_equalities(&admitted.root.preconditions) {
        let lhs = unwrap_operand(&raw_lhs);
        let rhs = unwrap_operand(&raw_rhs);
        if let Some(field) = lhs.strip_prefix("input.").filter(|f| is_plain_field(f)) {
            if let Some(lit) = literal(rhs) {
                input.insert(field.to_owned(), lit);
            } else if rhs.starts_with("aggregates.") {
                input.insert(field.to_owned(), JsonValue::from(0_i64));
            }
            continue;
        }
        if let Some(field) = rhs.strip_prefix("input.").filter(|f| is_plain_field(f)) {
            if let Some(lit) = literal(lhs) {
                input.insert(field.to_owned(), lit);
            } else if lhs.starts_with("aggregates.") {
                input.insert(field.to_owned(), JsonValue::from(0_i64));
            }
            continue;
        }
        if rhs.starts_with("aggregates.")
            && let Some(field) = extract_mul_input_field(&raw_lhs)
        {
            input.insert(field.to_owned(), JsonValue::from(0_i64));
        } else if lhs.starts_with("aggregates.")
            && let Some(field) = extract_mul_input_field(&raw_rhs)
        {
            input.insert(field.to_owned(), JsonValue::from(0_i64));
        }
    }
}

/// Collects `slice.<name>.<prop> == input.<field>` bindings from preconditions
/// so related slice targets are seeded with matching cross-slice keys and
/// aggregate-bound quantities.
pub(super) fn slice_input_overrides(
    preconditions: &[ZenExpression],
    input: &JsonObject,
) -> BTreeMap<String, Vec<(String, JsonValue)>> {
    let mut out: BTreeMap<String, Vec<(String, JsonValue)>> = BTreeMap::new();
    for (raw_lhs, raw_rhs) in precondition_equalities(preconditions) {
        let lhs = unwrap_operand(&raw_lhs);
        let rhs = unwrap_operand(&raw_rhs);
        let pair = if let (Some(field), Some(slice_rest)) =
            (lhs.strip_prefix("input."), rhs.strip_prefix("slice."))
        {
            Some((field, slice_rest))
        } else if let (Some(field), Some(slice_rest)) =
            (rhs.strip_prefix("input."), lhs.strip_prefix("slice."))
        {
            Some((field, slice_rest))
        } else {
            None
        };
        let Some((field, slice_rest)) = pair else {
            continue;
        };
        let mut parts = slice_rest.split('.');
        let (Some(slice_name), Some(prop_name)) = (parts.next(), parts.next()) else {
            continue;
        };
        if let Some(val) = input.get(field) {
            out.entry(slice_name.to_owned())
                .or_default()
                .push((prop_name.to_owned(), val.clone()));
        }
    }
    out
}

fn value_compatible_with_type(
    ty: &PropertyType,
    shared: &BTreeMap<&str, &PropertyTypeDef>,
    val: &JsonValue,
) -> bool {
    match super::resolve_property_type_chain(ty, shared) {
        PropertyType::Text { .. }
        | PropertyType::Ref { .. }
        | PropertyType::Timestamp { .. }
        | PropertyType::Date {}
        | PropertyType::Duration {} => matches!(val, JsonValue::String(_)),
        PropertyType::Enum { values } => {
            matches!(val, JsonValue::String(s) if values.iter().any(|v| v.value == *s))
        }
        PropertyType::Integer { .. }
        | PropertyType::Decimal { .. }
        | PropertyType::DecimalBinding { .. } => matches!(val, JsonValue::Number(_)),
        PropertyType::Boolean {} => matches!(val, JsonValue::Bool(_)),
        PropertyType::Record { .. } | PropertyType::JsonExt { .. } => false,
    }
}

/// Applies type-checked precondition overrides onto a synthesized slice object,
/// skipping primary identity keys, lifecycle properties, and read-only fields.
pub(super) fn apply_safe_overrides(
    pack: &AdmittedPack,
    target_ty: &ObjectTypeDef,
    vals: &mut JsonObject,
    overrides: &[(String, JsonValue)],
) {
    if overrides.is_empty() {
        return;
    }
    let shared: BTreeMap<&str, &PropertyTypeDef> = pack
        .property_types
        .iter()
        .map(|def| (def.name.as_str(), def))
        .collect();
    let key_props: BTreeSet<&str> = target_ty
        .identity
        .first()
        .map_or_default(|spec| spec.properties.iter().map(PropertyId::as_str).collect());
    let lifecycle_props: BTreeSet<&str> = target_ty
        .lifecycles
        .iter()
        .map(|lc| lc.property.as_str())
        .collect();
    let chain = super::object_type_ancestors(pack, target_ty);
    for (prop_name, value) in overrides {
        if key_props.contains(prop_name.as_str()) || lifecycle_props.contains(prop_name.as_str()) {
            continue;
        }
        let prop = chain
            .iter()
            .flat_map(|def| def.properties.iter())
            .find(|p| p.id.as_str() == prop_name.as_str());
        if let Some(prop) = prop
            && !prop.is_read_only()
            && value_compatible_with_type(&prop.property_type, &shared, value)
        {
            vals.insert(prop_name.clone(), value.clone());
        }
    }
}

/// Identifies the slice index of an `update_only` action's own target object,
/// returning `(slice_idx, can_defer)` where `can_defer` is true when no other
/// slice entry depends on reading a property from that slice.
pub(super) fn update_self_slice(admitted: &AdmittedAction) -> Option<(usize, bool)> {
    let Some(ActionEffectProgram::UpsertInputObject {
        object_kind,
        object_id_field,
        write_mode: UpsertWriteMode::UpdateOnly,
        ..
    }) = &admitted.root.effect_program
    else {
        return None;
    };
    admitted.root.slice.iter().enumerate().find_map(|(idx, s)| {
        let is_self = s.object_type.as_str() == object_kind.as_str()
            && matches!(
                &s.key,
                SliceKey::Property { from, property }
                    if from == "input" && property.as_str() == object_id_field.as_str()
            );
        if !is_self {
            return None;
        }
        let depended_on = admitted.root.slice.iter().any(|other| {
            matches!(
                &other.key,
                SliceKey::Property { from, .. } if from == &s.name
            )
        });
        Some((idx, !depended_on))
    })
}

fn create_only_candidates<'p>(
    pack: &'p AdmittedPack,
    target_ty_name: &str,
    input: &JsonObject,
) -> Vec<(usize, &'p AdmittedAction, &'p str)> {
    let mut candidates: Vec<(usize, &'p AdmittedAction, &'p str)> = pack
        .actions
        .iter()
        .filter_map(|action| {
            let Some(ActionEffectProgram::UpsertInputObject {
                object_kind,
                object_id_field,
                write_mode: UpsertWriteMode::CreateOnly,
                ..
            }) = &action.root.effect_program
            else {
                return None;
            };
            if object_kind != target_ty_name {
                return None;
            }
            let overlap = action
                .root
                .input_schema
                .get("properties")
                .and_then(IrJsonValue::as_object)
                .map_or(0, |props| {
                    props.keys().filter(|k| input.contains_key(*k)).count()
                });
            Some((overlap, action, object_id_field.as_str()))
        })
        .collect();
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.0));
    candidates
}

const CYCLIC_SEED_PREFIX: &str = "cyclic creator seeding dependency";

/// Fallback seeder for an `update_only` target object whose laws require
/// governed links or derived fields: invokes a matching `create_only` action on
/// the same entity type using synthesized defaults overlaid with the fixture
/// input.
#[allow(
    clippy::too_many_arguments,
    reason = "threads pack, catalog, host, target binding, and active recursion cycle guard"
)]
pub(super) fn seed_update_target_via_creator<H: PackHost>(
    pack: &AdmittedPack,
    catalog: &TypeCatalog<'_>,
    host: &mut H,
    target_ty_name: &str,
    target_id: &str,
    input: &JsonObject,
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<bool, String> {
    let Some(target_ty) = pack
        .object_types
        .iter()
        .find(|ty| ty.name.as_str() == target_ty_name)
    else {
        return Ok(false);
    };
    for (_overlap, creator, object_id_field) in create_only_candidates(pack, target_ty_name, input)
    {
        let mut create_input = synthesize_object(pack, target_ty, target_id, seq);
        for (k, v) in input {
            create_input.insert(k.clone(), v.clone());
        }
        create_input.insert(
            object_id_field.to_owned(),
            JsonValue::String(target_id.to_owned()),
        );
        fill_missing_action_input_fields(
            &creator.root.input_schema,
            &mut create_input,
            target_id,
            seq,
        );
        if let Err(err) = seed_create_links_and_slice_targets_with_visiting(
            pack,
            catalog,
            creator,
            &mut create_input,
            host,
            seq,
            visiting,
        ) {
            if err.starts_with(CYCLIC_SEED_PREFIX) {
                return Err(err);
            }
            continue;
        }
        encode_action_wire_input(&creator.root.input_schema, &mut create_input);
        for field in norn_kernel::pack_mbt_support::server_derived_input_fields(&creator.root) {
            create_input.remove(&field);
        }
        if commit_seeded_creator(
            host,
            catalog,
            creator,
            target_ty_name,
            target_id,
            create_input,
        ) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn should_seed_self_before_states(
    pack: &AdmittedPack,
    admitted: &AdmittedAction,
    self_slice: Option<(usize, bool)>,
    input: &JsonObject,
    desired_states: &BTreeMap<String, (String, String)>,
) -> bool {
    self_slice.is_some_and(|(idx, can_defer)| {
        can_defer
            && admitted.root.slice.get(idx).is_some_and(|spec| {
                creator_needs_pre_state(pack, spec.object_type.as_str(), input, desired_states)
            })
    })
}

pub(super) fn walk_existing_object_to_state<H: PackHost>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    target_ty: &ObjectTypeDef,
    lc_prop: &str,
    target_id: &str,
    stored: Option<&JsonObject>,
    target_state: &str,
) -> Result<(), String> {
    let Some(current) = stored
        .and_then(|vals| vals.get(lc_prop))
        .and_then(JsonValue::as_str)
    else {
        return Ok(());
    };
    if current == target_state {
        return Ok(());
    }
    let lifecycles = catalog.lifecycles(&target_ty.name);
    let Some(lc) = lifecycles.values().find(|l| l.property.as_str() == lc_prop) else {
        return Ok(());
    };
    let Some(path) = bfs_path_between(lc, current, target_state) else {
        return Ok(());
    };
    let ty_name = target_ty.name.as_str();
    for (idx, transition_id) in path.iter().enumerate() {
        let nonce = u64::try_from(idx).unwrap_or(0).saturating_add(1);
        super::fire_transition_decision(
            host,
            catalog,
            ty_name,
            lc_prop,
            target_id,
            transition_id,
            nonce,
        )
        .map_err(|err| format!("advance {ty_name}/{target_id} via {transition_id}: {err}"))?;
    }
    Ok(())
}

fn bfs_path_between(
    lc: &norn_kernel::pack_mbt_support::Lifecycle,
    start: &str,
    goal: &str,
) -> Option<Vec<String>> {
    use std::collections::VecDeque;
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    visited.insert(start.to_owned());
    queue.push_back((start.to_owned(), Vec::new()));
    while let Some((state, path)) = queue.pop_front() {
        for tr in &lc.transitions {
            if !tr.from.iter().any(|src| src == &state) {
                continue;
            }
            let mut next_path = path.clone();
            next_path.push(tr.id.as_str().to_owned());
            if tr.to == goal {
                return Some(next_path);
            }
            if visited.insert(tr.to.clone()) {
                queue.push_back((tr.to.clone(), next_path));
            }
        }
    }
    None
}

/// Returns true when a `create_only` creator of `target_ty_name` requires a
/// sibling slice target to be in an earlier lifecycle state than the calling
/// `update_only` action's `desired_states` (e.g., `draft` order to create a
/// line before transitioning the order to `submitted` for receipt updates).
pub(super) fn creator_needs_pre_state(
    pack: &AdmittedPack,
    target_ty_name: &str,
    input: &JsonObject,
    desired_states: &BTreeMap<String, (String, String)>,
) -> bool {
    if desired_states.is_empty() {
        return false;
    }
    create_only_candidates(pack, target_ty_name, input)
        .into_iter()
        .any(|(_overlap, creator, _id_field)| {
            let creator_states = parse_slice_precondition_states(&creator.root.preconditions);
            creator_states
                .iter()
                .any(|(slice_name, (prop, creator_state))| {
                    desired_states
                        .get(slice_name)
                        .is_some_and(|(d_prop, d_state)| d_prop == prop && d_state != creator_state)
                })
        })
}

/// Splits `text` on a single top-level comparison operator (`<=` or `>=`),
/// ignoring quoted strings and nested parentheses.
fn split_top_level_cmp<'a>(text: &'a str, op: &str) -> Option<(&'a str, &'a str)> {
    let mut depth = 0_usize;
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in text.char_indices() {
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => in_quote = Some(ch),
            '(' => depth = depth.saturating_add(1),
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => {
                let rest = text.get(idx..).unwrap_or("");
                if rest.starts_with(op) {
                    return Some((text.get(..idx)?, rest.get(op.len()..)?));
                }
            }
            _ => {}
        }
    }
    None
}

/// Extracts `(input_field, aggregate_name)` pairs from `input.X <= aggregates.Y`
/// or `aggregates.Y >= input.X` conjuncts in `preconditions`.
pub(super) fn aggregate_upper_bounds(preconditions: &[ZenExpression]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for expr in preconditions {
        let mut conjuncts = Vec::new();
        collect_top_level_conjuncts(expr.as_str(), &mut conjuncts);
        for conj in conjuncts {
            let first = split_top_level_logic(conj, "||", "or")
                .into_iter()
                .next()
                .unwrap_or(conj);
            let first = strip_outer_parens(first);
            let pair = if let Some((lhs, rhs)) = split_top_level_cmp(first, "<=") {
                Some((unwrap_operand(lhs), unwrap_operand(rhs)))
            } else if let Some((lhs, rhs)) = split_top_level_cmp(first, ">=") {
                Some((unwrap_operand(rhs), unwrap_operand(lhs)))
            } else {
                None
            };
            if let Some((lo, hi)) = pair
                && let Some(field) = lo.strip_prefix("input.").filter(|f| is_plain_field(f))
                && let Some(agg) = hi.strip_prefix("aggregates.").filter(|a| is_plain_field(a))
            {
                out.push((field.to_owned(), agg.to_owned()));
            }
        }
    }
    out
}

/// Seeds matching aggregate member objects (via their admitted `create_only`
/// actions) when a precondition requires `input.<field> <= aggregates.<name>`
/// over a `Sum` aggregate, so authorized controls can reconcile nonzero values
/// without weakening physical-evidence guards.
pub(super) fn seed_aggregate_members<H: PackHost>(
    pack: &AdmittedPack,
    catalog: &TypeCatalog<'_>,
    admitted: &AdmittedAction,
    input: &JsonObject,
    host: &mut H,
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<(), String> {
    if admitted.root.aggregates.is_empty() {
        return Ok(());
    }
    for (input_field, agg_name) in aggregate_upper_bounds(&admitted.root.preconditions) {
        let Some(agg) = admitted
            .root
            .aggregates
            .iter()
            .find(|item| item.name == agg_name)
        else {
            continue;
        };
        let AggregateFunction::Sum { property: sum_prop } = &agg.aggregate else {
            continue;
        };
        let Some(bound_val) = input.get(&input_field).cloned() else {
            continue;
        };
        let mut required_fields: Vec<(String, JsonValue)> = Vec::new();
        for (filter_prop, filter_input) in &agg.filter {
            if let Some(val) = input.get(filter_input).cloned() {
                required_fields.push((filter_prop.as_str().to_owned(), val));
            }
        }
        required_fields.push((sum_prop.as_str().to_owned(), bound_val));
        let mut seed_input = JsonObject::new();
        for (k, v) in &required_fields {
            seed_input.insert(k.clone(), v.clone());
        }
        for shared_key in ["unit", "currency"] {
            if let Some(val) = input.get(shared_key).cloned() {
                seed_input.entry(shared_key.to_owned()).or_insert(val);
            }
        }
        let member_id = format!("mbt-agg-{agg_name}-{seq}");
        seed_aggregate_member_via_creator(
            pack,
            catalog,
            host,
            agg.object_type.as_str(),
            &member_id,
            &seed_input,
            &required_fields,
            seq,
            visiting,
        )?;
    }
    Ok(())
}

fn commit_seeded_creator<H: PackHost>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    creator: &AdmittedAction,
    target_ty_name: &str,
    target_id: &str,
    create_input: JsonObject,
) -> bool {
    let scope: BTreeMap<String, String> = creator
        .root
        .scope_required
        .iter()
        .map(|dim| (dim.clone(), format!("mbt-{dim}")))
        .collect();
    let key = format!(
        "seed-agg-{target_ty_name}-{target_id}-{}",
        host.ledger_len()
    );
    let call = ActionCall {
        action: &creator.root,
        action_artifact_id: &creator.artifact_id,
        action_version: &creator.version,
        scope,
        actor: "mbt-seed-creator".to_owned(),
        approved_intent: None,
        input: create_input,
        idempotency_key: key.clone(),
        object_type: None,
        turn: DecisionTurn {
            id: key,
            now: host.logical_now(),
            world: World::Main,
            consumes: None,
        },
        trace: None,
    };
    matches!(
        commit_action(host, catalog, &call, &Seeder),
        Ok(ActionOutcome::Committed { .. })
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "invokes matching create_only creator for an aggregate member while preserving filter bindings and cycle guard"
)]
fn seed_aggregate_member_via_creator<H: PackHost>(
    pack: &AdmittedPack,
    catalog: &TypeCatalog<'_>,
    host: &mut H,
    target_ty_name: &str,
    target_id: &str,
    seed_input: &JsonObject,
    required_fields: &[(String, JsonValue)],
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<bool, String> {
    let Some(target_ty) = pack
        .object_types
        .iter()
        .find(|ty| ty.name.as_str() == target_ty_name)
    else {
        return Ok(false);
    };
    for (_overlap, creator, object_id_field) in
        create_only_candidates(pack, target_ty_name, seed_input)
    {
        for zero_other_decimals in [false, true] {
            let mut create_input = synthesize_object(pack, target_ty, target_id, seq);
            if zero_other_decimals {
                for prop in &target_ty.properties {
                    if matches!(prop.property_type, PropertyType::Decimal { .. }) {
                        create_input.insert(prop.id.as_str().to_owned(), JsonValue::from(0_i64));
                    }
                }
            }
            for (k, v) in seed_input {
                create_input.insert(k.clone(), v.clone());
            }
            create_input.insert(
                object_id_field.to_owned(),
                JsonValue::String(target_id.to_owned()),
            );
            fill_missing_action_input_fields(
                &creator.root.input_schema,
                &mut create_input,
                target_id,
                seq,
            );
            if let Err(err) = seed_create_links_and_slice_targets_with_visiting(
                pack,
                catalog,
                creator,
                &mut create_input,
                host,
                seq,
                visiting,
            ) {
                if err.starts_with(CYCLIC_SEED_PREFIX) {
                    return Err(err);
                }
                continue;
            }
            if !required_fields
                .iter()
                .all(|(k, expected)| create_input.get(k) == Some(expected))
            {
                break;
            }
            encode_action_wire_input(&creator.root.input_schema, &mut create_input);
            for field in norn_kernel::pack_mbt_support::server_derived_input_fields(&creator.root) {
                create_input.remove(&field);
            }
            if commit_seeded_creator(
                host,
                catalog,
                creator,
                target_ty_name,
                target_id,
                create_input,
            ) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use norn_kernel::pack_mbt_support::ZenExpression;

    use super::{
        aggregate_upper_bounds, extract_mul_input_field, is_plain_field, precondition_equalities,
        unwrap_operand,
    };

    #[test]
    fn aggregate_upper_bounds_extracts_input_le_aggregate() {
        let exprs = [ZenExpression(
            "(slice.order.status == 'submitted' or slice.order.status == 'partially_received') \
             and input.received_qty <= aggregates.shipped_receipts_qty \
             and aggregates.budget_cap >= input.amount"
                .to_owned(),
        )];
        assert_eq!(
            aggregate_upper_bounds(&exprs),
            vec![
                ("received_qty".to_owned(), "shipped_receipts_qty".to_owned()),
                ("amount".to_owned(), "budget_cap".to_owned()),
            ]
        );
    }

    #[test]
    fn operand_unwrapping_and_product_matching_keep_plain_fields() {
        assert_eq!(
            unwrap_operand("timestamp(input.period_start)"),
            "input.period_start"
        );
        assert_eq!(
            unwrap_operand("(slice.existing.on_hand_count_id ?? '')"),
            "slice.existing.on_hand_count_id"
        );
        assert!(!is_plain_field("avg_weekly_sales_qty * input.sales_weeks"));
        assert_eq!(
            extract_mul_input_field("(input.avg_weekly_sales_qty * input.sales_weeks)"),
            Some("avg_weekly_sales_qty")
        );
    }

    #[test]
    fn deeply_left_nested_conjunctions_preserve_innermost_equalities() {
        let mut expr = "input.book_epoch == '1970-01-01T00:00:00Z'".to_owned();
        for idx in 0..34_usize {
            expr = format!("({expr}) and (input.f{idx} == 'v{idx}')");
        }
        let pairs = precondition_equalities(&[ZenExpression(expr)]);
        assert_eq!(pairs.len(), 35);
        assert_eq!(
            pairs.first(),
            Some(&(
                "input.book_epoch".to_owned(),
                "'1970-01-01T00:00:00Z'".to_owned()
            ))
        );
        assert_eq!(
            pairs.last(),
            Some(&("input.f33".to_owned(), "'v33'".to_owned()))
        );
    }

    #[test]
    fn desired_state_map_preserves_property_and_state_tuple() {
        let desired = super::parse_slice_precondition_states(&[ZenExpression(
            "slice.order.status == 'submitted'".to_owned(),
        )]);
        assert_eq!(
            desired.get("order"),
            Some(&("status".to_owned(), "submitted".to_owned()))
        );
        assert!(super::CYCLIC_SEED_PREFIX.starts_with("cyclic creator"));
    }

    struct CyclicHost {
        cell: crate::cell_host::MemoryCell<
            norn_kernel::FactEvent,
            norn_kernel::cell_host::JsonObject,
            norn_kernel::cell_host::JsonObject,
        >,
        now: norn_kernel::LogicalTime,
    }

    impl norn_kernel::CellHost for CyclicHost {
        type Event = norn_kernel::FactEvent;
        type Command = norn_kernel::cell_host::JsonObject;
        type Input = norn_kernel::cell_host::JsonObject;
        type Error = std::convert::Infallible;
        fn load(
            &self,
            key: &norn_kernel::cell_host::FactKey,
        ) -> Result<norn_kernel::cell_host::FactState, Self::Error> {
            self.cell.load(key)
        }
        fn load_link(
            &self,
            key: &norn_kernel::cell_host::LinkKey,
        ) -> Result<norn_kernel::cell_host::LinkState, Self::Error> {
            self.cell.load_link(key)
        }
        fn commit(
            &mut self,
            commit: norn_kernel::cell_host::CellCommit<Self::Event, Self::Command, Self::Input>,
        ) -> Result<
            norn_kernel::cell_host::CommitReceipt,
            norn_kernel::cell_host::CommitError<Self::Error>,
        > {
            self.cell.commit(commit)
        }
        fn perform(
            &mut self,
        ) -> Result<Option<norn_kernel::cell_host::Performed<Self::Input>>, Self::Error> {
            self.cell.perform()
        }
        fn observe(
            &mut self,
        ) -> Result<Option<norn_kernel::cell_host::Observed<Self::Input>>, Self::Error> {
            self.cell.observe()
        }
        fn clock(
            &mut self,
        ) -> Result<Option<norn_kernel::cell_host::DueTimer<Self::Input>>, Self::Error> {
            self.cell.clock()
        }
        fn publish(
            &mut self,
            receipt: &norn_kernel::cell_host::CommitReceipt,
        ) -> Result<(), Self::Error> {
            self.cell.publish(receipt)
        }
    }

    impl super::PackHost for CyclicHost {
        fn ledger_len(&self) -> usize {
            self.cell.ledger().len()
        }
        fn logical_now(&self) -> norn_kernel::LogicalTime {
            self.now
        }
        fn advance_clock(&mut self, delta_millis: u64) {
            self.now = norn_kernel::LogicalTime::from_millis(
                self.now.as_millis().saturating_add(delta_millis),
            );
        }
        fn verify_ledger(&self) -> Result<(), String> {
            Ok(())
        }
        fn reopen(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    fn cyclic_entity(
        name: &str,
        id_prop: &str,
    ) -> Result<norn_kernel::pack_mbt_support::ObjectTypeDef, String> {
        serde_json::from_value(serde_json::json!({
            "name": name,
            "identity": [{ "name": "primary", "properties": [id_prop] }],
            "properties": [
                { "id": id_prop, "type": { "kind": "text" } },
                { "id": "created_by", "type": { "kind": "text" }, "protected": true }
            ]
        }))
        .map_err(|err| format!("{name}: {err}"))
    }

    fn cyclic_creator(
        action_id: &str,
        kind: &str,
        id_field: &str,
        dep_type: &str,
        dep_field: &str,
    ) -> Result<super::AdmittedAction, String> {
        let root: norn_kernel::pack_mbt_support::ActionRoot =
            serde_json::from_value(serde_json::json!({
                "actionId": action_id,
                "scopeRequired": ["orgId", "environmentId"],
                "idempotent": true,
                "ledgered": true,
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": [id_field, dep_field, "created_by"],
                    "properties": {
                        id_field: { "type": "string" },
                        dep_field: { "type": "string" },
                        "created_by": { "type": "string" }
                    }
                },
                "outputSchema": { "type": "object", "additionalProperties": false, "properties": {} },
                "derive": [
                    { "field": "created_by", "expression": "actor.subjectId", "inputRequired": false }
                ],
                "slice": [
                    {
                        "name": "dep",
                        "objectType": dep_type,
                        "key": { "property": { "from": "input", "property": dep_field } }
                    }
                ],
                "writes": [{ "change": "created", "entityKind": kind }],
                "effectProgram": {
                    "kind": "upsert_input_object",
                    "objectKind": kind,
                    "objectIdField": id_field,
                    "writeMode": { "kind": "create_only" },
                    "entityArtifactId": format!("{kind}.entity"),
                    "entityArtifactVersion": "0.1.0"
                }
            }))
            .map_err(|err| format!("{action_id}: {err}"))?;
        Ok(super::AdmittedAction {
            artifact_id: format!("{action_id}.action"),
            version: "0.1.0".to_owned(),
            root,
        })
    }

    #[test]
    fn cyclic_creator_seeding_graph_terminates_immediately_with_cycle_error() -> Result<(), String>
    {
        use norn_kernel::cell_host::{JsonObject, JsonValue};

        let pack = super::AdmittedPack {
            name: "cyclic-test".to_owned(),
            object_types: vec![
                cyclic_entity("ex.Alpha", "alpha_id")?,
                cyclic_entity("ex.Beta", "beta_id")?,
            ],
            actions: vec![
                cyclic_creator(
                    "ex.alpha.create",
                    "ex.Alpha",
                    "alpha_id",
                    "ex.Beta",
                    "beta_id",
                )?,
                cyclic_creator(
                    "ex.beta.create",
                    "ex.Beta",
                    "beta_id",
                    "ex.Alpha",
                    "alpha_id",
                )?,
            ],
            ..super::AdmittedPack::default()
        };
        let catalog = pack.type_catalog(&[]);
        let mut host = CyclicHost {
            cell: crate::cell_host::MemoryCell::new(|cmd: &norn_kernel::Command<JsonObject>| {
                cmd.payload.clone()
            }),
            now: norn_kernel::LogicalTime::from_millis(1_000),
        };
        let mut input = JsonObject::from([
            ("alpha_id".to_owned(), JsonValue::String("A-1".to_owned())),
            ("beta_id".to_owned(), JsonValue::String("B-1".to_owned())),
        ]);
        let Some(alpha_creator) = pack.actions.first() else {
            return Err("missing alpha creator".to_owned());
        };
        let Err(err) = super::super::seed::seed_create_links_and_slice_targets(
            &pack,
            &catalog,
            alpha_creator,
            &mut input,
            &mut host,
            1,
        ) else {
            return Err("cyclic creator graph must fail with cycle error".to_owned());
        };
        assert!(
            err.starts_with(super::CYCLIC_SEED_PREFIX),
            "expected error starting with '{}', got: {err}",
            super::CYCLIC_SEED_PREFIX
        );
        Ok(())
    }
}
