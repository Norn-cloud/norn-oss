use std::collections::BTreeSet;

use hegel::generators as gs;
use norn_authoring::{EnvelopeOptions, v2};
use norn_checker::EntityArtifactSetContext;
use norn_checker::v2_ext::codes::MARKING_UNKNOWN;
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Place = (usize, Option<usize>);
type Findings = BTreeSet<(String, String)>;

const OBJECT_TYPE: &str = "/payload/objectType";
const V2_OBJECT: &str = "/payload/extensions/norn.v2~11.0.0/object";
const STUB: &str = "/payload/extensions/norn.v2~11.0.0/synthesizedStub";
const SHARED_TYPE: usize = 4;

fn base() -> TestResult<Vec<ArtifactEnvelope>> {
    [
        include_str!("../../../registry/core/artifacts/core.value_types.entity.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.Process.interface.json"),
        include_str!("../../../registry/packs/canon/artifacts/canon.Catalog.interface.json"),
        include_str!("../../../registry/packs/data/artifacts/data.Observation.interface.json"),
    ]
    .into_iter()
    .map(|text| Ok(serde_json::from_str(text)?))
    .collect()
}

fn compiled(source: &str) -> TestResult<Vec<Value>> {
    let compiled = v2::compile_source("/marked.ts", source, &v2::Options::default())
        .map_err(|error| format!("{error:?}"))?;
    let v2::Outcome::Ok(output) = compiled else {
        return Err("the source does not compile".into());
    };
    let options = EnvelopeOptions {
        source_path: "marked.ts".to_owned(),
        ..EnvelopeOptions::default()
    };
    let mut documents = v2::envelopes(&output, &options)?;
    documents.retain(|document| document.pointer(STUB) != Some(&json!(true)));
    Ok(documents)
}

fn put(place: &mut Value, key: &str, value: Value) -> TestResult {
    let fields = place.as_object_mut().ok_or("not an object")?;
    fields.insert(key.to_owned(), value);
    Ok(())
}

fn added(entity: &Value, name: &str, payload: Value) -> TestResult<Value> {
    let mut document = entity.clone();
    put(&mut document, "artifactId", json!(format!("{name}.entity")))?;
    put(&mut document, "payload", payload)?;
    Ok(document)
}

fn stated_on(
    documents: &[Value],
    (index, field): Place,
    marking: &str,
    depth: usize,
) -> TestResult<Vec<Value>> {
    let mut documents = documents.to_vec();
    let entity = documents.get(index).cloned().ok_or("no such type")?;
    let own = field.map(|field| format!("{OBJECT_TYPE}/properties/{field}"));
    let property = match &own {
        Some(own) => Some(entity.pointer(own).cloned().ok_or("no such property")?),
        None => None,
    };
    let id = property.as_ref().and_then(|property| property.get("id"));
    let extended = id
        .and_then(Value::as_str)
        .map(|id| format!("{V2_OBJECT}/properties/{id}"));
    let parent = |level: usize| format!("sample.Level{level}");
    let changed = documents.get_mut(index).ok_or("no such type")?;
    if depth == 0 {
        for (place, whole) in [(own, OBJECT_TYPE), (extended, V2_OBJECT)] {
            let place = place.unwrap_or_else(|| whole.to_owned());
            let place = changed.pointer_mut(&place).ok_or("no such place")?;
            put(place, "markings", json!([marking]))?;
        }
        return Ok(documents);
    }
    if depth == SHARED_TYPE {
        let (own, extended) = own.zip(extended).ok_or("no property")?;
        let place = changed.pointer_mut(&own).ok_or("no such property")?;
        let held = place.get("type").cloned().ok_or("no type")?;
        let shared = json!({"kind": "ref", "name": "sample.shared"});
        put(place, "type", shared)?;
        let place = changed.pointer_mut(&extended).ok_or("no V2 property")?;
        put(place, "named", json!("sample.shared"))?;
        let payload = json!({"entityVersion": "2.0", "propertyTypes": [
            {"name": "sample.shared", "type": held, "markings": [marking]}
        ]});
        documents.push(added(&entity, "sample.shared", payload)?);
        return Ok(documents);
    }
    for form in [OBJECT_TYPE, V2_OBJECT] {
        let object = changed.pointer_mut(form).ok_or("no object form")?;
        let held = object.get("implements").and_then(Value::as_array);
        let mut parents = held.cloned().unwrap_or_default();
        parents.push(json!(parent(1)));
        put(object, "implements", json!(parents))?;
    }
    for level in 1..=depth {
        let mut interface = json!({"name": parent(level)});
        if level < depth {
            let next = json!([parent(level.saturating_add(1))]);
            put(&mut interface, "extends", next)?;
        } else if let Some(mut property) = property.clone() {
            put(&mut property, "markings", json!([marking]))?;
            put(&mut interface, "properties", json!([property]))?;
        } else {
            put(&mut interface, "markings", json!([marking]))?;
        }
        let payload = json!({"entityVersion": "2.0", "interface": interface});
        documents.push(added(&entity, &parent(level), payload)?);
    }
    Ok(documents)
}

