//! Generic IR-driven MBT, Domain Model Coverage, and Static Structural Gap Detection over admitted Norn packs.

pub(crate) mod cedar;
pub mod coverage;
pub mod driver;
pub mod dst;
pub(crate) mod law_parity;
pub(crate) mod seed;
mod seed_precond;
pub mod static_gaps;
pub mod synth;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Mutex, MutexGuard};

use norn_kernel::cell_host::{
    FactKey, FactMutation, FactState, FactVersion, FactWrite, JsonObject, JsonValue,
};
use norn_kernel::pack_mbt_support::{
    AccessIr, ActionRoot, ArtifactEnvelope, ArtifactPayload, ConsumptionMode, CoreProgram,
    DecisionOutput, EntityRoot, FactChange, InterfaceDef, IrJsonValue,
    LawExampleVerdict as Verdict, LawIR, Lifecycle, MappingIr, ObjectTypeDef, ObjectTypeName,
    PolicyRoot, Property, PropertyConstraints, PropertyId, PropertyType, PropertyTypeDef,
    ResourceStatus, TransitionId,
};
use norn_kernel::{
    ActionCall, CellCommit, CellHost, CommitError, CommitReceipt, DecisionRefusal, DecisionTurn,
    FactEvent, LogicalTime, TransitionGuard, TypeCatalog, World, commit_decision, load_slice,
    transition_guards,
};

macro_rules! bail {
    ($($arg:tt)+) => {
        return Err(format!($($arg)+))
    };
}
macro_rules! ensure {
    ($cond:expr, $($arg:tt)+) => {
        if !($cond) {
            return Err(format!($($arg)+));
        }
    };
}
pub(crate) use {bail, ensure};

/// Honest evidence classification for verification outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EvidenceLevel {
    Structural,
    ExhaustiveFinite,
    Bounded,
    RuntimeEnforced,
    Sampled,
    Unknown,
}

impl EvidenceLevel {
    /// Canonical lowercase evidence label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Structural => "structural",
            Self::ExhaustiveFinite => "exhaustive-finite",
            Self::Bounded => "bounded",
            Self::RuntimeEnforced => "runtime-enforced",
            Self::Sampled => "sampled",
            Self::Unknown => "unknown",
        }
    }
}

/// One authored `LAW-EXAMPLE-1` case paired with its expected checker verdict.
#[derive(Debug, Clone, PartialEq)]
pub struct LawExampleCase {
    pub name: String,
    pub law_id: String,
    pub subject: JsonObject,
    pub expected: Verdict,
}

/// Complete admitted pack IR consumed by static gap detection, MBT, and DST.
#[derive(Debug, Clone, Default)]
pub struct AdmittedPack {
    pub name: String,
    pub object_types: Vec<ObjectTypeDef>,
    pub interfaces: Vec<InterfaceDef>,
    pub property_types: Vec<PropertyTypeDef>,
    pub actions: Vec<AdmittedAction>,
    pub law_envelopes: Vec<ArtifactEnvelope>,
    pub laws: Vec<LawIR>,
    pub access_policies: Vec<AccessIr>,
    pub law_examples: Vec<LawExampleCase>,
    pub guards: Vec<TransitionGuard>,
    pub mapping_writes: BTreeMap<String, BTreeSet<String>>,
}

/// One admitted action pinned with its artifact identity and version.
#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedAction {
    pub artifact_id: String,
    pub version: String,
    pub root: ActionRoot,
}

#[derive(Clone, Copy)]
pub(crate) struct PackEnv<'a> {
    pub(crate) pack: &'a AdmittedPack,
    pub(crate) catalog: &'a TypeCatalog<'a>,
}

fn decode_env<T: norn_kernel::serde::de::DeserializeOwned>(
    env: &ArtifactEnvelope,
    val: &IrJsonValue,
) -> Result<T, String> {
    val.decode()
        .map_err(|e| format!("{}: {e}", env.artifact_id))
}

