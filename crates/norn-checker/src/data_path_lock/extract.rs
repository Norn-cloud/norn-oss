//! Data paths read from the same extracted IR the `RED-TEAM-1` analyses use.

pub(super) mod access;
mod expr;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ActionCommand, ActionRoot, ArtifactEnvelope, JsonValue, LawIR, Lifecycle, ObjectTypeDef,
};
use sha2::{Digest as _, Sha256};

use self::access::{Policy, ReadGrants};
use self::expr::{core_facts, core_integer_require, integer_refusal, zen_facts};
use super::{DataPathEntry, DataPathLockfile, Grant, PathKind, TERMINAL_MARK};
use crate::red_team::{
    self, ExtractedSet, RedTeamReport, json_usize, v2_json_array, v2_json_get, v2_json_str,
};

const SYSTEM_PREFIX: &str = "__norn_";
const ROW_ALIAS: &str = "row";
const PROTECTED_LABEL: &str = "protected";

struct Index<'a> {
    set: &'a ExtractedSet,
    policies: BTreeMap<&'a str, Policy<'a>>,
    reads: BTreeMap<&'a str, ReadGrants>,
    lineages: BTreeMap<&'a str, BTreeSet<String>>,
    readers: BTreeMap<String, Vec<&'a str>>,
    generic: BTreeSet<String>,
    markings: BTreeMap<String, BTreeSet<String>>,
    stored: BTreeMap<&'a str, BTreeSet<String>>,
    laws: BTreeMap<String, BTreeSet<String>>,
}

impl<'a> Index<'a> {
    fn build(set: &'a ExtractedSet, paths: &mut Paths) -> Self {
        let mut idx = Self {
            set,
            policies: BTreeMap::new(),
            reads: BTreeMap::new(),
            lineages: BTreeMap::new(),
            readers: BTreeMap::new(),
            generic: BTreeSet::new(),
            markings: BTreeMap::new(),
            stored: BTreeMap::new(),
            laws: BTreeMap::new(),
        };
        for policy in &set.policies {
            let mut actions: BTreeMap<&str, BTreeSet<Grant>> = BTreeMap::new();
            for rule in &policy.rules {
                let grant = access::rule_grant(rule, paths);
                for action in &rule.actions {
                    actions.entry(action).or_default().extend(grant.clone());
                }
                idx.add_read(rule, grant.as_ref());
            }
            let generic = access::generic_edge(policy, paths);
            idx.generic.extend(generic.iter().cloned());
            if idx
                .policies
                .insert(policy.policy_id.as_str(), Policy { actions, generic })
                .is_some()
            {
                paths
                    .incomplete
                    .insert(format!("duplicate access policy `{}`", policy.policy_id));
            }
        }
        for (name, def) in &set.object_types {
            let mut sources = BTreeSet::new();
            for prop in red_team::effective_object_properties(set, def) {
                let field = format!("{}.{}", def.name.as_str(), prop.id.as_str());
                let mut labels: BTreeSet<String> = prop
                    .markings
                    .iter()
                    .map(|m| m.as_str().to_owned())
                    .collect();
                if prop.protected {
                    labels.insert(PROTECTED_LABEL.to_owned());
                }
                if !labels.is_empty() {
                    idx.markings.insert(field.clone(), labels);
                }
                sources.insert(field);
            }
            idx.stored.insert(name.as_str(), sources);
            let lineage = red_team::type_governed_subjects(set, def);
            for subject in &lineage {
                idx.readers.entry(subject.clone()).or_default().push(name);
            }
            idx.lineages.insert(name, lineage);
        }
        for (_, law) in &set.laws {
            idx.laws
                .entry(law.subject.clone())
                .or_default()
                .insert(law.id.clone());
        }
        idx
    }

    fn governing_laws(&self, ty: &str) -> BTreeSet<String> {
        let mut laws = BTreeSet::new();
        for subject in self.lineages.get(ty).into_iter().flatten() {
            if let Some(ids) = self.laws.get(subject) {
                laws.extend(ids.iter().cloned());
            }
        }
        laws
    }
}

