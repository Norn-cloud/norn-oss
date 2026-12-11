//! Data paths read from the same extracted IR the `RED-TEAM-1` analyses use.

mod zen;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::{AccessCondition, AccessRule, READ_ACTION, SLICE_READ_ACTION};
use norn_ir::{
    ActionCommand, ActionRoot, ArtifactEnvelope, JsonValue, LawIR, Lifecycle, ObjectTypeDef,
};
use sha2::{Digest as _, Sha256};

use self::zen::zen_facts;
use super::{DataPathEntry, DataPathLockfile, Grant, PathKind, TERMINAL_MARK};
use crate::red_team::{
    self, ExtractedSet, RedTeamReport, json_usize, v2_json_array, v2_json_get, v2_json_str,
};

const SYSTEM_PREFIX: &str = "__norn_";
const ROW_ALIAS: &str = "row";
const PROTECTED_LABEL: &str = "protected";

struct Policy<'a> {
    actions: BTreeMap<&'a str, BTreeSet<Grant>>,
    generic: bool,
}

struct Index<'a> {
    set: &'a ExtractedSet,
    policies: BTreeMap<&'a str, Policy<'a>>,
    reads: BTreeMap<&'a str, BTreeSet<Grant>>,
    lineages: BTreeMap<&'a str, BTreeSet<String>>,
    readers: BTreeMap<String, Vec<&'a str>>,
    generic: BTreeSet<String>,
    markings: BTreeMap<String, BTreeSet<String>>,
    laws: BTreeMap<String, BTreeSet<String>>,
}

impl<'a> Index<'a> {
    fn build(set: &'a ExtractedSet, paths: &mut Paths) -> Self {
        let mut index = Self {
            set,
            policies: BTreeMap::new(),
            reads: BTreeMap::new(),
            lineages: BTreeMap::new(),
            readers: BTreeMap::new(),
            generic: BTreeSet::new(),
            markings: BTreeMap::new(),
            laws: BTreeMap::new(),
        };
        for policy in &set.policies {
            let mut actions: BTreeMap<&str, BTreeSet<Grant>> = BTreeMap::new();
            for rule in &policy.rules {
                let grant = rule_grant(rule, paths);
                for action in &rule.actions {
                    actions.entry(action).or_default().extend(grant.clone());
                }
                index.add_read(rule, grant.as_ref());
            }
            let generic = !policy.generic_rules.is_empty();
            if generic {
                index.generic.insert(generic_edge(&policy.policy_id));
            }
            if index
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
            index.add_markings(def);
            let lineage = red_team::type_governed_subjects(set, def);
            for subject in &lineage {
                index.readers.entry(subject.clone()).or_default().push(name);
            }
            index.lineages.insert(name, lineage);
        }
        for (_, law) in &set.laws {
            index
                .laws
                .entry(law.subject.clone())
                .or_default()
                .insert(law.id.clone());
        }
        index
    }

    fn add_read(&mut self, rule: &'a AccessRule, grant: Option<&Grant>) {
        for action in &rule.actions {
            if action == READ_ACTION || action == SLICE_READ_ACTION {
                let governed = self.reads.entry(rule.resource_type.as_str()).or_default();
                if action == READ_ACTION {
                    governed.extend(grant.cloned());
                }
            }
        }
    }

    fn action_grants(&self, action: &ActionRoot, common: &mut Common) {
        let Some(access) = &action.access else {
            common.grants.insert(Grant::ungoverned());
            return;
        };
        let Some((policy_id, policy)) = self
            .set
            .policy_artifacts
            .get(&access.artifact_id)
            .and_then(|id| self.policies.get_key_value(id.as_str()))
        else {
            return;
        };
        if policy.generic {
            common.opaque.insert(generic_edge(policy_id));
        }
        if let Some(grants) = policy.actions.get(action.action_id.as_str()) {
            common.grants.extend(grants.iter().cloned());
        }
    }

