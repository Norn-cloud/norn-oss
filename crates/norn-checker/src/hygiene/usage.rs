//! Attribute static uses to their declaring type, following named link paths.

use std::collections::{BTreeMap, BTreeSet};

use norn_expr::{FieldValue, program_read_paths, row_expression};
use norn_ir::v2::core::CoreProgram;
use norn_ir::v2::row::RowExpr;
use norn_ir::{ArtifactKind, JsonValue};

use super::BundleMode;
use super::actions;
use super::index::{Bundle, Document, get, has, items, members, string, table_rows, visit};

type ByType<T> = BTreeMap<String, BTreeSet<T>>;

#[derive(Default)]
pub(super) struct Uses {
    pub created: BTreeSet<String>,
    pub called: BTreeSet<String>,
    pub read: ByType<String>,
    pub written: ByType<String>,
    pub traversed: ByType<String>,
    pub literals: BTreeMap<(String, String), BTreeSet<String>>,
}

fn decode_core_program(value: &JsonValue) -> Option<CoreProgram> {
    let raw = serde_json::to_value(value).ok()?;
    serde_json::from_value(raw).ok()
}

fn mark(map: &mut ByType<String>, owner: &str, member: &str) {
    map.entry(owner.to_owned())
        .or_default()
        .insert(member.to_owned());
}

pub(super) fn marked(map: &ByType<String>, owner: &str, member: &str) -> bool {
    map.get(owner)
        .is_some_and(|members| members.contains(member))
}

