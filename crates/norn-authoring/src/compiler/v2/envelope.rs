#![doc = " Lowers a compiled v2 module to canonical `irVersion: \"0.1\"` envelopes the"]
#![doc = " shared checker admits: an `entity` per object type and a marking catalog"]
#![doc = " per namespace, an `action` per action, a `policy` per access policy and a"]
#![doc = " `setting` per setting."]
#![doc = ""]
#![doc = " Each envelope's payload is the checker-native projection of its v2"]
#![doc = " declaration: object properties become `EntityIR` v2 property types, the"]
#![doc = " lifecycle of a `status` property gets its transitions from the actions that"]
#![doc = " write it, actions declare their write sets and access policy, and policies"]
#![doc = " hold one permit rule per action, one `norn.read` rule per object type of"]
#![doc = " their namespace (for granted, policy and reveal roles) and one reveal rule"]
#![doc = " per role. The full v2"]
#![doc = " declaration, every `RuleIR` v3 payload with its structured core program"]
#![doc = " (`program`), refusals, ledgers and quantity effects ride in the payload's"]
#![doc = " [`EXTENSION_KEY`] extension slot, so nothing the v2 compiler derived is lost."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::core::RulePayloadV3;
use norn_ir::v2::ty::CoreType;
use serde_json::{Map, Value, json};

use super::envelope_ext as ext;
use super::invariant::classify_invariant;
use super::lifecycle;
use super::model::{
    AccessDecl, ActionDecl, DomainDecl, InheritedSingleton, LedgerDecl, LexiconDecl, NoOverlapDecl,
    ObjectDecl, RefusalDecl, SettingDecl,
};
use super::{DefinitionKind, Output, Payload};
use crate::compiler::types::{EnvelopeMeta, EnvelopeOptions, build_envelope};

#[doc = " The extension slot every v2 envelope carries its full declaration in."]
pub const EXTENSION_KEY: &str = "norn.v2/1.0.0";

const DEFAULT_VERSION: &str = "0.1.0";

#[doc = " Every declaration of one module, grouped for lowering."]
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
    lexicons: Vec<&'a LexiconDecl>,
    carried: Vec<(&'a str, Value)>,
    modules: Option<&'a BTreeMap<String, String>>,
}

#[doc = " Lowers `output` to canonical artifact envelopes in a stable order."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns a message when an access grant names an action the module does"]
#[doc = " not declare, or a payload fails canonical JSON validation."]
pub fn envelopes(output: &Output, options: &EnvelopeOptions) -> Result<Vec<Value>, String> {
    envelopes_with_base(output, options, &BTreeSet::new())
}

