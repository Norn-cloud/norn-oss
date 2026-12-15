//! The OWL 2 structural view of an RDF graph and the partition of every
//! statement into exactly one accounted [`Item`].

use std::collections::{BTreeMap, BTreeSet};

use crate::ntriples::{Term, Triple};

pub(crate) const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
pub(crate) const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
pub(crate) const OWL: &str = "http://www.w3.org/2002/07/owl#";
pub(crate) const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

pub(crate) const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const RDF_FIRST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#first";
const RDF_REST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#rest";
const RDF_NIL: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#nil";
pub(crate) const RDFS_LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";
const RDFS_CLASS: &str = "http://www.w3.org/2000/01/rdf-schema#Class";
const RDFS_DATATYPE: &str = "http://www.w3.org/2000/01/rdf-schema#Datatype";
pub(crate) const SKOS_DEFINITION: &str = "http://www.w3.org/2004/02/skos/core#definition";
pub(crate) const OWL_THING: &str = "http://www.w3.org/2002/07/owl#Thing";
const OWL_CLASS: &str = "http://www.w3.org/2002/07/owl#Class";
const OWL_OBJECT_PROPERTY: &str = "http://www.w3.org/2002/07/owl#ObjectProperty";
const OWL_DATATYPE_PROPERTY: &str = "http://www.w3.org/2002/07/owl#DatatypeProperty";
const OWL_ANNOTATION_PROPERTY: &str = "http://www.w3.org/2002/07/owl#AnnotationProperty";
const OWL_ONTOLOGY: &str = "http://www.w3.org/2002/07/owl#Ontology";
const OWL_ALL_DISJOINT_CLASSES: &str = "http://www.w3.org/2002/07/owl#AllDisjointClasses";
const OWL_MEMBERS: &str = "http://www.w3.org/2002/07/owl#members";
const OWL_AXIOM: &str = "http://www.w3.org/2002/07/owl#Axiom";
const OWL_ALL_DIFFERENT: &str = "http://www.w3.org/2002/07/owl#AllDifferent";
const OWL_ON_PROPERTY: &str = "http://www.w3.org/2002/07/owl#onProperty";
const OWL_SOME_VALUES_FROM: &str = "http://www.w3.org/2002/07/owl#someValuesFrom";
const OWL_ALL_VALUES_FROM: &str = "http://www.w3.org/2002/07/owl#allValuesFrom";
const OWL_HAS_VALUE: &str = "http://www.w3.org/2002/07/owl#hasValue";
const OWL_HAS_SELF: &str = "http://www.w3.org/2002/07/owl#hasSelf";
const OWL_CARDINALITY: &str = "http://www.w3.org/2002/07/owl#cardinality";
const OWL_MIN_CARDINALITY: &str = "http://www.w3.org/2002/07/owl#minCardinality";
const OWL_MAX_CARDINALITY: &str = "http://www.w3.org/2002/07/owl#maxCardinality";
const OWL_QUALIFIED_CARDINALITY: &str = "http://www.w3.org/2002/07/owl#qualifiedCardinality";
const OWL_MIN_QUALIFIED_CARDINALITY: &str = "http://www.w3.org/2002/07/owl#minQualifiedCardinality";
const OWL_MAX_QUALIFIED_CARDINALITY: &str = "http://www.w3.org/2002/07/owl#maxQualifiedCardinality";
const OWL_ON_CLASS: &str = "http://www.w3.org/2002/07/owl#onClass";
const OWL_ON_DATA_RANGE: &str = "http://www.w3.org/2002/07/owl#onDataRange";
const OWL_UNION_OF: &str = "http://www.w3.org/2002/07/owl#unionOf";
const OWL_INTERSECTION_OF: &str = "http://www.w3.org/2002/07/owl#intersectionOf";
const OWL_COMPLEMENT_OF: &str = "http://www.w3.org/2002/07/owl#complementOf";
const OWL_ONE_OF: &str = "http://www.w3.org/2002/07/owl#oneOf";

