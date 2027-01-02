use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::core::RulePayloadV3;
use norn_ir::v2::ty::CoreType;
use serde_json::{Map, Value, json};

use super::envelope_ext as ext;
use super::invariant::classify_invariant;
use super::lifecycle;
use super::model::{
    AccessDecl, ActionDecl, DomainDecl, InheritedSingleton, LedgerDecl, LexiconDecl,
    MembershipDecl, NoOverlapDecl, ObjectDecl, PropertyDecl, RefusalDecl, SettingDecl,
};
use super::{DefinitionKind, Output, Payload};
use crate::compiler::types::{EnvelopeMeta, EnvelopeOptions, build_envelope};

pub const EXTENSION_KEY: &str = "norn.v2/1.0.0";

const DEFAULT_VERSION: &str = "0.1.0";

#[derive(Default)]
struct Module<'a> {
    domains: BTreeMap<&'a str, &'a DomainDecl>,
    objects: Vec<&'a ObjectDecl>,
    objects_by_name: BTreeMap<&'a str, &'a ObjectDecl>,
    actions: Vec<&'a ActionDecl>,
    actions_by_id: BTreeMap<&'a str, &'a ActionDecl>,
    refusals: BTreeMap<&'a str, &'a RefusalDecl>,
    settings: Vec<&'a SettingDecl>,
    ledgers: Vec<&'a LedgerDecl>,
    access: BTreeMap<&'a str, &'a AccessDecl>,
    laws: Vec<&'a RulePayloadV3>,
    overlaps: Vec<&'a NoOverlapDecl>,
    views: Vec<&'a norn_ir::v2::view::ViewIrV2>,
    goals: Vec<&'a norn_ir::v2::goal::GoalIr>,
    lexicons: Vec<&'a LexiconDecl>,
    memberships: Vec<&'a MembershipDecl>,
    carried: Vec<(&'a str, Value)>,
    modules: Option<&'a BTreeMap<String, String>>,
    components: Option<&'a BTreeMap<String, usize>>,
}

pub fn envelopes(output: &Output, options: &EnvelopeOptions) -> Result<Vec<Value>, String> {
    envelopes_with_base(output, options, &BTreeSet::new())
}

pub fn envelopes_with_base(
    output: &Output,
    options: &EnvelopeOptions,
    base_interfaces: &BTreeSet<String>,
) -> Result<Vec<Value>, String> {
    let module = Module::collect(output);
    let mut out = Vec::new();
    let mut envelope = |kind: &str, id: String, version: &str, payload: Value| {
        let mut dependencies = module.dependencies(&id);
        if payload
            .pointer("/objectType/properties")
            .and_then(Value::as_array)
            .is_some_and(|properties| {
                properties
                    .iter()
                    .any(|property| property.pointer("/type/unit").is_some())
            })
        {
            dependencies.push(json!({
                "artifactId":"core.units", "kind":"entity", "version":"1.0.0", "required":true
            }));
        }
        let namespace = module.owner(&id).to_owned();
        let name = id.strip_prefix(&format!("{namespace}.")).unwrap_or(&id);
        let meta = EnvelopeMeta {
            kind: kind.to_owned(),
            artifact_id: format!("{id}.{kind}"),
            namespace,
            name: name.to_owned(),
            version: version.to_owned(),
            dependencies,
        };
        build_envelope(meta, payload, options)
            .map(|env| out.push(env))
            .map_err(|err| err.to_string())
    };
    for (namespace, markings) in module.markings() {
        let catalog: Vec<Value> = markings.iter().copied().map(marking).collect();
        let payload = json!({ "entityVersion": "2.0", "markings": catalog });
        let id = format!("{namespace}.markings");
        envelope("entity", id, module.version(namespace), payload)?;
    }
    for object in &module.objects {
        envelope(
            "entity",
            object.name.0.clone(),
            &object.version,
            module.entity(object)?,
        )?;
    }
    for action in &module.actions {
        let id = action.contract.action_id.clone();
        let version = module.version(module.owner(&id)).to_owned();
        envelope("action", id, &version, module.action(action))?;
    }
    for (policy_id, version, payload) in module.policies()? {
        envelope("policy", policy_id, &version, payload)?;
    }
    for setting in &module.settings {
        envelope(
            "setting",
            setting.key.clone(),
            &setting.version,
            setting_payload(setting, &module.scope_required(namespace_of(&setting.key))),
        )?;
    }
    for declared in &module.memberships {
        let payload = serde_json::to_value(&declared.root).map_err(|err| err.to_string())?;
        envelope(
            "membership",
            declared.id.clone(),
            &declared.version,
            payload,
        )?;
    }
    for interface in ext::interfaces(&module.objects) {
        if interface.starts_with("core.")
            || interface.starts_with("std.")
            || BTreeSet::contains(base_interfaces, interface)
        {
            continue;
        }
        let payload = json!({
            "entityVersion": "2.0",
            "interface": { "name": interface },
            "extensions": { EXTENSION_KEY: { "synthesizedStub": true } },
        });
        let version = module.version(namespace_of(interface));
        envelope("entity", interface.to_owned(), version, payload)?;
    }
    for lexicon in &module.lexicons {
        let payload = super::dx_lexicon::lexicon_payload(lexicon)?;
        let meta = EnvelopeMeta {
            kind: "labels".to_owned(),
            artifact_id: format!("{}.labels", lexicon.id),
            namespace: namespace_of(&lexicon.id).to_owned(),
            name: lexicon.title.clone(),
            version: lexicon.version.clone(),
            dependencies: module.dependencies(&lexicon.id),
        };
        build_envelope(meta, payload, options)
            .map(|env| out.push(env))
            .map_err(|err| err.to_string())?;
    }
    Ok(out)
}

