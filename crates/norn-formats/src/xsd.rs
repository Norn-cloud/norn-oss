//! Pure, offline XML Schema ingestion. XML syntax is owned by quick-xml;
//! schema particles and facets remain source evidence until explicitly lowered.
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use norn_ir::source_schema::{
    DatasetKind, EvidenceRef, NormalizedType, Origin, SourceAdapter, SourceDataset, SourceField,
    SourceIdentity, SourceSchemaFormat, SourceSchemaIr, TypeCandidate,
};
use norn_ir::{ArtifactEnvelope, Diagnostic, DiagnosticSeverity, OntologySource};
use quick_xml::{Reader, events::Event};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::contract::{
    ArtifactLayer, ComponentPin, Degradation, Disposition, ImportProvenance, InputPin, LossLedger,
    NornHome, SchemaImport, SchemaImporter, SourceElement, Target, TypeDecision, sha256_hex,
};
use crate::type_tables::{TableInput, TypeTable};

const XS_PREFIX: &str = "{http://www.w3.org/2001/XMLSchema}";
const QUICK_XML_VERSION: &str = "0.42.0";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const SCALARS: &str = include_str!("../tables/norn.formats.xsd.scalar_types.json");

/// Largest admitted schema file.
pub const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
/// Largest admitted bundle of schema files.
pub const MAX_BUNDLE_BYTES: usize = 64 * 1024 * 1024;
/// Deepest admitted element nesting.
pub const MAX_DEPTH: usize = 256;
/// Most elements admitted in one file.
pub const MAX_NODES: usize = 250_000;
/// Most namespace declarations on one element.
pub const MAX_DECLARATIONS_PER_ELEMENT: usize = 64;
/// Most namespace bindings in scope at once.
pub const MAX_IN_SCOPE: usize = 128;
/// Most elements in one file that declare namespaces (each opens a scope).
pub const MAX_SCOPES: usize = 4096;
/// Most bytes of namespace prefixes and URIs declared in one file.
pub const MAX_BINDING_BYTES: usize = 1024 * 1024;
/// Longest admitted namespace URI (a declaration or a `targetNamespace`).
pub const MAX_URI_BYTES: usize = 512;
/// Most bytes of expanded element and attribute names built for one file.
pub const MAX_EXPANDED_BYTES: usize = 64 * 1024 * 1024;

/// The namespace bindings in scope at an element: own declarations linked to
/// the inherited scope, bounded by declared bytes.
#[derive(Debug, Default)]
pub struct Scope {
    own: Vec<(Rc<str>, Rc<str>)>,
    parent: Option<Rc<Scope>>,
    bound: usize,
}

impl Scope {
    /// The URI bound to `prefix` (`""` is the default namespace).
    #[must_use]
    pub fn lookup(&self, prefix: &str) -> Option<&str> {
        let mut scope = Some(self);
        while let Some(current) = scope {
            if let Some((_, uri)) = current.own.iter().rev().find(|(p, _)| &**p == prefix) {
                return Some(uri);
            }
            scope = current.parent.as_deref();
        }
        None
    }
}

fn root_scope() -> Rc<Scope> {
    Rc::new(Scope {
        own: vec![(Rc::from("xml"), Rc::from(XML_NS))],
        parent: None,
        bound: 1,
    })
}

/// One caller-supplied schema; imports are never fetched implicitly.
#[derive(Clone, Copy)]
pub struct XsdFile<'a> {
    /// Identity relative to the admitted source's file set.
    pub path: &'a str,
    /// Original, unmodified XML bytes.
    pub bytes: &'a [u8],
}

/// Source declarations and observation supplied explicitly by the caller.
pub struct XsdConfig {
    /// Licence, immutable release and file hashes submitted for checker admission.
    pub admission: OntologySource,
    /// RFC3339 timestamp supplied by the caller.
    pub observed_at: String,
}

/// The offline XSD importer.
pub struct XsdReader;

/// A syntax node. Attribute values retain their original lexical precision.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct XsdNode {
    /// Globally unique identity within the supplied file set.
    pub id: String,
    /// Expanded element name, in Clark notation.
    pub name: String,
    /// Expanded attribute names and decoded lexical values.
    pub attributes: BTreeMap<String, String>,
    /// Namespace bindings this element declares (`""` is the default namespace).
    pub namespaces: BTreeMap<String, String>,
    /// Bindings in scope here, shared with enclosing elements.
    #[serde(skip)]
    pub scope: Rc<Scope>,
    /// Parent node identity; absence denotes the document element.
    pub parent: Option<String>,
    /// Original text content, including documentation.
    pub text: String,
}

impl XsdNode {
    fn attr(&self, key: &str) -> &str {
        self.attributes.get(key).map_or("", String::as_str)
    }

    fn local(&self) -> Option<&str> {
        self.name.strip_prefix(XS_PREFIX)
    }

    fn is(&self, local: &str) -> bool {
        self.local() == Some(local)
    }