const MAX_EXPRESSION_DEPTH: usize = 32;
const MAX_LIST_MEMBERS: usize = 4096;
const MAX_EXPRESSION_NODES: usize = 4096;
const MAX_RENDER_BYTES: usize = 65_536;

const RESTRICTION_CONSTRUCTORS: [&str; 12] = [
    OWL_SOME_VALUES_FROM,
    OWL_ALL_VALUES_FROM,
    OWL_HAS_VALUE,
    OWL_HAS_SELF,
    OWL_CARDINALITY,
    OWL_MIN_CARDINALITY,
    OWL_MAX_CARDINALITY,
    OWL_QUALIFIED_CARDINALITY,
    OWL_MIN_QUALIFIED_CARDINALITY,
    OWL_MAX_QUALIFIED_CARDINALITY,
    OWL_ON_CLASS,
    OWL_ON_DATA_RANGE,
];

type CardinalityRule = (&'static str, bool, fn(u64) -> Restriction);

const CARDINALITIES: [CardinalityRule; 6] = [
    (OWL_QUALIFIED_CARDINALITY, true, Restriction::Exact),
    (OWL_CARDINALITY, false, Restriction::Exact),
    (OWL_MIN_QUALIFIED_CARDINALITY, true, Restriction::Min),
    (OWL_MIN_CARDINALITY, false, Restriction::Min),
    (OWL_MAX_QUALIFIED_CARDINALITY, true, Restriction::Max),
    (OWL_MAX_CARDINALITY, false, Restriction::Max),
];

/// What an IRI is declared as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PropertyKind {
    Object,
    Datatype,
    Annotation,
}

/// A class expression (or data range), structurally.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Expr {
    Named(String),
    Restriction {
        property: String,
        kind: Restriction,
        filler: Option<Box<Expr>>,
    },
    Union(Vec<Expr>),
    Intersection(Vec<Expr>),
    Complement(Box<Expr>),
    OneOf(Vec<Term>),
    Other(String),
}

/// The restriction constructor and its number or value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Restriction {
    Some,
    All,
    HasValue(Term),
    HasSelf,
    Min(u64),
    Max(u64),
    Exact(u64),
}

/// One logical axiom, structurally.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Axiom {
    SubClassOf {
        sub: String,
        sup: Expr,
    },
    EquivalentClasses {
        class: String,
        other: Expr,
    },
    DisjointClasses(Vec<Expr>),
    DisjointUnion {
        class: String,
        members: Vec<Expr>,
    },
    Domain {
        property: String,
        domain: Expr,
    },
    Range {
        property: String,
        range: Expr,
    },
    Characteristic {
        property: String,
        characteristic: String,
    },
    PropertyRelation {
        property: String,
        relation: String,
        other: Expr,
    },
    ClassAssertion {
        class: Expr,
        individual: String,
    },
}

/// One accounted unit of the source graph.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Item {
    Ontology(String),
    Class(String),
    ExternalClass(String),
    Property(String, PropertyKind),
    Datatype(String),
    Individual(String, usize),
    Axiom(Axiom),
    Annotation { subject: String, predicate: String },
    AxiomAnnotation(String),
    Statement(String),
}

/// An owned namespace and its preferred prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Namespace {
    pub iri: String,
    pub prefix: String,
}

/// The indexed graph.
pub(crate) struct Model {
    subjects: BTreeMap<Term, Vec<(String, Term)>>,
    namespaces: Vec<Namespace>,
    pub classes: BTreeSet<String>,
    pub properties: BTreeMap<String, PropertyKind>,
    pub datatypes: BTreeSet<String>,
    ontologies: BTreeSet<String>,
    pub items: Vec<Item>,
    pub labels: BTreeMap<String, String>,
    pub definitions: BTreeMap<String, String>,
}