impl<'a> Module<'a> {
    fn collect(output: &'a Output) -> Self {
        let mut module = Self {
            modules: Some(&output.modules),
            components: Some(&output.components),
            ..Self::default()
        };
        for definition in &output.definitions {
            match (&definition.payload, definition.kind) {
                (Payload::Domain(domain), _) => {
                    module.domains.insert(&domain.namespace, domain);
                }
                (Payload::Object(object), _) => {
                    module.objects_by_name.insert(&object.name.0, object);
                    module.objects.push(object);
                }
                (Payload::ActionDecl(action), _) => {
                    module
                        .actions_by_id
                        .insert(&action.contract.action_id, action);
                    module.actions.push(action);
                }
                (Payload::Refusal(refusal), _) => {
                    module.refusals.insert(&refusal.code, refusal);
                }
                (Payload::Setting(setting), _) => module.settings.push(setting),
                (Payload::Ledger(ledger), _) => module.ledgers.push(ledger),
                (Payload::Access(access), _) => {
                    module.access.insert(&access.policy_id, access);
                }
                (Payload::Rule(rule), DefinitionKind::Law) => module.laws.push(rule),
                (Payload::NoOverlap(law), _) => module.overlaps.push(law),
                (Payload::View(view), _) => module.views.push(view),
                (Payload::Goal(goal), _) => module.goals.push(goal),
                (Payload::Lexicon(lexicon), _) => module.lexicons.push(lexicon),
                (Payload::Membership(declared), _) => module.memberships.push(declared),
                (Payload::Rule(rule), _) => module
                    .carried
                    .push((namespace_of(&rule.rule_id), json!({ "rule": rule }))),
                (Payload::Action(contract), _) => module.carried.push((
                    namespace_of(&contract.action_id),
                    json!({ "affine": contract }),
                )),
            }
        }
        let objects: BTreeSet<&'a str> = module
            .objects
            .iter()
            .map(|object| object.name.0.as_str())
            .collect();
        let laws = std::mem::take(&mut module.laws);
        let (bound, unbound): (Vec<_>, Vec<_>) = laws.into_iter().partition(|law| {
            law.slice.first().is_some_and(|row| {
                objects.contains(row.object_type.0.as_str())
                    && module.same_component(&law.rule_id, &row.object_type.0)
            })
        });
        module.laws = bound;
        module.carried.extend(
            unbound
                .into_iter()
                .map(|law| (namespace_of(&law.rule_id), json!({ "law": law }))),
        );
        module
    }