#[doc = " Lowers `output` to canonical artifact envelopes, omitting synthesized"]
#[doc = " interface stubs for reserved trusted-base namespaces (`core.*`, `std.*`)"]
#[doc = " and any interface already supplied by `base_interfaces`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns a message when an access grant names an action the module does"]
#[doc = " not declare, or a payload fails canonical JSON validation."]
pub fn envelopes_with_base(
    output: &Output,
    options: &EnvelopeOptions,
    base_interfaces: &BTreeSet<String>,
) -> Result<Vec<Value>, String> {
    let module = Module::collect(output);
    let mut out = Vec::new();
    let mut envelope = |kind: &str, id: String, version: &str, payload: Value| {
        let dependencies = module.dependencies(&id);
        let namespace = namespace_of(&id).to_owned();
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
        let version = module.version(namespace_of(&id)).to_owned();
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
                (Payload::Lexicon(lexicon), _) => module.lexicons.push(lexicon),
                (Payload::Rule(rule), _) => module
                    .carried
                    .push((namespace_of(&rule.rule_id), json!({ "rule": rule }))),
                (Payload::Action(contract), _) => module.carried.push((
                    namespace_of(&contract.action_id),
                    json!({ "affine": contract }),
                )),
            }
        }
        let objects: BTreeSet<&str> = module
            .objects
            .iter()
            .map(|object| object.name.0.as_str())
            .collect();
        let (bound, unbound): (Vec<_>, Vec<_>) = module.laws.into_iter().partition(|law| {
            law.slice
                .first()
                .is_some_and(|row| objects.contains(row.object_type.0.as_str()))
        });
        module.laws = bound;
        module.carried.extend(
            unbound
                .into_iter()
                .map(|law| (namespace_of(&law.rule_id), json!({ "law": law }))),
        );
        module
    }

    fn version(&self, namespace: &str) -> &'a str {
        self.domains
            .get(namespace)
            .copied()
            .map_or(DEFAULT_VERSION, |domain| domain.version.as_str())
    }

    #[doc = " Every marking an object or a reveal rule names, declared once in the"]
    #[doc = " catalog of the first namespace that uses it."]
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
            .filter(|ledger| ledger.object_type == object.name)
            .map(|ledger| (ledger.property.0.as_str(), ledger.id.as_str()))
            .collect();
        let properties: Vec<Value> = object
            .properties
            .iter()
            .filter(|(id, _)| !BTreeSet::contains(&object.inherited.properties, *id))
            .map(|(id, property)| {
                let mut value =
                    property_value(id, &property.ty, ledgered.contains_key(id.as_str()));
                if !property.markings.is_empty() {
                    set(&mut value, "markings", json!(property.markings));
                }
                value
            })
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
            if BTreeSet::contains(&object.inherited.singletons, &InheritedSingleton::Lifecycle) {
                lifecycle::validate_object(object, &self.actions)?;
            } else {
                object_type.insert(
                    "lifecycles".to_owned(),
                    json!([lifecycle::lower_json(object, lc, &self.actions)?]),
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
            })
            .collect();
        let ledgers: Vec<&LedgerDecl> = self
            .ledgers
            .iter()
            .copied()
            .filter(|ledger| ledger.object_type == object.name)
            .collect();
        let mut obj_json = json!(object);
        if let Some(object_json) = obj_json.as_object_mut() {
            object_json.remove("invariants");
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
        let overlaps = ext::overlaps(&self.overlaps, object);
        if !overlaps.is_empty() {
            set(&mut extension, "noOverlap", json!(overlaps));
        }
        let views: Vec<_> = self
            .views
            .iter()
            .filter(|view| view.from == object.name)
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
                if ledger.object_type == write.object_type && ledger.property == write.property {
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
        if !refusals.is_empty() {
            set(&mut extension, "refusals", json!(refusals));
        }
        if !effects.is_empty() {
            set(&mut extension, "quantityEffects", Value::Array(effects));
        }
        let sod_makers = ext::action_sod_makers(&self.access, action);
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

    #[doc = " The artifacts `payload` of `id` references that another file of the"]
    #[doc = " module graph declares: link targets, owned children, bound object"]
    #[doc = " types and the access policy. Single-file modules carry none."]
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
            targets.insert((action.access.as_str(), "policy"));
        }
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

    #[doc = " One policy per access id the module declares or binds an action to; a"]
    #[doc = " domain's policy also carries the domain's refusals, settings, ledgers"]
    #[doc = " and standalone rules. A policy nothing declares permits nothing."]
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
                if *carrier == policy_id {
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
        let carried: Vec<&Value> = self
            .carried
            .iter()
            .filter(|(owner, _)| *owner == namespace)
            .map(|(_, value)| value)
            .collect();
        for (key, value) in [
            ("refusals", json!(refusals)),
            ("settings", json!(settings)),
            ("definitions", json!(carried)),
        ] {
            if value.as_array().is_some_and(|items| !items.is_empty()) {
                set(extension, key, value);
            }
        }
    }

    fn rules(&self, policy_id: &str, access: Option<&AccessDecl>) -> Result<Vec<Value>, String> {
        let Some(access) = access else {
            return Ok(Vec::new());
        };
        let dimensions = self.dimensions(namespace_of(policy_id));
        let timer_targets: BTreeSet<&str> = self
            .actions
            .iter()
            .flat_map(|action| action.timers.iter().map(|timer| timer.action.as_str()))
            .collect();
        let mut granted: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for action in &self.actions {
            if action.access == policy_id {
                let roles = granted.entry(&action.contract.action_id).or_default();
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
        let declared: BTreeMap<&str, &ActionDecl> = self
            .actions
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
            rules.push(json!({
                "ruleId": local_name(action_id),
                "actions": [action_id],
                "resourceType": resource,
                "scope": { "dimensions": dimensions },
                "allOf": all_of,
            }));
        }
        rules.extend(ext::abac_rules(access, &dimensions, &declared));
        let namespace = namespace_of(policy_id);
        let mut read_roles = ext::read_roles_by_object(namespace, access, &self.objects, &declared);
        ext::add_timer_read_roles(policy_id, &self.actions, &timer_targets, &mut read_roles);
        push_read_rules(
            &mut rules,
            &self.objects,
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

#[doc = " The object type an action's permit rule governs: its first consumed,"]
#[doc = " then pinned, then produced binding."]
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

#[doc = " The `EntityIR` v2 property of a v2 core type, with its range as constraints."]
fn property_value(id: &str, ty: &CoreType, ledgered: bool) -> Value {
    let (inner, nullable) = if let CoreType::Option { inner } = ty {
        (inner.as_ref(), true)
    } else {
        (ty, false)
    };
    let additivity = || ledgered.then(|| json!({ "kind": "additive" }));
    let mut constraints = Map::new();
    let property_type = match inner {
        CoreType::Bool => json!({ "kind": "boolean" }),
        CoreType::Int(range) => {
            constraints.insert("min".to_owned(), json!(range.lo.to_string()));
            constraints.insert("max".to_owned(), json!(range.hi.to_string()));
            let mut out = json!({ "kind": "integer" });
            if let Some(additive) = additivity() {
                set(&mut out, "additivity", additive);
            }
            out
        }
        CoreType::Decimal(spec) => {
            constraints.insert("min".to_owned(), json!(spec.lo));
            constraints.insert("max".to_owned(), json!(spec.hi));
            let mut out = json!({ "kind": "decimal", "scale": spec.scale });
            if let Some(rounding) = &spec.rounding {
                set(&mut out, "rounding", json!(rounding));
            }
            if let Some(additive) = additivity() {
                set(&mut out, "additivity", additive);
            }
            out
        }
        CoreType::Quantity(spec) => json!({ "kind": "decimal", "scale": spec.amount.scale }),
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
        CoreType::Currency | CoreType::Text { .. } => json!({ "kind": "text" }),
        CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt
        | CoreType::Option { .. } => json!({ "kind": "json-ext" }),
    };
    if nullable {
        constraints.insert("nullable".to_owned(), Value::Bool(true));
    }
    let mut out = json!({ "id": id, "type": property_type });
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

#[doc = " Sets `key` on the JSON object `value`."]
fn set(value: &mut Value, key: &str, member: Value) {
    if let Some(object) = value.as_object_mut() {
        object.insert(key.to_owned(), member);
    }
}