    fn read_gate(&self, object_type: &str) -> BTreeSet<Grant> {
        let Some(readable) = self.readers.get(object_type) else {
            return self.lineage_gate(&BTreeSet::from([object_type.to_owned()]));
        };
        let lineages = readable.iter().filter_map(|name| self.lineages.get(name));
        lineages.fold(BTreeSet::from([Grant::default()]), |gate, lineage| {
            conjoin(&gate, &self.lineage_gate(lineage))
        })
    }

    fn lineage_gate(&self, lineage: &BTreeSet<String>) -> BTreeSet<Grant> {
        lineage
            .iter()
            .filter_map(|subject| self.reads.get(subject.as_str()))
            .fold(None, |gate: Option<BTreeSet<Grant>>, grants| {
                Some(gate.map_or_else(|| grants.clone(), |gate| conjoin(&gate, grants)))
            })
            .unwrap_or_else(|| BTreeSet::from([Grant::ungoverned()]))
    }

    fn add_markings(&mut self, def: &ObjectTypeDef) {
        for property in red_team::effective_object_properties(self.set, def) {
            let mut labels: BTreeSet<String> = property
                .markings
                .iter()
                .map(|marking| marking.as_str().to_owned())
                .collect();
            if property.protected {
                labels.insert(PROTECTED_LABEL.to_owned());
            }
            if !labels.is_empty() {
                self.markings.insert(
                    format!("{}.{}", def.name.as_str(), property.id.as_str()),
                    labels,
                );
            }
        }
    }