    fn owner<'i>(&self, id: &'i str) -> &'i str
    where
        'a: 'i,
    {
        self.actions_by_id
            .get(id)
            .copied()
            .filter(|action| action.prose.is_some())
            .and_then(primary_type)
            .map_or_else(|| namespace_of(id), namespace_of)
    }

    fn same_component(&self, left: &str, right: &str) -> bool {
        self.components.is_some_and(|components| {
            components
                .get(left)
                .is_some_and(|id| components.get(right) == Some(id))
        })
    }

    fn component_actions(&self, owner: &str) -> Vec<&'a ActionDecl> {
        self.actions
            .iter()
            .copied()
            .filter(|action| self.same_component(&action.contract.action_id, owner))
            .collect()
    }

    fn component_objects(&self, owner: &str) -> Vec<&'a ObjectDecl> {
        self.objects
            .iter()
            .copied()
            .filter(|object| self.same_component(&object.name.0, owner))
            .collect()
    }

    fn version(&self, namespace: &str) -> &'a str {
        self.domains
            .get(namespace)
            .copied()
            .map_or(DEFAULT_VERSION, |domain| domain.version.as_str())
    }

    fn markings(&self) -> BTreeMap<&str, BTreeSet<&str>> {
        let mut seen = BTreeSet::new();
        let mut out: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        let mut used = Vec::new();
        for object in &self.objects {
            let namespace = namespace_of(&object.name.0);
            used.extend(
                object
                    .markings
                    .iter()
                    .filter(|id| !BTreeSet::contains(&object.inherited.markings, *id))
                    .map(|id| (namespace, id.0.as_str())),
            );
            for (prop_id, property) in &object.properties {
                if BTreeSet::contains(&object.inherited.properties, prop_id) {
                    continue;
                }
                used.extend(
                    property
                        .markings
                        .iter()
                        .map(|id| (namespace, id.0.as_str())),
                );
            }
        }
        for access in self.access.values() {
            let namespace = namespace_of(&access.policy_id);
            for markings in access.reveal.values() {
                used.extend(markings.iter().map(|id| (namespace, id.0.as_str())));
            }
        }
        for action in &self.actions {
            let namespace = namespace_of(&action.contract.action_id);
            used.extend(
                action
                    .confidential_outcome
                    .iter()
                    .map(|id| (namespace, id.0.as_str())),
            );
        }
        for (namespace, id) in used {
            if seen.insert(id) {
                out.entry(namespace).or_default().insert(id);
            }
        }
        out
    }

    fn object_type_json(&self, object: &ObjectDecl) -> Result<Map<String, Value>, String> {
        let ledgered: BTreeMap<&str, &str> = self
            .ledgers
            .iter()
            .filter(|ledger| {
                ledger.object_type == object.name && self.same_component(&ledger.id, &object.name.0)
            })
            .map(|ledger| (ledger.property.0.as_str(), ledger.id.as_str()))
            .collect();
        let properties: Vec<Value> = object
            .properties
            .iter()
            .filter(|(id, _)| !BTreeSet::contains(&object.inherited.properties, *id))
            .map(|(id, property)| property_value(id, property, ledgered.contains_key(id.as_str())))
            .collect();
        let mut object_type = Map::new();
        object_type.insert("name".to_owned(), json!(object.name));
        if let Some(parent) = &object.extends {
            object_type.insert("extends".to_owned(), json!(parent));
        }
        let own_implements: Vec<_> = object
            .implements
            .iter()
            .filter(|iface| !BTreeSet::contains(&object.inherited.implements, *iface))
            .collect();
        if !own_implements.is_empty() {
            object_type.insert("implements".to_owned(), json!(own_implements));
        }
        if !object.consumption.is_unrestricted() {
            object_type.insert("consumption".to_owned(), json!(object.consumption));
        }
        if object.immutable {
            object_type.insert("immutable".to_owned(), Value::Bool(true));
        }
        object_type.insert("properties".to_owned(), Value::Array(properties));
        let links: Vec<Value> = object
            .links
            .iter()
            .filter(|(id, _)| !BTreeSet::contains(&object.inherited.links, *id))
            .map(|(id, link)| {
                json!({ "id": id, "target": link.target, "cardinality": link.cardinality })
            })
            .collect();
        if !links.is_empty() {
            object_type.insert("links".to_owned(), Value::Array(links));
        }
        let invariants = object
            .invariants
            .iter()
            .filter(|rule| !BTreeSet::contains(&object.inherited.invariants, &rule.rule_id))
            .map(classify_invariant)
            .collect::<Vec<_>>();
        if !invariants.is_empty() {
            object_type.insert("invariants".to_owned(), json!(invariants));
        }
        let owned = ext::owned_collections(object);
        if !owned.is_empty() {
            object_type.insert("ownedCollections".to_owned(), Value::Array(owned));
        }
        if let Some(lc) = &object.lifecycle {
            let actions = self.component_actions(&object.name.0);
            if BTreeSet::contains(&object.inherited.singletons, &InheritedSingleton::Lifecycle) {
                lifecycle::validate_object(object, &actions)?;
            } else {
                object_type.insert(
                    "lifecycles".to_owned(),
                    json!([lifecycle::lower_json(object, lc, &actions)?]),
                );
            }
        }
        let own_markings: Vec<_> = object
            .markings
            .iter()
            .filter(|m| !BTreeSet::contains(&object.inherited.markings, *m))
            .collect();
        if !own_markings.is_empty() {
            object_type.insert("markings".to_owned(), json!(own_markings));
        }
        if let Some(id) = &object.concept_id {
            object_type.insert("conceptId".to_owned(), json!(id));
        }
        if !object.distinct_from.is_empty() {
            object_type.insert("distinctFrom".to_owned(), json!(object.distinct_from));
        }
        let identity: Vec<Value> = ext::identity(object)
            .into_iter()
            .chain(ext::naming_key(
                object,
                self.timezone(namespace_of(&object.name.0)),
            ))
            .collect();
        if !identity.is_empty() {
            object_type.insert("identity".to_owned(), Value::Array(identity));
        }
        Ok(object_type)
    }

    fn entity(&self, object: &ObjectDecl) -> Result<Value, String> {
        let object_type = self.object_type_json(object)?;
        let laws: Vec<&RulePayloadV3> = self
            .laws
            .iter()
            .copied()
            .filter(|law| {
                law.slice
                    .first()
                    .is_some_and(|row| row.object_type == object.name)
                    && self.same_component(&law.rule_id, &object.name.0)
            })
            .collect();
        let ledgers: Vec<&LedgerDecl> = self
            .ledgers
            .iter()
            .copied()
            .filter(|ledger| {
                ledger.object_type == object.name && self.same_component(&ledger.id, &object.name.0)
            })
            .collect();
        let mut obj_json = json!(object);
        if let Some(object_json) = obj_json.as_object_mut() {
            object_json.remove("invariants");
            object_json.remove("conceptId");
        }
        if let Some(tz) = self.timezone(namespace_of(&object.name.0)) {
            set(&mut obj_json, "timezone", json!(tz));
        }
        let mut extension = json!({ "object": obj_json });
        if !laws.is_empty() {
            set(&mut extension, "laws", json!(laws));
        }
        if !ledgers.is_empty() {
            set(&mut extension, "ledgers", json!(ledgers));
        }
        let component_overlaps: Vec<&NoOverlapDecl> = self
            .overlaps
            .iter()
            .copied()
            .filter(|law| self.same_component(&law.id, &object.name.0))
            .collect();
        let overlaps = ext::overlaps(&component_overlaps, object);
        if !overlaps.is_empty() {
            set(&mut extension, "noOverlap", json!(overlaps));
        }
        if !object.derived_aggregates.is_empty() {
            set(
                &mut extension,
                "derivedAggregates",
                json!(object.derived_aggregates),
            );
        }
        if let Some(reversal) = &object.reversal {
            set(&mut extension, "reversal", json!(reversal));
        }
        let views: Vec<_> = self
            .views
            .iter()
            .filter(|view| {
                view.from == object.name && self.same_component(&view.view_id, &object.name.0)
            })
            .collect();
        if !views.is_empty() {
            set(&mut extension, "views", json!(views));
        }
        Ok(json!({
            "entityVersion": "2.0",
            "objectType": object_type,
            "extensions": { EXTENSION_KEY: extension },
        }))
    }

    fn action(&self, action: &ActionDecl) -> Value {
        let mut writes = BTreeSet::new();
        for binding in &action.contract.bindings {
            if binding.mode == BindingMode::Produce {
                writes.insert((binding.object_type.0.clone(), "created"));
            }
        }
        let modes: BTreeMap<&str, BindingMode> = action
            .contract
            .bindings
            .iter()
            .map(|binding| (binding.name.as_str(), binding.mode))
            .collect();
        let mut effects = Vec::new();
        for write in &action.writes {
            if modes.get(write.binding.as_str()) != Some(&BindingMode::Produce) {
                writes.insert((write.object_type.0.clone(), "modified"));
            }
            if ext::transferred(action, &write.binding, &write.property.0) {
                continue;
            }
            for ledger in &self.ledgers {
                if ledger.object_type == write.object_type
                    && ledger.property == write.property
                    && self.same_component(&ledger.id, &action.contract.action_id)
                {
                    effects.push(json!({ "ledger": ledger.id, "binding": write.binding, "property": write.property }));
                }
            }
        }
        ext::extra_writes(action, &mut writes);
        ext::row_writes(action, &mut writes);
        ext::transfer_effects(action, &mut effects);
        let writes: Vec<Value> = writes
            .into_iter()
            .map(|(kind, change)| json!({ "entityKind": kind, "change": change }))
            .collect();
        let refusals: Vec<&RefusalDecl> = action
            .refusals
            .iter()
            .filter_map(|code| self.refusals.get(code.as_str()).copied())
            .collect();
        let mut extension = json!({ "action": action });
        if let Some(field) = &action.prose {
            set(&mut extension, "proseEdit", json!(field));
        }
        if !refusals.is_empty() {
            set(&mut extension, "refusals", json!(refusals));
        }
        if !effects.is_empty() {
            set(&mut extension, "quantityEffects", Value::Array(effects));
        }
        let component_access: BTreeMap<&str, &AccessDecl> = self
            .access
            .iter()
            .filter(|(policy_id, _)| self.same_component(policy_id, &action.contract.action_id))
            .map(|(&policy_id, &access)| (policy_id, access))
            .collect();
        let sod_makers = ext::action_sod_makers(&component_access, action);
        if !sod_makers.is_empty() {
            set(&mut extension, "makerChecker", Value::Array(sod_makers));
        }
        let mut extensions = Map::new();
        extensions.insert(EXTENSION_KEY.to_owned(), extension);
        if !action.distinct_from.is_empty() {
            extensions.insert(
                "norn.structural/1".to_owned(),
                json!({ "distinctFrom": action.distinct_from }),
            );
        }
        let mut payload = json!({
            "actionId": action.contract.action_id,
            "scopeRequired": ext::scope_keys(&action.scope).0,
            "idempotent": false,
            "ledgered": true,
            "inputSchema": ext::call_schema(action),
            "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "access": {
                "artifactId": format!("{}.policy", action.access),
                "version": self.policy_version(&action.access),
            },
            "extensions": Value::Object(extensions),
        });
        if !writes.is_empty() {
            set(&mut payload, "writes", Value::Array(writes));
        }
        payload
    }

    fn dimensions(&self, namespace: &str) -> Vec<&'static str> {
        ext::scope_keys(self.scope(namespace)).1
    }

    fn scope_required(&self, namespace: &str) -> Vec<&'static str> {
        ext::scope_keys(self.scope(namespace)).0
    }

    fn scope(&self, namespace: &str) -> &'a [String] {
        self.domains
            .get(namespace)
            .map_or(&[][..], |domain| domain.scope.as_slice())
    }

    fn timezone(&self, namespace: &str) -> Option<&'a str> {
        self.domains
            .get(namespace)
            .and_then(|domain| domain.timezone.as_deref())
    }

    fn dependencies(&self, id: &str) -> Vec<Value> {
        let Some(modules) = self.modules else {
            return Vec::new();
        };
        let Some(file) = modules.get(id) else {
            return Vec::new();
        };
        let mut targets: BTreeSet<(&str, &str)> = BTreeSet::new();
        if let Some(object) = self.objects_by_name.get(id).copied() {
            if let Some(parent) = &object.extends {
                targets.insert((parent.0.as_str(), "entity"));
            }
            targets.extend(
                object
                    .links
                    .values()
                    .map(|link| (link.target.0.as_str(), "entity")),
            );
        }
        if let Some(action) = self.actions_by_id.get(id).copied() {
            targets.extend(
                action
                    .contract
                    .bindings
                    .iter()
                    .map(|binding| (binding.object_type.0.as_str(), "entity")),
            );
            if let Some(review) = &action.review {
                targets.insert((review.subject_type.as_str(), "entity"));
            }
            targets.insert((action.access.as_str(), "policy"));
        }
        targets.extend(
            self.memberships
                .iter()
                .filter(|declared| declared.id == id)
                .map(|declared| (declared.root.object_type.0.as_str(), "entity")),
        );
        targets
            .into_iter()
            .filter(|(target, _)| modules.get(*target).is_some_and(|other| other != file))
            .map(|(target, kind)| {
                let version = if kind == "policy" {
                    self.policy_version(target)
                } else {
                    self.objects_by_name
                        .get(target)
                        .map_or_else(
                            || self.version(namespace_of(target)),
                            |object| object.version.as_str(),
                        )
                        .to_owned()
                };
                json!({ "artifactId": format!("{target}.{kind}"), "kind": kind, "version": version, "required": true })
            })
            .collect()
    }

    fn policy_version(&self, policy_id: &str) -> String {
        self.access.get(policy_id).map_or_else(
            || self.version(namespace_of(policy_id)).to_owned(),
            |access| access.version.clone(),
        )
    }

    fn policies(&self) -> Result<Vec<(String, String, Value)>, String> {
        let mut ids: BTreeSet<&str> = self.access.keys().copied().collect();
        ids.extend(self.domains.values().map(|domain| domain.access.as_str()));
        ids.extend(self.actions.iter().map(|action| action.access.as_str()));
        let mut carriers: BTreeMap<&str, &str> = self
            .domains
            .values()
            .map(|domain| (domain.namespace.as_str(), domain.access.as_str()))
            .collect();
        let mut fallback = BTreeMap::new();
        for (namespace, _) in &self.carried {
            if !carriers.contains_key(namespace) {
                fallback.insert(*namespace, format!("{namespace}.definitions"));
            }
        }
        for (namespace, id) in &fallback {
            carriers.insert(namespace, id.as_str());
            ids.insert(id.as_str());
        }
        let mut out = Vec::new();
        for policy_id in ids {
            let access = self.access.get(policy_id).copied();
            let rules = self.rules(policy_id, access)?;
            let mut extension = json!({ "declared": access.is_some() });
            if let Some(access) = access {
                set(&mut extension, "access", json!(access));
            }
            for (namespace, carrier) in &carriers {
                if *carrier == policy_id
                    && (access.is_none() || self.same_component(namespace, policy_id))
                {
                    self.carry(namespace, &mut extension);
                }
            }
            let mut payload = json!({
                "accessVersion": "0.1",
                "policyId": policy_id,
                "rules": rules,
                "extensions": { EXTENSION_KEY: extension },
            });
            if let Some(access) = access
                && !access.separation_of_duties.is_empty()
            {
                set(
                    &mut payload,
                    "separationOfDuties",
                    json!(access.separation_of_duties),
                );
            }
            out.push((
                policy_id.to_owned(),
                self.policy_version(policy_id),
                payload,
            ));
        }
        Ok(out)
    }

    fn carry(&self, namespace: &str, extension: &mut Value) {
        if let Some(domain) = self.domains.get(namespace) {
            set(extension, "domain", json!(domain));
        }
        let in_namespace = |id: &str| namespace_of(id) == namespace;
        let refusals: Vec<&RefusalDecl> = self
            .refusals
            .values()
            .copied()
            .filter(|refusal| in_namespace(&refusal.code))
            .collect();
        let settings: Vec<&str> = self
            .settings
            .iter()
            .filter(|setting| in_namespace(&setting.key))
            .map(|setting| setting.key.as_str())
            .collect();
        let goals: Vec<_> = self
            .goals
            .iter()
            .filter(|goal| in_namespace(&goal.goal_id))
            .collect();
        let carried: Vec<&Value> = self
            .carried
            .iter()
            .filter(|(owner, _)| *owner == namespace)
            .map(|(_, value)| value)
            .collect();
        for (key, value) in [
            ("refusals", json!(refusals)),
            ("settings", json!(settings)),
            ("goals", json!(goals)),
            ("definitions", json!(carried)),
        ] {
            if value.as_array().is_some_and(|items| !items.is_empty()) {
                set(extension, key, value);
            }
        }
    }

    fn rules(&self, policy_id: &str, access: Option<&'a AccessDecl>) -> Result<Vec<Value>, String> {
        let Some(access) = access else {
            return Ok(Vec::new());
        };
        let dimensions = self.dimensions(namespace_of(policy_id));
        let component_actions = self.component_actions(policy_id);
        let component_objects = self.component_objects(policy_id);
        let timer_targets: BTreeSet<&str> = component_actions
            .iter()
            .flat_map(|action| action.timers.iter().map(|timer| timer.action.as_str()))
            .collect();
        let mut granted: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for action in &component_actions {
            if action.access == policy_id {
                let roles = granted.entry(&action.contract.action_id).or_default();
                if action.contract.global {
                    continue;
                }
                roles.extend(access.roles.iter().map(String::as_str));
                if BTreeSet::contains(&timer_targets, action.contract.action_id.as_str()) {
                    roles.insert("norn.timer");
                }
            }
        }
        for (role, actions) in &access.grants {
            for action in actions {
                granted.entry(action).or_default().insert(role);
            }
        }
        let declared: BTreeMap<&'a str, &'a ActionDecl> = component_actions
            .iter()
            .map(|action| (action.contract.action_id.as_str(), *action))
            .collect();
        let mut rules = Vec::new();
        for (action_id, roles) in granted {
            let action = declared
                .get(action_id)
                .copied()
                .ok_or_else(|| {
                    format!("access policy {policy_id} grants {action_id}, which this module does not declare")
                })?;
            let Some(resource) = primary_type(action) else {
                continue;
            };
            if roles.is_empty() {
                continue;
            }
            let mut all_of = vec![json!({ "role": { "anyOf": roles } })];
            let mut seen_conds: BTreeSet<String> = all_of.iter().map(Value::to_string).collect();
            for cond in ext::maker_checker(access, action_id)
                .into_iter()
                .chain(ext::sod_primary_conditions(access, action))
            {
                if seen_conds.insert(cond.to_string()) {
                    all_of.push(cond);
                }
            }
            let rule_id = action_id
                .strip_prefix(self.owner(action_id))
                .and_then(|local| local.strip_prefix('.'))
                .unwrap_or(action_id);
            rules.push(json!({
                "ruleId": rule_id,
                "actions": [action_id],
                "resourceType": resource,
                "scope": { "dimensions": dimensions },
                "allOf": all_of,
            }));
        }
        rules.extend(ext::abac_rules(access, &dimensions, &declared));
        let namespace = namespace_of(policy_id);
        let mut read_roles =
            ext::read_roles_by_object(namespace, access, &component_objects, &declared);
        ext::add_timer_read_roles(
            policy_id,
            &component_actions,
            &timer_targets,
            &mut read_roles,
        );
        for rule in self
            .access
            .values()
            .copied()
            .flat_map(|policy| &policy.abac)
            .flat_map(|abac| &abac.rules)
            .filter(|rule| rule.reads)
        {
            if let Some(readers) = read_roles.get_mut(rule.resource_type.0.as_str()) {
                for role in &rule.roles {
                    readers.remove(role.as_str());
                }
            }
        }
        push_read_rules(
            &mut rules,
            &component_objects,
            namespace,
            &dimensions,
            &mut read_roles,
        );
        push_marking_rules(
            &mut rules,
            &dimensions,
            "reveal",
            norn_ir::access::REVEAL_ACTION,
            &access.reveal,
        );
        push_marking_rules(
            &mut rules,
            &dimensions,
            "declassify",
            norn_ir::access::DECLASSIFY_ACTION,
            &access.declassify,
        );
        Ok(rules)
    }
}