fn undeclared(marking: &str) -> (String, String) {
    (MARKING_UNKNOWN.to_owned(), marking.to_owned())
}

fn findings(
    documents: Vec<Value>,
    base: &[ArtifactEnvelope],
    marking: &str,
) -> TestResult<Findings> {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(Value::Array(documents))?;
    let context = EntityArtifactSetContext {
        registry: &BTreeSet::new(),
        base,
        tenant: None,
    };
    let named = format!("{marking:?}");
    let unknown = norn_checker::check_artifact_set(&artifacts, &context)
        .into_iter()
        .filter(|finding| {
            finding.code.as_str() == MARKING_UNKNOWN && finding.message.contains(&named)
        })
        .map(|_| undeclared(marking));
    Ok(norn_checker::v2_ext::check(&artifacts, base)
        .into_iter()
        .filter(|finding| finding.code.as_str() != MARKING_UNKNOWN)
        .map(|finding| (finding.code.as_str().to_owned(), finding.message))
        .chain(unknown)
        .collect())
}

fn publish_check_agrees(source: &str, marking: &str, reached: &str) -> TestResult {
    let base = base()?;
    let documents = compiled(source)?;
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(json!(documents))?;
    let declared = norn_checker::marking_catalog_from_artifacts(&artifacts)
        .keys()
        .any(|known| known.as_str() == marking);
    let mut types = Vec::new();
    for (index, document) in documents.iter().enumerate() {
        let properties = document
            .pointer(&format!("{OBJECT_TYPE}/properties"))
            .and_then(Value::as_array);
        if let Some(properties) = properties {
            types.push((index, properties.len()));
        }
    }
    let found = |place: Place, depth: usize| {
        let documents = stated_on(&documents, place, marking, depth)?;
        findings(documents, &base, marking)
    };
    let mut covered = false;
    for (index, _) in &types {
        covered |= found((*index, None), 0)?
            .iter()
            .any(|(_, message)| message.contains(reached));
    }
    assert!(covered, "no marking reaches {reached:?}");
    norn_testkit::assert_hegel(24, |tc| {
        let (index, properties) = tc.draw(gs::sampled_from(types.clone()));
        let field = tc.draw(gs::integers::<usize>().min_value(0).max_value(properties));
        let deepest = if field == 0 { 3 } else { SHARED_TYPE };
        let depth = tc.draw(gs::integers::<usize>().min_value(1).max_value(deepest));
        let place = (index, field.checked_sub(1));
        let told = |depth| found(place, depth).map_err(|error| error.to_string());
        let own = told(0);
        let refused = own.as_ref().map(|own| own.contains(&undeclared(marking)));
        assert_eq!(refused, Ok(!declared), "{own:?}");
        assert_eq!(told(depth), own, "{place:?} {depth}");
    });
    Ok(())
}

#[test]
fn the_publish_check_reads_a_marking_the_same_wherever_it_is_stated() -> TestResult {
    let count = include_str!("../../norn-cli/tests/fixtures/v2/count_recording.ts");
    publish_check_agrees(count, "survey.private", "count needs unmarked")?;
    let basis = include_str!("../../norn-cli/tests/fixtures/decision_basis.ts.txt");
    publish_check_agrees(basis, "sample.private", "authority needs unmarked")
}