    fn qname(&self, value: &str) -> Result<String, String> {
        let value = value.trim_matches([' ', '\t', '\r', '\n']);
        if value.starts_with(':') {
            return Err(format!("invalid QName {value}"));
        }
        let (prefix, local) = value.split_once(':').unwrap_or(("", value));
        if local.is_empty() || local.contains(':') {
            return Err(format!("invalid QName {value}"));
        }
        let ns = self.scope.lookup(prefix);
        if !prefix.is_empty() && ns.is_none_or(str::is_empty) {
            return Err(format!("unbound QName {value}"));
        }
        Ok(format!("{{{}}}{local}", ns.unwrap_or("")))
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
enum OccurrenceLimit {
    Finite(String),
    Unbounded,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Particle {
    node: String,
    kind: String,
    min_occurs: String,
    max_occurs: OccurrenceLimit,
    nillable: Option<bool>,
    parent: Option<String>,
    name: Option<String>,
    reference: Option<String>,
    type_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Facet {
    node: String,
    parent: Option<String>,
    kind: String,
    lexical_value: String,
    fixed: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EnumerationBinding {
    type_node: String,
    restriction_node: String,
    value_nodes: Vec<String>,
    lexical_values: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct XsdProfile {
    particles: Vec<Particle>,
    facets: Vec<Facet>,
    enumeration_bindings: Vec<EnumerationBinding>,
    qualified_references: BTreeMap<String, BTreeMap<String, Vec<String>>>,
}

fn parse_bool(value: &str) -> Result<bool, String> {
    match value.trim() {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(format!("invalid XSD boolean {value}")),
    }
}

fn optional_bool(node: &XsdNode, key: &str) -> Result<Option<bool>, String> {
    node.attributes.get(key).map(|v| parse_bool(v)).transpose()
}

fn parse_whole(value: &str) -> Result<u64, String> {
    value
        .trim()
        .parse()
        .map_err(|error| format!("invalid or out-of-profile occurrence {value}: {error}"))
}

fn occurrences(node: &XsdNode) -> Result<(u64, Option<u64>), String> {
    let min = node
        .attributes
        .get("minOccurs")
        .map_or(Ok(1), |v| parse_whole(v))?;
    let max = match node.attr("maxOccurs").trim() {
        "" => Some(1),
        "unbounded" => None,
        value => Some(parse_whole(value)?),
    };
    if max.is_some_and(|max| min > max) {
        return Err(format!("minOccurs exceeds maxOccurs: {}", node.id));
    }
    Ok((min, max))
}

fn expanded(
    name: &str,
    scope: &Scope,
    attribute: bool,
    budget: &mut usize,
) -> Result<String, String> {
    let (prefix, local) = name.split_once(':').unwrap_or(("", name));
    let uri = if attribute && prefix.is_empty() {
        None
    } else {
        let uri = scope.lookup(prefix);
        if !prefix.is_empty() && uri.is_none_or(str::is_empty) {
            return Err(format!("unbound prefix {prefix}"));
        }
        Some(uri.unwrap_or(""))
    };
    *budget = budget
        .saturating_add(name.len())
        .saturating_add(uri.map_or(0, str::len));
    if *budget > MAX_EXPANDED_BYTES {
        return Err("XML expanded-name limit".into());
    }
    Ok(uri.map_or_else(|| name.to_owned(), |uri| format!("{{{uri}}}{local}")))
}

#[derive(Default)]
struct Bindings {
    scopes: usize,
    bytes: usize,
}

#[derive(Default)]
struct BundleBudget {
    nodes: usize,
    expanded: usize,
}

fn parse_node(
    start: &quick_xml::events::BytesStart<'_>,
    nodes: &[XsdNode],
    stack: &[usize],
    path: &str,
    bindings: &mut Bindings,
    budget: &mut BundleBudget,
) -> Result<XsdNode, String> {
    let parent = stack.last().and_then(|i| nodes.get(*i));
    let mut attrs = Vec::new();
    let mut declarations = Vec::new();
    for attribute in start.attributes() {
        let attribute = attribute.map_err(|e| e.to_string())?;
        let key = attribute.key.as_ref().to_owned();
        let value = attribute
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map_err(|e| e.to_string())?
            .into_owned();
        let prefix = if key == "xmlns" {
            Some(String::new())
        } else {
            key.strip_prefix("xmlns:").map(str::to_owned)
        };
        let Some(prefix) = prefix else {
            attrs.push((key, value));
            continue;
        };
        if (prefix == "xml" && value != XML_NS)
            || prefix == "xmlns"
            || (prefix != "xml" && value == XML_NS)
            || value == "http://www.w3.org/2000/xmlns/"
        {
            return Err("invalid reserved namespace binding".into());
        }
        bindings.bytes = bindings
            .bytes
            .saturating_add(prefix.len())
            .saturating_add(value.len());
        let too_long = value.len() > MAX_URI_BYTES;
        declarations.push((prefix, value));
        if too_long
            || declarations.len() > MAX_DECLARATIONS_PER_ELEMENT
            || bindings.bytes > MAX_BINDING_BYTES
        {
            return Err("namespace binding limit".into());
        }
    }
    let inherited = parent.map_or_else(root_scope, |n| Rc::clone(&n.scope));
    let scope = if declarations.is_empty() {
        inherited
    } else {
        bindings.scopes = bindings.scopes.saturating_add(1);
        let bound = inherited.bound.saturating_add(declarations.len());
        if bindings.scopes > MAX_SCOPES || bound > MAX_IN_SCOPE {
            return Err("namespace binding limit".into());
        }
        Rc::new(Scope {
            own: declarations
                .iter()
                .map(|(prefix, uri)| (Rc::from(prefix.as_str()), Rc::from(uri.as_str())))
                .collect(),
            parent: Some(inherited),
            bound,
        })
    };
    let name = expanded(start.name().as_ref(), &scope, false, &mut budget.expanded)?;
    let mut attributes = BTreeMap::new();
    for (key, value) in attrs {
        let key = expanded(&key, &scope, true, &mut budget.expanded)?;
        if attributes.insert(key, value).is_some() {
            return Err("duplicate expanded attribute".into());
        }
    }
    Ok(XsdNode {
        id: format!("{path}#{}", nodes.len()),
        name,
        attributes,
        namespaces: declarations.into_iter().collect(),
        scope,
        parent: parent.map(|n| n.id.clone()),
        text: String::new(),
    })
}

fn parse(file: XsdFile<'_>, budget: &mut BundleBudget) -> Result<Vec<XsdNode>, String> {
    if file.bytes.len() > MAX_FILE_BYTES {
        return Err("schema exceeds 16 MiB".into());
    }
    std::str::from_utf8(file.bytes).map_err(|error| error.to_string())?;
    let mut reader = Reader::from_reader(file.bytes);
    let mut nodes: Vec<XsdNode> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut root_seen = false;
    let mut bindings = Bindings::default();
    loop {
        let event = reader.read_event().map_err(|e| e.to_string())?;
        let empty = matches!(&event, Event::Empty(_));
        match event {
            Event::Start(start) | Event::Empty(start) => {
                if stack.is_empty() {
                    if root_seen {
                        return Err("multiple XML roots".into());
                    }
                    root_seen = true;
                }
                if stack.len() >= MAX_DEPTH {
                    return Err("XML depth limit".into());
                }
                if budget.nodes >= MAX_NODES {
                    return Err("XML node limit".into());
                }
                budget.nodes = budget.nodes.saturating_add(1);
                let index = nodes.len();
                let node = parse_node(&start, &nodes, &stack, file.path, &mut bindings, budget)?;
                nodes.push(node);
                if !empty {
                    stack.push(index);
                }
            }
            Event::End(_) => {
                stack.pop().ok_or("unexpected close")?;
            }
            Event::Text(text) => {
                let value = text.xml_content(quick_xml::XmlVersion::Implicit1_0);
                if let Some(node) = stack.last().and_then(|i| nodes.get_mut(*i)) {
                    node.text.push_str(&value);
                } else if !value.trim().is_empty() {
                    return Err("text outside schema".into());
                }
            }
            Event::CData(text) => {
                if let Some(node) = stack.last().and_then(|i| nodes.get_mut(*i)) {
                    node.text.push_str(&text);
                }
            }
            Event::Decl(decl) => {
                if decl.version().map_err(|e| e.to_string())? != "1.0" {
                    return Err("only XML 1.0 is supported".into());
                }
            }
            Event::DocType(_) => return Err("DTD is unsupported".into()),
            Event::GeneralRef(reference) => {
                let encoded = format!("&{};", reference.as_ref());
                let decoded = quick_xml::escape::unescape(&encoded).map_err(|e| e.to_string())?;
                if let Some(node) = stack.last().and_then(|i| nodes.get_mut(*i)) {
                    node.text.push_str(&decoded);
                } else {
                    return Err("reference outside schema".into());
                }
            }
            Event::Eof => break,
            Event::Comment(_) | Event::PI(_) => {}
        }
    }
    if !stack.is_empty() || !nodes.first().is_some_and(|n| n.is("schema")) {
        return Err("not an XML Schema document".into());
    }
    Ok(nodes)
}

fn semantic_nodes(nodes: &[XsdNode]) -> Vec<&XsdNode> {
    let mut opaque = BTreeSet::new();
    nodes
        .iter()
        .filter(|node| {
            let skip = node.is("annotation")
                || !node.name.starts_with(XS_PREFIX)
                || node
                    .parent
                    .as_deref()
                    .is_some_and(|parent| opaque.contains(parent));
            if skip {
                opaque.insert(node.id.as_str());
            }
            !skip
        })
        .collect()
}

/// Ancestor chain from `node` up to (excluding) the enclosing `complexType`.
fn particle_ancestors<'a>(
    node: &'a XsdNode,
    index: &BTreeMap<&str, &'a XsdNode>,
) -> Vec<&'a XsdNode> {
    let mut chain = Vec::new();
    let mut current = Some(node);
    while let Some(particle) = current {
        if particle.is("complexType") {
            break;
        }
        chain.push(particle);
        current = particle
            .parent
            .as_deref()
            .and_then(|id| index.get(id).copied());
    }
    chain
}

fn particle_flags(
    node: &XsdNode,
    index: &BTreeMap<&str, &XsdNode>,
) -> Result<(bool, bool), String> {
    if node.is("attribute") {
        return Ok((node.attr("use") == "required", false));
    }
    let mut is_required = !matches!(node.attr("nillable").trim(), "true" | "1");
    let mut is_repeating = false;
    for particle in particle_ancestors(node, index) {
        let (min, max) = occurrences(particle)?;
        if particle.is("choice") || min == 0 {
            is_required = false;
        }
        if max.is_none_or(|m| m > 1) {
            is_repeating = true;
        }
    }
    Ok((is_required, is_repeating))
}

#[allow(
    clippy::too_many_lines,
    reason = "single pass over semantic nodes for XSD profile"
)]
fn describe_profile(
    nodes: &[XsdNode],
    by_id: &BTreeMap<&str, &XsdNode>,
) -> Result<XsdProfile, String> {
    const QNAME_ATTRS: [&str; 6] = [
        "ref",
        "type",
        "base",
        "itemType",
        "substitutionGroup",
        "memberTypes",
    ];
    const PARTICLE_KINDS: [&str; 6] = ["element", "sequence", "choice", "all", "any", "group"];
    const FACET_KINDS: [&str; 14] = [
        "enumeration",
        "pattern",
        "whiteSpace",
        "length",
        "minLength",
        "maxLength",
        "minInclusive",
        "maxInclusive",
        "minExclusive",
        "maxExclusive",
        "totalDigits",
        "fractionDigits",
        "assertion",
        "explicitTimezone",
    ];
    let mut profile = XsdProfile::default();
    for node in semantic_nodes(nodes) {
        let mut references = BTreeMap::new();
        for key in QNAME_ATTRS {
            if let Some(value) = node.attributes.get(key) {
                let values = value
                    .split_whitespace()
                    .map(|v| node.qname(v))
                    .collect::<Result<Vec<_>, _>>()?;
                if values.is_empty() || (key != "memberTypes" && values.len() != 1) {
                    return Err(format!("invalid QName list {}@{key}", node.id));
                }
                references.insert(key.to_owned(), values);
            }
        }
        if !references.is_empty() {
            profile
                .qualified_references
                .insert(node.id.clone(), references);
        }
        let Some(local) = node.local() else { continue };
        if PARTICLE_KINDS.contains(&local) {
            let (min, max) = occurrences(node)?;
            profile.particles.push(Particle {
                node: node.id.clone(),
                kind: local.to_owned(),
                min_occurs: min.to_string(),
                max_occurs: max.map_or(OccurrenceLimit::Unbounded, |m| {
                    OccurrenceLimit::Finite(m.to_string())
                }),
                nillable: optional_bool(node, "nillable")?,
                parent: node.parent.clone(),
                name: node.attributes.get("name").cloned(),
                reference: node
                    .attributes
                    .get("ref")
                    .map(|v| node.qname(v))
                    .transpose()?,
                type_name: node
                    .attributes
                    .get("type")
                    .map(|v| node.qname(v))
                    .transpose()?,
            });
        } else if FACET_KINDS.contains(&local) {
            profile.facets.push(Facet {
                node: node.id.clone(),
                parent: node.parent.clone(),
                kind: local.to_owned(),
                lexical_value: node.attributes.get("value").cloned().unwrap_or_default(),
                fixed: optional_bool(node, "fixed")?,
            });
        }
    }
    let mut bindings: BTreeMap<String, EnumerationBinding> = BTreeMap::new();
    for facet in profile.facets.iter().filter(|f| f.kind == "enumeration") {
        let Some(restriction) = facet.parent.as_deref() else {
            continue;
        };
        let mut parent = by_id
            .get(restriction)
            .and_then(|node| node.parent.as_deref());
        while let Some(id) = parent {
            let Some(node) = by_id.get(id) else { break };
            if node.is("simpleType") || node.is("complexType") {
                let binding =
                    bindings
                        .entry(restriction.to_owned())
                        .or_insert_with(|| EnumerationBinding {
                            type_node: node.id.clone(),
                            restriction_node: restriction.to_owned(),
                            value_nodes: Vec::new(),
                            lexical_values: Vec::new(),
                        });
                binding.value_nodes.push(facet.node.clone());
                binding.lexical_values.push(facet.lexical_value.clone());
                break;
            }
            parent = node.parent.as_deref();
        }
    }
    profile.enumeration_bindings = bindings.into_values().collect();
    Ok(profile)
}

fn project_property(
    index: usize,
    field: &SourceField,
    node: &XsdNode,
    by_id: &BTreeMap<&str, &XsdNode>,
    table: &mut TypeTable,
) -> Result<(Value, TypeDecision), String> {
    let mut scalar = true;
    for ancestor in particle_ancestors(node, by_id) {
        if ancestor.is("choice")
            || ancestor.is("any")
            || occurrences(ancestor)?.1.is_none_or(|max| max > 1)
        {
            scalar = false;
            break;
        }
    }
    let row = table.lookup(&[(
        "scalar",
        TableInput::Text(if scalar {
            field.native_type.clone()
        } else {
            String::new()
        }),
    )])?;
    let kind = match row.text("kind") {
        "text" => "text",
        "boolean" => "boolean",
        _ => "json-ext",
    };
    Ok((
        json!({
            "id": format!("f{index}"),
            "type": { "kind": kind },
            "constraints": { "nullable": true },
            "description": format!("{}; source field {}. Native lexical constraints, nil and presence remain separate source evidence; not enforced by this technical projection.", field.native_type, field.name),
        }),
        TypeDecision {
            table: row.table,
            row: row.row,
        },
    ))
}

fn builtin<'a>(
    qname: &str,
    types: &BTreeMap<String, &'a XsdNode>,
    children: &BTreeMap<&'a str, Vec<&'a XsdNode>>,
    depth: u8,
) -> Result<Option<String>, String> {
    if let Some(local) = qname.strip_prefix(XS_PREFIX) {
        return Ok(Some(local.to_owned()));
    }
    if depth > 32 {
        return Ok(None);
    }
    let Some(node) = types.get(qname) else {
        return Ok(None);
    };
    let kids = |id: &str| children.get(id).map_or(&[][..], Vec::as_slice);
    let mut frontier = kids(&node.id);
    if node.is("complexType") {
        let Some(content) = frontier.iter().find(|n| n.is("simpleContent")) else {
            return Ok(None);
        };
        frontier = kids(&content.id);
    }
    for step in frontier {
        if (step.is("restriction") || step.is("extension")) && !step.attr("base").is_empty() {
            return builtin(
                &step.qname(step.attr("base"))?,
                types,
                children,
                depth.saturating_add(1),
            );
        }
    }
    Ok(None)
}

fn resolve_fields(
    nodes: &[XsdNode],
    by_id: &BTreeMap<&str, &XsdNode>,
    datasets: &mut [DiscoveredDataset],
    repeating: &BTreeSet<String>,
) -> Result<(), String> {
    let mut global_elements = BTreeMap::new();
    let mut global_attributes = BTreeMap::new();
    let mut types: BTreeMap<String, &XsdNode> = BTreeMap::new();
    for node in semantic_nodes(nodes) {
        if node.attr("name").is_empty() {
            continue;
        }
        let Some(root) = node.parent.as_deref().and_then(|id| by_id.get(id)) else {
            continue;
        };
        if !root.is("schema") {
            continue;
        }
        let key = format!("{{{}}}{}", root.attr("targetNamespace"), node.attr("name"));
        if node.is("element") {
            if global_elements.insert(key, node).is_some() {
                return Err("duplicate global element".into());
            }
        } else if node.is("attribute") {
            if global_attributes.insert(key, node).is_some() {
                return Err("duplicate global attribute".into());
            }
        } else if (node.is("simpleType") || node.is("complexType"))
            && types.insert(key.clone(), node).is_some()
        {
            return Err(format!("duplicate global type {key}"));
        }
    }
    let mut children: BTreeMap<&str, Vec<&XsdNode>> = BTreeMap::new();
    for node in nodes {
        if let Some(parent) = node.parent.as_deref() {
            children.entry(parent).or_default().push(node);
        }
    }
    for (_, _, fields) in datasets {
        for (field, node_id) in fields {
            let node = by_id
                .get(node_id.as_str())
                .ok_or("field source identity is missing")?;
            if !node.attr("ref").is_empty() {
                let name = node.qname(node.attr("ref"))?;
                let globals = if node.is("attribute") {
                    &global_attributes
                } else {
                    &global_elements
                };
                if let Some(def) = globals.get(&name) {
                    if !def.attr("type").is_empty() {
                        field.native_type = def.qname(def.attr("type"))?;
                    }
                    if node.is("element") && matches!(def.attr("nillable").trim(), "true" | "1") {
                        field.required = Some(false);
                    }
                }
            }
            let base = if repeating.contains(&field.name) {
                None
            } else {
                builtin(&field.native_type, &types, &children, 0)?
            };
            field.type_candidate.normalized = match base.as_deref() {
                Some(
                    "string" | "normalizedString" | "token" | "anyURI" | "language" | "Name"
                    | "NCName" | "NMTOKEN" | "ID" | "IDREF",
                ) => NormalizedType::String,
                Some("boolean") => NormalizedType::Boolean,
                Some("date") => NormalizedType::Date,
                Some("dateTime") => NormalizedType::Datetime,
                Some("time") => NormalizedType::Time,
                _ => NormalizedType::Json,
            };
        }
    }
    Ok(())
}

type Parsed = Vec<Result<Vec<XsdNode>, String>>;
type DiscoveredDataset = (String, String, Vec<(SourceField, String)>);

fn inventory_of(files: &[XsdFile<'_>], parsed: Option<&Parsed>) -> Vec<SourceElement> {
    let mut elements = Vec::new();
    for (i, file) in files.iter().enumerate() {
        elements.push(SourceElement::definition("xsd.file", file.path));
        let Some(Ok(nodes)) = parsed.and_then(|p| p.get(i)) else {
            continue;
        };
        for node in nodes {
            elements.push(SourceElement::definition("xsd.node", &node.id));
            if !node.text.is_empty() {
                elements.push(SourceElement::definition("xsd.text", &node.id));
            }
            for prefix in node.namespaces.keys() {
                elements.push(SourceElement::definition(
                    "xsd.namespace",
                    &format!("{}@{prefix}", node.id),
                ));
            }
            for key in node.attributes.keys() {
                elements.push(SourceElement::definition(
                    "xsd.attribute",
                    &format!("{}@{key}", node.id),
                ));
            }
        }
        let mut datasets = Vec::new();
        let mut names = BTreeSet::new();
        let mut repeating = BTreeSet::new();
        if discover_file(nodes, &mut datasets, &mut names, &mut repeating).is_ok() {
            for (id, _, fields) in datasets {
                elements.push(SourceElement::dataset(&id));
                for (field, _) in fields {
                    elements.push(SourceElement::field(&id, &field.name));
                }
            }
        }
    }
    elements
}

fn rejected(detail: &str) -> Disposition {
    Disposition::Rejected {
        code: crate::codes::XSD_INVALID.code.into(),
        detail: detail.into(),
    }
}

fn deferred(detail: &str) -> Disposition {
    Disposition::Deferred {
        home: NornHome::EntityIr,
        code: crate::codes::XSD_DEFERRED.code.into(),
        detail: detail.into(),
    }
}

impl SchemaImporter for XsdReader {
    type Source<'a> = &'a [XsdFile<'a>];
    type Config = XsdConfig;

    fn adapter(&self) -> SourceAdapter {
        SourceAdapter {
            name: norn_ir::source_schema::XSD_READER_ADAPTER.into(),
            version: "0.1.0".into(),
        }
    }

    fn inventory(&self, source: Self::Source<'_>, config: &Self::Config) -> Vec<SourceElement> {
        let parsed = admit(source, config, None).is_ok().then(|| {
            let mut budget = BundleBudget::default();
            source
                .iter()
                .map(|file| parse(*file, &mut budget))
                .collect::<Parsed>()
        });
        inventory_of(source, parsed.as_ref())
    }

    fn import(&self, files: Self::Source<'_>, config: &Self::Config) -> SchemaImport {
        let mut ledger = LossLedger::new();
        let mut output = SchemaImport {
            provenance: ImportProvenance {
                adapter: self.adapter(),
                parser: Some(ComponentPin {
                    name: "quick-xml".into(),
                    version: QUICK_XML_VERSION.into(),
                }),
                evaluator: None,
                tables: Vec::new(),
                inputs: files
                    .iter()
                    .map(|file| InputPin::of(file.path, file.bytes))
                    .collect(),
            },
            source_schema: None,
            layers: Vec::new(),
            diagnostics: Vec::new(),
            loss_report: LossLedger::new().finish(),
        };
        let result = if let Err(error) = admit(files, config, Some(&output.provenance.inputs)) {
            for element in inventory_of(files, None) {
                ledger.declare(element);
            }
            Err(error)
        } else {
            let mut budget = BundleBudget::default();
            let parsed: Parsed = files.iter().map(|file| parse(*file, &mut budget)).collect();
            for element in inventory_of(files, Some(&parsed)) {
                ledger.declare(element);
            }
            lower(files, config, parsed, &mut output, &mut ledger)
        };
        match result {
            Ok(()) => ledger.resolve_open(|_| {
                Some(deferred(
                    "Preserved in source graph; not an executable XML constraint or reversible mapping",
                ))
            }),
            Err(error) => {
                output.diagnostics.push(Diagnostic {
                    code: crate::codes::XSD_INVALID.code.into(),
                    severity: DiagnosticSeverity::Error,
                    message: error.clone(),
                    artifact_id: None,
                    path: None,
                    remediation: Some(crate::codes::XSD_INVALID.remediation.clone()),
                });
                output.source_schema = None;
                output.layers.clear();
                ledger.resolve_open(|_| Some(rejected(&error)));
            }
        }
        output.loss_report = ledger.finish();
        output
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "single lowering pass over discovered XSD datasets"
)]
fn lower(
    files: &[XsdFile<'_>],
    config: &XsdConfig,
    parsed: Parsed,
    output: &mut SchemaImport,
    ledger: &mut LossLedger,
) -> Result<(), String> {
    let mut discovered = Vec::new();
    let mut names = BTreeSet::new();
    let mut repeating = BTreeSet::new();
    let file_nodes = parsed.into_iter().collect::<Result<Vec<_>, _>>()?;
    for nodes in &file_nodes {
        discover_file(nodes, &mut discovered, &mut names, &mut repeating)?;
    }
    let nodes: Vec<XsdNode> = file_nodes.into_iter().flatten().collect();
    let by_id: BTreeMap<&str, &XsdNode> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    resolve_fields(&nodes, &by_id, &mut discovered, &repeating)?;
    let profile = describe_profile(&nodes, &by_id)?;
    let documents = files
        .iter()
        .map(|file| {
            std::str::from_utf8(file.bytes)
                .map(|xml| json!({"path": file.path, "xml": xml}))
                .map_err(|error| error.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut bundle = Sha256::new_with_prefix(b"norn:xsd-bundle:v2\0");
    for input in &output.provenance.inputs {
        let path_len = u64::try_from(input.name.len()).map_err(|error| error.to_string())?;
        bundle.update(path_len.to_be_bytes());
        bundle.update(input.name.as_bytes());
        bundle.update(input.bytes.to_be_bytes());
        bundle.update(input.sha256.as_bytes());
    }
    let bundle_hash = format!("{:x}", bundle.finalize());
    let mut scalar_table = TypeTable::load(SCALARS)?;
    output.provenance.tables = vec![scalar_table.pin().clone()];
    output.provenance.evaluator = Some(crate::type_tables::evaluator_pin());

    let mut datasets = Vec::new();
    let mut all_fields = Vec::new();
    let mut artifacts = Vec::new();
    for (index, (id, name, fields)) in discovered.into_iter().enumerate() {
        let mut properties = Vec::new();
        let mut decisions = Vec::new();
        for (i, (field, node_id)) in fields.iter().enumerate() {
            let node = by_id.get(node_id.as_str()).ok_or("missing field node")?;
            let (property, decision) = project_property(i, field, node, &by_id, &mut scalar_table)?;
            properties.push(property);
            decisions.push(decision);
        }
        let artifact_id = format!("xsd.Type{index}.entity");
        let artifact: ArtifactEnvelope = serde_json::from_value(json!({
            "irVersion": "0.1",
            "artifactId": artifact_id,
            "kind": "entity",
            "namespace": "xsd",
            "name": format!("Type{index}"),
            "version": "0.1.0",
            "lifecycle": "draft",
            "scope": {},
            "dependencies": [],
            "provenance": { "source": "import", "sourcePath": id },
            "payload": {
                "entityVersion": "2.0",
                "objectType": {
                    "name": format!("xsd.Type{index}"),
                    "description": name,
                    "properties": properties,
                },
                "extensions": { "norn.formats.xsd/0.1.0": { "sourceDataset": id } },
            },
        }))
        .map_err(|error| error.to_string())?;
        ledger.resolve(
            &SourceElement::dataset(&id),
            Disposition::Mapped {
                target: Target::artifact(&artifact_id),
                degraded: None,
                decision: None,
            },
        );
        for (i, ((field, _), decision)) in fields.iter().zip(decisions).enumerate() {
            ledger.resolve(
                &SourceElement::field(&id, &field.name),
                Disposition::Mapped {
                    target: Target::member(&artifact_id, &format!("f{i}")),
                    degraded: Some(Degradation {
                        code: crate::codes::XSD_DEFERRED.code.into(),
                        detail:
                            "Native particles, facets, nil and presence are preserved, not enforced"
                                .into(),
                    }),
                    decision: Some(decision),
                },
            );
        }
        artifacts.push(artifact);
        datasets.push(SourceDataset {
            id,
            native_name: name,
            namespace: None,
            kind: DatasetKind::Document,
            description: None,
        });
        all_fields.extend(fields.into_iter().map(|(field, _)| field));
    }

    let mut slots = serde_json::Map::new();
    slots.insert(
        norn_ir::source_schema::XSD_READER_EXTENSION.to_owned(),
        json!({
            "profile": profile,
            "nodes": nodes,
            "admission": config.admission,
            "documents": documents,
            "repeatingFields": repeating,
        }),
    );
    let extensions =
        serde_json::from_value(Value::Object(slots)).map_err(|error| error.to_string())?;
    output.source_schema = Some(SourceSchemaIr {
        format: SourceSchemaFormat::V1,
        source: SourceIdentity {
            system: "XSD".into(),
            instance: config.admission.source_id.clone(),
            version: Some(config.admission.release_id.clone()),
        },
        observed_at: config.observed_at.clone(),
        adapter: XsdReader.adapter(),
        raw_metadata: EvidenceRef {
            uri: format!("urn:norn:xsd-bundle:v2:sha256:{bundle_hash}"),
            sha256: bundle_hash,
        },
        datasets,
        fields: all_fields,
        constraints: Vec::new(),
        profiles: Vec::new(),
        code_sets: Vec::new(),
        lineage: Vec::new(),
        extensions: Some(extensions),
    });
    output.layers.push(ArtifactLayer {
        name: "xsd.technical".into(),
        tenant: None,
        artifacts,
    });
    Ok(())
}

fn discover_file(
    nodes: &[XsdNode],
    datasets: &mut Vec<DiscoveredDataset>,
    names: &mut BTreeSet<String>,
    repeating: &mut BTreeSet<String>,
) -> Result<(), String> {
    let node_index: BTreeMap<&str, &XsdNode> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let root = nodes.first().ok_or("empty schema")?;
    let ns = root.attr("targetNamespace");
    if ns.len() > MAX_URI_BYTES {
        return Err("namespace binding limit".into());
    }
    let mut owners: BTreeMap<&str, Option<usize>> = BTreeMap::new();
    for node in semantic_nodes(nodes) {
        for key in ["ref", "type", "base", "itemType", "substitutionGroup"] {
            if node.name.starts_with(XS_PREFIX) && !node.attr(key).is_empty() {
                node.qname(node.attr(key))?;
            }
        }
        let inherited = node
            .parent
            .as_deref()
            .and_then(|p| owners.get(p))
            .copied()
            .flatten();
        let owner = if node.is("complexType") {
            if node.attr("name").is_empty() {
                None
            } else {
                let name = format!("{{{ns}}}{}", node.attr("name"));
                if !names.insert(name.clone()) {
                    return Err(format!("duplicate type {name}"));
                }
                let index = datasets.len();
                datasets.push((name.clone(), name, Vec::new()));
                Some(index)
            }
        } else {
            inherited
        };
        owners.insert(&node.id, owner);
        if !node.is("element") && !node.is("attribute") {
            continue;
        }
        let Some((name, _, fields)) = inherited.and_then(|index| datasets.get_mut(index)) else {
            continue;
        };
        let raw_name = if node.attr("ref").is_empty() {
            node.attr("name")
        } else {
            node.attr("ref")
        };
        if raw_name.is_empty() {
            return Err("unnamed field".into());
        }
        let qualified_name = if node.attr("ref").is_empty() {
            let default_attr = if node.is("attribute") {
                "attributeFormDefault"
            } else {
                "elementFormDefault"
            };
            let qualified = node.attr("form") == "qualified"
                || (node.attr("form").is_empty() && root.attr(default_attr) == "qualified");
            format!(
                "{{{}}}{}",
                if qualified { ns } else { "" },
                node.attr("name")
            )
        } else {
            node.qname(node.attr("ref"))?
        };
        let field_name = format!("{qualified_name}@{}", node.id);
        let (is_required, is_repeating) = particle_flags(node, &node_index)?;
        if is_repeating {
            repeating.insert(field_name.clone());
        }
        let field = SourceField {
            dataset: name.clone(),
            name: field_name,
            ordinal: norn_ir::WholeNumber(
                u64::try_from(fields.len()).map_err(|error| error.to_string())?,
            ),
            native_type: if node.attr("type").is_empty() {
                "xsd:unresolved".into()
            } else {
                node.qname(node.attr("type"))?
            },
            type_candidate: TypeCandidate {
                normalized: NormalizedType::Json,
                origin: Origin::Inferred,
            },
            required: Some(is_required),
            markings: Vec::new(),
            description: Some(format!(
                "Source node {}; presence, nil, order and occurrence bounds remain distinct in the source graph",
                node.id
            )),
        };
        fields.push((field, node.id.clone()));
    }
    Ok(())
}

fn admit(
    files: &[XsdFile<'_>],
    config: &XsdConfig,
    computed_pins: Option<&[InputPin]>,
) -> Result<(), String> {
    let source = &config.admission;
    if files.is_empty()
        || !source.source_id.starts_with("source.")
        || source.release_id.trim().is_empty()
        || source.license.trim().is_empty()
        || !source.canonical_url.starts_with("https://")
    {
        return Err(
            "source requires OntologySource identity, pinned release, licence and HTTPS provenance"
                .into(),
        );
    }
    let mut total = 0_usize;
    for file in files {
        if file.bytes.len() > MAX_FILE_BYTES {
            return Err(format!("schema exceeds 16 MiB: {}", file.path));
        }
        total = total.saturating_add(file.bytes.len());
    }
    if total > MAX_BUNDLE_BYTES {
        return Err("schema bundle exceeds 64 MiB".into());
    }
    let mut paths = BTreeSet::new();
    for (index, file) in files.iter().enumerate() {
        if !paths.insert(file.path) {
            return Err("duplicate input path".into());
        }
        let digest = computed_pins
            .and_then(|pins| pins.get(index))
            .filter(|pin| pin.name == file.path)
            .map_or_else(
                || std::borrow::Cow::Owned(sha256_hex(file.bytes)),
                |pin| std::borrow::Cow::Borrowed(pin.sha256.as_str()),
            );
        if !source.files.as_ref().is_some_and(|pins| {
            pins.iter()
                .any(|p| p.path == file.path && p.sha256 == digest.as_ref())
        }) {
            return Err(format!("unadmitted bytes: {}", file.path));
        }
    }
    Ok(())
}

/// The fields of a reader-produced source schema that can repeat, by
/// `(dataset, field)`; empty for schemas this reader did not produce.
#[must_use]
pub fn repeating_fields(schema: &SourceSchemaIr) -> BTreeSet<(String, String)> {
    let names: BTreeSet<&str> = schema
        .extensions
        .as_ref()
        .and_then(|slots| slots.get(norn_ir::source_schema::XSD_READER_EXTENSION))
        .and_then(norn_ir::JsonValue::as_object)
        .and_then(|slot| slot.get("repeatingFields"))
        .and_then(norn_ir::JsonValue::as_array)
        .into_iter()
        .flatten()
        .filter_map(norn_ir::JsonValue::as_string)
        .collect();
    schema
        .fields
        .iter()
        .filter(|field| names.contains(field.name.as_str()))
        .map(|field| (field.dataset.clone(), field.name.clone()))
        .collect()
}