impl Model {
    /// Index `triples` and partition them into items.
    pub(crate) fn build(triples: Vec<Triple>, namespaces: Vec<Namespace>) -> Result<Self, String> {
        let mut subjects: BTreeMap<Term, Vec<(String, Term)>> = BTreeMap::new();
        for triple in triples {
            subjects
                .entry(triple.subject)
                .or_default()
                .push((triple.predicate, triple.object));
        }
        let mut model = Self {
            subjects,
            namespaces,
            classes: BTreeSet::new(),
            properties: BTreeMap::new(),
            datatypes: BTreeSet::new(),
            ontologies: BTreeSet::new(),
            items: Vec::new(),
            labels: BTreeMap::new(),
            definitions: BTreeMap::new(),
        };
        model.declare();
        model.partition()?;
        model.items.sort();
        model.items.dedup();
        Ok(model)
    }

    /// The namespace and local name of an owned IRI.
    pub(crate) fn split<'a>(&'a self, iri: &'a str) -> Option<(&'a Namespace, &'a str)> {
        self.namespaces
            .iter()
            .filter_map(|ns| {
                iri.strip_prefix(ns.iri.as_str())
                    .filter(|local| !local.is_empty() && !local.contains(['/', '#']))
                    .map(|local| (ns, local))
            })
            .max_by_key(|(ns, _)| ns.iri.len())
    }

    /// `prefix:Local` for an owned IRI, `<iri>` otherwise.
    pub(crate) fn compact(&self, iri: &str) -> String {
        if let Some((ns, local)) = self.split(iri) {
            return format!("{}:{local}", ns.prefix);
        }
        for (vocab, prefix) in [(RDF, "rdf"), (RDFS, "rdfs"), (OWL, "owl"), (XSD, "xsd")] {
            if let Some(local) = iri.strip_prefix(vocab) {
                return format!("{prefix}:{local}");
            }
        }
        format!("<{iri}>")
    }

    fn statements(&self, subject: &Term) -> &[(String, Term)] {
        self.subjects.get(subject).map_or(&[], Vec::as_slice)
    }

    fn objects<'a, 'p>(
        &'a self,
        subject: &Term,
        predicate: &'p str,
    ) -> impl Iterator<Item = &'a Term> + use<'a, 'p> {
        self.statements(subject)
            .iter()
            .filter(move |(p, _)| p.as_str() == predicate)
            .map(|(_, object)| object)
    }

    fn one(&self, subject: &Term, predicate: &str) -> Option<&Term> {
        self.objects(subject, predicate).next()
    }

    fn one_u64(&self, subject: &Term, predicate: &str) -> Option<Result<u64, String>> {
        self.one(subject, predicate).map(|value| match value {
            Term::Literal { value, .. } => value
                .parse::<u64>()
                .map_err(|_parse| format!("cardinality {value:?} is not a whole number")),
            Term::Iri(_) | Term::Blank(_) => Err("a cardinality is a literal".into()),
        })
    }

    fn types(&self, subject: &Term) -> BTreeSet<&str> {
        self.objects(subject, RDF_TYPE)
            .filter_map(Term::iri)
            .collect()
    }

    fn render_term(&self, term: &Term) -> String {
        match term {
            Term::Iri(iri) => self.compact(iri),
            Term::Blank(_) | Term::Literal { .. } => term.to_string(),
        }
    }

    fn declare(&mut self) {
        let mut classes = BTreeSet::new();
        let mut properties = BTreeMap::new();
        let mut datatypes = BTreeSet::new();
        let mut ontologies = BTreeSet::new();
        for subject in self.subjects.keys() {
            let Term::Iri(iri) = subject else { continue };
            let types = self.types(subject);
            if types.contains(OWL_CLASS) || types.contains(RDFS_CLASS) {
                classes.insert(iri.clone());
            }
            if types.contains(RDFS_DATATYPE) {
                datatypes.insert(iri.clone());
            }
            if types.contains(OWL_ONTOLOGY) {
                ontologies.insert(iri.clone());
            }
            for (marker, kind) in [
                (OWL_OBJECT_PROPERTY, PropertyKind::Object),
                (OWL_DATATYPE_PROPERTY, PropertyKind::Datatype),
                (OWL_ANNOTATION_PROPERTY, PropertyKind::Annotation),
            ] {
                if types.contains(marker) {
                    properties.insert(iri.clone(), kind);
                    break;
                }
            }
        }
        self.classes = classes;
        self.properties = properties;
        self.datatypes = datatypes;
        self.ontologies = ontologies;
    }

    fn is_declared(&self, iri: &str) -> bool {
        self.classes.contains(iri)
            || self.properties.contains_key(iri)
            || self.datatypes.contains(iri)
            || self.ontologies.contains(iri)
    }

    fn partition(&mut self) -> Result<(), String> {
        let mut items = Vec::new();
        let mut referenced = BTreeSet::new();
        for (subject, statements) in &self.subjects {
            let Term::Iri(iri) = subject else { continue };
            if !self.is_declared(iri) {
                items.push(Item::Individual(iri.clone(), statements.len()));
                for (_, object) in statements {
                    self.reach(object, &mut referenced, 0)?;
                }
                continue;
            }
            for (predicate, object) in statements {
                self.reach(object, &mut referenced, 0)?;
                items.push(self.classify(iri, predicate, object)?);
            }
        }
        let blank_objects: BTreeSet<&Term> = self
            .subjects
            .iter()
            .filter(|(s, _)| s.is_blank())
            .flat_map(|(_, stmts)| stmts.iter().map(|(_, o)| o).filter(|o| o.is_blank()))
            .collect();
        let mut emitted = BTreeSet::new();
        for (subject, statements) in &self.subjects {
            if subject.is_blank()
                && !referenced.contains(subject)
                && !blank_objects.contains(subject)
            {
                for (_, object) in statements {
                    self.reach(object, &mut referenced, 0)?;
                }
                items.push(self.top_level_blank(subject)?);
                emitted.insert(subject.clone());
            }
        }
        for subject in self.subjects.keys() {
            if subject.is_blank() && !referenced.contains(subject) && !emitted.contains(subject) {
                items.push(self.top_level_blank(subject)?);
            }
        }
        self.items = items;
        for subject in self.subjects.keys() {
            let Term::Iri(iri) = subject else { continue };
            if let Some(text) = self.preferred_text(subject, RDFS_LABEL) {
                self.labels.insert(iri.clone(), text);
            }
            if let Some(text) = self.preferred_text(subject, SKOS_DEFINITION) {
                self.definitions.insert(iri.clone(), text);
            }
        }
        Ok(())
    }

    fn preferred_text(&self, subject: &Term, predicate: &str) -> Option<String> {
        self.objects(subject, predicate)
            .filter_map(|object| match object {
                Term::Literal {
                    value, language, ..
                } => {
                    let rank = match language.as_deref() {
                        Some("en") => 0_u8,
                        None => 1,
                        Some(_) => 2,
                    };
                    Some((rank, value.as_str()))
                }
                Term::Iri(_) | Term::Blank(_) => None,
            })
            .min()
            .map(|(_, text)| text.to_owned())
    }

    fn reach(
        &self,
        term: &Term,
        referenced: &mut BTreeSet<Term>,
        depth: usize,
    ) -> Result<(), String> {
        if !term.is_blank() {
            return Ok(());
        }
        if depth > MAX_EXPRESSION_DEPTH {
            return Err("blank-node structure deeper than 32 levels".into());
        }
        let mut current = term;
        let mut list_steps = 0_usize;
        loop {
            if !referenced.insert(current.clone()) {
                return Ok(());
            }
            let mut next_rest = None;
            for (predicate, object) in self.statements(current) {
                if predicate == RDF_REST && object.is_blank() && next_rest.is_none() {
                    next_rest = Some(object);
                } else {
                    self.reach(object, referenced, depth.saturating_add(1))?;
                }
            }
            let Some(rest) = next_rest else {
                return Ok(());
            };
            list_steps = list_steps.saturating_add(1);
            if list_steps > MAX_LIST_MEMBERS {
                return Err("an RDF list longer than 4,096 members, or cyclic".into());
            }
            current = rest;
        }
    }

    fn classify(&self, iri: &str, predicate: &str, object: &Term) -> Result<Item, String> {
        let local = predicate
            .strip_prefix(RDFS)
            .or_else(|| predicate.strip_prefix(OWL));
        let item = match local {
            Some("subClassOf") => Item::Axiom(Axiom::SubClassOf {
                sub: iri.to_owned(),
                sup: self.expr(object, 0)?,
            }),
            Some("equivalentClass") if self.datatypes.contains(iri) => {
                Item::Datatype(iri.to_owned())
            }
            Some("equivalentClass") => Item::Axiom(Axiom::EquivalentClasses {
                class: iri.to_owned(),
                other: self.expr(object, 0)?,
            }),
            Some("disjointWith") => {
                let mut members = vec![Expr::Named(iri.to_owned()), self.expr(object, 0)?];
                members.sort();
                Item::Axiom(Axiom::DisjointClasses(members))
            }
            Some("disjointUnionOf") => Item::Axiom(Axiom::DisjointUnion {
                class: iri.to_owned(),
                members: self.list(object, 0)?,
            }),
            Some("domain") => Item::Axiom(Axiom::Domain {
                property: iri.to_owned(),
                domain: self.expr(object, 0)?,
            }),
            Some("range") => Item::Axiom(Axiom::Range {
                property: iri.to_owned(),
                range: self.expr(object, 0)?,
            }),
            Some(
                relation @ ("subPropertyOf"
                | "inverseOf"
                | "equivalentProperty"
                | "propertyDisjointWith"),
            ) => Item::Axiom(Axiom::PropertyRelation {
                property: iri.to_owned(),
                relation: relation.to_owned(),
                other: self.expr(object, 0)?,
            }),
            Some("propertyChainAxiom") => Item::Axiom(Axiom::PropertyRelation {
                property: iri.to_owned(),
                relation: "propertyChainAxiom".to_owned(),
                other: Expr::Intersection(self.list(object, 0)?),
            }),
            _ if predicate == RDF_TYPE => self.typing(iri, object)?,
            _ => Item::Annotation {
                subject: iri.to_owned(),
                predicate: predicate.to_owned(),
            },
        };
        Ok(item)
    }

    fn typing(&self, iri: &str, object: &Term) -> Result<Item, String> {
        let Some(class) = object.iri() else {
            return Ok(Item::Axiom(Axiom::ClassAssertion {
                class: self.expr(object, 0)?,
                individual: iri.to_owned(),
            }));
        };
        let item = match class.strip_prefix(OWL).or_else(|| class.strip_prefix(RDFS)) {
            Some("Ontology") => Item::Ontology(iri.to_owned()),
            Some("Class") if self.split(iri).is_some() => Item::Class(iri.to_owned()),
            Some("Class") => Item::ExternalClass(iri.to_owned()),
            Some("Datatype") => Item::Datatype(iri.to_owned()),
            Some("ObjectProperty") => Item::Property(iri.to_owned(), PropertyKind::Object),
            Some("DatatypeProperty") => Item::Property(iri.to_owned(), PropertyKind::Datatype),
            Some("AnnotationProperty") => Item::Property(iri.to_owned(), PropertyKind::Annotation),
            Some(
                characteristic @ ("FunctionalProperty"
                | "InverseFunctionalProperty"
                | "TransitiveProperty"
                | "SymmetricProperty"
                | "AsymmetricProperty"
                | "ReflexiveProperty"
                | "IrreflexiveProperty"),
            ) => Item::Axiom(Axiom::Characteristic {
                property: iri.to_owned(),
                characteristic: characteristic.to_owned(),
            }),
            _ => Item::Axiom(Axiom::ClassAssertion {
                class: Expr::Named(class.to_owned()),
                individual: iri.to_owned(),
            }),
        };
        Ok(item)
    }

    fn top_level_blank(&self, subject: &Term) -> Result<Item, String> {
        let types = self.types(subject);
        if types.contains(OWL_ALL_DISJOINT_CLASSES) {
            let members = self
                .one(subject, OWL_MEMBERS)
                .map(|list| self.list(list, 0))
                .transpose()?
                .unwrap_or_default();
            return Ok(Item::Axiom(Axiom::DisjointClasses(members)));
        }
        let rendering = self.render_blank(subject, 0)?;
        if types.contains(OWL_AXIOM) || types.contains(OWL_ALL_DIFFERENT) {
            Ok(Item::AxiomAnnotation(rendering))
        } else {
            Ok(Item::Statement(rendering))
        }
    }

    fn list(&self, head: &Term, depth: usize) -> Result<Vec<Expr>, String> {
        let mut budget = MAX_EXPRESSION_NODES;
        self.list_bounded(head, depth, &mut budget)
    }

    fn list_bounded(
        &self,
        head: &Term,
        depth: usize,
        budget: &mut usize,
    ) -> Result<Vec<Expr>, String> {
        let mut members = Vec::new();
        let mut node = head;
        let mut steps = 0_usize;
        while node.iri() != Some(RDF_NIL) {
            steps = steps.saturating_add(1);
            if steps > MAX_LIST_MEMBERS {
                return Err("an RDF list longer than 4,096 members, or cyclic".into());
            }
            let first = self
                .one(node, RDF_FIRST)
                .ok_or("an RDF list node without rdf:first")?;
            members.push(self.expr_bounded(first, depth.saturating_add(1), budget)?);
            node = self
                .one(node, RDF_REST)
                .ok_or("an RDF list node without rdf:rest")?;
        }
        Ok(members)
    }

    pub(crate) fn expr(&self, term: &Term, depth: usize) -> Result<Expr, String> {
        let mut budget = MAX_EXPRESSION_NODES;
        self.expr_bounded(term, depth, &mut budget)
    }

    fn parse_restriction(
        &self,
        blank: &Term,
        property: &str,
        depth: usize,
        budget: &mut usize,
    ) -> Result<Expr, String> {
        let qualifier = self
            .one(blank, OWL_ON_CLASS)
            .or_else(|| self.one(blank, OWL_ON_DATA_RANGE));
        let parsed = if let Some(term) = self.one(blank, OWL_SOME_VALUES_FROM) {
            Some((Restriction::Some, false, Some(term)))
        } else if let Some(term) = self.one(blank, OWL_ALL_VALUES_FROM) {
            Some((Restriction::All, false, Some(term)))
        } else if let Some(value) = self.one(blank, OWL_HAS_VALUE) {
            Some((Restriction::HasValue(value.clone()), false, None))
        } else if self.one(blank, OWL_HAS_SELF).is_some() {
            Some((Restriction::HasSelf, false, None))
        } else {
            let mut found = None;
            for (pred, qualified, build) in CARDINALITIES {
                if let Some(n) = self.one_u64(blank, pred) {
                    found = Some((
                        build(n?),
                        qualified,
                        qualified.then_some(qualifier).flatten(),
                    ));
                    break;
                }
            }
            found
        };
        let Some((kind, is_qualified, filler_term)) = parsed else {
            return Ok(Expr::Other(self.render_blank(blank, depth)?));
        };
        let constructors = self
            .statements(blank)
            .iter()
            .filter(|(p, _)| RESTRICTION_CONSTRUCTORS.contains(&p.as_str()))
            .count();
        let expected = if is_qualified { 2 } else { 1 };
        if constructors != expected || is_qualified != qualifier.is_some() {
            return Ok(Expr::Other(self.render_blank(blank, depth)?));
        }
        let filler = filler_term
            .map(|f| {
                self.expr_bounded(f, depth.saturating_add(1), budget)
                    .map(Box::new)
            })
            .transpose()?;
        Ok(Expr::Restriction {
            property: property.to_owned(),
            kind,
            filler,
        })
    }

    fn expr_bounded(&self, term: &Term, depth: usize, budget: &mut usize) -> Result<Expr, String> {
        if depth > MAX_EXPRESSION_DEPTH {
            return Err("a class expression deeper than 32 levels, or cyclic".into());
        }
        let Some(remaining) = budget.checked_sub(1) else {
            return Err("a class expression exceeds the node budget".into());
        };
        *budget = remaining;
        let blank = match term {
            Term::Iri(iri) => return Ok(Expr::Named(iri.clone())),
            Term::Literal { .. } => return Ok(Expr::OneOf(vec![term.clone()])),
            Term::Blank(_) => term,
        };
        let next = depth.saturating_add(1);
        if let Some(property) = self.one(blank, OWL_ON_PROPERTY).and_then(Term::iri) {
            return self.parse_restriction(blank, property, depth, budget);
        }
        if let Some(list) = self.one(blank, OWL_UNION_OF) {
            return Ok(Expr::Union(self.list_bounded(list, next, budget)?));
        }
        if let Some(list) = self.one(blank, OWL_INTERSECTION_OF) {
            return Ok(Expr::Intersection(self.list_bounded(list, next, budget)?));
        }
        if let Some(inner) = self.one(blank, OWL_COMPLEMENT_OF) {
            return Ok(Expr::Complement(Box::new(
                self.expr_bounded(inner, next, budget)?,
            )));
        }
        if let Some(list) = self.one(blank, OWL_ONE_OF) {
            let members = self
                .list_bounded(list, next, budget)?
                .into_iter()
                .map(|member| match member {
                    Expr::Named(iri) => Term::Iri(iri),
                    Expr::OneOf(mut terms) if terms.len() == 1 => {
                        terms.pop().unwrap_or(Term::Iri(String::new()))
                    }
                    other @ (Expr::Restriction { .. }
                    | Expr::Union(_)
                    | Expr::Intersection(_)
                    | Expr::Complement(_)
                    | Expr::OneOf(_)
                    | Expr::Other(_)) => Term::Literal {
                        value: format!("{other:?}"),
                        datatype: crate::ntriples::XSD_STRING.into(),
                        language: None,
                    },
                })
                .collect();
            return Ok(Expr::OneOf(members));
        }
        Ok(Expr::Other(self.render_blank(blank, depth)?))
    }

    fn render_blank(&self, blank: &Term, depth: usize) -> Result<String, String> {
        let mut active = BTreeSet::new();
        let mut memo = BTreeMap::new();
        let mut total_bytes = 0_usize;
        self.render_blank_bounded(blank, depth, &mut active, &mut memo, &mut total_bytes)
    }

    fn render_blank_bounded<'a>(
        &'a self,
        blank: &'a Term,
        depth: usize,
        active: &mut BTreeSet<&'a Term>,
        memo: &mut BTreeMap<&'a Term, String>,
        total_bytes: &mut usize,
    ) -> Result<String, String> {
        if depth > MAX_EXPRESSION_DEPTH {
            return Err("blank-node structure deeper than 32 levels, or cyclic".into());
        }
        if let Some(cached) = memo.get(blank) {
            *total_bytes = total_bytes.saturating_add(cached.len());
            if *total_bytes > MAX_RENDER_BYTES {
                return Err("blank-node structure exceeds rendering size limit".into());
            }
            return Ok(cached.clone());
        }
        if !active.insert(blank) {
            return Err("cyclic blank-node structure".into());
        }
        let mut parts = Vec::new();
        let mut own_bytes = 2_usize;
        for (predicate, object) in self.statements(blank) {
            let object = match object {
                Term::Blank(_) => self.render_blank_bounded(
                    object,
                    depth.saturating_add(1),
                    active,
                    memo,
                    total_bytes,
                )?,
                Term::Iri(_) | Term::Literal { .. } => self.render_term(object),
            };
            let part = format!("{} {object}", self.compact(predicate));
            own_bytes = own_bytes.saturating_add(part.len()).saturating_add(2);
            if *total_bytes > MAX_RENDER_BYTES || own_bytes > MAX_RENDER_BYTES {
                active.remove(blank);
                return Err("blank-node structure exceeds rendering size limit".into());
            }
            parts.push(part);
        }
        active.remove(blank);
        parts.sort();
        let rendered = format!("[{}]", parts.join("; "));
        *total_bytes = total_bytes.saturating_add(rendered.len());
        if *total_bytes > MAX_RENDER_BYTES {
            return Err("blank-node structure exceeds rendering size limit".into());
        }
        memo.insert(blank, rendered.clone());
        Ok(rendered)
    }

    fn render_all(&self, items: &[Expr]) -> String {
        items
            .iter()
            .map(|item| self.render(item))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Functional-syntax rendering of an expression.
    pub(crate) fn render(&self, expr: &Expr) -> String {
        match expr {
            Expr::Named(iri) => self.compact(iri),
            Expr::Restriction {
                property,
                kind,
                filler,
            } => {
                let family = if self.properties.get(property) == Some(&PropertyKind::Datatype) {
                    "Data"
                } else {
                    "Object"
                };
                let property = self.compact(property);
                let filler = filler
                    .as_deref()
                    .map_or_default(|f| format!(" {}", self.render(f)));
                match kind {
                    Restriction::Some => format!("{family}SomeValuesFrom({property}{filler})"),
                    Restriction::All => format!("{family}AllValuesFrom({property}{filler})"),
                    Restriction::HasValue(value) => {
                        format!("{family}HasValue({property} {})", self.render_term(value))
                    }
                    Restriction::HasSelf => format!("ObjectHasSelf({property})"),
                    Restriction::Min(n) => {
                        format!("{family}MinCardinality({n} {property}{filler})")
                    }
                    Restriction::Max(n) => {
                        format!("{family}MaxCardinality({n} {property}{filler})")
                    }
                    Restriction::Exact(n) => {
                        format!("{family}ExactCardinality({n} {property}{filler})")
                    }
                }
            }
            Expr::Union(items) => format!("ObjectUnionOf({})", self.render_all(items)),
            Expr::Intersection(items) => {
                format!("ObjectIntersectionOf({})", self.render_all(items))
            }
            Expr::Complement(inner) => format!("ObjectComplementOf({})", self.render(inner)),
            Expr::OneOf(terms) => format!(
                "ObjectOneOf({})",
                terms
                    .iter()
                    .map(|t| self.render_term(t))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            Expr::Other(rendering) => rendering.clone(),
        }
    }

    /// Functional-syntax rendering of an axiom: its stable identity.
    pub(crate) fn render_axiom(&self, axiom: &Axiom) -> String {
        match axiom {
            Axiom::SubClassOf { sub, sup } => {
                format!("SubClassOf({} {})", self.compact(sub), self.render(sup))
            }
            Axiom::EquivalentClasses { class, other } => {
                format!(
                    "EquivalentClasses({} {})",
                    self.compact(class),
                    self.render(other)
                )
            }
            Axiom::DisjointClasses(members) => {
                format!("DisjointClasses({})", self.render_all(members))
            }
            Axiom::DisjointUnion { class, members } => {
                format!(
                    "DisjointUnion({} {})",
                    self.compact(class),
                    self.render_all(members)
                )
            }
            Axiom::Domain { property, domain } => {
                format!(
                    "PropertyDomain({} {})",
                    self.compact(property),
                    self.render(domain)
                )
            }
            Axiom::Range { property, range } => {
                format!(
                    "PropertyRange({} {})",
                    self.compact(property),
                    self.render(range)
                )
            }
            Axiom::Characteristic {
                property,
                characteristic,
            } => format!("{characteristic}({})", self.compact(property)),
            Axiom::PropertyRelation {
                property,
                relation,
                other,
            } => format!(
                "{relation}({} {})",
                self.compact(property),
                self.render(other)
            ),
            Axiom::ClassAssertion { class, individual } => {
                format!(
                    "ClassAssertion({} {})",
                    self.render(class),
                    self.compact(individual)
                )
            }
        }
    }
}