fn push_read_rules(
    rules: &mut Vec<Value>,
    objects: &[&ObjectDecl],
    namespace: &str,
    dimensions: &[&str],
    read_roles: &mut BTreeMap<&str, BTreeSet<&str>>,
) {
    for object in objects {
        let name = object.name.0.as_str();
        if namespace_of(name) != namespace {
            continue;
        }
        let readers = read_roles.remove(name).unwrap_or_default();
        if readers.is_empty() {
            continue;
        }
        rules.push(json!({
            "ruleId": format!("read_{}", local_name(name)),
            "actions": [norn_ir::access::READ_ACTION],
            "resourceType": name,
            "scope": { "dimensions": dimensions },
            "allOf": [{ "role": { "anyOf": readers } }],
        }));
    }
}

fn push_marking_rules(
    rules: &mut Vec<Value>,
    dimensions: &[&str],
    prefix: &str,
    action: &str,
    entries: &BTreeMap<String, Vec<norn_ir::MarkingId>>,
) {
    for (role, markings) in entries {
        rules.push(json!({
            "ruleId": format!("{prefix}_{role}"),
            "actions": [action],
            "resourceType": norn_ir::access::MARKING_RESOURCE_TYPE,
            "scope": { "dimensions": dimensions },
            "allOf": [{ "role": { "anyOf": [role] } }, { "marking": { "anyOf": markings } }],
        }));
    }
}

