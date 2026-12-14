//! Lowering an OWL [`Model`] to typed Norn [`InterfaceDef`]s with a
//! table-driven loss disposition for every accounted [`Item`].

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ConsumptionMode, InterfaceDef, InterfaceLink, InterfaceName, InterfaceProperty,
    LinkCardinality as IrLinkCardinality, LinkId, Multiplicity, ObjectTypeName,
    PropertyConstraints, PropertyId, PropertyType, ResourceStatus,
};
use serde_json::{Value, json};

use crate::codes;
use crate::contract::{Degradation, Disposition, NornHome, Target, TypeDecision};
use crate::owl::WitnessPolicy;
use crate::owl_model::{
    Axiom, Expr, Item, Model, OWL_THING, PropertyKind, RDFS_LABEL, Restriction, SKOS_DEFINITION,
};
use crate::type_tables::{TableInput, TypeTable};

const RDFS_LITERAL: &str = "http://www.w3.org/2000/01/rdf-schema#Literal";

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Shape {
    Link {
        target: String,
        to_one: bool,
        required: bool,
        from_one: bool,
    },
    Value {
        kind: Box<ValueType>,
        required: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ValueType {
    pub property_type: PropertyType,
    pub decision: TypeDecision,
    pub degraded: Option<String>,
}

fn value_type(table: &mut TypeTable, datatype: &str) -> Result<ValueType, String> {
    let row = table.lookup(&[("datatype", TableInput::Text(datatype.to_owned()))])?;
    let mut fields = serde_json::Map::new();
    fields.insert("kind".into(), json!(row.text("kind")));
    for key in ["format", "timezone"] {
        if !row.text(key).is_empty() {
            fields.insert(key.into(), json!(row.text(key)));
        }
    }
    let property_type: PropertyType =
        serde_json::from_value(Value::Object(fields)).map_err(|error| error.to_string())?;
    Ok(ValueType {
        property_type,
        decision: TypeDecision {
            table: row.table.clone(),
            row: row.row.clone(),
        },
        degraded: (!row.text("code").is_empty()).then(|| row.text("detail").to_owned()),
    })
}

#[derive(Debug, Clone)]
struct Own {
    item: usize,
    property: String,
    shape: Shape,
    degraded: Option<Degradation>,
    uses_range: bool,
}

enum Ask {
    Member {
        shape: Shape,
        degraded: Option<Degradation>,
        uses_range: bool,
    },
    Vacuous,
    Deferred(Disposition),
}

pub(crate) struct Lowered {
    pub names: BTreeMap<String, String>,
    pub members: BTreeMap<String, String>,
    pub interfaces: BTreeMap<String, InterfaceDef>,
    pub dispositions: BTreeMap<usize, Disposition>,
}

type DeferSpec = (&'static codes::Code, NornHome, &'static str);

const DEFER_ONTOLOGY_HEADER: DeferSpec = (
    &codes::OWL_ANNOTATION,
    NornHome::MappingIr,
    "the ontology header: its release, licence and imports are the pack's pinned source admission",
);
const DEFER_AXIOM_ANNOTATION: DeferSpec = (
    &codes::OWL_ANNOTATION,
    NornHome::WidgetIr,
    "an annotation on an axiom or an all-different assertion over individuals",
);
const DEFER_LEFTOVER_STATEMENT: DeferSpec = (
    &codes::OWL_DEFERRED,
    NornHome::EntityIr,
    "a statement outside the OWL 2 constructs this reader lowers",
);
const DEFER_UNPLACED_PROPERTY: DeferSpec = (
    &codes::OWL_UNPLACED_PROPERTY,
    NornHome::EntityIr,
    "no domain or restriction gives the property an owner type, so no member carries it",
);
const DEFER_UNPLACED_NO_RANGE: DeferSpec = (
    &codes::OWL_UNPLACED_PROPERTY,
    NornHome::EntityIr,
    "the property has no single named range in the import set, so a domain member has no link target",
);
const DEFER_UNPLACED_ANNOTATION: DeferSpec = (
    &codes::OWL_UNPLACED_PROPERTY,
    NornHome::EntityIr,
    "an annotation property carries no member",
);
const DEFER_RANGE_UNUSED: DeferSpec = (
    &codes::OWL_UNPLACED_PROPERTY,
    NornHome::EntityIr,
    "the range types no lowered member: every member of the property takes its target or type from a restriction's filler",
);
const DEFER_MULTIPLE_RANGES: DeferSpec = (
    &codes::OWL_CLASS_EXPRESSION,
    NornHome::EntityIr,
    "one of several named ranges (their intersection): a link has one target",
);
const DEFER_CLASS_EXPR_RANGE: DeferSpec = (
    &codes::OWL_CLASS_EXPRESSION,
    NornHome::EntityIr,
    "a class-expression range: a link target is one named type",
);
const DEFER_CLASS_EXPR_DOMAIN: DeferSpec = (
    &codes::OWL_CLASS_EXPRESSION,
    NornHome::EntityIr,
    "a class-expression domain (a union, intersection or restriction): a member lives on one named type",
);
const DEFER_CLASS_EXPR_SUPER: DeferSpec = (
    &codes::OWL_CLASS_EXPRESSION,
    NornHome::EntityIr,
    "a union, complement or enumeration as a superclass: a type extends named interfaces only",
);
const DEFER_INTERSECTION_SUPER: DeferSpec = (
    &codes::OWL_CLASS_EXPRESSION,
    NornHome::EntityIr,
    "an intersection as a superclass: its named members would each be an edge; not lowered yet",
);
const DEFER_EXTERNAL_RESTRICTION: DeferSpec = (
    &codes::OWL_EXTERNAL_REFERENCE,
    NornHome::MappingIr,
    "a restriction on a class outside every owned namespace",
);
const DEFER_EQUIVALENCE: DeferSpec = (
    &codes::OWL_EQUIVALENCE,
    NornHome::EntityIr,
    "an equivalence is a sufficient condition: Norn types are asserted, never classified, so membership by definition needs defined concepts",
);
const DEFER_DISJOINTNESS: DeferSpec = (
    &codes::OWL_DISJOINTNESS,
    NornHome::RuleIr,
    "disjointness of interfaces (no type implements both) has no construct; it needs a law",
);
const DEFER_PROPERTY_AXIOM: DeferSpec = (
    &codes::OWL_PROPERTY_AXIOM,
    NornHome::RuleIr,
    "sub-, inverse, equivalent and chained properties and transitive, symmetric or reflexive characteristics are inference rules; a derived link is a question",
);
const DEFER_CLASS_ASSERTION: DeferSpec = (
    &codes::OWL_INDIVIDUAL,
    NornHome::MappingIr,
    "a class assertion on a declared term (punning) is data about it",
);
const DEFER_PROHIBITION: DeferSpec = (
    &codes::OWL_CARDINALITY_BOUND,
    NornHome::RuleIr,
    "a prohibition (no values) needs a law, not a member",
);
const DEFER_VALUE_RESTRICTION: DeferSpec = (
    &codes::OWL_VALUE_RESTRICTION,
    NornHome::RuleIr,
    "a fixed value needs an invariant over the member; individuals are not imported",
);
const DEFER_FILLER_CLASS_EXPR: DeferSpec = (
    &codes::OWL_CLASS_EXPRESSION,
    NornHome::EntityIr,
    "the filler is a class expression; a link target is one named type",
);
const DEFER_NO_LINK_TARGET: DeferSpec = (
    &codes::OWL_UNPLACED_PROPERTY,
    NornHome::EntityIr,
    "no named filler and no single named range: the link has no target",
);

fn defer_spec((code, home, detail): DeferSpec) -> Disposition {
    deferred(code, home, detail.to_owned())
}

fn deferred(code: &codes::Code, home: NornHome, detail: String) -> Disposition {
    Disposition::Deferred {
        home,
        code: code.code.to_owned(),
        detail,
    }
}

fn mapped(target: Target) -> Disposition {
    Disposition::Mapped {
        target,
        degraded: None,
        decision: None,
    }
}

pub(crate) fn artifact_id(name: &str) -> String {
    format!("{name}.interface")
}

fn pascal(local: &str) -> Option<String> {
    let mut out: String = local.chars().filter(char::is_ascii_alphanumeric).collect();
    let first = out.chars().next()?;
    if first.is_ascii_digit() {
        out.insert(0, 'C');
    } else if first.is_ascii_lowercase() {
        out.replace_range(..1, &first.to_ascii_uppercase().to_string());
    }
    Some(out)
}

pub(crate) fn snake(local: &str) -> String {
    let chars: Vec<char> = local.chars().collect();
    let mut out = String::new();
    for (index, c) in chars.iter().copied().enumerate() {
        let previous = index.checked_sub(1).and_then(|i| chars.get(i)).copied();
        let next = chars.get(index.saturating_add(1)).copied();
        if c.is_ascii_uppercase() {
            let boundary = previous.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
                || (previous.is_some_and(|p| p.is_ascii_uppercase())
                    && next.is_some_and(|n| n.is_ascii_lowercase()));
            if boundary {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    match trimmed.chars().next() {
        None => "p".to_owned(),
        Some(c) if c.is_ascii_digit() => format!("p_{trimmed}"),
        Some(_) => trimmed.to_owned(),
    }
}

pub(crate) fn namespace_of(prefix: &str) -> String {
    prefix
        .split(['-', '.', '_'])
        .filter(|segment| !segment.is_empty())
        .map(|segment| {
            let segment = snake(segment);
            if segment.starts_with("p_")
                && segment.chars().nth(2).is_some_and(|c| c.is_ascii_digit())
            {
                segment.replacen("p_", "n", 1)
            } else {
                segment
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

type Names = (BTreeMap<String, String>, BTreeMap<String, String>);

fn name(model: &Model) -> Result<Names, String> {
    let mut names = BTreeMap::new();
    let mut taken = BTreeMap::new();
    for iri in &model.classes {
        let Some((namespace, local)) = model.split(iri) else {
            continue;
        };
        let local = pascal(local).ok_or_else(|| format!("class <{iri}> has no usable name"))?;
        let name = format!("{}.{local}", namespace_of(&namespace.prefix));
        if let Some(other) = taken.insert(name.clone(), iri.clone()) {
            return Err(format!("classes <{other}> and <{iri}> both name {name}"));
        }
        names.insert(iri.clone(), name);
    }
    let mut by_id: BTreeMap<String, Vec<&String>> = BTreeMap::new();
    for (iri, kind) in &model.properties {
        if *kind != PropertyKind::Annotation
            && let Some((_, local)) = model.split(iri)
        {
            by_id.entry(snake(local)).or_default().push(iri);
        }
    }
    let mut members = BTreeMap::new();
    let mut used = BTreeSet::new();
    for (id, iris) in by_id {
        for iri in iris.iter().copied() {
            let id = if iris.len() == 1 {
                id.clone()
            } else {
                let (ns, _) = model.split(iri).ok_or("unowned property")?;
                format!("{}_{id}", snake(&ns.prefix))
            };
            if !used.insert(id.clone()) {
                return Err(format!("two properties name member {id}"));
            }
            members.insert(iri.clone(), id);
        }
    }
    Ok((names, members))
}

/// Depth-first reachability in any adjacency map.
fn graph_reaches<'a, I: Iterator<Item = &'a str>>(
    from: &'a str,
    to: &str,
    mut next: impl FnMut(&'a str) -> I,
) -> bool {
    let mut stack = vec![from];
    let mut seen = BTreeSet::new();
    while let Some(node) = stack.pop() {
        if node == to {
            return true;
        }
        if seen.insert(node) {
            stack.extend(next(node));
        }
    }
    false
}

fn describe_restriction(kind: &Restriction) -> String {
    match kind {
        Restriction::Some => "a someValuesFrom restriction".to_owned(),
        Restriction::Min(n) => format!("a qualified min {n}"),
        Restriction::Max(n) => format!("a qualified max {n}"),
        Restriction::Exact(n) => format!("a qualified exactly {n}"),
        Restriction::All | Restriction::HasValue(_) | Restriction::HasSelf => {
            "the restriction".to_owned()
        }
    }
}

struct Context<'a> {
    model: &'a Model,
    names: &'a BTreeMap<String, String>,
    members: &'a BTreeMap<String, String>,
    range_of: &'a BTreeMap<&'a str, &'a str>,
    named_sups: &'a BTreeMap<&'a str, Vec<&'a str>>,
    functional: &'a BTreeSet<&'a str>,
    capped: &'a BTreeMap<&'a str, Vec<&'a str>>,
    witnesses: WitnessPolicy,
}

impl Context<'_> {
    fn subsumed(&self, class: &str, ancestor: &str) -> bool {
        graph_reaches(class, ancestor, |node| {
            self.named_sups.get(node).into_iter().flatten().copied()
        })
    }

    fn at_most_one(&self, class: &str, property: &str) -> bool {
        self.functional.contains(property)
            || self
                .capped
                .get(property)
                .into_iter()
                .flatten()
                .any(|capping| self.subsumed(class, capping))
    }

    fn link(
        &self,
        target: Option<&str>,
        origin: LinkOrigin,
        arity: LinkArity,
        degraded: Option<Degradation>,
    ) -> Ask {
        let (to_one, required) = arity.flags();
        let uses_range = matches!(origin, LinkOrigin::FromRange);
        match target {
            Some(target) if self.names.contains_key(target) => Ask::Member {
                shape: Shape::Link {
                    target: target.to_owned(),
                    to_one,
                    required,
                    from_one: false,
                },
                degraded,
                uses_range,
            },
            Some(target) => Ask::Deferred(deferred(
                &codes::OWL_EXTERNAL_REFERENCE,
                NornHome::MappingIr,
                format!(
                    "the target {} is not an owned class",
                    self.model.compact(target)
                ),
            )),
            None => Ask::Deferred(defer_spec(DEFER_NO_LINK_TARGET)),
        }
    }
}

#[derive(Clone, Copy)]
enum LinkOrigin {
    Direct,
    FromRange,
}

#[derive(Clone, Copy)]
enum LinkArity {
    ManyOptional,
    ManyRequired,
    OneOptional,
    OneRequired,
}

impl LinkArity {
    const fn from_bounds(to_one: bool, required: bool) -> Self {
        match (to_one, required) {
            (false, false) => Self::ManyOptional,
            (false, true) => Self::ManyRequired,
            (true, false) => Self::OneOptional,
            (true, true) => Self::OneRequired,
        }
    }

    const fn flags(self) -> (bool, bool) {
        match self {
            Self::ManyOptional => (false, false),
            Self::ManyRequired => (false, true),
            Self::OneOptional => (true, false),
            Self::OneRequired => (true, true),
        }
    }
}

enum Filler<'a> {
    Unqualified,
    Named(&'a str),
    Expression,
}

fn read_filler(filler: Option<&Expr>) -> Filler<'_> {
    match filler {
        None => Filler::Unqualified,
        Some(Expr::Named(iri)) if iri == OWL_THING || iri == RDFS_LITERAL => Filler::Unqualified,
        Some(Expr::Named(iri)) => Filler::Named(iri.as_str()),
        Some(_) => Filler::Expression,
    }
}

fn documentation<'a>(model: &'a Model, iri: &str) -> Option<(&'static str, &'a String)> {
    model
        .definitions
        .get(iri)
        .map(|text| (SKOS_DEFINITION, text))
        .or_else(|| model.labels.get(iri).map(|text| (RDFS_LABEL, text)))
}

#[allow(
    clippy::too_many_lines,
    reason = "single pass over axioms and typed interface emission"
)]
pub(crate) fn lower(
    model: &Model,
    table: &mut TypeTable,
    witnesses: WitnessPolicy,
) -> Result<Lowered, String> {
    let (names, members) = name(model)?;
    let mut lowered = Lowered {
        names,
        members,
        interfaces: BTreeMap::new(),
        dispositions: BTreeMap::new(),
    };
    let owned = |iri: &str| lowered.names.contains_key(iri);
    let placeable = |iri: &str| lowered.members.contains_key(iri);

    let mut functional = BTreeSet::new();
    let mut inverse_functional = BTreeSet::new();
    let mut named_ranges: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut named_sups: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut edges: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    for (index, item) in model.items.iter().enumerate() {
        let Item::Axiom(axiom) = item else { continue };
        match axiom {
            Axiom::Characteristic {
                property,
                characteristic,
            } => match characteristic.as_str() {
                "FunctionalProperty" => {
                    functional.insert(property.as_str());
                }
                "InverseFunctionalProperty" => {
                    inverse_functional.insert(property.as_str());
                }
                _ => {}
            },
            Axiom::Range {
                property,
                range: Expr::Named(iri),
            } => {
                named_ranges
                    .entry(property.as_str())
                    .or_default()
                    .insert(iri.as_str());
            }
            Axiom::SubClassOf {
                sub,
                sup: Expr::Named(sup),
            } => {
                named_sups
                    .entry(sub.as_str())
                    .or_default()
                    .push(sup.as_str());
                if owned(sub) && owned(sup) && sub != sup {
                    edges
                        .entry(sub.clone())
                        .or_default()
                        .insert(sup.clone(), index);
                }
            }
            Axiom::SubClassOf { .. }
            | Axiom::EquivalentClasses { .. }
            | Axiom::DisjointClasses(_)
            | Axiom::DisjointUnion { .. }
            | Axiom::Domain { .. }
            | Axiom::Range { .. }
            | Axiom::PropertyRelation { .. }
            | Axiom::ClassAssertion { .. } => {}
        }
    }
    let range_of: BTreeMap<&str, &str> = named_ranges
        .iter()
        .filter_map(|(&prop, set)| {
            (placeable(prop) && set.len() == 1)
                .then(|| set.first().copied().map(|only| (prop, only)))
                .flatten()
        })
        .collect();
    let mut capped: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for item in &model.items {
        if let Item::Axiom(Axiom::SubClassOf {
            sub,
            sup:
                Expr::Restriction {
                    property,
                    kind: Restriction::Max(1) | Restriction::Exact(1),
                    filler,
                },
        }) = item
            && model.properties.get(property) == Some(&PropertyKind::Datatype)
            && match read_filler(filler.as_deref()) {
                Filler::Unqualified => true,
                Filler::Named(iri) => range_of.get(property.as_str()).copied() == Some(iri),
                Filler::Expression => false,
            }
        {
            capped
                .entry(property.as_str())
                .or_default()
                .push(sub.as_str());
        }
    }

    let context = Context {
        model,
        names: &lowered.names,
        members: &lowered.members,
        range_of: &range_of,
        named_sups: &named_sups,
        functional: &functional,
        capped: &capped,
        witnesses,
    };

    let mut own: Vec<(String, Own)> = Vec::new();
    for (index, item) in model.items.iter().enumerate() {
        let Item::Axiom(axiom) = item else { continue };
        let (class, property, ask) = match axiom {
            Axiom::SubClassOf {
                sub,
                sup:
                    Expr::Restriction {
                        property,
                        kind,
                        filler,
                    },
            } if owned(sub) => (
                sub.clone(),
                property.clone(),
                restriction_shape(&context, table, sub, property, kind, filler.as_deref())?,
            ),
            Axiom::Domain {
                property,
                domain: Expr::Named(domain),
            } if owned(domain) && placeable(property) => {
                let ask = match model.properties.get(property) {
                    Some(PropertyKind::Object) => match range_of.get(property.as_str()) {
                        Some(&range) if owned(range) => Ask::Member {
                            shape: Shape::Link {
                                target: range.to_owned(),
                                to_one: false,
                                required: false,
                                from_one: false,
                            },
                            degraded: None,
                            uses_range: true,
                        },
                        _ => Ask::Deferred(defer_spec(DEFER_UNPLACED_NO_RANGE)),
                    },
                    Some(PropertyKind::Datatype) => {
                        let dt = range_of.get(property.as_str()).copied().unwrap_or("");
                        Ask::Member {
                            shape: Shape::Value {
                                kind: Box::new(value_type(table, dt)?),
                                required: false,
                            },
                            degraded: None,
                            uses_range: !dt.is_empty(),
                        }
                    }
                    Some(PropertyKind::Annotation) | None => {
                        Ask::Deferred(defer_spec(DEFER_UNPLACED_ANNOTATION))
                    }
                };
                (domain.clone(), property.clone(), ask)
            }
            Axiom::SubClassOf { .. }
            | Axiom::EquivalentClasses { .. }
            | Axiom::DisjointClasses(_)
            | Axiom::DisjointUnion { .. }
            | Axiom::Domain { .. }
            | Axiom::Range { .. }
            | Axiom::Characteristic { .. }
            | Axiom::PropertyRelation { .. }
            | Axiom::ClassAssertion { .. } => continue,
        };
        match ask {
            Ask::Member {
                mut shape,
                mut degraded,
                uses_range,
            } => {
                if let Shape::Link {
                    to_one, from_one, ..
                } = &mut shape
                {
                    *to_one |= functional.contains(property.as_str());
                    *from_one |= inverse_functional.contains(property.as_str());
                } else if let Shape::Value { kind, .. } = &shape
                    && let Some(detail) = &kind.degraded
                {
                    match &mut degraded {
                        Some(existing) => {
                            existing.detail.push_str("; ");
                            existing.detail.push_str(detail);
                        }
                        None => {
                            degraded = Some(Degradation {
                                code: codes::OWL_DEGRADED.code.to_owned(),
                                detail: detail.clone(),
                            });
                        }
                    }
                }
                own.push((
                    class,
                    Own {
                        item: index,
                        property,
                        shape,
                        degraded,
                        uses_range,
                    },
                ));
            }
            Ask::Vacuous => {
                let artifact = artifact_id(lowered.names.get(&class).map_or("", String::as_str));
                lowered
                    .dispositions
                    .insert(index, mapped(Target::artifact(&artifact)));
            }
            Ask::Deferred(disposition) => {
                lowered.dispositions.insert(index, disposition);
            }
        }
    }

    let mut dropped_edges: BTreeMap<usize, Disposition> = BTreeMap::new();
    let pairs: Vec<(String, String, usize)> = edges
        .iter()
        .flat_map(|(sub, sups)| {
            sups.iter()
                .map(move |(sup, &i)| (sub.clone(), sup.clone(), i))
        })
        .collect();
    for (sub, sup, index) in pairs {
        let cycle = graph_reaches(sup.as_str(), &sub, |node| {
            edges
                .get(node)
                .into_iter()
                .flat_map(BTreeMap::keys)
                .map(String::as_str)
        });
        if cycle {
            if let Some(sups) = edges.get_mut(&sub) {
                sups.remove(&sup);
            }
            dropped_edges.insert(
                index,
                deferred(
                    &codes::OWL_EQUIVALENCE,
                    NornHome::EntityIr,
                    format!(
                        "{} and {} are subclasses of each other: an equivalence, and interface inheritance is acyclic",
                        model.compact(&sub),
                        model.compact(&sup)
                    ),
                ),
            );
        }
    }

    let (declared, rejected) = loop {
        match resolve(model, &lowered.names, &edges, &own) {
            Resolution::Stable { declared, rejected } => break (declared, rejected),
            Resolution::DropEdge { sub, sup, detail } => {
                if let Some(index) = edges.get_mut(&sub).and_then(|sups| sups.remove(&sup)) {
                    dropped_edges.insert(
                        index,
                        deferred(&codes::OWL_INHERITANCE_CONFLICT, NornHome::EntityIr, detail),
                    );
                } else {
                    return Err(format!("inheritance resolution did not converge at {sub}"));
                }
            }
        }
    };

    let mut described: BTreeMap<String, (&'static str, Target)> = BTreeMap::new();
    for (iri, name) in &lowered.names {
        let artifact = artifact_id(name);
        let extends = edges
            .get(iri)
            .into_iter()
            .flat_map(BTreeMap::keys)
            .filter_map(|parent| lowered.names.get(parent).cloned().map(InterfaceName))
            .collect();
        let mut properties = Vec::new();
        let mut links = Vec::new();
        for (property, shape) in declared.get(iri).into_iter().flatten() {
            let Some(id) = lowered.members.get(property) else {
                continue;
            };
            let doc = documentation(model, property);
            let description = doc.map_or_else(
                || format!("<{property}>"),
                |(_, text)| format!("{} <{property}>", text.trim()),
            );
            let mut record_doc = || {
                if let Some((predicate, _)) = doc {
                    described
                        .entry(property.clone())
                        .or_insert_with(|| (predicate, Target::member(&artifact, id)));
                }
            };
            match shape {
                Shape::Link {
                    target,
                    to_one,
                    required,
                    from_one,
                } => {
                    let Some(target) = lowered.names.get(target) else {
                        continue;
                    };
                    links.push(InterfaceLink {
                        id: LinkId(id.clone()),
                        description: Some(description),
                        target: ObjectTypeName(target.clone()),
                        cardinality: IrLinkCardinality {
                            to: if *to_one {
                                Multiplicity::One
                            } else {
                                Multiplicity::Many
                            },
                            from: if *from_one {
                                Multiplicity::One
                            } else {
                                Multiplicity::Many
                            },
                            required: *required,
                        },
                    });
                    record_doc();
                }
                Shape::Value { kind, required } => {
                    properties.push(InterfaceProperty {
                        id: PropertyId(id.clone()),
                        description: Some(description),
                        property_type: kind.property_type.clone(),
                        markings: Vec::new(),
                        constraints: PropertyConstraints {
                            nullable: !required,
                            ..PropertyConstraints::default()
                        },
                    });
                    record_doc();
                }
            }
        }
        let doc = documentation(model, iri);
        if let Some((predicate, _)) = doc {
            described.insert(iri.clone(), (predicate, Target::artifact(&artifact)));
        }
        let text = doc.map_or_else(String::new, |(_, text)| format!("{} ", text.trim()));
        lowered.interfaces.insert(
            iri.clone(),
            InterfaceDef {
                name: InterfaceName(name.clone()),
                role: None,
                extends,
                disjoint_with: Vec::new(),
                description: Some(format!("{text}<{iri}>")),
                status: ResourceStatus::Active {},
                properties,
                links,
                markings: Vec::new(),
                invariants: Vec::new(),
                lifecycles: Vec::new(),
                consumption: ConsumptionMode::Unrestricted,
            },
        );
    }

    dispose(
        model,
        &mut lowered,
        &own,
        &rejected,
        &edges,
        &range_of,
        &described,
        dropped_edges,
    );
    Ok(lowered)
}

#[allow(clippy::too_many_lines, reason = "one branch per restriction kind")]
fn restriction_shape(
    context: &Context<'_>,
    table: &mut TypeTable,
    class: &str,
    property: &str,
    kind: &Restriction,
    filler: Option<&Expr>,
) -> Result<Ask, String> {
    let model = context.model;
    let defer = |code: &codes::Code, home: NornHome, detail: String| {
        Ok(Ask::Deferred(deferred(code, home, detail)))
    };
    let Some(property_kind) = model.properties.get(property).copied() else {
        return defer(
            &codes::OWL_EXTERNAL_REFERENCE,
            NornHome::MappingIr,
            format!(
                "{} is not declared in the import set",
                model.compact(property)
            ),
        );
    };
    let is_object = match property_kind {
        PropertyKind::Object if context.members.contains_key(property) => true,
        PropertyKind::Datatype if context.members.contains_key(property) => false,
        PropertyKind::Object | PropertyKind::Datatype | PropertyKind::Annotation => {
            return defer(
                &codes::OWL_EXTERNAL_REFERENCE,
                NornHome::MappingIr,
                format!(
                    "{} is not an owned object or datatype property",
                    model.compact(property)
                ),
            );
        }
    };
    let filler = read_filler(filler);
    let range = context.range_of.get(property).copied();
    let (least, most) = match kind {
        Restriction::All => {
            return if is_object {
                let (target, uses_range) = match filler {
                    Filler::Unqualified => (range, true),
                    Filler::Named(iri) => (Some(iri), false),
                    Filler::Expression => {
                        return Ok(Ask::Deferred(defer_spec(DEFER_FILLER_CLASS_EXPR)));
                    }
                };
                let origin = if uses_range {
                    LinkOrigin::FromRange
                } else {
                    LinkOrigin::Direct
                };
                Ok(context.link(target, origin, LinkArity::ManyOptional, None))
            } else {
                let (dt, uses_range) = match filler {
                    Filler::Unqualified => (range.unwrap_or(""), range.is_some()),
                    Filler::Named(iri) => (iri, false),
                    Filler::Expression => ("", false),
                };
                Ok(Ask::Member {
                    shape: Shape::Value {
                        kind: Box::new(value_type(table, dt)?),
                        required: false,
                    },
                    degraded: None,
                    uses_range,
                })
            };
        }
        Restriction::Min(0) => return Ok(Ask::Vacuous),
        Restriction::Max(0) | Restriction::Exact(0) => {
            return Ok(Ask::Deferred(defer_spec(DEFER_PROHIBITION)));
        }
        Restriction::HasValue(_) | Restriction::HasSelf => {
            return Ok(Ask::Deferred(defer_spec(DEFER_VALUE_RESTRICTION)));
        }
        Restriction::Some => (1, None),
        Restriction::Min(n) => (*n, None),
        Restriction::Exact(n) => (*n, Some(*n)),
        Restriction::Max(n) => (0, Some(*n)),
    };
    let closed = context.witnesses == WitnessPolicy::Closed;
    let covered = match (&filler, is_object) {
        (Filler::Unqualified, _) => true,
        (Filler::Named(iri), true) => range.is_some_and(|r| context.subsumed(r, iri)),
        (Filler::Named(iri), false) => range == Some(*iri),
        (Filler::Expression, _) => false,
    };
    if !covered {
        let filler_text = match filler {
            Filler::Named(iri) => model.compact(iri),
            Filler::Unqualified | Filler::Expression => "the filler expression".to_owned(),
        };
        let scope = format!(
            "{} counts only the {} values that are {filler_text}: other values are unconstrained and separate values may satisfy other restrictions on it, so neither its target nor its bound holds for the whole link{}",
            describe_restriction(kind),
            model.compact(property),
            range.map_or_else(
                || " (the property has no single named range)".to_owned(),
                |r| format!(
                    " ({filler_text} does not cover the range {})",
                    model.compact(r)
                ),
            ),
        );
        if closed && least >= 1 && range.is_some() {
            let degraded = Some(Degradation {
                code: codes::OWL_FILLER_SCOPED.code.to_owned(),
                detail: format!(
                    "only the existence of a value is lowered (witnesses: closed); {scope}"
                ),
            });
            return if is_object {
                Ok(context.link(
                    range,
                    LinkOrigin::FromRange,
                    LinkArity::ManyRequired,
                    degraded,
                ))
            } else if !context.at_most_one(class, property) {
                defer(
                    &codes::OWL_FILLER_SCOPED,
                    NornHome::EntityIr,
                    format!(
                        "{scope}; under witnesses: closed only its existence could be lowered, but a data member holds one value and nothing bounds {} to one value here (no FunctionalProperty and no max 1 over every value), so a required member would add a bound OWL does not state",
                        model.compact(property)
                    ),
                )
            } else {
                Ok(Ask::Member {
                    shape: Shape::Value {
                        kind: Box::new(value_type(table, range.unwrap_or(""))?),
                        required: true,
                    },
                    degraded,
                    uses_range: true,
                })
            };
        }
        let open = if least >= 1 && !closed {
            "; the value it asserts exists is an open-world claim (witnesses: open)"
        } else {
            ""
        };
        return defer(
            &codes::OWL_FILLER_SCOPED,
            NornHome::EntityIr,
            format!("{scope}{open}"),
        );
    }
    let required = least >= 1 && closed;
    if !is_object && required && !context.at_most_one(class, property) && most != Some(1) {
        return defer(
            &codes::OWL_CARDINALITY_BOUND,
            NornHome::EntityIr,
            format!(
                "a data member holds one value and nothing bounds {} to one value here (no FunctionalProperty and no max 1 over every value), so a required member would add a bound OWL does not state",
                model.compact(property)
            ),
        );
    }
    let shape_word = if is_object {
        "many-member"
    } else {
        "single-valued member"
    };
    let mut notes: Vec<(&codes::Code, String)> = Vec::new();
    if least >= 1 && !closed {
        notes.push((
            &codes::OWL_OPEN_WORLD,
            format!(
                "at least {least} value{} asserted to exist: an open-world claim, kept optional (witnesses: open)",
                if least == 1 { "" } else { "s" }
            ),
        ));
    } else if least > 1 {
        notes.push((
            &codes::OWL_CARDINALITY_BOUND,
            format!(
                "at least {least} values: kept as a required {shape_word}; the count bound needs a counting law"
            ),
        ));
    }
    if let Some(most) = most
        && most > 1
    {
        notes.push((
            &codes::OWL_CARDINALITY_BOUND,
            format!(
                "at most {most} values: kept as a {shape_word}; the count bound needs a counting law"
            ),
        ));
    }
    let degraded = notes.first().map(|(code, _)| Degradation {
        code: code.code.to_owned(),
        detail: notes
            .iter()
            .map(|(_, detail)| detail.as_str())
            .collect::<Vec<_>>()
            .join("; "),
    });
    if is_object {
        Ok(context.link(
            range,
            LinkOrigin::FromRange,
            LinkArity::from_bounds(most == Some(1), required),
            degraded,
        ))
    } else {
        Ok(Ask::Member {
            shape: Shape::Value {
                kind: Box::new(value_type(table, range.unwrap_or(""))?),
                required,
            },
            degraded,
            uses_range: range.is_some(),
        })
    }
}

enum Resolution {
    Stable {
        declared: BTreeMap<String, BTreeMap<String, Shape>>,
        rejected: BTreeMap<usize, String>,
    },
    DropEdge {
        sub: String,
        sup: String,
        detail: String,
    },
}

fn meet(a: &Shape, b: &Shape, ancestors: &BTreeMap<String, BTreeSet<String>>) -> Option<Shape> {
    let under = |x: &str, y: &str| x == y || ancestors.get(x).is_some_and(|set| set.contains(y));
    match (a, b) {
        (
            Shape::Link {
                target: ta,
                to_one: oa,
                required: ra,
                from_one: fa,
            },
            Shape::Link {
                target: tb,
                to_one: ob,
                required: rb,
                from_one: fb,
            },
        ) => {
            let target = if under(ta, tb) {
                ta
            } else if under(tb, ta) {
                tb
            } else {
                return None;
            };
            Some(Shape::Link {
                target: target.clone(),
                to_one: *oa || *ob,
                required: *ra || *rb,
                from_one: *fa || *fb,
            })
        }
        (
            Shape::Value {
                kind: ka,
                required: ra,
            },
            Shape::Value {
                kind: kb,
                required: rb,
            },
        ) if ka.property_type == kb.property_type => Some(Shape::Value {
            kind: ka.clone(),
            required: *ra || *rb,
        }),
        (Shape::Link { .. } | Shape::Value { .. }, _) => None,
    }
}

fn describe_shape(model: &Model, shape: &Shape) -> String {
    match shape {
        Shape::Link { target, .. } => model.compact(target),
        Shape::Value { kind, .. } => serde_json::to_string(&kind.property_type).unwrap_or_default(),
    }
}

fn ancestors_of(
    names: &BTreeMap<String, String>,
    edges: &BTreeMap<String, BTreeMap<String, usize>>,
) -> BTreeMap<String, BTreeSet<String>> {
    names
        .keys()
        .map(|class| {
            let mut seen: BTreeSet<&str> = BTreeSet::new();
            let mut stack: Vec<&str> = edges
                .get(class)
                .into_iter()
                .flat_map(BTreeMap::keys)
                .map(String::as_str)
                .collect();
            while let Some(node) = stack.pop() {
                if seen.insert(node) {
                    stack.extend(
                        edges
                            .get(node)
                            .into_iter()
                            .flat_map(BTreeMap::keys)
                            .map(String::as_str),
                    );
                }
            }
            (class.clone(), seen.into_iter().map(str::to_owned).collect())
        })
        .collect()
}

fn resolve(
    model: &Model,
    names: &BTreeMap<String, String>,
    edges: &BTreeMap<String, BTreeMap<String, usize>>,
    own: &[(String, Own)],
) -> Resolution {
    let ancestors = ancestors_of(names, edges);
    let mut order: Vec<&String> = names.keys().collect();
    order.sort_by_key(|class| (ancestors.get(*class).map_or(0, BTreeSet::len), *class));
    let mut by_class: BTreeMap<&str, Vec<&Own>> = BTreeMap::new();
    for (class, ask) in own {
        by_class.entry(class.as_str()).or_default().push(ask);
    }
    let mut effective: BTreeMap<String, BTreeMap<String, Shape>> = BTreeMap::new();
    let mut declared: BTreeMap<String, BTreeMap<String, Shape>> = BTreeMap::new();
    let mut rejected = BTreeMap::new();
    for class in order {
        let mut members: BTreeMap<String, (Shape, String)> = BTreeMap::new();
        for parent in edges.get(class).into_iter().flat_map(BTreeMap::keys) {
            for (property, shape) in effective.get(parent).into_iter().flatten() {
                match members.get(property) {
                    None => {
                        members.insert(property.clone(), (shape.clone(), parent.clone()));
                    }
                    Some((current, from)) => match meet(current, shape, &ancestors) {
                        Some(narrower) => {
                            let source = if narrower != *current && narrower == *shape {
                                parent.clone()
                            } else {
                                from.clone()
                            };
                            members.insert(property.clone(), (narrower, source));
                        }
                        None => {
                            return Resolution::DropEdge {
                                sub: class.clone(),
                                sup: parent.clone(),
                                detail: format!(
                                    "{} and {} both pass member {} on, as {} and {}: no member narrows both, so this edge is not lowered",
                                    model.compact(from),
                                    model.compact(parent),
                                    model.compact(property),
                                    describe_shape(model, current),
                                    describe_shape(model, shape),
                                ),
                            };
                        }
                    },
                }
            }
        }
        let mut mine: BTreeMap<String, Shape> = BTreeMap::new();
        for ask in by_class.get(class.as_str()).into_iter().flatten() {
            let base = mine
                .get(&ask.property)
                .or_else(|| members.get(&ask.property).map(|(shape, _)| shape));
            let combined = match base {
                None => Some(ask.shape.clone()),
                Some(base) => meet(base, &ask.shape, &ancestors),
            };
            match combined {
                Some(shape) => {
                    mine.insert(ask.property.clone(), shape);
                }
                None => {
                    rejected.insert(
                        ask.item,
                        format!(
                            "the member is already {} here, which {} does not narrow",
                            base.map_or_default(|s| describe_shape(model, s)),
                            describe_shape(model, &ask.shape)
                        ),
                    );
                }
            }
        }
        let mut all: BTreeMap<String, Shape> = members
            .into_iter()
            .map(|(property, (shape, _))| (property, shape))
            .collect();
        all.extend(mine.clone());
        effective.insert(class.clone(), all);
        declared.insert(class.clone(), mine);
    }
    Resolution::Stable { declared, rejected }
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "single table-driven pass resolving every item disposition"
)]
fn dispose(
    model: &Model,
    lowered: &mut Lowered,
    own: &[(String, Own)],
    rejected: &BTreeMap<usize, String>,
    edges: &BTreeMap<String, BTreeMap<String, usize>>,
    range_of: &BTreeMap<&str, &str>,
    described: &BTreeMap<String, (&'static str, Target)>,
    mut dispositions: BTreeMap<usize, Disposition>,
) {
    let target_of = |class: &str, member: Option<&str>| {
        let artifact = artifact_id(lowered.names.get(class).map_or("", String::as_str));
        member.map_or_else(
            || Target::artifact(&artifact),
            |m| Target::member(&artifact, m),
        )
    };
    let mut placed: BTreeMap<&str, &str> = BTreeMap::new();
    let mut ranged: BTreeMap<&str, &str> = BTreeMap::new();
    for (class, ask) in own {
        if let Some(detail) = rejected.get(&ask.item) {
            dispositions.insert(
                ask.item,
                deferred(
                    &codes::OWL_INHERITANCE_CONFLICT,
                    NornHome::EntityIr,
                    detail.clone(),
                ),
            );
            continue;
        }
        placed
            .entry(ask.property.as_str())
            .or_insert(class.as_str());
        if ask.uses_range {
            ranged
                .entry(ask.property.as_str())
                .or_insert(class.as_str());
        }
        let member = lowered.members.get(&ask.property).map(String::as_str);
        let decision = match &ask.shape {
            Shape::Value { kind, .. } => Some(kind.decision.clone()),
            Shape::Link { .. } => None,
        };
        dispositions.insert(
            ask.item,
            Disposition::Mapped {
                target: target_of(class, member),
                degraded: ask.degraded.clone(),
                decision,
            },
        );
    }
    let mapped_in = |map: &BTreeMap<&str, &str>, prop: &str| {
        map.get(prop).map(|class| {
            mapped(target_of(
                class,
                lowered.members.get(prop).map(String::as_str),
            ))
        })
    };
    let owned = |iri: &str| lowered.names.contains_key(iri);
    for (index, item) in model.items.iter().enumerate() {
        if dispositions.contains_key(&index) || lowered.dispositions.contains_key(&index) {
            continue;
        }
        let disposition = match item {
            Item::Class(iri) if owned(iri) => mapped(target_of(iri, None)),
            Item::Class(iri) | Item::ExternalClass(iri) => deferred(
                &codes::OWL_EXTERNAL_REFERENCE,
                NornHome::MappingIr,
                format!("{} is outside every owned namespace", model.compact(iri)),
            ),
            Item::Ontology(_) => defer_spec(DEFER_ONTOLOGY_HEADER),
            Item::Property(iri, PropertyKind::Annotation) => deferred(
                &codes::OWL_ANNOTATION,
                NornHome::WidgetIr,
                format!(
                    "annotation property {}: documentation, not structure",
                    model.compact(iri)
                ),
            ),
            Item::Property(iri, _) => {
                mapped_in(&placed, iri).unwrap_or_else(|| defer_spec(DEFER_UNPLACED_PROPERTY))
            }
            Item::Datatype(iri) => deferred(
                &codes::OWL_CLASS_EXPRESSION,
                NornHome::EntityIr,
                format!(
                    "datatype {} is a data range; members over it are typed by the datatype table",
                    model.compact(iri)
                ),
            ),
            Item::Individual(iri, count) => deferred(
                &codes::OWL_INDIVIDUAL,
                NornHome::MappingIr,
                format!(
                    "{} with {count} statements is reference data: rows through a mapping, not a type",
                    model.compact(iri)
                ),
            ),
            Item::Annotation { subject, predicate } => {
                let doc = predicate == RDFS_LABEL || predicate == SKOS_DEFINITION;
                match described.get(subject) {
                    Some((selected, target)) if doc && selected == predicate => {
                        mapped(target.clone())
                    }
                    Some((selected, _)) if doc => deferred(
                        &codes::OWL_ANNOTATION,
                        NornHome::WidgetIr,
                        format!(
                            "{} is not in the description: its {} takes precedence, so this text is kept in the source graph",
                            model.compact(predicate),
                            model.compact(selected)
                        ),
                    ),
                    _ if doc => deferred(
                        &codes::OWL_ANNOTATION,
                        NornHome::WidgetIr,
                        format!(
                            "{} is documentation of a term no emitted description carries, kept in the source graph",
                            model.compact(predicate)
                        ),
                    ),
                    _ => deferred(
                        &codes::OWL_ANNOTATION,
                        NornHome::WidgetIr,
                        format!(
                            "{} is documentation, kept in the source graph",
                            model.compact(predicate)
                        ),
                    ),
                }
            }
            Item::AxiomAnnotation(_) => defer_spec(DEFER_AXIOM_ANNOTATION),
            Item::Statement(_) => defer_spec(DEFER_LEFTOVER_STATEMENT),
            Item::Axiom(axiom) => match axiom {
                Axiom::SubClassOf {
                    sub,
                    sup: Expr::Named(sup),
                } if owned(sub)
                    && (sup == OWL_THING
                        || sub == sup
                        || edges.get(sub).is_some_and(|s| s.contains_key(sup))) =>
                {
                    mapped(target_of(sub, None))
                }
                Axiom::SubClassOf {
                    sub,
                    sup: Expr::Named(_),
                } if !owned(sub) => deferred(
                    &codes::OWL_EXTERNAL_REFERENCE,
                    NornHome::MappingIr,
                    format!("the subclass {} is not an owned class", model.compact(sub)),
                ),
                Axiom::SubClassOf {
                    sup: Expr::Named(sup),
                    ..
                } => deferred(
                    &codes::OWL_EXTERNAL_REFERENCE,
                    NornHome::MappingIr,
                    format!(
                        "the superclass {} is not an owned class",
                        model.compact(sup)
                    ),
                ),
                Axiom::SubClassOf {
                    sup: Expr::Intersection(_),
                    ..
                } => defer_spec(DEFER_INTERSECTION_SUPER),
                Axiom::SubClassOf {
                    sup: Expr::Restriction { .. },
                    ..
                } => defer_spec(DEFER_EXTERNAL_RESTRICTION),
                Axiom::SubClassOf {
                    sup: Expr::Union(_) | Expr::Complement(_) | Expr::OneOf(_) | Expr::Other(_),
                    ..
                } => defer_spec(DEFER_CLASS_EXPR_SUPER),
                Axiom::EquivalentClasses { .. } => defer_spec(DEFER_EQUIVALENCE),
                Axiom::DisjointClasses(_) | Axiom::DisjointUnion { .. } => {
                    defer_spec(DEFER_DISJOINTNESS)
                }
                Axiom::Domain {
                    domain: Expr::Named(domain),
                    ..
                } if !owned(domain) => deferred(
                    &codes::OWL_EXTERNAL_REFERENCE,
                    NornHome::MappingIr,
                    format!("the domain {} is not an owned class", model.compact(domain)),
                ),
                Axiom::Domain {
                    domain: Expr::Named(_),
                    property,
                } => deferred(
                    &codes::OWL_EXTERNAL_REFERENCE,
                    NornHome::MappingIr,
                    format!(
                        "{} is not an owned object or datatype property",
                        model.compact(property)
                    ),
                ),
                Axiom::Domain { .. } => defer_spec(DEFER_CLASS_EXPR_DOMAIN),
                Axiom::Range {
                    property,
                    range: Expr::Named(_),
                } if range_of.contains_key(property.as_str()) => mapped_in(&ranged, property)
                    .unwrap_or_else(|| {
                        if mapped_in(&placed, property).is_some() {
                            defer_spec(DEFER_RANGE_UNUSED)
                        } else {
                            defer_spec(DEFER_UNPLACED_PROPERTY)
                        }
                    }),
                Axiom::Range {
                    range: Expr::Named(_),
                    ..
                } => defer_spec(DEFER_MULTIPLE_RANGES),
                Axiom::Range { .. } => defer_spec(DEFER_CLASS_EXPR_RANGE),
                Axiom::Characteristic {
                    property,
                    characteristic,
                } if matches!(
                    characteristic.as_str(),
                    "FunctionalProperty" | "InverseFunctionalProperty"
                ) =>
                {
                    mapped_in(&placed, property)
                        .unwrap_or_else(|| defer_spec(DEFER_UNPLACED_PROPERTY))
                }
                Axiom::Characteristic { .. } | Axiom::PropertyRelation { .. } => {
                    defer_spec(DEFER_PROPERTY_AXIOM)
                }
                Axiom::ClassAssertion { .. } => defer_spec(DEFER_CLASS_ASSERTION),
            },
        };
        dispositions.insert(index, disposition);
    }
    lowered.dispositions.extend(dispositions);
}