impl AdmittedPack {
    /// Extracts entities, interfaces, property types, actions, laws, and `AccessIR` policies.
    ///
    /// # Errors
    /// Returns a decode error if a strict payload fails decoding.
    pub fn from_envelopes(
        name: impl Into<String>,
        envelopes: &[ArtifactEnvelope],
    ) -> Result<Self, String> {
        let mut pack = Self {
            name: name.into(),
            ..Self::default()
        };
        let (mut entity_types, mut mapped) = (BTreeMap::new(), Vec::new());
        for env in envelopes {
            if let ArtifactPayload::Entity(ent) = &env.payload
                && ent.is_entity_ir_v2()
            {
                match decode_env::<EntityRoot>(env, &ent.to_json_value())? {
                    EntityRoot::V2(v2) => {
                        let n = v2.object_type.name.as_str().to_owned();
                        entity_types.insert(env.artifact_id.clone(), n);
                        pack.object_types.push(v2.object_type);
                    }
                    EntityRoot::V2Interface(i) => pack.interfaces.push(i.interface),
                    EntityRoot::V2PropertyTypes(pt) => {
                        pack.property_types.extend(pt.property_types);
                    }
                    EntityRoot::V2Extension(_) | EntityRoot::V2Markings(_) | EntityRoot::V1(_) => {}
                }
            } else if let ArtifactPayload::Action(act) = &env.payload {
                pack.actions.push(AdmittedAction {
                    artifact_id: env.artifact_id.clone(),
                    version: env.version.clone(),
                    root: decode_env(env, &act.to_json_value())?,
                });
            } else if let ArtifactPayload::Law(law) = &env.payload {
                pack.laws.push(decode_env(env, &law.to_json_value())?);
                pack.law_envelopes.push(env.clone());
            } else if let ArtifactPayload::Policy(pol) = &env.payload {
                if let PolicyRoot::Access(a) = decode_env(env, &pol.to_json_value())? {
                    pack.access_policies.push(a);
                }
            } else if let ArtifactPayload::Mapping(m) = &env.payload {
                mapped.extend(mapped_fields(&m.to_json_value()));
            }
        }
        for (entity, props) in mapped {
            let ty = entity_types.get(&entity).cloned().unwrap_or(entity);
            pack.mapping_writes.entry(ty).or_default().extend(props);
        }
        pack.guards = transition_guards(pack.actions.iter().map(|a| &a.root));
        Ok(pack)
    }

    /// Attaches `LAW-EXAMPLE-1` cases to this pack.
    #[must_use]
    pub fn with_law_examples(mut self, examples: Vec<LawExampleCase>) -> Self {
        self.law_examples = examples;
        self
    }
    /// Returns object types indexed by canonical name.
    #[must_use]
    pub fn object_type_map(&self) -> BTreeMap<&str, &ObjectTypeDef> {
        self.object_types
            .iter()
            .map(|t| (t.name.as_str(), t))
            .collect()
    }
    /// Returns a [`TypeCatalog`] wired with this pack's types, interfaces, laws, and guards.
    #[must_use]
    pub fn type_catalog<'a>(&'a self, extra: &'a [ObjectTypeDef]) -> TypeCatalog<'a> {
        TypeCatalog::new(self.object_types.iter().chain(extra))
            .with_interfaces(&self.interfaces)
            .with_property_types(&self.property_types)
            .with_governing_laws(&self.law_envelopes)
            .with_transition_guards(&self.guards)
    }
    pub(crate) fn object_type(&self, name: &str) -> Option<&ObjectTypeDef> {
        self.object_types.iter().find(|t| t.name.as_str() == name)
    }
    pub(crate) fn shared_props(&self) -> BTreeMap<&str, &PropertyTypeDef> {
        self.property_types
            .iter()
            .map(|d| (d.name.as_str(), d))
            .collect()
    }
}