fn primary_type(action: &ActionDecl) -> Option<&str> {
    BindingMode::PRIMARY_ORDER
        .into_iter()
        .find_map(|mode| {
            action
                .contract
                .bindings
                .iter()
                .find(|binding| binding.mode == mode)
        })
        .map(|binding| binding.object_type.0.as_str())
}

fn property_value(id: &str, property: &PropertyDecl, ledgered: bool) -> Value {
    let ty = &property.ty;
    let (inner, nullable) = if let CoreType::Option { inner } = ty {
        (inner.as_ref(), true)
    } else {
        (ty, false)
    };
    let decimal = |spec: &norn_ir::v2::ty::DecimalTy,
                   unit: Option<&norn_ir::UnitRef>,
                   constraints: &mut Map<String, Value>| {
        constraints.insert("min".to_owned(), json!(spec.lo));
        constraints.insert("max".to_owned(), json!(spec.hi));
        let mut out = json!({ "kind": "decimal", "scale": spec.scale });
        if let Some(unit) = unit {
            set(&mut out, "unit", json!(unit));
        }
        if let Some(rounding) = &spec.rounding {
            set(&mut out, "rounding", json!(rounding));
        }
        out
    };
    let mut constraints = Map::new();
    let mut property_type = match inner {
        CoreType::Bool => json!({ "kind": "boolean" }),
        CoreType::Int(range) => {
            constraints.insert("min".to_owned(), json!(range.lo.to_string()));
            constraints.insert("max".to_owned(), json!(range.hi.to_string()));
            json!({ "kind": "integer" })
        }
        CoreType::Decimal(spec) => decimal(spec, None, &mut constraints),
        CoreType::Quantity(spec) => decimal(&spec.amount, Some(&spec.unit), &mut constraints),
        CoreType::Enum { values } => {
            let values: Vec<Value> = values
                .iter()
                .map(|value| json!({ "value": value }))
                .collect();
            json!({ "kind": "enum", "values": values })
        }
        CoreType::Instant => json!({ "kind": "timestamp", "timezone": "utc" }),
        CoreType::Date => json!({ "kind": "date" }),
        CoreType::Duration => json!({ "kind": "duration" }),
        CoreType::Currency => {
            let values: Vec<_> = norn_ir::ISO_4217
                .iter()
                .map(|value| json!({"value": value}))
                .collect();
            json!({ "kind": "enum", "values": values })
        }
        CoreType::Text { .. } => json!({ "kind": "text" }),
        CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt
        | CoreType::Option { .. } => json!({ "kind": "json-ext" }),
    };
    if nullable {
        constraints.insert("nullable".to_owned(), Value::Bool(true));
    }
    if property.contract.non_blank {
        constraints.insert(
            "pattern".to_owned(),
            Value::String(super::types::NON_BLANK_TEXT_PATTERN.to_owned()),
        );
    }
    if let Some(name) = &property.contract.named {
        property_type = json!({ "kind": "ref", "name": name });
    }
    if let Some(source) = &property.contract.currency_source {
        set(
            &mut property_type,
            "currencySource",
            json!({ "links": source.links, "property": source.property }),
        );
    }
    if !property.contract.additivity.is_undeclared() {
        set(
            &mut property_type,
            "additivity",
            json!(property.contract.additivity),
        );
    } else if ledgered {
        set(
            &mut property_type,
            "additivity",
            json!({ "kind": "additive" }),
        );
    }
    let mut out = json!({ "id": id, "type": property_type });
    if property.create_only {
        set(&mut out, "immutableAfterCreate", Value::Bool(true));
    }
    if let Some(personal) = &property.contract.personal {
        set(&mut out, "personal", json!(personal));
    }
    if !property.markings.is_empty() {
        set(&mut out, "markings", json!(property.markings));
    }
    if !constraints.is_empty() {
        set(&mut out, "constraints", Value::Object(constraints));
    }
    out
}

