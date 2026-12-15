//! Pure, offline XML Schema ingestion. XML syntax is owned by quick-xml;
//! schema particles and facets remain source evidence until explicitly lowered.
mod lower;

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use norn_ir::OntologySource;
use norn_ir::source_schema::SourceSchemaIr;
use quick_xml::{Reader, events::Event};
use serde::Serialize;

use crate::contract::{InputPin, sha256_hex};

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
struct ParticleIdentity {
    name: Option<String>,
    reference: Option<String>,
    type_name: Option<String>,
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
    #[serde(flatten)]
    identity: ParticleIdentity,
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

fn is_in_set(set: &BTreeSet<&str>, key: &str) -> bool {
    set.contains(key)
}

fn is_particle_kind(local: &str) -> bool {
    matches!(
        local,
        "element" | "sequence" | "choice" | "all" | "any" | "group"
    )
}

fn is_facet_kind(local: &str) -> bool {
    matches!(
        local,
        "enumeration"
            | "pattern"
            | "whiteSpace"
            | "length"
            | "minLength"
            | "maxLength"
            | "minInclusive"
            | "maxInclusive"
            | "minExclusive"
            | "maxExclusive"
            | "totalDigits"
            | "fractionDigits"
            | "assertion"
            | "explicitTimezone"
    )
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
                    .is_some_and(|parent| is_in_set(&opaque, parent));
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
        if is_particle_kind(local) {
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
                identity: ParticleIdentity {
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
                },
            });
        } else if is_facet_kind(local) {
            profile.facets.push(Facet {
                node: node.id.clone(),
                parent: node.parent.clone(),
                kind: local.to_owned(),
                lexical_value: node.attributes.get("value").cloned().unwrap_or_default(),
                fixed: optional_bool(node, "fixed")?,
            });
        }
    }
    profile.enumeration_bindings = collect_enumeration_bindings(&profile.facets, by_id);
    Ok(profile)
}

fn collect_enumeration_bindings(
    facets: &[Facet],
    by_id: &BTreeMap<&str, &XsdNode>,
) -> Vec<EnumerationBinding> {
    let mut bindings: BTreeMap<String, EnumerationBinding> = BTreeMap::new();
    for facet in facets.iter().filter(|f| f.kind == "enumeration") {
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
    bindings.into_values().collect()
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
    let admitted_pins: BTreeSet<(&str, &str)> = source
        .files
        .as_ref()
        .into_iter()
        .flatten()
        .map(|p| (p.path.as_str(), p.sha256.as_str()))
        .collect();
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
        if !has_admitted_pin(&admitted_pins, file.path, digest.as_ref()) {
            return Err(format!("unadmitted bytes: {}", file.path));
        }
    }
    Ok(())
}

fn has_admitted_pin(pins: &BTreeSet<(&str, &str)>, path: &str, digest: &str) -> bool {
    pins.contains(&(path, digest))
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
        .filter(|field| is_in_set(&names, field.name.as_str()))
        .map(|field| (field.dataset.clone(), field.name.clone()))
        .collect()
}