#[derive(Default)]
struct Paths {
    entries: BTreeMap<String, (DataPathEntry, BTreeSet<String>)>,
    incomplete: BTreeSet<String>,
}

impl Paths {
    fn add(&mut self, entry: DataPathEntry) {
        let tf = entry.transform.clone();
        if let Some((existing, tfs)) = self.entries.get_mut(&entry.id) {
            existing.sources.extend(entry.sources);
            existing.control.extend(entry.control);
            existing.guards.extend(entry.guards);
            existing.grants.extend(entry.grants);
            existing.laws.extend(entry.laws);
            existing.markings.extend(entry.markings);
            existing.declassifications.extend(entry.declassifications);
            existing.transitions.extend(entry.transitions);
            existing.opaque.extend(entry.opaque);
            tfs.insert(tf);
        } else {
            self.entries
                .insert(entry.id.clone(), (entry, BTreeSet::from([tf])));
        }
    }

    fn finish(self) -> (Vec<DataPathEntry>, Vec<String>) {
        let paths = self
            .entries
            .into_values()
            .map(|(mut entry, tfs)| {
                if tfs.len() > 1 {
                    let parts: Vec<&str> = tfs.iter().map(String::as_str).collect();
                    entry.transform = sha256_hex(&parts.join("|"));
                }
                entry
            })
            .collect();
        (paths, self.incomplete.into_iter().collect())
    }
}

struct Scope<'a> {
    set: &'a ExtractedSet,
    aliases: BTreeMap<String, String>,
    inputs: BTreeSet<String>,
}

#[derive(Default)]
struct Facts {
    sources: BTreeSet<String>,
    declassify: BTreeSet<String>,
    opaque: BTreeSet<String>,
}

impl Facts {
    fn absorb(self, entry: &mut DataPathEntry) {
        entry.sources.extend(self.sources);
        entry.declassifications.extend(self.declassify);
        entry.opaque.extend(self.opaque);
    }
}

#[derive(Default)]
struct Common {
    grants: BTreeSet<Grant>,
    guards: BTreeSet<String>,
    control: BTreeSet<String>,
    declassifications: BTreeSet<String>,
    opaque: BTreeSet<String>,
}

impl Common {
    fn entry(&self, kind: PathKind, origin: &str, sink: &str) -> DataPathEntry {
        let mut e = DataPathEntry::new(kind, origin, sink);
        e.grants.clone_from(&self.grants);
        e.guards.clone_from(&self.guards);
        e.control.clone_from(&self.control);
        e.declassifications.clone_from(&self.declassifications);
        e.opaque.clone_from(&self.opaque);
        e
    }
}

pub(super) fn derive(artifacts: &[ArtifactEnvelope]) -> DataPathLockfile {
    let set = red_team::extract_set(artifacts);
    let mut paths = Paths::default();
    paths.incomplete.extend(
        set.decode_errors
            .iter()
            .map(|e| format!("undecodable artifact {e}")),
    );
    let index = Index::build(&set, &mut paths);
    let mut actions: Vec<&ActionRoot> = set.actions.iter().collect();
    actions.sort_by(|l, r| l.action_id.cmp(&r.action_id));
    for pair in actions.windows(2) {
        if let [l, r] = pair
            && l.action_id == r.action_id
        {
            paths
                .incomplete
                .insert(format!("duplicate action `{}`", l.action_id));
        }
    }
    for action in actions {
        action_paths(&index, action, &mut paths);
    }
    for ext in set.entity_v2_extensions.values() {
        for view in v2_json_array(ext, "views") {
            view_paths(&index, view, &mut paths);
        }
    }
    for name in set.object_types.keys() {
        let mut entry = DataPathEntry::new(PathKind::Read, name, &format!("read:{name}"));
        entry.grants = index.direct_gate(name);
        entry.opaque.clone_from(&index.generic);
        index.stored_sources(name, &mut entry);
        "stored".clone_into(&mut entry.transform);
        emit(&index, name, entry, &mut paths);
    }
    let report = red_team::analyze_red_team(artifacts);
    paths.incomplete.extend(
        report
            .evaluation_errors
            .iter()
            .map(|e| format!("red-team evaluation refused: {e}")),
    );
    let (entries, incomplete) = paths.finish();
    let mut laws: Vec<LawIR> = set.laws.iter().map(|(_, l)| l.clone()).collect();
    laws.sort_by_cached_key(|l| (l.id.clone(), serde_json::to_string(l).unwrap_or_default()));
    DataPathLockfile {
        paths: entries,
        laws,
        advisories: advisories(&report),
        incomplete,
    }
}