fn setting_payload(setting: &SettingDecl, scope_required: &[&str]) -> Value {
    let value_type = if setting.ty == CoreType::Bool {
        "boolean"
    } else if matches!(setting.ty, CoreType::Int(_) | CoreType::Decimal(_)) {
        "number"
    } else {
        "text"
    };
    let mut payload = json!({
        "settingVersion": "0.1",
        "settingKey": setting.key,
        "valueType": value_type,
        "value": setting.value,
        "effectiveFrom": setting.effective_from,
        "review": { "state": "draft" },
        "scopeRequired": scope_required,
        "extensions": { EXTENSION_KEY: { "type": setting.ty } },
    });
    if let Some(to) = &setting.effective_to {
        set(&mut payload, "effectiveTo", json!(to));
    }
    payload
}

fn marking(id: &str) -> Value {
    json!({
        "id": id,
        "label": id,
        "severity": "high",
        "category": namespace_of(id),
        "mask": { "kind": "redacted" },
    })
}

fn namespace_of(id: &str) -> &str {
    id.rsplit_once('.').map_or(id, |(namespace, _)| namespace)
}

fn local_name(id: &str) -> &str {
    id.rsplit_once('.').map_or(id, |(_, local)| local)
}

fn set(value: &mut Value, key: &str, member: Value) {
    if let Some(object) = value.as_object_mut() {
        object.insert(key.to_owned(), member);
    }
}