fn mapped_fields(payload: &IrJsonValue) -> Vec<(String, BTreeSet<String>)> {
    let Ok(dec) = payload.decode::<MappingIr>() else {
        return Vec::new();
    };
    dec.maps
        .into_iter()
        .map(|m| {
            let ps = m
                .properties
                .into_iter()
                .map(|p| p.property.as_str().to_owned());
            let ls = m
                .lifecycles
                .into_iter()
                .map(|l| l.property.as_str().to_owned());
            (m.target.entity, ps.chain(ls).collect())
        })
        .collect()
}

/// Host abstraction driven by the generic pack MBT and DST harnesses.
pub trait PackHost: CellHost<Event = FactEvent, Command = JsonObject, Input = JsonObject> {
    fn ledger_len(&self) -> usize;
    fn logical_now(&self) -> LogicalTime;
    fn advance_clock(&mut self, delta_millis: u64);
    /// # Errors
    /// Returns a description if the host's ledger integrity check fails.
    fn verify_ledger(&self) -> Result<(), String>;
    /// # Errors
    /// Returns a description if reopening or ledger verification fails.
    fn reopen(&mut self) -> Result<(), String>;
    fn record_decision_refusal(&self, _refusal: &DecisionRefusal<Self::Error>) {}
    fn read_observed_coverage(&self) -> Option<coverage::DomainCoverage> {
        None
    }
    fn governing_law_pin(&self, _object_type: &str, _artifact_id: &str) -> Option<String> {
        None
    }
    /// # Errors
    /// Returns a description if receipt seeding fails.
    fn seed_accepted_receipt(
        &mut self,
        _target_key: &str,
        _manifest_digest: &str,
        _summary: JsonObject,
    ) -> Result<Option<String>, String> {
        Ok(None)
    }
}

fn synth_ot(
    name: &str,
    status: ResourceStatus<ObjectTypeName>,
    properties: Vec<Property>,
) -> ObjectTypeDef {
    ObjectTypeDef {
        immutable: false,
        name: ObjectTypeName(name.into()),
        role: None,
        description: None,
        status,
        extends: None,
        implements: Vec::new(),
        properties,
        links: Vec::new(),
        owned_collections: Vec::new(),
        identity: Vec::new(),
        invariants: Vec::new(),
        lifecycles: Vec::new(),
        markings: Vec::new(),
        accounting_leg: None,
        distinct_from: Vec::new(),
        consumption: ConsumptionMode::Unrestricted,
    }
}

fn prop_spec(id: &str, property_type: PropertyType, nullable: bool) -> Property {
    Property {
        protected: false,
        origin: None,
        immutable_after_create: false.into(),
        id: PropertyId(id.into()),
        description: None,
        property_type,
        constraints: PropertyConstraints {
            nullable,
            ..PropertyConstraints::default()
        },
        default: None,
        markings: Vec::new(),
        computed: None,
        currency_field: None,
        semantic_unit: None,
    }
}

/// Builds the platform's synthetic `norn.FunctionCommand` object type (`RECEIPT-CONSUME-1`).
#[must_use]
pub fn function_command_object_type() -> ObjectTypeDef {
    let st = prop_spec("state", PropertyType::JsonExt { schema: None }, true);
    synth_ot("norn.FunctionCommand", ResourceStatus::default(), vec![st])
}

/// Builds the platform's synthetic `norn.ActionCall` object type for `commit_action`.
#[must_use]
pub fn action_call_object_type() -> ObjectTypeDef {
    let txt = |id, nul| prop_spec(id, PropertyType::Text { format: None }, nul);
    let ext = |id| prop_spec(id, PropertyType::JsonExt { schema: None }, true);
    let a = "actionId,actor,turn,transition,from,to"
        .split(',')
        .map(|id| txt(id, false));
    let b = "actionArtifactId,actionVersion,effectKind,ruleBinding"
        .split(',')
        .map(|id| txt(id, true));
    let c = "object,input,effectiveInput,derivedValues,preconditionOutcomes,parameterPins,rowOperations,trace"
        .split(',')
        .map(ext);
    synth_ot(
        norn_kernel::ACTION_CALL_TYPE,
        ResourceStatus::Active {},
        a.chain(b).chain(c).collect(),
    )
}

