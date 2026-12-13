use norn_checker::ArtifactValidation;
use norn_ir::ArtifactEnvelope;
use norn_testkit::hegel::{self, generators as gs};
use serde_json::{Map, Value, json};

const PACKS: [&str; 2] = [
    include_str!("../../../verification/ontology/packs/quantity-units-v0/pack.json"),
    include_str!("../../../verification/ontology/packs/company-commerce-v0/pack.json"),
];
type Row = (&'static str, &'static str, Option<&'static str>);
const FIELDS: [Row; 10] = [
    ("confidenceBasisPoints", "0", None),
    ("confidenceBasisPoints", "10000", None),
    ("confidenceBasisPoints", "null", Some("")),
    ("reviewedBy", "null", Some("")),
    ("reviewedAt", "null", Some("")),
    ("confidenceBasisPoints", "-1", Some("0 through 10000")),
    ("confidenceBasisPoints", "10001", Some("0 through 10000")),
    ("confidenceBasisPoints", "1.5", Some("0 through 10000")),
    ("reviewedBy", "\"\u{2003}\"", Some("")),
    (
        "reviewedAt",
        "\"2026-02-30T25:61:61Z\"",
        Some("UTC RFC3339"),
    ),
];

#[derive(Clone, Copy, Debug)]
enum Mutation {
    Field(Row),
    Unratified(&'static str),
    Cite(Option<&'static str>),
    Successor(&'static str),
    Authority(&'static str),
}

type MutationResult = Result<Option<(String, &'static str)>, Box<dyn std::error::Error>>;

#[allow(clippy::expect_used, reason = "typed fixture")]
fn object<'a>(pack: &'a mut Value, list: &str, at: usize) -> &'a mut Map<String, Value> {
    pack.pointer_mut(&format!("/payload/{list}/{at}"))
        .and_then(Value::as_object_mut)
        .expect("pack item")
}

fn mutate(pack: &mut Value, kind: Mutation, [m, s, t, o]: [usize; 4]) -> MutationResult {
    let text = pack.to_string();
    let mapping = object(pack, "mappings", m).clone();
    let other = object(pack, "mappings", o);
    let moved = ["termId", "sourceId"]
        .iter()
        .any(|&key| other.get(key) != mapping.get(key));
    let current_id = mapping.get("mappingId").ok_or("mapping id")?;
    let other_id = other.get("mappingId").ok_or("other mapping id")?.clone();
    let fresh = text.matches(&current_id.to_string()).count() == 1;
    let (field, message) = match kind {
        Mutation::Field((field, value, message)) => {
            let value: Value = serde_json::from_str(value)?;
            let target = object(pack, "mappings", m);
            target.remove(field);
            if !value.is_null() {
                target.insert(field.into(), value);
            }
            (field, message)
        }
        Mutation::Unratified(field) => {
            let target = object(pack, "mappings", m);
            target.insert("relation".into(), json!("exact_match"));
            target.remove(field);
            (field, Some(""))
        }
        Mutation::Cite(Some(id)) if !text.contains(id) => return Ok(None),
        Mutation::Cite(cited) => {
            let source = object(pack, "sources", s);
            source.insert("importMode".into(), json!("study_only"));
            let own = source.get("sourceId").ok_or("source id")?.clone();
            let id = cited.map_or(own, |id| json!(id));
            object(pack, "mappings", m).insert("sourceId".into(), id);
            ("sourceId", Some("study_only"))
        }
        Mutation::Successor(edge) => {
            let (successor, message) = match edge {
                "missing" => (json!("mapping.missing"), Some("does not resolve")),
                "self" => (current_id.clone(), Some("cannot supersede itself")),
                "chain" if o != m => {
                    object(pack, "mappings", o)
                        .insert("supersededByMappingId".into(), current_id.clone());
                    (other_id, Some("directly to an active"))
                }
                "moved" if moved => (other_id, Some("exact Norn term")),
                "replaced" if fresh => {
                    let exact = json!({"relation": "exact_match", "ratifiedBy": "principal.maintainers", "ratifiedAt": "2026-08-24T03:00:00Z"});
                    object(pack, "mappings", m)
                        .extend(exact.as_object().cloned().unwrap_or_default());
                    let mut next = object(pack, "mappings", m).clone();
                    next.insert("mappingId".into(), json!("mapping.replacement"));
                    pack.pointer_mut("/payload/mappings")
                        .and_then(Value::as_array_mut)
                        .ok_or("mappings")?
                        .push(Value::Object(next));
                    (json!("mapping.replacement"), None)
                }
                _ => return Ok(None),
            };
            object(pack, "mappings", m).insert("supersededByMappingId".into(), successor);
            ("supersededByMappingId", message)
        }
        Mutation::Authority(field) => {
            object(pack, "terms", t).insert(field.into(), json!(["grant_everything"]));
            let at = format!("Some(\"payload.terms[{t}].{field}\"): ");
            return Ok(Some((at, "unknown field")));
        }
    };
    Ok(message.map(|detail| (format!("Some(\"payload.mappings[{m}].{field}\"): "), detail)))
}

#[allow(clippy::expect_used, reason = "typed fixture")]
fn refusals(pack: Value) -> Vec<String> {
    let envelope: ArtifactEnvelope = serde_json::from_value(pack).expect("envelope shape");
    let found = envelope.validate().err().unwrap_or_default();
    let line = |found: &norn_ir::Diagnostic| format!("{:?}: {}", found.path, found.message);
    found.iter().map(line).collect()
}

#[test]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "refusal property mutates the pinned ontology packs"
)]
fn closed_validator_accepts_the_pinned_packs_and_refuses_each_mutation() {
    let quantity: Value = serde_json::from_str(PACKS[0]).expect("pack");
    let ucum = &quantity["payload"]["sources"][1];
    assert_eq!(ucum["sourceId"], "source.ucum");
    assert!(ucum.get("files").is_none() && ucum["redistribution"] == "reference_only");
    assert!(!PACKS[0].contains("ucumCode") && PACKS[0].matches("\"source.ucum\"").count() == 1);
    let mut kinds = vec![Mutation::Cite(None), Mutation::Cite(Some("source.ucum"))];
    kinds.extend(FIELDS.map(Mutation::Field));
    kinds.extend(["ratifiedBy", "ratifiedAt"].map(Mutation::Unratified));
    kinds.extend(["missing", "self", "chain", "moved", "replaced"].map(Mutation::Successor));
    kinds.extend(["conversionMultiplier", "ucumCode", "capabilities"].map(Mutation::Authority));
    kinds.extend(["effects", "transitionGuards", "roles"].map(Mutation::Authority));
    hegel::Hegel::new(|tc| {
        let seed: Value = serde_json::from_str(tc.draw(gs::sampled_from(&PACKS))).expect("pack");
        let len = |list: &str| seed["payload"][list].as_array().map_or(1, Vec::len);
        let pick = |list: &str| gs::integers::<usize>().max_value(len(list).saturating_sub(1));
        let at = ["mappings", "sources", "terms", "mappings"].map(|list| tc.draw(pick(list)));
        assert_eq!(refusals(seed.clone()), Vec::<String>::new());
        let mut candidate = seed.clone();
        let expected = mutate(&mut candidate, tc.draw(gs::sampled_from(&kinds)), at)
            .expect("valid mutation inputs");
        let found = refusals(candidate);
        let hit = |(p, m): &(String, &str)| found.iter().any(|l| l.starts_with(p) && l.contains(m));
        let ok = expected.as_ref().map_or(found.is_empty(), hit);
        assert!(ok, "{expected:?}: {found:?}");
    })
    .settings(hegel::Settings::new().test_cases(256).derandomize(true))
    .run();
}