fn advisories(report: &RedTeamReport) -> Vec<String> {
    let mut out = BTreeSet::new();
    for (cat, findings) in report.to_json_value().as_object().into_iter().flatten() {
        if matches!(
            cat.as_str(),
            "rogueBlastRadius" | "evaluationErrors" | "decodeErrors"
        ) {
            continue;
        }
        for f in findings.as_array().map_or(&[][..], Vec::as_slice) {
            let desc = f.as_object().map_or_else(
                || f.to_string(),
                |obj| {
                    let fields: BTreeMap<&str, String> = obj
                        .iter()
                        .map(|(k, v)| {
                            (
                                k.as_str(),
                                v.as_str().map_or_else(|| v.to_string(), str::to_owned),
                            )
                        })
                        .collect();
                    fields
                        .iter()
                        .map(|(k, v)| format!("{k} = {v}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                },
            );
            out.insert(format!("red-team {cat}: {desc}"));
        }
    }
    out.into_iter().collect()
}

fn canonical_text(
    bytes: Result<Vec<u8>, norn_canonical::CanonicalJsonError>,
) -> Result<String, String> {
    String::from_utf8(bytes.map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

fn sha256_hex(text: &str) -> String {
    norn_canonical::hex::encode(&Sha256::digest(text.as_bytes()))
}

fn transform_hash(value: &JsonValue) -> String {
    let mut normalized = value.clone();
    if let JsonValue::Object(map) = &mut normalized {
        map.remove("ruleId");
        map.remove("ruleVersion");
    }
    sha256_hex(
        &serde_json::to_string(&normalized)
            .unwrap_or_else(|e| format!("unserializable transform: {e}")),
    )
}

fn input_source(name: &str) -> String {
    if name.starts_with(SYSTEM_PREFIX) {
        format!("system.{name}")
    } else {
        format!("input.{name}")
    }
}

fn action_paths(index: &Index<'_>, action: &ActionRoot, paths: &mut Paths) {
    let decl = red_team::action_v2_decl(action);
    let bindings = decl
        .and_then(|d| v2_json_get(d, "contract"))
        .map_or(&[][..], |c| v2_json_array(c, "bindings"));
    let scope = action_scope(index.set, action, bindings);
    let common = action_common(index, &scope, action, decl);
    index.action_reads(action, &common, paths);
    index.binding_reads(action, bindings, &common, paths);
    match decl {
        Some(decl) => v2_writes(index, &scope, action, decl, &common, paths),
        None => v1_writes(index, &scope, action, &common, paths),
    }
    for cmd in &action.commands {
        v1_command(index, &scope, action, cmd, &common, paths);
    }
    for cmd in red_team::action_v2_commands(action) {
        v2_command(index, &scope, action, cmd, &common, paths);
    }
}

fn action_scope<'a>(
    set: &'a ExtractedSet,
    action: &ActionRoot,
    bindings: &[JsonValue],
) -> Scope<'a> {
    let mut aliases: BTreeMap<String, String> = action
        .slice
        .iter()
        .map(|s| (s.name.clone(), s.object_type.as_str().to_owned()))
        .collect();
    for b in bindings {
        if let (Some(n), Some(ty)) = (v2_json_str(b, "name"), v2_json_str(b, "objectType")) {
            aliases.insert(n.to_owned(), ty.to_owned());
        }
    }
    let inputs = action
        .input_schema
        .get("properties")
        .and_then(JsonValue::as_object)
        .map_or_default(|p| p.keys().cloned().collect());
    Scope {
        set,
        aliases,
        inputs,
    }
}

fn action_common(
    index: &Index<'_>,
    scope: &Scope<'_>,
    action: &ActionRoot,
    decl: Option<&JsonValue>,
) -> Common {
    let mut common = Common::default();
    index.action_grants(action, &mut common);
    for expr in &action.preconditions {
        common
            .guards
            .insert(core_integer_require(expr).unwrap_or_else(|| {
                format!(
                    "require#{}",
                    sha256_hex(&serde_json::to_string(expr).unwrap_or_default())
                )
            }));
        let mut facts = Facts::default();
        core_facts(scope, expr, &mut facts);
        common.control.extend(facts.sources);
        common.opaque.extend(facts.opaque);
    }
    for pre in decl.map_or(&[][..], |d| v2_json_array(d, "preconditions")) {
        let Some(rule) = v2_json_get(pre, "rule") else {
            common
                .opaque
                .insert("a precondition carries no rule".to_owned());
            continue;
        };
        common.guards.insert(
            integer_refusal(rule).unwrap_or_else(|| format!("refuse#{}", transform_hash(rule))),
        );
        let facts = rule_facts(scope, rule);
        common.control.extend(facts.sources);
        common.declassifications.extend(facts.declassify);
        common.opaque.extend(facts.opaque);
    }
    let receipt = [decl, red_team::action_v2_ext(action)]
        .into_iter()
        .flatten()
        .filter_map(|c| v2_json_get(c, "acceptReceipt"))
        .find(|v| !matches!(v, JsonValue::Null));
    if let Some(r) = receipt {
        common
            .guards
            .insert(format!("acceptReceipt#{}", transform_hash(r)));
    }
    for p in &action.independent_of {
        common
            .guards
            .insert(format!("independentOf:{}", p.as_str()));
    }
    let contract = action
        .extensions
        .as_ref()
        .and_then(|e| e.get(crate::ifc::DECLASSIFICATION_SLOT));
    for rule in contract.map_or(&[][..], |c| v2_json_array(c, "rules")) {
        let list = |k: &str| -> String {
            let names: Vec<&str> = v2_json_array(rule, k)
                .iter()
                .filter_map(JsonValue::as_string)
                .collect();
            format!("[{}]", names.join(", "))
        };
        common.declassifications.insert(format!(
            "{}: {} -> {}",
            v2_json_str(rule, "sink").unwrap_or("?"),
            list("fromMarkings"),
            list("toMarkings")
        ));
    }
    common
}

fn v2_writes(
    index: &Index<'_>,
    scope: &Scope<'_>,
    action: &ActionRoot,
    decl: &JsonValue,
    common: &Common,
    paths: &mut Paths,
) {
    let fired: BTreeSet<_> = red_team::v2_action_transitions(index.set, action)
        .into_iter()
        .collect();
    for write in v2_json_array(decl, "writes") {
        let (Some(ty), Some(prop)) = (
            v2_json_str(write, "objectType"),
            v2_json_str(write, "property"),
        ) else {
            paths.incomplete.insert(format!(
                "action `{}` declares a write without objectType and property",
                action.action_id
            ));
            continue;
        };
        let sink = format!("{ty}.{prop}");
        let mut entry = common.entry(PathKind::Write, &action.action_id, &sink);
        if let Some(rule) = v2_json_get(write, "rule") {
            rule_facts(scope, rule).absorb(&mut entry);
            entry.transform = transform_hash(rule);
        } else {
            entry
                .opaque
                .insert(format!("the write to `{sink}` carries no rule"));
        }
        entry.transitions = write_transitions(index.set, &fired, ty, prop);
        emit(index, ty, entry, paths);
    }
}

fn v1_writes(
    index: &Index<'_>,
    scope: &Scope<'_>,
    action: &ActionRoot,
    common: &Common,
    paths: &mut Paths,
) {
    let transform = match serde_json::to_value(action) {
        Ok(mut v) => {
            if let Some(obj) = v.as_object_mut() {
                for k in ["actionId", "title", "description", "extensions"] {
                    obj.remove(k);
                }
            }
            sha256_hex(&v.to_string())
        }
        Err(e) => format!("unserializable action: {e}"),
    };
    let sync = action
        .synchronous_rule
        .as_ref()
        .map(|r| serde_json::to_string(r).unwrap_or_default());
    for write in &action.writes {
        let mut entry = common.entry(
            PathKind::Write,
            &action.action_id,
            &format!("{}.*", write.entity_kind),
        );
        entry.sources = scope
            .inputs
            .iter()
            .map(String::as_str)
            .map(input_source)
            .collect();
        entry.transform.clone_from(&transform);
        if let Some(rule) = &sync {
            entry
                .opaque
                .insert(format!("synchronous rule writer {rule}"));
        }
        emit(index, &write.entity_kind, entry, paths);
    }
}

fn v1_command(
    index: &Index<'_>,
    scope: &Scope<'_>,
    action: &ActionRoot,
    cmd: &ActionCommand,
    common: &Common,
    paths: &mut Paths,
) {
    let op = serde_json::to_string(&cmd.operation).unwrap_or_default();
    let sink = format!(
        "connector:{}/{}#{}",
        cmd.connector,
        cmd.doctype,
        op.trim_matches('"')
    );
    let mut entry = common.entry(PathKind::Command, &action.action_id, &sink);
    let mut facts = Facts::default();
    for expr in cmd
        .name
        .iter()
        .chain(cmd.fields.values())
        .chain(cmd.expected_modified.iter())
    {
        core_facts(scope, expr, &mut facts);
    }
    facts.absorb(&mut entry);
    entry.transform = sha256_hex(&serde_json::to_string(cmd).unwrap_or_default());
    entry
        .opaque
        .insert(format!("external connector `{}`", cmd.connector));
    emit(index, "", entry, paths);
}

fn v2_command(
    index: &Index<'_>,
    scope: &Scope<'_>,
    action: &ActionRoot,
    cmd: &JsonValue,
    common: &Common,
    paths: &mut Paths,
) {
    let f = |k: &str| v2_json_str(cmd, k).unwrap_or("?");
    let sink = format!(
        "connector:{}/{}#{}",
        f("connector"),
        f("doctype"),
        f("operation")
    );
    let mut entry = common.entry(PathKind::Command, &action.action_id, &sink);
    let mut facts = Facts::default();
    walk(scope, &[], cmd, &mut facts);
    for expr in v2_json_get(cmd, "fields")
        .and_then(JsonValue::as_object)
        .into_iter()
        .flat_map(|m| m.values())
    {
        if let Some(text) = expr.as_string() {
            zen_facts(scope, text, &mut facts);
        }
    }
    facts.absorb(&mut entry);
    entry.transform = transform_hash(cmd);
    entry
        .opaque
        .insert(format!("external connector `{}`", f("connector")));
    emit(index, "", entry, paths);
}

fn write_transitions(
    set: &ExtractedSet,
    fired: &BTreeSet<(String, String, String)>,
    ty: &str,
    prop: &str,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(def) = set.object_types.get(ty) else {
        return out;
    };
    for lc in red_team::effective_object_lifecycles(set, def) {
        if lc.property.as_str() != prop {
            continue;
        }
        for tr in &lc.transitions {
            let id = tr.id.as_str();
            if has_fired(fired, ty, prop, id) {
                let term = if leaves_terminal(lc, &tr.from) {
                    TERMINAL_MARK
                } else {
                    ""
                };
                out.insert(format!("{id}:{}->{}{term}", tr.from.join("|"), tr.to));
            }
        }
    }
    out
}

fn has_fired(fired: &BTreeSet<(String, String, String)>, ty: &str, prop: &str, id: &str) -> bool {
    fired.contains(&(ty.to_owned(), prop.to_owned(), id.to_owned()))
}

fn leaves_terminal(lc: &Lifecycle, from: &[String]) -> bool {
    from.iter().any(|s| lc.terminal.contains(s))
}

fn view_paths(index: &Index<'_>, view: &JsonValue, paths: &mut Paths) {
    let (Some(view_id), Some(from)) = (v2_json_str(view, "viewId"), v2_json_str(view, "from"))
    else {
        paths
            .incomplete
            .insert("a view declares no viewId or from".to_owned());
        return;
    };
    let scope = Scope {
        set: index.set,
        aliases: BTreeMap::from([(ROW_ALIAS.to_owned(), from.to_owned())]),
        inputs: BTreeSet::new(),
    };
    let grants = index.direct_gate(from);
    let filter = v2_json_get(view, "filter");
    let mut control = filter.map_or_else(Facts::default, |r| rule_facts(&scope, r));
    for key in v2_json_array(view, "groupBy") {
        if let Some(p) = key.as_string() {
            control.sources.insert(format!("{from}.{p}"));
        }
    }
    let filter_hash = filter.map_or_default(transform_hash);
    for col in v2_json_array(view, "select") {
        let name = v2_json_str(col, "name").unwrap_or("?");
        let mut entry =
            DataPathEntry::new(PathKind::View, view_id, &format!("view:{view_id}.{name}"));
        entry.grants.clone_from(&grants);
        entry.control.clone_from(&control.sources);
        entry.declassifications.clone_from(&control.declassify);
        entry.opaque.clone_from(&control.opaque);
        entry.opaque.extend(index.generic.iter().cloned());
        let val = v2_json_get(col, "value");
        if let Some(v) = val {
            column_facts(&scope, v, from).absorb(&mut entry);
        }
        entry.transform = sha256_hex(&format!(
            "{}|{filter_hash}",
            val.map_or_default(transform_hash)
        ));
        emit(index, from, entry, paths);
    }
}

fn column_facts(scope: &Scope<'_>, value: &JsonValue, from: &str) -> Facts {
    let mut facts = Facts::default();
    match v2_json_str(value, "kind") {
        Some("computed") => {
            if let Some(rule) = v2_json_get(value, "rule") {
                facts = rule_facts(scope, rule);
            }
        }
        Some("field" | "aggregate") => {
            match v2_json_get(value, "path").map(|p| resolve_path(scope, p)) {
                Some(Ok(field)) => {
                    facts.sources.insert(field);
                }
                Some(Err(edge)) => {
                    facts.opaque.insert(edge);
                }
                None => {
                    facts.sources.insert(format!("count({from})"));
                }
            }
        }
        Some(_) | None => {
            facts
                .opaque
                .insert("a view column has an unknown value kind".to_owned());
        }
    }
    facts
}

fn emit(index: &Index<'_>, ty: &str, mut entry: DataPathEntry, paths: &mut Paths) {
    if !ty.is_empty() {
        entry.laws.extend(index.governing_laws(ty));
    }
    let mut labels = BTreeSet::new();
    for field in entry.sources.iter().chain(std::iter::once(&entry.sink)) {
        if let Some(entity) = field.strip_suffix(".*") {
            let prefix = format!("{entity}.");
            for (k, ls) in index
                .markings
                .range(prefix.clone()..)
                .take_while(|(k, _)| k.starts_with(&prefix))
            {
                labels.extend(ls.iter().map(|l| format!("{k}:{l}")));
            }
        } else if let Some(ls) = index.markings.get(field) {
            labels.extend(ls.iter().map(|l| format!("{field}:{l}")));
        }
    }
    entry.markings.extend(labels);
    paths.add(entry);
}

fn rule_facts(scope: &Scope<'_>, rule: &JsonValue) -> Facts {
    let mut local = Scope {
        set: scope.set,
        aliases: scope.aliases.clone(),
        inputs: scope.inputs.clone(),
    };
    for decl in v2_json_array(rule, "slice") {
        if let (Some(n), Some(ty)) = (v2_json_str(decl, "name"), v2_json_str(decl, "objectType")) {
            local.aliases.insert(n.to_owned(), ty.to_owned());
        }
    }
    if let Some(params) = v2_json_get(rule, "params").and_then(JsonValue::as_object) {
        local.inputs.extend(params.keys().cloned());
    }
    let mut facts = Facts::default();
    if let Some(prog) = v2_json_get(rule, "program") {
        let params: Vec<&str> = v2_json_array(prog, "params")
            .iter()
            .filter_map(|p| v2_json_str(p, "name"))
            .collect();
        walk(&local, &params, prog, &mut facts);
    } else {
        facts.opaque.insert(format!(
            "rule `{}` has no typed program",
            v2_json_str(rule, "ruleId").unwrap_or("?")
        ));
    }
    facts
}

fn walk(scope: &Scope<'_>, params: &[&str], value: &JsonValue, facts: &mut Facts) {
    match value {
        JsonValue::Object(map) => {
            if let Some(kind) = map.get("kind").and_then(JsonValue::as_string) {
                match kind {
                    "read" | "exists" => {
                        match v2_json_get(value, "path").map(|p| resolve_path(scope, p)) {
                            Some(Ok(f)) => {
                                facts.sources.insert(f);
                            }
                            Some(Err(e)) => {
                                facts.opaque.insert(e);
                            }
                            None => {}
                        }
                    }
                    "param" => match v2_json_get(value, "param")
                        .and_then(json_usize)
                        .and_then(|i| params.get(i))
                    {
                        Some(n) => {
                            facts.sources.insert(input_source(n));
                        }
                        None => {
                            facts
                                .opaque
                                .insert("a program reads an undeclared parameter".to_owned());
                        }
                    },
                    "declassify" => {
                        facts.declassify.insert(format!(
                            "program rule {}",
                            v2_json_str(value, "rule").unwrap_or("?")
                        ));
                    }
                    "read-setting" => {
                        facts.sources.insert(format!(
                            "setting:{}",
                            v2_json_str(value, "key").unwrap_or("?")
                        ));
                    }
                    _ => {}
                }
            }
            for child in map.values() {
                walk(scope, params, child, facts);
            }
        }
        JsonValue::Array(items) => {
            for item in items {
                walk(scope, params, item, facts);
            }
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {}
    }
}

fn resolve_path(scope: &Scope<'_>, path: &JsonValue) -> Result<String, String> {
    let alias = v2_json_str(path, "alias").unwrap_or(ROW_ALIAS);
    let prop = v2_json_str(path, "property").ok_or("a read path names no property")?;
    let mut ty = scope
        .aliases
        .get(alias)
        .cloned()
        .ok_or_else(|| format!("unresolved read alias `{alias}`"))?;
    for hop in v2_json_array(path, "hops") {
        let hop = hop.as_string().ok_or("a link hop is not text")?;
        ty = link_target(scope.set, &ty, hop)
            .ok_or_else(|| format!("unresolved link hop `{hop}` from `{ty}`"))?;
    }
    Ok(format!("{ty}.{prop}"))
}

fn link_target(set: &ExtractedSet, ty: &str, hop: &str) -> Option<String> {
    let mut visited = BTreeSet::new();
    let mut cur = set.object_types.get(ty);
    while let Some(def) = cur {
        if !visited.insert(def.name.as_str()) {
            break;
        }
        if let Some(t) = own_link_target(def, hop) {
            return Some(t);
        }
        cur = def
            .extends
            .as_ref()
            .and_then(|p| set.object_types.get(p.as_str()));
    }
    None
}

fn own_link_target(def: &ObjectTypeDef, hop: &str) -> Option<String> {
    def.links
        .iter()
        .find(|l| l.id.as_str() == hop)
        .map(|l| l.target.as_str().to_owned())
}