/// Converts a string slice into a [`JsonValue::String`].
#[must_use]
pub fn json_string(value: &str) -> JsonValue {
    JsonValue::String(value.to_owned())
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn put_fact(key: FactKey, expected: FactVersion, values: JsonObject) -> FactWrite {
    FactWrite {
        key,
        expected,
        mutation: FactMutation::Put { values },
    }
}

pub(crate) fn load_err<H: PackHost>(host: &H, key: &FactKey) -> Result<FactState, String> {
    host.load(key).map_err(|e| format!("load {key}: {e}"))
}

pub(crate) fn commit_graph<H: PackHost>(
    host: &mut H,
    mut graph: synth::RequiredLinkGraph,
    key: FactKey,
    values: JsonObject,
    events: Vec<FactEvent>,
) -> Result<CommitReceipt, CommitError<H::Error>> {
    graph
        .setup_writes
        .push(put_fact(key, FactVersion::ABSENT, values));
    graph.setup_links.extend(graph.direct_links);
    let c = CellCommit {
        writes: graph.setup_writes,
        links: graph.setup_links,
        events,
        ..CellCommit::empty()
    };
    host.commit(c)
}

pub(crate) fn prop_map(
    schema: &BTreeMap<String, IrJsonValue>,
) -> Option<&BTreeMap<String, IrJsonValue>> {
    schema.get("properties").and_then(IrJsonValue::as_object)
}

pub(crate) fn object_type_ancestors<'a>(
    pack: &'a AdmittedPack,
    ty: &'a ObjectTypeDef,
) -> Vec<&'a ObjectTypeDef> {
    let (mut seen, mut out, mut cur) = (BTreeSet::new(), Vec::new(), Some(ty));
    while let Some(def) = cur {
        if !seen.insert(def.name.as_str()) {
            break;
        }
        out.push(def);
        cur = def
            .extends
            .as_ref()
            .and_then(|p| pack.object_type(p.as_str()));
    }
    out
}

pub(crate) fn object_type_interfaces<'a>(
    pack: &'a AdmittedPack,
    chain: &[&'a ObjectTypeDef],
) -> Vec<&'a InterfaceDef> {
    let (mut seen, mut out) = (BTreeSet::new(), Vec::new());
    for def in chain {
        for name in &def.implements {
            let Some(iface) = pack.interfaces.iter().find(|i| i.name == *name) else {
                continue;
            };
            for owner in iface.contract_owners(|n| pack.interfaces.iter().find(|i| i.name == *n)) {
                if seen.insert(owner.name.as_str()) {
                    out.push(owner);
                }
            }
        }
    }
    out
}

pub(crate) struct EffectiveProp<'a> {
    pub(crate) id: &'a PropertyId,
    pub(crate) property_type: &'a PropertyType,
    pub(crate) declared: Option<&'a Property>,
    pub(crate) constraints: &'a PropertyConstraints,
    pub(crate) default: Option<&'a IrJsonValue>,
}

impl EffectiveProp<'_> {
    pub(crate) fn is_read_only(&self) -> bool {
        self.declared.is_some_and(Property::is_read_only)
    }
}

