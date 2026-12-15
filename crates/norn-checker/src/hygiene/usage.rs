//! Attribute static uses to their declaring type, following named link paths.

use std::collections::{BTreeMap, BTreeSet};

use norn_expr::{FieldValue, program_read_paths, row_expression};
use norn_ir::v2::core::{CoreProgram, Literal, Op};
use norn_ir::v2::row::RowExpr;
use norn_ir::{ArtifactKind, JsonValue};

use crate::core_expr::decode_core_program;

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

fn mark(map: &mut ByType<String>, owner: &str, member: &str) {
    map.entry(owner.to_owned())
        .or_default()
        .insert(member.to_owned());
}

pub(super) fn marked(map: &ByType<String>, owner: &str, member: &str) -> bool {
    map.get(owner).is_some_and(|m| m.contains(member))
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
        let mut t = Self::default();
        for doc in &bundle.documents {
            if let Some(obj) = doc.object() {
                t.by_artifact.insert(doc.id, obj.name);
                t.fields
                    .insert(obj.name, obj.properties.iter().map(|p| p.id).collect());
                if let Some(parent) = string(obj.root, "extends").or_else(|| {
                    actions::v2_ext(&doc.payload)
                        .and_then(|e| get(e, "object"))
                        .and_then(|o| string(o, "extends"))
                }) {
                    t.parent.insert(obj.name, parent);
                }
                for m in items(obj.root, "lifecycles") {
                    if let Some(field) = string(m, "property") {
                        for tr in items(m, "transitions") {
                            if let (Some(id), Some(st)) = (string(tr, "id"), string(tr, "to")) {
                                t.transitions.insert((obj.name, field, id), st);
                            }
                        }
                    }
                }
                t.add_links(obj.name, items(obj.root, "links"));
            }
            if let Some(ext) = get(&doc.payload, "objectTypeExtension")
                && let Some(target) = string(ext, "target")
            {
                t.fields.entry(target).or_default().extend(
                    items(ext, "properties")
                        .iter()
                        .filter_map(|p| string(p, "id")),
                );
                t.add_links(target, items(ext, "links"));
            }
        }
        t
    }

    fn add_links(&mut self, owner: &'a str, links: &'a [JsonValue]) {
        for link in links {
            if let (Some(id), Some(dest)) = (string(link, "id"), string(link, "target")) {
                self.links.insert((owner, id), (owner, id, dest));
                if let Some(inv) = string(link, "inverse") {
                    self.links.insert((dest, inv), (owner, id, owner));
                }
            }
        }
    }

    fn lineage<'b>(&'b self, object: &'b str) -> impl Iterator<Item = &'b str> {
        std::iter::successors(Some(object), |o| self.parent.get(o).copied())
            .take(self.parent.len().saturating_add(1))
    }

    fn traverse<'b>(&'b self, uses: &mut Uses, object: &'b str, role: &str) -> Option<&'b str> {
        let &(owner, id, target) = self
            .lineage(object)
            .find_map(|o| self.links.get(&(o, role)))?;
        mark(&mut uses.traversed, owner, id);
        Some(target)
    }

    fn read(&self, uses: &mut Uses, object: &str, path: &[&str]) {
        let mut cur = object;
        for (i, &member) in path.iter().enumerate() {
            if let Some(target) = self.traverse(uses, cur, member) {
                cur = target;
            } else {
                for owner in self.lineage(cur) {
                    if self.fields.get(owner).is_some_and(|f| has(f, member)) {
                        mark(&mut uses.read, owner, member);
                        return;
                    }
                }
                return;
            }
            if i == path.len().saturating_sub(1) {
                return;
            }
        }
        for owner in self.lineage(cur) {
            for &field in self.fields.get(owner).into_iter().flatten() {
                mark(&mut uses.read, owner, field);
            }
        }
    }

    fn write(&self, uses: &mut Uses, object: &str, field: &str, value: Option<&str>) {
        for owner in self.lineage(object) {
            if self.fields.get(owner).is_some_and(|f| has(f, field)) {
                mark(&mut uses.written, owner, field);
                if let Some(v) = value {
                    uses.literal(owner, field, v);
                }
                break;
            }
        }
    }

    fn write_spec(&self, uses: &mut Uses, object: &str, field: &str, spec: Option<&JsonValue>) {
        let lit = spec.and_then(|s| string(s, "default").or_else(|| string(s, "const")));
        self.write(uses, object, field, lit);
        if let Some(s) = spec {
            for v in items(s, "enum").iter().filter_map(JsonValue::as_string) {
                self.write(uses, object, field, Some(v));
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
        for doc in &bundle.documents {
            let pay = &doc.payload;
            match doc.kind {
                ArtifactKind::Entity => uses.entity(doc, &types),
                ArtifactKind::Action => uses.action(doc, &types),
                ArtifactKind::Connector | ArtifactKind::Mapping => uses.imports(pay, &types),
                ArtifactKind::Policy => uses.policy(pay, &types),
                ArtifactKind::Rule
                | ArtifactKind::Law
                | ArtifactKind::Derived
                | ArtifactKind::DefinedConcept
                | ArtifactKind::Widget => uses.consumer(doc, &types),
                ArtifactKind::Relation
                | ArtifactKind::Customization
                | ArtifactKind::Setting
                | ArtifactKind::BusinessPack
                | ArtifactKind::SourceSchema
                | ArtifactKind::Labels
                | ArtifactKind::Model => {}
            }
            for seed in items(pay, "seeds") {
                if let Some(obj) = subject(seed) {
                    uses.created.insert(obj.to_owned());
                    uses.values(&types, obj, get(seed, "values"));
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
        for (field, val) in values.into_iter().flat_map(members) {
            types.write(self, object, field, val.as_string());
        }
    }

    fn read_path(&mut self, types: &Types<'_>, owner: &str, path: &JsonValue) {
        if let Some(prop) = string(path, "property") {
            let mut segs: Vec<&str> = items(path, "hops")
                .iter()
                .filter_map(JsonValue::as_string)
                .collect();
            segs.push(prop);
            types.read(self, owner, &segs);
        }
    }

    fn entity(&mut self, doc: &Document<'_>, types: &Types<'_>) {
        let Some(obj) = doc.object() else { return };
        let empty = BTreeMap::new();
        for prop in &obj.properties {
            if let Some(def) = get(prop.declaration, "default") {
                types.write(self, obj.name, prop.id, def.as_string());
            }
            if let Some(raw) = get(prop.declaration, "computed") {
                types.write(self, obj.name, prop.id, None);
                if let Some(prog) = decode_core_program(raw) {
                    self.expression(types, Some(obj.name), &empty, &prog);
                }
            }
        }
        self.read_nodes(types, Some(obj.name), &empty, obj.root);
        for lc in items(obj.root, "lifecycles") {
            if let Some(prop) = string(lc, "property") {
                for tr in items(lc, "transitions") {
                    if get(tr, "trigger").is_some()
                        && let Some(st) = string(tr, "to")
                    {
                        types.write(self, obj.name, prop, Some(st));
                    }
                }
                types.read(self, obj.name, &[prop]);
                for val in items(lc, "initial").iter().filter_map(JsonValue::as_string) {
                    types.write(self, obj.name, prop, Some(val));
                }
            }
        }
        if let Some(ext) = actions::v2_ext(&doc.payload) {
            self.v2_entity(types, obj.name, ext);
        }
    }

    fn v2_entity(&mut self, types: &Types<'_>, obj_name: &str, ext: &JsonValue) {
        let empty = BTreeMap::new();
        for rule in items(ext, "laws") {
            self.v2_rule(types, Some(obj_name), &empty, rule);
        }
        for ledger in items(ext, "ledgers") {
            let owner = string(ledger, "objectType").unwrap_or(obj_name);
            if let Some(prop) = string(ledger, "property") {
                types.read(self, owner, &[prop]);
            }
            if let Some(law) = get(ledger, "law") {
                self.v2_rule(types, Some(owner), &empty, law);
            }
        }
        for ov in items(ext, "noOverlap") {
            let owner = string(ov, "objectType").unwrap_or(obj_name);
            for p in ["start", "end"]
                .into_iter()
                .filter_map(|k| string(ov, k))
                .chain(
                    items(ov, "partitionBy")
                        .iter()
                        .filter_map(JsonValue::as_string),
                )
            {
                types.read(self, owner, &[p]);
            }
        }
        for view in items(ext, "views") {
            let from = string(view, "from").unwrap_or(obj_name);
            for join in items(view, "joins") {
                let mut cur = from;
                for hop in items(join, "hops").iter().filter_map(JsonValue::as_string) {
                    let Some(next) = types.traverse(self, cur, hop) else {
                        break;
                    };
                    cur = next;
                }
            }
            for p in items(view, "groupBy")
                .iter()
                .filter_map(JsonValue::as_string)
            {
                types.read(self, from, &[p]);
            }
            if let Some(filter) = get(view, "filter") {
                self.v2_rule(types, Some(from), &empty, filter);
            }
            for col in items(view, "select") {
                let Some(val) = get(col, "value") else {
                    continue;
                };
                if let Some(path) = get(val, "path") {
                    self.read_path(types, from, path);
                }
                if let Some(rule) = get(val, "rule") {
                    self.v2_rule(types, Some(from), &empty, rule);
                }
            }
        }
    }

    fn v2_rule(
        &mut self,
        types: &Types<'_>,
        def_owner: Option<&str>,
        base: &BTreeMap<&str, &str>,
        rule: &JsonValue,
    ) {
        let mut aliases = base.clone();
        for e in items(rule, "slice") {
            if let (Some(n), Some(ty)) = (string(e, "name"), string(e, "objectType")) {
                aliases.insert(n, ty);
            }
        }
        if let Some(prog) = get(rule, "program") {
            self.v2_program(types, def_owner, &aliases, prog);
        }
    }

    fn v2_program(
        &mut self,
        types: &Types<'_>,
        def_owner: Option<&str>,
        aliases: &BTreeMap<&str, &str>,
        prog: &JsonValue,
    ) {
        visit(prog, &mut |node| {
            if matches!(string(node, "kind"), Some("read" | "exists"))
                && let Some(path) = get(node, "path")
                && let Some(owner) = string(path, "alias")
                    .and_then(|a| aliases.get(a).copied())
                    .or(def_owner)
            {
                self.read_path(types, owner, path);
            }
            if let Some(lets) = get(node, "lets").and_then(JsonValue::as_array) {
                self.v2_block_literals(types, def_owner, aliases, lets);
            }
        });
    }

    fn v2_block_literals(
        &mut self,
        types: &Types<'_>,
        def_owner: Option<&str>,
        aliases: &BTreeMap<&str, &str>,
        lets: &[JsonValue],
    ) {
        let (mut reads, mut enums) = (BTreeMap::new(), BTreeMap::new());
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
                            .and_then(|a| aliases.get(a).copied())
                            .or(def_owner)
                    {
                        reads.insert(id, (owner, prop));
                    }
                }
                Some("const") => {
                    if let Some(v) = get(op, "value")
                        && string(v, "kind") == Some("enum")
                        && let Some(lit) = string(v, "value")
                    {
                        enums.insert(id, lit);
                    }
                }
                Some("bin") if matches!(string(op, "fun"), Some("eq" | "ne")) => {
                    if let (Some(l), Some(r)) = (
                        get(op, "lhs").and_then(actions::json_usize),
                        get(op, "rhs").and_then(actions::json_usize),
                    ) {
                        let pair = reads
                            .get(&l)
                            .and_then(|&rp| enums.get(&r).map(|&lit| (rp, lit)))
                            .or_else(|| {
                                enums
                                    .get(&l)
                                    .and_then(|&lit| reads.get(&r).map(|&rp| (rp, lit)))
                            });
                        if let Some(((owner, prop), lit)) = pair {
                            for res in types.lineage(owner) {
                                if types.fields.get(res).is_some_and(|f| has(f, prop)) {
                                    self.literal(res, prop, lit);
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

    fn action(&mut self, doc: &Document<'_>, types: &Types<'_>) {
        let pay = &doc.payload;
        let target = actions::target(pay);
        let effect = get(pay, "effectProgram");
        if let Some(obj) = target {
            if effect.is_some_and(|e| {
                string(e, "kind") == Some("upsert_input_object")
                    && !matches!(
                        get(e, "writeMode").and_then(|m| string(m, "kind")),
                        Some("update_only" | "draft_only")
                    )
            }) {
                self.created.insert(obj.to_owned());
            }
            self.values(types, obj, get(pay, "mutations"));
            let input = get(pay, "inputSchema").and_then(|s| get(s, "properties"));
            if actions::v2_action(pay).is_none() {
                for field in actions::fields(pay) {
                    let src = effect
                        .and_then(|e| get(e, "setFields"))
                        .and_then(|f| string(f, field))
                        .unwrap_or(field);
                    types.write_spec(self, obj, field, input.and_then(|s| get(s, src)));
                }
            }
            if let Some(e) = effect
                && let (Some(lc), Some(tr)) = (string(e, "lifecycle"), string(e, "transition"))
                && let Some(st) = types
                    .lineage(obj)
                    .find_map(|o| types.transitions.get(&(o, lc, tr)))
            {
                types.write(self, obj, lc, Some(st));
            }
        }
        for w in items(pay, "writes") {
            if let Some(obj) = subject(w) {
                if string(w, "change") == Some("created") {
                    self.created.insert(obj.to_owned());
                }
                self.values(types, obj, get(w, "values"));
            }
        }
        for link in items(pay, "createLinks") {
            if let (Some(owner), Some(role)) = (
                get(link, "source").and_then(subject).or(target),
                string(link, "link"),
            ) {
                types.traverse(self, owner, role);
            }
        }
        if let Some(v2) = actions::v2_action(pay) {
            self.v2_action_uses(pay, v2, target, types);
        }
        if !items(pay, "triggers").is_empty() {
            self.called.extend(doc.action_id().map(str::to_owned));
        }
        self.consumer(doc, types);
    }

    fn v2_action_uses(
        &mut self,
        pay: &JsonValue,
        v2: &JsonValue,
        target: Option<&str>,
        types: &Types<'_>,
    ) {
        let mut bindings = BTreeMap::new();
        for b in get(v2, "contract").map_or(&[][..], |c| items(c, "bindings")) {
            if let (Some(n), Some(ty)) = (string(b, "name"), string(b, "objectType")) {
                bindings.insert(n, ty);
                if string(b, "mode") == Some("produce") {
                    self.created.insert(ty.to_owned());
                }
            }
        }
        for w in items(v2, "writes") {
            if let (Some(ty), Some(prop)) = (string(w, "objectType"), string(w, "property")) {
                let rule = get(w, "rule");
                types.write(self, ty, prop, rule.and_then(actions::v2_rule_enum_literal));
                if let Some(r) = rule {
                    self.v2_rule(types, Some(ty), &bindings, r);
                }
            }
        }
        for g in items(v2, "preconditions") {
            if let Some(r) = get(g, "rule") {
                self.v2_rule(types, target, &bindings, r);
            }
            for (_, pr) in get(g, "payload").into_iter().flat_map(members) {
                self.v2_rule(types, target, &bindings, pr);
            }
        }
        for link in items(v2, "linkWrites") {
            let owner = string(link, "objectType")
                .or_else(|| string(link, "alias").and_then(|a| bindings.get(a).copied()));
            if let (Some(o), Some(role)) = (owner, string(link, "link")) {
                types.traverse(self, o, role);
            }
            if let Some(r) = get(link, "rule") {
                self.v2_rule(types, owner, &bindings, r);
            }
        }
        let inp_props = get(pay, "inputSchema")
            .and_then(|s| get(s, "properties"))
            .and_then(|p| get(p, "input"))
            .and_then(|i| get(i, "properties"));
        for rows in items(v2, "ownedRows") {
            if let (Some(parent), Some(col)) = (
                string(rows, "binding").and_then(|a| bindings.get(a).copied()),
                string(rows, "collection"),
            ) {
                types.traverse(self, parent, col);
            }
            if let Some(child) = string(rows, "childType") {
                self.created.insert(child.to_owned());
                if let Some(props) = string(rows, "input")
                    .and_then(|n| inp_props.and_then(|p| get(p, n)))
                    .and_then(|s| get(s, "items"))
                    .and_then(|i| get(i, "properties"))
                {
                    for (field, spec) in members(props) {
                        types.write_spec(self, child, field, Some(spec));
                    }
                }
            }
        }
        for tr in items(v2, "transfers") {
            if let Some(prop) = string(tr, "property") {
                for alias in [string(tr, "from"), string(tr, "to")].into_iter().flatten() {
                    if let Some(owner) = bindings.get(alias).copied() {
                        types.read(self, owner, &[prop]);
                        types.write(self, owner, prop, None);
                    }
                }
            }
            if let Some(amt) = get(tr, "amount") {
                self.v2_rule(types, target, &bindings, amt);
            }
        }
        if let Some(rec) = get(v2, "acceptReceipt")
            && let Some(owner) = string(rec, "binding")
                .and_then(|a| bindings.get(a).copied())
                .or(target)
        {
            if let Some(dig) = string(rec, "digestProperty") {
                types.write(self, owner, dig, None);
            }
            for (prop, _) in get(rec, "resultBindings").into_iter().flat_map(members) {
                types.write(self, owner, prop, None);
            }
        }
        for timer in items(v2, "timers") {
            self.called
                .extend(string(timer, "action").map(str::to_owned));
        }
    }

    fn imports(&mut self, pay: &JsonValue, types: &Types<'_>) {
        for key in ["mappings", "maps"] {
            for m in items(pay, key) {
                if let Some(owner) = subject(m).or_else(|| get(m, "target").and_then(subject)) {
                    self.created.insert(owner.to_owned());
                    if let Some(f) = string(m, "targetField") {
                        types.write(self, owner, f, None);
                    }
                    for p in items(m, "properties") {
                        if let Some(f) = string(p, "property") {
                            types.write(self, owner, f, None);
                        }
                    }
                    for l in items(m, "links") {
                        if let Some(r) = string(l, "link") {
                            types.traverse(self, owner, r);
                        }
                    }
                    self.values(types, owner, get(m, "values"));
                }
            }
        }
    }

    fn policy(&mut self, pay: &JsonValue, types: &Types<'_>) {
        let empty = BTreeMap::new();
        for rule in items(pay, "rules").iter().chain(items(pay, "grants")) {
            if string(rule, "effect") != Some("deny") {
                self.called.extend(
                    items(rule, "actions")
                        .iter()
                        .filter_map(JsonValue::as_string)
                        .map(str::to_owned),
                );
            }
            self.read_nodes(types, subject(rule), &empty, rule);
        }
    }

    fn consumer(&mut self, doc: &Document<'_>, types: &Types<'_>) {
        let pay = &doc.payload;
        let aliases: BTreeMap<_, _> = items(pay, "slice")
            .iter()
            .filter_map(|e| Some((string(e, "name")?, subject(e)?)))
            .collect();
        for e in items(pay, "slice") {
            if let Some(key) = get(e, "key") {
                let owner = string(key, "from")
                    .and_then(|f| aliases.get(f).copied())
                    .or_else(|| subject(e));
                self.read_nodes(types, owner, &aliases, key);
                if let (Some(o), Some(filter)) = (owner, get(key, "filter")) {
                    for (field, _) in members(filter) {
                        types.read(self, o, &[field]);
                    }
                }
            }
        }
        let owner = subject(pay).or_else(|| actions::target(pay));
        self.read_nodes(types, owner, &aliases, pay);
        for (_, content, _, row) in table_rows(pay) {
            for col in items(content, "inputs")
                .iter()
                .chain(items(content, "outputs"))
            {
                let Some(prog) = string(col, "id")
                    .and_then(|id| get(row, id))
                    .and_then(decode_core_program)
                else {
                    continue;
                };
                if let Some(field) = string(col, "field") {
                    let path: Vec<_> = field.split('.').collect();
                    if let ["slice", alias, rest @ ..] = path.as_slice()
                        && let Some(obj) = aliases.get(alias)
                    {
                        types.read(self, obj, rest);
                    } else if let Some(obj) = owner {
                        let fields = path.strip_prefix(&["self"]).unwrap_or(&path);
                        types.read(self, obj, fields);
                        if let [f] = fields {
                            crate::v2_ext::each_op(&prog, &mut |op| {
                                if let Op::Const {
                                    value: Literal::Text(v) | Literal::Enum(v),
                                } = op
                                {
                                    self.literal(obj, f, v);
                                }
                            });
                        }
                    }
                }
                self.expression(types, owner, &aliases, &prog);
                if doc.flow() && matches!(string(col, "field"), Some("commands" | "facts")) {
                    for rec in norn_expr::object_literals(&prog) {
                        let text = |s| match rec.fields.get(s) {
                            Some(FieldValue::String(v)) => Some(v),
                            Some(FieldValue::Other) | None => None,
                        };
                        for s in ["action", "actionId", "function"] {
                            self.called.extend(text(s).cloned());
                        }
                        if text("op").is_some_and(|op| matches!(op.as_str(), "create" | "upsert")) {
                            self.created.extend(text("objectType").cloned());
                        }
                    }
                }
            }
        }
        if doc.kind == ArtifactKind::Widget {
            self.widget(pay, types);
        }
        if doc.kind == ArtifactKind::Rule || doc.kind == ArtifactKind::Law {
            for key in ["triggers", "steps", "response"] {
                if let Some(val) = get(pay, key) {
                    visit(val, &mut |node| {
                        let act = string(node, "actionId")
                            .or_else(|| string(node, "action"))
                            .or_else(|| {
                                (string(node, "kind") == Some("action"))
                                    .then(|| string(node, "artifactId"))
                                    .flatten()
                            });
                        self.called.extend(act.map(str::to_owned));
                    });
                }
            }
        }
    }

    fn widget(&mut self, pay: &JsonValue, types: &Types<'_>) {
        let Some(ux) = get(pay, "ux") else { return };
        let empty = BTreeMap::new();
        let bindings: BTreeMap<_, _> = items(ux, "dataBindings")
            .iter()
            .filter_map(|b| {
                let obj = get(b, "object")?;
                let art = string(obj, "id").or_else(|| string(obj, "artifactId"))?;
                Some((string(b, "bindingId")?, *types.by_artifact.get(art)?))
            })
            .collect();
        for b in items(ux, "dataBindings") {
            if let Some(q) = get(b, "query") {
                if let Some(&o) = string(b, "bindingId").and_then(|id| bindings.get(id)) {
                    self.read_nodes(types, Some(o), &empty, q);
                }
                if let (Some(&o), Some(role)) = (
                    string(q, "sourceBindingId").and_then(|id| bindings.get(id)),
                    string(q, "linkId"),
                ) {
                    types.traverse(self, o, role);
                }
            }
        }
        visit(ux, &mut |v| {
            if let (Some(&o), Some(p)) = (
                string(v, "bindingId").and_then(|id| bindings.get(id)),
                string(v, "propertyId"),
            ) {
                types.read(self, o, &[p]);
            }
        });
    }

    fn read_nodes(
        &mut self,
        types: &Types<'_>,
        owner: Option<&str>,
        aliases: &BTreeMap<&str, &str>,
        value: &JsonValue,
    ) {
        let mut stack = vec![(owner, value)];
        while let Some((owner, val)) = stack.pop() {
            let owner = subject(val).or(owner);
            if let Some(o) = owner {
                if let Some(field) = string(val, "property")
                    .or_else(|| string(val, "propertyId"))
                    .or_else(|| string(val, "op").and_then(|_| string(val, "field")))
                {
                    let mut path: Vec<_> = items(val, "links")
                        .iter()
                        .filter_map(JsonValue::as_string)
                        .collect();
                    path.push(field);
                    types.read(self, o, &path);
                    for lit in string(val, "value")
                        .into_iter()
                        .chain(items(val, "values").iter().filter_map(JsonValue::as_string))
                    {
                        self.literal(o, field, lit);
                    }
                }
                if let Some(link) = string(val, "link").or_else(|| string(val, "linkId")) {
                    types.traverse(self, o, link);
                }
            }
            match val {
                JsonValue::Object(_) => {
                    for (slot, node) in members(val) {
                        match slot {
                            "expression" | "condition" | "filter" | "predicate" | "computed"
                            | "where" => {
                                if let Some(prog) = decode_core_program(node) {
                                    self.expression(types, owner, aliases, &prog);
                                } else {
                                    stack.push((owner, node));
                                }
                            }
                            "guards" if get(val, "from").is_some() && get(val, "to").is_some() => {
                                for prog in items(val, "guards") {
                                    self.v2_program(types, owner, aliases, prog);
                                }
                            }
                            "invariants" => {
                                for r in items(val, "invariants")
                                    .iter()
                                    .filter_map(|i| get(i, "rule"))
                                {
                                    self.v2_rule(types, owner, aliases, r);
                                }
                            }
                            "guards" | "preconditions" => {
                                for e in node.as_array().into_iter().flatten() {
                                    if let Some(prog) = decode_core_program(e).or_else(|| {
                                        get(e, "expression").and_then(decode_core_program)
                                    }) {
                                        self.expression(types, owner, aliases, &prog);
                                    }
                                }
                            }
                            "links" | "slice" | "inputSchema" | "outputSchema" | "schema"
                            | "default" | "writes" | "createLinks" | "mutations" => {}
                            _ => stack.push((owner, node)),
                        }
                    }
                }
                JsonValue::Array(nodes) => stack.extend(nodes.iter().map(|n| (owner, n))),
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
        prog: &CoreProgram,
    ) {
        if let Some(obj) = owner {
            for path in program_read_paths(prog, "self") {
                types.read(
                    self,
                    obj,
                    &path.iter().map(String::as_str).collect::<Vec<_>>(),
                );
            }
            if let Some(row) = row_expression(prog, "self") {
                self.compared(obj, &row);
            }
        }
        if !aliases.is_empty() {
            for path in program_read_paths(prog, "slice") {
                if let Some((alias, rest)) = path.split_first()
                    && let Some(obj) = aliases.get(alias.as_str())
                {
                    types.read(
                        self,
                        obj,
                        &rest.iter().map(String::as_str).collect::<Vec<_>>(),
                    );
                }
            }
        }
    }

    fn compared(&mut self, owner: &str, expr: &RowExpr) {
        match expr {
            RowExpr::Compare(_, l, r) => match (l.as_ref(), r.as_ref()) {
                (RowExpr::Column(f), RowExpr::Text(v)) | (RowExpr::Text(v), RowExpr::Column(f)) => {
                    self.literal(owner, f, v);
                }
                _ => {}
            },
            RowExpr::And(l, r) | RowExpr::Or(l, r) => {
                self.compared(owner, l);
                self.compared(owner, r);
            }
            RowExpr::Not(inner) => self.compared(owner, inner),
            RowExpr::Conditional(c, t, e) => {
                self.compared(owner, c);
                self.compared(owner, t);
                self.compared(owner, e);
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
    .find_map(|k| string(value, k))
}