    fn governing_laws(&self, def: &ObjectTypeDef) -> BTreeSet<String> {
        let mut laws = BTreeSet::new();
        for subject in red_team::type_governed_subjects(self.set, def) {
            if let Some(ids) = self.laws.get(&subject) {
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
        let transform = entry.transform.clone();
        if let Some((existing, transforms)) = self.entries.get_mut(&entry.id) {
            merge(existing, entry);
            transforms.insert(transform);
        } else {
            self.entries
                .insert(entry.id.clone(), (entry, BTreeSet::from([transform])));
        }
    }

    fn finish(self) -> (Vec<DataPathEntry>, Vec<String>) {
        let paths = self
            .entries
            .into_values()
            .map(|(mut entry, transforms)| {
                if transforms.len() > 1 {
                    let parts: Vec<&str> = transforms.iter().map(String::as_str).collect();
                    entry.transform = sha256_hex(&parts.join("|"));
                }
                entry
            })
            .collect();
        (paths, self.incomplete.into_iter().collect())
    }
}

fn merge(into: &mut DataPathEntry, from: DataPathEntry) {
    into.sources.extend(from.sources);
    into.control.extend(from.control);
    into.guards.extend(from.guards);
    into.grants.extend(from.grants);
    into.laws.extend(from.laws);
    into.markings.extend(from.markings);
    into.declassifications.extend(from.declassifications);
    into.transitions.extend(from.transitions);
    into.opaque.extend(from.opaque);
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
        let mut entry = DataPathEntry::new(kind, origin, sink);
        entry.grants.clone_from(&self.grants);
        entry.guards.clone_from(&self.guards);
        entry.control.clone_from(&self.control);
        entry.declassifications.clone_from(&self.declassifications);
        entry.opaque.clone_from(&self.opaque);
        entry
    }
}

pub(super) fn derive(artifacts: &[ArtifactEnvelope]) -> DataPathLockfile {
    let set = red_team::extract_set(artifacts);
    let mut paths = Paths::default();
    paths.incomplete.extend(
        set.decode_errors
            .iter()
            .map(|error| format!("undecodable artifact {error}")),
    );
    let index = Index::build(&set, &mut paths);
    let mut actions: Vec<&ActionRoot> = set.actions.iter().collect();
    actions.sort_by(|left, right| left.action_id.cmp(&right.action_id));
    for pair in actions.windows(2) {
        if let [left, right] = pair
            && left.action_id == right.action_id
        {
            paths
                .incomplete
                .insert(format!("duplicate action `{}`", left.action_id));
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
    read_paths(&index, &mut paths);
    let report = red_team::analyze_red_team(artifacts);
    paths.incomplete.extend(
        report
            .evaluation_errors
            .iter()
            .map(|error| format!("red-team evaluation refused: {error}")),
    );
    let (entries, incomplete) = paths.finish();
    DataPathLockfile {
        paths: entries,
        laws: sorted_laws(&set.laws),
        advisories: advisories(&report),
        incomplete,
    }
}

fn sorted_laws(laws: &[(String, LawIR)]) -> Vec<LawIR> {
    let mut sorted: Vec<LawIR> = laws.iter().map(|(_, law)| law.clone()).collect();
    sorted.sort_by_cached_key(|law| {
        (
            law.id.clone(),
            serde_json::to_string(law).unwrap_or_default(),
        )
    });
    sorted
}

fn advisories(report: &RedTeamReport) -> Vec<String> {
    let mut out = BTreeSet::new();
    let value = report.to_json_value();
    for (category, findings) in value.as_object().into_iter().flatten() {
        if matches!(
            category.as_str(),
            "rogueBlastRadius" | "evaluationErrors" | "decodeErrors"
        ) {
            continue;
        }
        for finding in findings.as_array().map_or(&[][..], Vec::as_slice) {
            out.insert(format!("red-team {category}: {}", describe(finding)));
        }
    }
    out.into_iter().collect()
}

fn describe(finding: &serde_json::Value) -> String {
    let Some(object) = finding.as_object() else {
        return finding.to_string();
    };
    let fields: BTreeMap<&str, String> = object
        .iter()
        .map(|(key, value)| {
            let shown = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned);
            (key.as_str(), shown)
        })
        .collect();
    let parts: Vec<String> = fields
        .iter()
        .map(|(key, value)| format!("{key} = {value}"))
        .collect();
    parts.join(", ")
}

fn generic_edge(policy_id: &str) -> String {
    format!("access policy `{policy_id}` expands generic rules the lockfile does not enumerate")
}

fn conjoin(left: &BTreeSet<Grant>, right: &BTreeSet<Grant>) -> BTreeSet<Grant> {
    left.iter()
        .flat_map(|one| right.iter().map(|other| one.and(other)))
        .collect()
}

fn rule_grant(rule: &AccessRule, paths: &mut Paths) -> Option<Grant> {
    let mut conditions =
        BTreeSet::from([format!("resourceType = {}", rule.resource_type.as_str())]);
    match canonical_text(norn_canonical::canonical_json_of(&rule.scope)) {
        Ok(text) => {
            conditions.insert(format!("scope = {text}"));
        }
        Err(error) => {
            paths
                .incomplete
                .insert(format!("access rule `{}` scope: {error}", rule.rule_id));
        }
    }
    let mut roles = BTreeSet::new();
    for condition in &rule.all_of {
        if let AccessCondition::Role(role) = condition {
            if role.any_of.is_empty() {
                return None;
            }
            roles.insert(role.any_of.iter().cloned().collect());
            continue;
        }
        match canonical_text(norn_canonical::canonical_json_of(condition)) {
            Ok(text) => {
                conditions.insert(text);
            }
            Err(error) => {
                paths
                    .incomplete
                    .insert(format!("access rule `{}` condition: {error}", rule.rule_id));
            }
        }
    }
    Some(Grant { roles, conditions })
}

fn canonical_text(
    bytes: Result<Vec<u8>, norn_canonical::CanonicalJsonError>,
) -> Result<String, String> {
    String::from_utf8(bytes.map_err(|error| error.to_string())?).map_err(|error| error.to_string())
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
    let text = serde_json::to_string(&normalized)
        .unwrap_or_else(|error| format!("unserializable transform: {error}"));
    sha256_hex(&text)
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
    let scope = action_scope(index.set, action, decl);
    let common = action_common(index, &scope, action, decl);
    match decl {
        Some(decl) => v2_writes(index, &scope, action, decl, &common, paths),
        None => v1_writes(index, &scope, action, &common, paths),
    }
    for command in &action.commands {
        v1_command(index, &scope, action, command, &common, paths);
    }
    for command in red_team::action_v2_commands(action) {
        v2_command(index, &scope, action, command, &common, paths);
    }
}

fn action_scope<'a>(
    set: &'a ExtractedSet,
    action: &ActionRoot,
    decl: Option<&JsonValue>,
) -> Scope<'a> {
    let mut aliases = BTreeMap::new();
    for slice in &action.slice {
        aliases.insert(slice.name.clone(), slice.object_type.as_str().to_owned());
    }
    let bindings = decl
        .and_then(|decl| v2_json_get(decl, "contract"))
        .map_or(&[][..], |contract| v2_json_array(contract, "bindings"));
    for binding in bindings {
        if let (Some(name), Some(ty)) = (
            v2_json_str(binding, "name"),
            v2_json_str(binding, "objectType"),
        ) {
            aliases.insert(name.to_owned(), ty.to_owned());
        }
    }
    let inputs = action
        .input_schema
        .get("properties")
        .and_then(JsonValue::as_object)
        .map_or_default(|properties| properties.keys().cloned().collect());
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
    for expression in &action.preconditions {
        common
            .guards
            .insert(format!("require:{}", expression.as_str()));
        let mut facts = Facts::default();
        zen_facts(scope, expression.as_str(), &mut facts);
        common.control.extend(facts.sources);
        common.opaque.extend(facts.opaque);
    }
    let preconditions = decl.map_or(&[][..], |decl| v2_json_array(decl, "preconditions"));
    for precondition in preconditions {
        let Some(rule) = v2_json_get(precondition, "rule") else {
            common
                .opaque
                .insert("a precondition carries no rule".to_owned());
            continue;
        };
        common.guards.insert(v2_json_str(rule, "body").map_or_else(
            || format!("refuse#{}", transform_hash(rule)),
            |body| format!("refuse:{body}"),
        ));
        let facts = rule_facts(scope, rule);
        common.control.extend(facts.sources);
        common.declassifications.extend(facts.declassify);
        common.opaque.extend(facts.opaque);
    }
    if let Some(receipt) = receipt_contract(action, decl) {
        common
            .guards
            .insert(format!("acceptReceipt#{}", transform_hash(receipt)));
    }
    for property in &action.independent_of {
        common
            .guards
            .insert(format!("independentOf:{}", property.as_str()));
    }
    let contract = action
        .extensions
        .as_ref()
        .and_then(|extensions| extensions.get(crate::ifc::DECLASSIFICATION_SLOT));
    for rule in contract.map_or(&[][..], |contract| v2_json_array(contract, "rules")) {
        common.declassifications.insert(declassification_rule(rule));
    }
    common
}