pub(crate) fn effective_properties<'a>(
    pack: &'a AdmittedPack,
    ty: &'a ObjectTypeDef,
) -> Vec<EffectiveProp<'a>> {
    let (mut seen, mut out) = (BTreeSet::new(), Vec::new());
    let chain = object_type_ancestors(pack, ty);
    for p in chain.iter().flat_map(|d| &d.properties) {
        if seen.insert(p.id.as_str()) {
            let default = p.default.as_ref().map(|d| &d.0);
            out.push(EffectiveProp {
                id: &p.id,
                property_type: &p.property_type,
                declared: Some(p),
                constraints: &p.constraints,
                default,
            });
        }
    }
    for p in object_type_interfaces(pack, &chain)
        .into_iter()
        .flat_map(|o| &o.properties)
    {
        if seen.insert(p.id.as_str()) {
            out.push(EffectiveProp {
                id: &p.id,
                property_type: &p.property_type,
                declared: None,
                constraints: &p.constraints,
                default: None,
            });
        }
    }
    out
}

pub(crate) fn identity_props(ty: &ObjectTypeDef) -> BTreeSet<&str> {
    ty.identity
        .iter()
        .flat_map(|s| s.properties.iter().map(PropertyId::as_str))
        .collect()
}

pub(crate) fn resolve_property_type_chain<'a>(
    mut ty: &'a PropertyType,
    shared: &'a BTreeMap<&'a str, &'a PropertyTypeDef>,
) -> &'a PropertyType {
    let mut visited = BTreeSet::new();
    while let PropertyType::Ref { name, .. } = ty {
        if !visited.insert(name.as_str()) {
            break;
        }
        let Some(def) = shared.get(name.as_str()) else {
            break;
        };
        ty = &def.property_type;
    }
    ty
}

pub(crate) fn effective_lifecycles<'a>(
    pack: &'a AdmittedPack,
    ty: &'a ObjectTypeDef,
) -> Vec<&'a Lifecycle> {
    let (mut seen, mut out) = (BTreeSet::new(), Vec::new());
    let chain = object_type_ancestors(pack, ty);
    let ifaces = object_type_interfaces(pack, &chain);
    for lc in chain
        .iter()
        .flat_map(|d| &d.lifecycles)
        .chain(ifaces.into_iter().flat_map(|o| &o.lifecycles))
    {
        if seen.insert(lc.property.as_str()) {
            out.push(lc);
        }
    }
    out
}

pub(crate) fn effective_invariants(pack: &AdmittedPack, ty: &ObjectTypeDef) -> Vec<CoreProgram> {
    let (mut seen, mut out) = (BTreeSet::new(), Vec::new());
    let chain = object_type_ancestors(pack, ty);
    let ifaces = object_type_interfaces(pack, &chain);
    for inv in chain
        .iter()
        .flat_map(|d| &d.invariants)
        .chain(ifaces.into_iter().flat_map(|o| &o.invariants))
    {
        if seen.insert(inv.id.as_str()) && inv.classification.is_integrity() {
            out.push(inv.rule.program.clone());
        }
    }
    out
}

pub(crate) fn resolve_concrete_link_target<'a>(
    pack: &'a AdmittedPack,
    target: &str,
) -> Option<&'a ObjectTypeDef> {
    pack.object_type(target).or_else(|| {
        pack.object_types.iter().find(|ty| {
            let chain = object_type_ancestors(pack, ty);
            let direct = chain.iter().any(|d| {
                d.name.as_str() == target || d.implements.iter().any(|n| n.as_str() == target)
            });
            direct
                || object_type_interfaces(pack, &chain)
                    .into_iter()
                    .any(|o| o.name.as_str() == target)
        })
    })
}

pub(crate) fn bfs_from(
    lc: &Lifecycle,
    starts: &[String],
) -> BTreeMap<String, (String, Vec<String>)> {
    let (mut paths, mut q) = (BTreeMap::new(), VecDeque::new());
    for s in starts {
        if !paths.contains_key(s) {
            paths.insert(s.clone(), (s.clone(), Vec::new()));
            q.push_back(s.clone());
        }
    }
    while let Some(st) = q.pop_front() {
        let Some((init, prefix)) = paths.get(&st).cloned() else {
            continue;
        };
        for tr in &lc.transitions {
            if tr.from.iter().any(|s| s == &st) && !paths.contains_key(&tr.to) {
                let mut next = prefix.clone();
                next.push(tr.id.as_str().to_owned());
                paths.insert(tr.to.clone(), (init.clone(), next));
                q.push_back(tr.to.clone());
            }
        }
    }
    paths
}