#[derive(Default)]
struct Types<'a> {
    transitions: BTreeMap<(&'a str, &'a str, &'a str), &'a str>,
    fields: BTreeMap<&'a str, BTreeSet<&'a str>>,
    links: BTreeMap<(&'a str, &'a str), (&'a str, &'a str, &'a str)>,
    by_artifact: BTreeMap<&'a str, &'a str>,
    parent: BTreeMap<&'a str, &'a str>,
}

impl<'a> Types<'a> {
    fn new(bundle: &'a Bundle<'_>) -> Self {
        let mut types = Self::default();
        for document in &bundle.documents {
            let Some(object) = document.object() else {
                continue;
            };
            types.by_artifact.insert(document.id, object.name);
            types.fields.insert(
                object.name,
                object
                    .properties
                    .iter()
                    .map(|property| property.id)
                    .collect(),
            );
            if let Some(parent) = string(object.root, "extends").or_else(|| {
                actions::v2_ext(&document.payload)
                    .and_then(|ext| get(ext, "object"))
                    .and_then(|obj| string(obj, "extends"))
            }) {
                types.parent.insert(object.name, parent);
            }
            for machine in items(object.root, "lifecycles") {
                if let Some(field) = string(machine, "property") {
                    for transition in items(machine, "transitions") {
                        if let (Some(id), Some(state)) =
                            (string(transition, "id"), string(transition, "to"))
                        {
                            types.transitions.insert((object.name, field, id), state);
                        }
                    }
                }
            }
            for link in items(object.root, "links") {
                if let (Some(id), Some(target)) = (string(link, "id"), string(link, "target")) {
                    types
                        .links
                        .insert((object.name, id), (object.name, id, target));
                    if let Some(inverse) = string(link, "inverse") {
                        types
                            .links
                            .insert((target, inverse), (object.name, id, object.name));
                    }
                }
            }
        }
        Self::extensions(bundle, &mut types);
        types
    }

    fn extensions(bundle: &'a Bundle<'_>, types: &mut Self) {
        for document in &bundle.documents {
            let Some(extension) = get(&document.payload, "objectTypeExtension") else {
                continue;
            };
            let Some(target) = string(extension, "target") else {
                continue;
            };
            types.fields.entry(target).or_default().extend(
                items(extension, "properties")
                    .iter()
                    .filter_map(|property| string(property, "id")),
            );
            for link in items(extension, "links") {
                if let (Some(id), Some(destination)) = (string(link, "id"), string(link, "target"))
                {
                    types.links.insert((target, id), (target, id, destination));
                    if let Some(inverse) = string(link, "inverse") {
                        types
                            .links
                            .insert((destination, inverse), (target, id, target));
                    }
                }
            }
        }
    }

    fn lineage<'b>(&'b self, object: &'b str) -> impl Iterator<Item = &'b str> {
        std::iter::successors(Some(object), |owner| self.parent.get(owner).copied())
            .take(self.parent.len().saturating_add(1))
    }

    fn traverse<'b>(&'b self, uses: &mut Uses, object: &'b str, role: &str) -> Option<&'b str> {
        let &(owner, id, target) = self
            .lineage(object)
            .find_map(|owner| self.links.get(&(owner, role)))?;
        mark(&mut uses.traversed, owner, id);
        Some(target)
    }

    fn read(&self, uses: &mut Uses, object: &str, path: &[&str]) {
        let mut current = object;
        for (index, &member) in path.iter().enumerate() {
            if let Some(target) = self.traverse(uses, current, member) {
                current = target;
            } else {
                for owner in self.lineage(current) {
                    if self
                        .fields
                        .get(owner)
                        .is_some_and(|fields| has(fields, member))
                    {
                        mark(&mut uses.read, owner, member);
                        return;
                    }
                }
                return;
            }
            if index == path.len().saturating_sub(1) {
                return;
            }
        }
        for owner in self.lineage(current) {
            for &field in self.fields.get(owner).into_iter().flatten() {
                mark(&mut uses.read, owner, field);
            }
        }
    }

    fn write(&self, uses: &mut Uses, object: &str, field: &str, value: Option<&str>) {
        for owner in self.lineage(object) {
            if self
                .fields
                .get(owner)
                .is_some_and(|fields| has(fields, field))
            {
                mark(&mut uses.written, owner, field);
                if let Some(value) = value {
                    uses.literal(owner, field, value);
                }
                break;
            }
        }
    }
}

impl Uses {
    pub(super) fn collect(bundle: &Bundle<'_>, mode: BundleMode) -> Self {
        if mode == BundleMode::LibraryPack {
            return Self::default();
        }
        let types = Types::new(bundle);
        let mut uses = Self::default();
        for document in &bundle.documents {
            let payload = &document.payload;
            match document.kind {
                ArtifactKind::Entity => uses.entity(document, &types),
                ArtifactKind::Action => uses.action(document, &types),
                ArtifactKind::Connector | ArtifactKind::Mapping => uses.imports(payload, &types),
                ArtifactKind::Policy => uses.policy(payload, &types),
                ArtifactKind::Rule
                | ArtifactKind::Law
                | ArtifactKind::Derived
                | ArtifactKind::DefinedConcept
                | ArtifactKind::Widget => uses.consumer(document, &types),
                ArtifactKind::Relation
                | ArtifactKind::Customization
                | ArtifactKind::Setting
                | ArtifactKind::BusinessPack
                | ArtifactKind::SourceSchema
                | ArtifactKind::Labels
                | ArtifactKind::Model => {}
            }
            for seed in items(payload, "seeds") {
                if let Some(object) = subject(seed) {
                    uses.created.insert(object.to_owned());
                    uses.values(&types, object, get(seed, "values"));
                }
            }
        }
        uses
    }

    fn literal(&mut self, object: &str, field: &str, value: &str) {
        self.literals
            .entry((object.to_owned(), field.to_owned()))
            .or_default()
            .insert(value.to_owned());
    }

    fn values(&mut self, types: &Types<'_>, object: &str, values: Option<&JsonValue>) {
        for (field, value) in values.into_iter().flat_map(members) {
            types.write(self, object, field, value.as_string());
        }
    }

    fn entity(&mut self, document: &Document<'_>, types: &Types<'_>) {
        let Some(object) = document.object() else {
            return;
        };
        for property in &object.properties {
            if let Some(default) = get(property.declaration, "default") {
                types.write(self, object.name, property.id, default.as_string());
            }
            if let Some(raw) = get(property.declaration, "computed") {
                types.write(self, object.name, property.id, None);
                if let Some(program) = decode_core_program(raw) {
                    self.expression(types, Some(object.name), &BTreeMap::new(), &program);
                }
            }
        }
        self.read_nodes(types, Some(object.name), &BTreeMap::new(), object.root);
        for lifecycle in items(object.root, "lifecycles") {
            if let Some(property) = string(lifecycle, "property") {
                for transition in items(lifecycle, "transitions") {
                    if get(transition, "trigger").is_some()
                        && let Some(state) = string(transition, "to")
                    {
                        types.write(self, object.name, property, Some(state));
                    }
                }
                types.read(self, object.name, &[property]);
                for value in items(lifecycle, "initial")
                    .iter()
                    .filter_map(JsonValue::as_string)
                {
                    types.write(self, object.name, property, Some(value));
                }
            }
        }
        if let Some(ext) = actions::v2_ext(&document.payload) {
            self.v2_entity(types, object.name, ext);
        }
    }

    fn v2_entity(&mut self, types: &Types<'_>, object_name: &str, ext: &JsonValue) {
        let empty = BTreeMap::new();
        for rule in items(ext, "laws") {
            self.v2_rule(types, Some(object_name), &empty, rule);
        }
        for ledger in items(ext, "ledgers") {
            let owner = string(ledger, "objectType").unwrap_or(object_name);
            if let Some(prop) = string(ledger, "property") {
                types.read(self, owner, &[prop]);
            }
            if let Some(law) = get(ledger, "law") {
                self.v2_rule(types, Some(owner), &empty, law);
            }
        }
        for overlap in items(ext, "noOverlap") {
            let owner = string(overlap, "objectType").unwrap_or(object_name);
            for key in ["start", "end"] {
                if let Some(prop) = string(overlap, key) {
                    types.read(self, owner, &[prop]);
                }
            }
            for prop in items(overlap, "partitionBy")
                .iter()
                .filter_map(JsonValue::as_string)
            {
                types.read(self, owner, &[prop]);
            }
        }
        for view in items(ext, "views") {
            let from = string(view, "from").unwrap_or(object_name);
            for join in items(view, "joins") {
                let mut current = from;
                for hop in items(join, "hops").iter().filter_map(JsonValue::as_string) {
                    if let Some(next) = types.traverse(self, current, hop) {
                        current = next;
                    } else {
                        break;
                    }
                }
            }
            for prop in items(view, "groupBy")
                .iter()
                .filter_map(JsonValue::as_string)
            {
                types.read(self, from, &[prop]);
            }
            if let Some(filter) = get(view, "filter") {
                self.v2_rule(types, Some(from), &empty, filter);
            }
            for column in items(view, "select") {
                let Some(value) = get(column, "value") else {
                    continue;
                };
                if let Some(path) = get(value, "path")
                    && let Some(prop) = string(path, "property")
                {
                    let mut segments: Vec<&str> = items(path, "hops")
                        .iter()
                        .filter_map(JsonValue::as_string)
                        .collect();
                    segments.push(prop);
                    types.read(self, from, &segments);
                }
                if let Some(rule) = get(value, "rule") {
                    self.v2_rule(types, Some(from), &empty, rule);
                }
            }
        }
    }

    fn v2_rule(
        &mut self,
        types: &Types<'_>,
        default_owner: Option<&str>,
        base_aliases: &BTreeMap<&str, &str>,
        rule: &JsonValue,
    ) {
        let mut aliases = base_aliases.clone();
        for entry in items(rule, "slice") {
            if let (Some(name), Some(object_type)) =
                (string(entry, "name"), string(entry, "objectType"))
            {
                aliases.insert(name, object_type);
            }
        }
        if let Some(program) = get(rule, "program") {
            self.v2_program(types, default_owner, &aliases, program);
        }
    }

    fn v2_program(
        &mut self,
        types: &Types<'_>,
        default_owner: Option<&str>,
        aliases: &BTreeMap<&str, &str>,
        program: &JsonValue,
    ) {
        visit(program, &mut |node| {
            if matches!(string(node, "kind"), Some("read" | "exists"))
                && let Some(path) = get(node, "path")
                && let Some(prop) = string(path, "property")
            {
                let owner = string(path, "alias")
                    .and_then(|alias| aliases.get(alias).copied())
                    .or(default_owner);
                if let Some(owner) = owner {
                    let mut segments: Vec<&str> = items(path, "hops")
                        .iter()
                        .filter_map(JsonValue::as_string)
                        .collect();
                    segments.push(prop);
                    types.read(self, owner, &segments);
                }
            }
            if let Some(lets) = get(node, "lets").and_then(JsonValue::as_array) {
                self.v2_block_literals(types, default_owner, aliases, lets);
            }
        });
    }

    fn v2_block_literals(
        &mut self,
        types: &Types<'_>,
        default_owner: Option<&str>,
        aliases: &BTreeMap<&str, &str>,
        lets: &[JsonValue],
    ) {
        let mut reads: BTreeMap<usize, (&str, &str)> = BTreeMap::new();
        let mut enums: BTreeMap<usize, &str> = BTreeMap::new();
        for entry in lets {
            let (Some(id), Some(op)) = (
                get(entry, "id").and_then(actions::json_usize),
                get(entry, "op"),
            ) else {
                continue;
            };
            match string(op, "kind") {
                Some("read") => {
                    if let Some(path) = get(op, "path")
                        && items(path, "hops").is_empty()
                        && let Some(prop) = string(path, "property")
                        && let Some(owner) = string(path, "alias")
                            .and_then(|alias| aliases.get(alias).copied())
                            .or(default_owner)
                    {
                        reads.insert(id, (owner, prop));
                    }
                }
                Some("const") => {
                    if let Some(val) = get(op, "value")
                        && string(val, "kind") == Some("enum")
                        && let Some(literal) = string(val, "value")
                    {
                        enums.insert(id, literal);
                    }
                }
                Some("bin") if matches!(string(op, "fun"), Some("eq" | "ne")) => {
                    if let (Some(lhs), Some(rhs)) = (
                        get(op, "lhs").and_then(actions::json_usize),
                        get(op, "rhs").and_then(actions::json_usize),
                    ) {
                        let pair = reads
                            .get(&lhs)
                            .and_then(|&rp| enums.get(&rhs).map(|&lit| (rp, lit)))
                            .or_else(|| {
                                enums
                                    .get(&lhs)
                                    .and_then(|&lit| reads.get(&rhs).map(|&rp| (rp, lit)))
                            });
                        if let Some(((owner, prop), literal)) = pair {
                            for resolved in types.lineage(owner) {
                                if types.fields.get(resolved).is_some_and(|f| has(f, prop)) {
                                    self.literal(resolved, prop, literal);
                                    break;
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn action(&mut self, document: &Document<'_>, types: &Types<'_>) {
        let payload = &document.payload;
        let target = actions::target(payload);
        let effect = get(payload, "effectProgram");
        if let Some(object) = target {
            if effect.is_some_and(|effect| {
                string(effect, "kind") == Some("upsert_input_object")
                    && !matches!(
                        get(effect, "writeMode").and_then(|mode| string(mode, "kind")),
                        Some("update_only" | "draft_only")
                    )
            }) {
                self.created.insert(object.to_owned());
            }
            self.values(types, object, get(payload, "mutations"));
            let input = get(payload, "inputSchema").and_then(|schema| get(schema, "properties"));
            if actions::v2_action(payload).is_none() {
                for field in actions::fields(payload) {
                    let source = effect
                        .and_then(|effect| get(effect, "setFields"))
                        .and_then(|fields| string(fields, field))
                        .unwrap_or(field);
                    let spec = input.and_then(|schema| get(schema, source));
                    let literal = spec
                        .and_then(|spec| string(spec, "default").or_else(|| string(spec, "const")));
                    types.write(self, object, field, literal);
                    if let Some(spec) = spec {
                        for value in items(spec, "enum").iter().filter_map(JsonValue::as_string) {
                            types.write(self, object, field, Some(value));
                        }
                    }
                }
            }
            if let Some(effect) = effect
                && let (Some(lifecycle), Some(transition)) =
                    (string(effect, "lifecycle"), string(effect, "transition"))
                && let Some(state) = types
                    .lineage(object)
                    .find_map(|owner| types.transitions.get(&(owner, lifecycle, transition)))
            {
                types.write(self, object, lifecycle, Some(state));
            }
        }
        for write in items(payload, "writes") {
            if string(write, "change") == Some("created")
                && let Some(object) = subject(write)
            {
                self.created.insert(object.to_owned());
            }
            if let Some(object) = subject(write) {
                self.values(types, object, get(write, "values"));
            }
        }
        for link in items(payload, "createLinks") {
            let owner = get(link, "source").and_then(subject).or(target);
            if let (Some(owner), Some(role)) = (owner, string(link, "link")) {
                types.traverse(self, owner, role);
            }
        }
        if let Some(v2) = actions::v2_action(payload) {
            self.v2_action_uses(payload, v2, target, types);
        }
        if !items(payload, "triggers").is_empty() {
            self.called.extend(document.action_id().map(str::to_owned));
        }
        self.consumer(document, types);
    }

    fn v2_action_uses(
        &mut self,
        payload: &JsonValue,
        v2: &JsonValue,
        target: Option<&str>,
        types: &Types<'_>,
    ) {
        let mut bindings: BTreeMap<&str, &str> = BTreeMap::new();
        if let Some(contract) = get(v2, "contract") {
            for binding in items(contract, "bindings") {
                if let (Some(name), Some(object_type)) =
                    (string(binding, "name"), string(binding, "objectType"))
                {
                    bindings.insert(name, object_type);
                    if string(binding, "mode") == Some("produce") {
                        self.created.insert(object_type.to_owned());
                    }
                }
            }
        }
        for write in items(v2, "writes") {
            if let (Some(object_type), Some(property)) =
                (string(write, "objectType"), string(write, "property"))
            {
                let literal = get(write, "rule").and_then(actions::v2_rule_enum_literal);
                types.write(self, object_type, property, literal);
                if let Some(rule) = get(write, "rule") {
                    self.v2_rule(types, Some(object_type), &bindings, rule);
                }
            }
        }
        for guard in items(v2, "preconditions") {
            if let Some(rule) = get(guard, "rule") {
                self.v2_rule(types, target, &bindings, rule);
            }
            for (_, payload_rule) in get(guard, "payload").into_iter().flat_map(members) {
                self.v2_rule(types, target, &bindings, payload_rule);
            }
        }
        for link in items(v2, "linkWrites") {
            let owner = string(link, "objectType")
                .or_else(|| string(link, "alias").and_then(|alias| bindings.get(alias).copied()));
            if let (Some(owner), Some(role)) = (owner, string(link, "link")) {
                types.traverse(self, owner, role);
            }
            if let Some(rule) = get(link, "rule") {
                self.v2_rule(types, owner, &bindings, rule);
            }
        }
        self.v2_owned_row_uses(payload, v2, &bindings, types);
        for transfer in items(v2, "transfers") {
            if let Some(prop) = string(transfer, "property") {
                for alias in [string(transfer, "from"), string(transfer, "to")]
                    .into_iter()
                    .flatten()
                {
                    if let Some(owner) = bindings.get(alias).copied() {
                        types.read(self, owner, &[prop]);
                        types.write(self, owner, prop, None);
                    }
                }
            }
            if let Some(amount) = get(transfer, "amount") {
                self.v2_rule(types, target, &bindings, amount);
            }
        }
        if let Some(receipt) = get(v2, "acceptReceipt")
            && let Some(owner) = string(receipt, "binding")
                .and_then(|alias| bindings.get(alias).copied())
                .or(target)
        {
            if let Some(digest) = string(receipt, "digestProperty") {
                types.write(self, owner, digest, None);
            }
            for (prop, _) in get(receipt, "resultBindings").into_iter().flat_map(members) {
                types.write(self, owner, prop, None);
            }
        }
        for timer in items(v2, "timers") {
            if let Some(action_id) = string(timer, "action") {
                self.called.insert(action_id.to_owned());
            }
        }
    }

    fn v2_owned_row_uses(
        &mut self,
        payload: &JsonValue,
        v2: &JsonValue,
        bindings: &BTreeMap<&str, &str>,
        types: &Types<'_>,
    ) {
        let input_props = get(payload, "inputSchema")
            .and_then(|schema| get(schema, "properties"))
            .and_then(|props| get(props, "input"))
            .and_then(|input| get(input, "properties"));
        for rows in items(v2, "ownedRows") {
            if let Some(parent) =
                string(rows, "binding").and_then(|alias| bindings.get(alias).copied())
                && let Some(collection) = string(rows, "collection")
            {
                types.traverse(self, parent, collection);
            }
            if let Some(child_type) = string(rows, "childType") {
                self.created.insert(child_type.to_owned());
                if let Some(item_props) = string(rows, "input")
                    .and_then(|name| input_props.and_then(|props| get(props, name)))
                    .and_then(|spec| get(spec, "items"))
                    .and_then(|items| get(items, "properties"))
                {
                    for (field, spec) in members(item_props) {
                        let literal = string(spec, "default").or_else(|| string(spec, "const"));
                        types.write(self, child_type, field, literal);
                        for value in items(spec, "enum").iter().filter_map(JsonValue::as_string) {
                            types.write(self, child_type, field, Some(value));
                        }
                    }
                }
            }
        }
    }

    fn imports(&mut self, payload: &JsonValue, types: &Types<'_>) {
        for key in ["mappings", "maps"] {
            for mapping in items(payload, key) {
                if let Some(owner) =
                    subject(mapping).or_else(|| get(mapping, "target").and_then(subject))
                {
                    self.created.insert(owner.to_owned());
                    if let Some(field) = string(mapping, "targetField") {
                        types.write(self, owner, field, None);
                    }
                    for property in items(mapping, "properties") {
                        if let Some(field) = string(property, "property") {
                            types.write(self, owner, field, None);
                        }
                    }
                    for link in items(mapping, "links") {
                        if let Some(role) = string(link, "link") {
                            types.traverse(self, owner, role);
                        }
                    }
                    self.values(types, owner, get(mapping, "values"));
                }
            }
        }
    }

    fn policy(&mut self, payload: &JsonValue, types: &Types<'_>) {
        for rule in items(payload, "rules")
            .iter()
            .chain(items(payload, "grants"))
        {
            if string(rule, "effect") != Some("deny") {
                self.called.extend(
                    items(rule, "actions")
                        .iter()
                        .filter_map(JsonValue::as_string)
                        .map(str::to_owned),
                );
            }
            self.read_nodes(types, subject(rule), &BTreeMap::new(), rule);
        }
    }

    fn consumer(&mut self, document: &Document<'_>, types: &Types<'_>) {
        let payload = &document.payload;
        let aliases: BTreeMap<_, _> = items(payload, "slice")
            .iter()
            .filter_map(|entry| Some((string(entry, "name")?, subject(entry)?)))
            .collect();
        for entry in items(payload, "slice") {
            if let Some(key) = get(entry, "key") {
                let owner = string(key, "from")
                    .and_then(|from| aliases.get(from).copied())
                    .or_else(|| subject(entry));
                self.read_nodes(types, owner, &aliases, key);
                if let (Some(owner), Some(filter)) = (owner, get(key, "filter")) {
                    for (field, _) in members(filter) {
                        types.read(self, owner, &[field]);
                    }
                }
            }
        }
        let owner = subject(payload).or_else(|| actions::target(payload));
        self.read_nodes(types, owner, &aliases, payload);
        for (_, content, _, row) in table_rows(payload) {
            for column in items(content, "inputs")
                .iter()
                .chain(items(content, "outputs"))
            {
                let Some(cell_val) = string(column, "id").and_then(|id| get(row, id)) else {
                    continue;
                };
                let Some(program) = decode_core_program(cell_val) else {
                    continue;
                };
                if let Some(field) = string(column, "field") {
                    let path: Vec<_> = field.split('.').collect();
                    if let [root, alias, fields @ ..] = path.as_slice()
                        && *root == "slice"
                        && let Some(object) = aliases.get(alias)
                    {
                        types.read(self, object, fields);
                    } else if let Some(object) = owner {
                        let fields = path.strip_prefix(&["self"]).unwrap_or(&path);
                        types.read(self, object, fields);
                        if let [field] = fields {
                            self.collect_unary_literals(object, field, &program);
                        }
                    }
                }
                self.expression(types, owner, &aliases, &program);
                if document.flow() && matches!(string(column, "field"), Some("commands" | "facts"))
                {
                    self.flow_records(&program);
                }
            }
        }
        if document.kind == ArtifactKind::Widget {
            self.widget(payload, types);
        }
        if document.kind == ArtifactKind::Rule || document.kind == ArtifactKind::Law {
            for key in ["triggers", "steps", "response"] {
                if let Some(value) = get(payload, key) {
                    visit(value, &mut |node| self.capture_action(node));
                }
            }
        }
    }

    fn widget(&mut self, payload: &JsonValue, types: &Types<'_>) {
        let Some(ux) = get(payload, "ux") else { return };
        let bindings: BTreeMap<_, _> = items(ux, "dataBindings")
            .iter()
            .filter_map(|binding| {
                let object = get(binding, "object")?;
                let artifact = string(object, "id").or_else(|| string(object, "artifactId"))?;
                Some((
                    string(binding, "bindingId")?,
                    *types.by_artifact.get(artifact)?,
                ))
            })
            .collect();
        for binding in items(ux, "dataBindings") {
            if let Some(query) = get(binding, "query") {
                if let Some(owner) = string(binding, "bindingId").and_then(|id| bindings.get(id)) {
                    self.read_nodes(types, Some(owner), &BTreeMap::new(), query);
                }
                if let (Some(owner), Some(role)) = (
                    string(query, "sourceBindingId").and_then(|id| bindings.get(id)),
                    string(query, "linkId"),
                ) {
                    types.traverse(self, owner, role);
                }
            }
        }
        visit(ux, &mut |value| {
            if let Some(owner) = string(value, "bindingId").and_then(|id| bindings.get(id))
                && let Some(property) = string(value, "propertyId")
            {
                types.read(self, owner, &[property]);
            }
        });
    }

    fn capture_action(&mut self, node: &JsonValue) {
        let action = string(node, "actionId")
            .or_else(|| string(node, "action"))
            .or_else(|| {
                (string(node, "kind") == Some("action"))
                    .then(|| string(node, "artifactId"))
                    .flatten()
            });
        self.called.extend(action.map(str::to_owned));
    }

    fn collect_unary_literals(&mut self, object: &str, field: &str, program: &CoreProgram) {
        use norn_ir::v2::core::{Literal, Op};
        crate::v2_ext::each_op(program, &mut |op| {
            if let Op::Const {
                value: Literal::Text(value) | Literal::Enum(value),
            } = op
            {
                self.literal(object, field, value);
            }
        });
    }

    fn flow_records(&mut self, program: &CoreProgram) {
        for record in norn_expr::object_literals(program) {
            let text = |slot| match record.fields.get(slot) {
                Some(FieldValue::String(value)) => Some(value),
                Some(FieldValue::Other) | None => None,
            };
            for slot in ["action", "actionId", "function"] {
                self.called.extend(text(slot).cloned());
            }
            if text("op").is_some_and(|op| matches!(op.as_str(), "create" | "upsert")) {
                self.created.extend(text("objectType").cloned());
            }
        }
    }

    fn read_nodes(
        &mut self,
        types: &Types<'_>,
        owner: Option<&str>,
        aliases: &BTreeMap<&str, &str>,
        value: &JsonValue,
    ) {
        let mut stack = vec![(owner, value)];
        while let Some((owner, value)) = stack.pop() {
            let owner = subject(value).or(owner);
            if let Some(owner) = owner {
                if let Some(field) = string(value, "property")
                    .or_else(|| string(value, "propertyId"))
                    .or_else(|| string(value, "op").and_then(|_| string(value, "field")))
                {
                    let mut path: Vec<_> = items(value, "links")
                        .iter()
                        .filter_map(JsonValue::as_string)
                        .collect();
                    path.push(field);
                    types.read(self, owner, &path);
                    if let Some(literal) = string(value, "value") {
                        self.literal(owner, field, literal);
                    }
                    for literal in items(value, "values")
                        .iter()
                        .filter_map(JsonValue::as_string)
                    {
                        self.literal(owner, field, literal);
                    }
                }
                if let Some(link) = string(value, "link").or_else(|| string(value, "linkId")) {
                    types.traverse(self, owner, link);
                }
            }
            match value {
                JsonValue::Object(_) => {
                    for (slot, node) in members(value) {
                        match slot {
                            "expression" | "condition" | "filter" | "predicate" | "computed"
                            | "where" => {
                                if let Some(program) = decode_core_program(node) {
                                    self.expression(types, owner, aliases, &program);
                                } else {
                                    stack.push((owner, node));
                                }
                            }
                            "guards"
                                if get(value, "from").is_some() && get(value, "to").is_some() =>
                            {
                                for program in items(value, "guards") {
                                    self.v2_program(types, owner, aliases, program);
                                }
                            }
                            "invariants" => {
                                for rule in items(value, "invariants")
                                    .iter()
                                    .filter_map(|inv| get(inv, "rule"))
                                {
                                    self.v2_rule(types, owner, aliases, rule);
                                }
                            }
                            "guards" | "preconditions" => {
                                for expr in node.as_array().into_iter().flatten() {
                                    if let Some(program) = decode_core_program(expr).or_else(|| {
                                        get(expr, "expression").and_then(decode_core_program)
                                    }) {
                                        self.expression(types, owner, aliases, &program);
                                    }
                                }
                            }
                            "links" | "slice" | "inputSchema" | "outputSchema" | "schema"
                            | "default" | "writes" | "createLinks" | "mutations" => {}
                            _ => stack.push((owner, node)),
                        }
                    }
                }
                JsonValue::Array(nodes) => stack.extend(nodes.iter().map(|node| (owner, node))),
                JsonValue::Null
                | JsonValue::Bool(_)
                | JsonValue::Number(_)
                | JsonValue::String(_) => {}
            }
        }
    }

    fn expression(
        &mut self,
        types: &Types<'_>,
        owner: Option<&str>,
        aliases: &BTreeMap<&str, &str>,
        program: &CoreProgram,
    ) {
        if let Some(object) = owner {
            for path in program_read_paths(program, "self") {
                types.read(
                    self,
                    object,
                    &path.iter().map(String::as_str).collect::<Vec<_>>(),
                );
            }
            if let Some(row) = row_expression(program, "self") {
                self.compared(object, &row);
            }
        }
        if !aliases.is_empty() {
            for path in program_read_paths(program, "slice") {
                if let Some((alias, path)) = path.split_first()
                    && let Some(object) = aliases.get(alias.as_str())
                {
                    types.read(
                        self,
                        object,
                        &path.iter().map(String::as_str).collect::<Vec<_>>(),
                    );
                }
            }
        }
    }

    fn compared(&mut self, owner: &str, expression: &RowExpr) {
        match expression {
            RowExpr::Compare(_, left, right) => match (left.as_ref(), right.as_ref()) {
                (RowExpr::Column(field), RowExpr::Text(value))
                | (RowExpr::Text(value), RowExpr::Column(field)) => {
                    self.literal(owner, field, value);
                }
                _ => {}
            },
            RowExpr::And(left, right) | RowExpr::Or(left, right) => {
                self.compared(owner, left);
                self.compared(owner, right);
            }
            RowExpr::Not(inner) => self.compared(owner, inner),
            RowExpr::Conditional(condition, then_branch, else_branch) => {
                self.compared(owner, condition);
                self.compared(owner, then_branch);
                self.compared(owner, else_branch);
            }
            RowExpr::Null
            | RowExpr::Bool(_)
            | RowExpr::Number(_)
            | RowExpr::Text(_)
            | RowExpr::Column(_)
            | RowExpr::Negate(_)
            | RowExpr::Arithmetic(..)
            | RowExpr::Coalesce(..) => {}
        }
    }
}

fn subject(value: &JsonValue) -> Option<&str> {
    [
        "objectType",
        "objectKind",
        "entityKind",
        "targetObjectKind",
        "resourceType",
        "subject",
        "appliesTo",
    ]
    .into_iter()
    .find_map(|key| string(value, key))
}