fn receipt_contract<'a>(
    action: &'a ActionRoot,
    decl: Option<&'a JsonValue>,
) -> Option<&'a JsonValue> {
    [decl, red_team::action_v2_ext(action)]
        .into_iter()
        .flatten()
        .filter_map(|container| v2_json_get(container, "acceptReceipt"))
        .find(|value| !matches!(value, JsonValue::Null))
}

fn declassification_rule(rule: &JsonValue) -> String {
    let markings = |key: &str| -> String {
        let names: Vec<&str> = v2_json_array(rule, key)
            .iter()
            .filter_map(JsonValue::as_string)
            .collect();
        format!("[{}]", names.join(", "))
    };
    format!(
        "{}: {} -> {}",
        v2_json_str(rule, "sink").unwrap_or("?"),
        markings("fromMarkings"),
        markings("toMarkings")
    )
}

fn v2_writes(
    index: &Index<'_>,
    scope: &Scope<'_>,
    action: &ActionRoot,
    decl: &JsonValue,
    common: &Common,
    paths: &mut Paths,
) {
    let fired = red_team::v2_action_transitions(index.set, action);
    for write in v2_json_array(decl, "writes") {
        let (Some(ty), Some(property)) = (
            v2_json_str(write, "objectType"),
            v2_json_str(write, "property"),
        ) else {
            paths.incomplete.insert(format!(
                "action `{}` declares a write without objectType and property",
                action.action_id
            ));
            continue;
        };
        let sink = format!("{ty}.{property}");
        let mut entry = common.entry(PathKind::Write, &action.action_id, &sink);
        if let Some(rule) = v2_json_get(write, "rule") {
            rule_facts(scope, rule).absorb(&mut entry);
            entry.transform = transform_hash(rule);
        } else {
            entry
                .opaque
                .insert(format!("the write to `{sink}` carries no rule"));
        }
        entry.transitions = write_transitions(index.set, &fired, ty, property);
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
    let transform = action_transform(action);
    let synchronous = action
        .synchronous_rule
        .as_ref()
        .map(|rule| serde_json::to_string(rule).unwrap_or_default());
    for write in &action.writes {
        let sink = format!("{}.*", write.entity_kind);
        let mut entry = common.entry(PathKind::Write, &action.action_id, &sink);
        entry.sources = scope
            .inputs
            .iter()
            .map(String::as_str)
            .map(input_source)
            .collect();
        entry.transform.clone_from(&transform);
        if let Some(rule) = &synchronous {
            entry
                .opaque
                .insert(format!("synchronous rule writer {rule}"));
        }
        emit(index, &write.entity_kind, entry, paths);
    }
}

fn action_transform(action: &ActionRoot) -> String {
    let mut value = match serde_json::to_value(action) {
        Ok(value) => value,
        Err(error) => return format!("unserializable action: {error}"),
    };
    if let Some(object) = value.as_object_mut() {
        for key in ["actionId", "title", "description", "extensions"] {
            object.remove(key);
        }
    }
    sha256_hex(&value.to_string())
}

fn v1_command(
    index: &Index<'_>,
    scope: &Scope<'_>,
    action: &ActionRoot,
    command: &ActionCommand,
    common: &Common,
    paths: &mut Paths,
) {
    let operation = serde_json::to_string(&command.operation).unwrap_or_default();
    let sink = format!(
        "connector:{}/{}#{}",
        command.connector,
        command.doctype,
        operation.trim_matches('"')
    );
    let mut entry = common.entry(PathKind::Command, &action.action_id, &sink);
    let mut facts = Facts::default();
    let expressions = command
        .name
        .iter()
        .chain(command.fields.values())
        .chain(command.expected_modified.iter());
    for expression in expressions {
        zen_facts(scope, expression.as_str(), &mut facts);
    }
    facts.absorb(&mut entry);
    entry.transform = sha256_hex(&serde_json::to_string(command).unwrap_or_default());
    entry
        .opaque
        .insert(format!("external connector `{}`", command.connector));
    emit(index, "", entry, paths);
}

fn v2_command(
    index: &Index<'_>,
    scope: &Scope<'_>,
    action: &ActionRoot,
    command: &JsonValue,
    common: &Common,
    paths: &mut Paths,
) {
    let field = |key: &str| v2_json_str(command, key).unwrap_or("?");
    let sink = format!(
        "connector:{}/{}#{}",
        field("connector"),
        field("doctype"),
        field("operation")
    );
    let mut entry = common.entry(PathKind::Command, &action.action_id, &sink);
    let mut facts = Facts::default();
    walk(scope, &[], command, &mut facts);
    let fields = v2_json_get(command, "fields").and_then(JsonValue::as_object);
    for expression in fields.into_iter().flat_map(|fields| fields.values()) {
        if let Some(text) = expression.as_string() {
            zen_facts(scope, text, &mut facts);
        }
    }
    facts.absorb(&mut entry);
    entry.transform = transform_hash(command);
    entry
        .opaque
        .insert(format!("external connector `{}`", field("connector")));
    emit(index, "", entry, paths);
}

fn write_transitions(
    set: &ExtractedSet,
    fired: &[(String, String, String)],
    ty: &str,
    property: &str,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(def) = set.object_types.get(ty) else {
        return out;
    };
    for lifecycle in red_team::effective_object_lifecycles(set, def) {
        if lifecycle.property.as_str() != property {
            continue;
        }
        for transition in &lifecycle.transitions {
            let id = transition.id.as_str();
            if transition_fired(fired, ty, property, id) {
                let terminal = if leaves_terminal(lifecycle, &transition.from) {
                    TERMINAL_MARK
                } else {
                    ""
                };
                out.insert(format!(
                    "{id}:{}->{}{terminal}",
                    transition.from.join("|"),
                    transition.to
                ));
            }
        }
    }
    out
}

fn transition_fired(
    fired: &[(String, String, String)],
    ty: &str,
    property: &str,
    id: &str,
) -> bool {
    fired
        .iter()
        .any(|(object, prop, transition)| object == ty && prop == property && transition == id)
}

fn leaves_terminal(lifecycle: &Lifecycle, from: &[String]) -> bool {
    from.iter().any(|state| lifecycle.terminal.contains(state))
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
    let grants = index.read_gate(from);
    let filter = v2_json_get(view, "filter");
    let mut control = filter.map_or_else(Facts::default, |rule| rule_facts(&scope, rule));
    for key in v2_json_array(view, "groupBy") {
        if let Some(property) = key.as_string() {
            control.sources.insert(format!("{from}.{property}"));
        }
    }
    let filter_hash = filter.map_or_default(transform_hash);
    for column in v2_json_array(view, "select") {
        let name = v2_json_str(column, "name").unwrap_or("?");
        let mut entry =
            DataPathEntry::new(PathKind::View, view_id, &format!("view:{view_id}.{name}"));
        entry.grants.clone_from(&grants);
        entry.control.clone_from(&control.sources);
        entry.declassifications.clone_from(&control.declassify);
        entry.opaque.clone_from(&control.opaque);
        entry.opaque.extend(index.generic.iter().cloned());
        let value = v2_json_get(column, "value");
        if let Some(value) = value {
            column_facts(&scope, value, from).absorb(&mut entry);
        }
        let column_hash = value.map_or_default(transform_hash);
        entry.transform = sha256_hex(&format!("{column_hash}|{filter_hash}"));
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
            match v2_json_get(value, "path").map(|path| resolve_path(scope, path)) {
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

fn read_paths(index: &Index<'_>, paths: &mut Paths) {
    for (name, def) in &index.set.object_types {
        let mut entry = DataPathEntry::new(PathKind::Read, name, &format!("read:{name}"));
        entry.grants = index.read_gate(name);
        entry.opaque.clone_from(&index.generic);
        entry.sources = red_team::effective_object_properties(index.set, def)
            .into_iter()
            .map(|property| format!("{name}.{}", property.id.as_str()))
            .collect();
        "stored".clone_into(&mut entry.transform);
        emit(index, name, entry, paths);
    }
}

fn emit(index: &Index<'_>, ty: &str, mut entry: DataPathEntry, paths: &mut Paths) {
    if let Some(def) = index.set.object_types.get(ty) {
        entry.laws.extend(index.governing_laws(def));
    }
    let mut labels = BTreeSet::new();
    for field in entry.sources.iter().chain(std::iter::once(&entry.sink)) {
        field_labels(index, field, &mut labels);
    }
    entry.markings.extend(labels);
    paths.add(entry);
}

fn field_labels(index: &Index<'_>, field: &str, out: &mut BTreeSet<String>) {
    if let Some(entity) = field.strip_suffix(".*") {
        let prefix = format!("{entity}.");
        let marked = index
            .markings
            .range(prefix.clone()..)
            .take_while(|(key, _)| key.starts_with(&prefix));
        for (key, labels) in marked {
            out.extend(labels.iter().map(|label| format!("{key}:{label}")));
        }
    } else if let Some(labels) = index.markings.get(field) {
        out.extend(labels.iter().map(|label| format!("{field}:{label}")));
    }
}

fn rule_facts(scope: &Scope<'_>, rule: &JsonValue) -> Facts {
    let mut local = Scope {
        set: scope.set,
        aliases: scope.aliases.clone(),
        inputs: scope.inputs.clone(),
    };
    for decl in v2_json_array(rule, "slice") {
        if let (Some(name), Some(ty)) = (v2_json_str(decl, "name"), v2_json_str(decl, "objectType"))
        {
            local.aliases.insert(name.to_owned(), ty.to_owned());
        }
    }
    if let Some(params) = v2_json_get(rule, "params").and_then(JsonValue::as_object) {
        local.inputs.extend(params.keys().cloned());
    }
    let mut facts = Facts::default();
    if let Some(program) = v2_json_get(rule, "program") {
        let params: Vec<&str> = v2_json_array(program, "params")
            .iter()
            .filter_map(|param| v2_json_str(param, "name"))
            .collect();
        walk(&local, &params, program, &mut facts);
    } else if let Some(body) = v2_json_str(rule, "body") {
        zen_facts(&local, body, &mut facts);
    } else {
        facts.opaque.insert(format!(
            "rule `{}` carries neither a program nor a body",
            v2_json_str(rule, "ruleId").unwrap_or("?")
        ));
    }
    facts
}

fn walk(scope: &Scope<'_>, params: &[&str], value: &JsonValue, facts: &mut Facts) {
    match value {
        JsonValue::Object(map) => {
            if let Some(kind) = map.get("kind").and_then(JsonValue::as_string) {
                op_facts(scope, params, kind, value, facts);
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

fn op_facts(scope: &Scope<'_>, params: &[&str], kind: &str, op: &JsonValue, facts: &mut Facts) {
    match kind {
        "read" | "exists" => match v2_json_get(op, "path").map(|path| resolve_path(scope, path)) {
            Some(Ok(field)) => {
                facts.sources.insert(field);
            }
            Some(Err(edge)) => {
                facts.opaque.insert(edge);
            }
            None => {}
        },
        "param" => {
            let name = v2_json_get(op, "param")
                .and_then(json_usize)
                .and_then(|index| params.get(index));
            if let Some(name) = name {
                facts.sources.insert(input_source(name));
            } else {
                facts
                    .opaque
                    .insert("a program reads an undeclared parameter".to_owned());
            }
        }
        "declassify" => {
            facts.declassify.insert(format!(
                "program rule {}",
                v2_json_str(op, "rule").unwrap_or("?")
            ));
        }
        "read-setting" => {
            facts
                .sources
                .insert(format!("setting:{}", v2_json_str(op, "key").unwrap_or("?")));
        }
        _ => {}
    }
}

fn resolve_path(scope: &Scope<'_>, path: &JsonValue) -> Result<String, String> {
    let alias = v2_json_str(path, "alias").unwrap_or(ROW_ALIAS);
    let property = v2_json_str(path, "property").ok_or("a read path names no property")?;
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
    Ok(format!("{ty}.{property}"))
}

fn link_target(set: &ExtractedSet, ty: &str, hop: &str) -> Option<String> {
    let mut visited = BTreeSet::new();
    let mut current = set.object_types.get(ty);
    while let Some(def) = current {
        if !visited.insert(def.name.as_str()) {
            break;
        }
        if let Some(target) = own_link_target(def, hop) {
            return Some(target);
        }
        current = def
            .extends
            .as_ref()
            .and_then(|parent| set.object_types.get(parent.as_str()));
    }
    None
}

fn own_link_target(def: &ObjectTypeDef, hop: &str) -> Option<String> {
    def.links
        .iter()
        .find(|link| link.id.as_str() == hop)
        .map(|link| link.target.as_str().to_owned())
}