pub(crate) fn format_decimal(whole: i64, scale: u64, with_fraction: bool) -> String {
    if scale == 0 {
        return whole.to_string();
    }
    let digits = usize::try_from(scale.min(28)).unwrap_or(2);
    if !with_fraction {
        return format!("{whole}.{}", "0".repeat(digits));
    }
    format!("{whole}.5{}", "0".repeat(digits.saturating_sub(1)))
}

pub(crate) fn is_decimal_schema_prop(prop_schema: &IrJsonValue) -> bool {
    let k = prop_schema
        .as_object()
        .and_then(|o| o.get("nornType")?.as_object()?.get("kind")?.as_string());
    k == Some("decimal")
}

pub(crate) fn strip_server_derived(action: &ActionRoot, values: &mut JsonObject) {
    let derived = norn_kernel::pack_mbt_support::server_derived_input_fields(action);
    values.retain(|f, _| !derived.contains(f));
}

pub(crate) fn mbt_scope() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("orgId".into(), "mbt-org".into()),
        ("environmentId".into(), "mbt-env".into()),
    ])
}

pub(crate) fn action_call(
    admitted: &AdmittedAction,
    scope: BTreeMap<String, String>,
    actor: String,
    input: JsonObject,
    (idempotency_key, turn_id): (String, String),
    now: LogicalTime,
) -> ActionCall<'_> {
    let turn = DecisionTurn {
        id: turn_id,
        now,
        world: World::Main,
        consumes: None,
    };
    ActionCall {
        action: &admitted.root,
        action_artifact_id: &admitted.artifact_id,
        action_version: &admitted.version,
        scope,
        actor,
        approved_intent: None,
        input,
        idempotency_key,
        object_type: None,
        turn,
        trace: None,
    }
}

pub(crate) fn commit_facts<H: PackHost>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    key: FactKey,
    facts: Vec<FactChange>,
    turn_id: String,
) -> Result<(), DecisionRefusal<H::Error>> {
    let slice = load_slice(host, [key]).map_err(DecisionRefusal::Host)?;
    let out = DecisionOutput {
        facts,
        links: Vec::new(),
        commands: Vec::new(),
        timers: Vec::new(),
    };
    let turn = DecisionTurn {
        id: turn_id,
        now: host.logical_now(),
        world: World::Main,
        consumes: None,
    };
    commit_decision(host, catalog, &slice, &turn, &out).map(|_| ())
}

pub(crate) fn fire_transition_decision<H: PackHost>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    (ty, prop, id): (&str, &str, &str),
    tr_id: &str,
    nonce: u64,
) -> Result<(), DecisionRefusal<H::Error>> {
    let ch = FactChange::Transition {
        object_type: ObjectTypeName(ty.into()),
        key: id.into(),
        lifecycle: PropertyId(prop.into()),
        transition: TransitionId(tr_id.into()),
    };
    commit_facts(
        host,
        catalog,
        FactKey::new(ty, id),
        vec![ch],
        format!("tr-{id}-{tr_id}-{nonce}"),
    )
}

pub(crate) fn set_property_decision<H: PackHost>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    (ty, id, prop): (&str, &str, &str),
    value: JsonValue,
    nonce: u64,
) -> Result<(), DecisionRefusal<H::Error>> {
    let ch = FactChange::Set {
        object_type: ObjectTypeName(ty.into()),
        key: id.into(),
        property: PropertyId(prop.into()),
        value,
    };
    commit_facts(
        host,
        catalog,
        FactKey::new(ty, id),
        vec![ch],
        format!("set-{id}-{prop}-{nonce}"),
    )
}
