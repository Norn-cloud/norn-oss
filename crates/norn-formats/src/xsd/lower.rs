//! XSD projection, dataset discovery, and `SchemaImporter` lowering.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::source_schema::{
    DatasetKind, EvidenceRef, NormalizedType, Origin, SourceAdapter, SourceDataset, SourceField,
    SourceIdentity, SourceSchemaFormat, SourceSchemaIr, TypeCandidate,
};
use norn_ir::{ArtifactEnvelope, Diagnostic, DiagnosticSeverity};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::contract::{
    ArtifactLayer, ComponentPin, Degradation, Disposition, ImportProvenance, InputPin, LossLedger,
    NornHome, SchemaImport, SchemaImporter, SourceElement, Target, TypeDecision,
};
use crate::type_tables::{TableInput, TypeTable};

use super::{
    BundleBudget, MAX_URI_BYTES, QUICK_XML_VERSION, SCALARS, XS_PREFIX, XsdConfig, XsdFile,
    XsdNode, XsdReader, admit, describe_profile, occurrences, parse, particle_ancestors,
    particle_flags, semantic_nodes,
};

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
            let base = if is_repeating(repeating, &field.name) {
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

fn is_repeating(repeating: &BTreeSet<String>, name: &str) -> bool {
    repeating.contains(name)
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
    for (index, item) in discovered.into_iter().enumerate() {
        let (dataset, fields, artifact) =
            lower_dataset(index, item, &by_id, &mut scalar_table, ledger)?;
        artifacts.push(artifact);
        datasets.push(dataset);
        all_fields.extend(fields);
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

fn lower_dataset(
    index: usize,
    (id, name, fields): DiscoveredDataset,
    by_id: &BTreeMap<&str, &XsdNode>,
    scalar_table: &mut TypeTable,
    ledger: &mut LossLedger,
) -> Result<(SourceDataset, Vec<SourceField>, ArtifactEnvelope), String> {
    let mut properties = Vec::new();
    let mut decisions = Vec::new();
    for (i, (field, node_id)) in fields.iter().enumerate() {
        let node = by_id.get(node_id.as_str()).ok_or("missing field node")?;
        let (property, decision) = project_property(i, field, node, by_id, scalar_table)?;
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
    let dataset = SourceDataset {
        id,
        native_name: name,
        namespace: None,
        kind: DatasetKind::Document,
        description: None,
    };
    Ok((
        dataset,
        fields.into_iter().map(|(field, _)| field).collect(),
        artifact,
    ))
}
