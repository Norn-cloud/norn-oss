use hegel::generators as gs;
use norn_canonical::canonical_json_of;
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::{claims, core as program, label, matching, proof, view};
use serde_json::Value;

type Roundtrip = fn(&str) -> Result<bool, Box<dyn std::error::Error>>;

fn roundtrips<T: serde::Serialize + serde::de::DeserializeOwned + schemars::JsonSchema>(
    wire: &str,
) -> Result<bool, Box<dyn std::error::Error>> {
    let typed: T = serde_json::from_str(wire)?;
    assert!(schemars::schema_for!(T).as_object().is_some());
    Ok(canonical_json_of(&typed)? == canonical_json_of(&serde_json::from_str::<Value>(wire)?)?)
}

#[test]
fn every_v2_contract_roundtrips_canonically_and_has_a_schema() {
    use norn_ir::v2::ty::IntRange;
    let corpus: Value = serde_json::from_str(include_str!("fixtures/v2/contracts.json")).unwrap();
    let contracts: [(&str, Roundtrip); 14] = [
        ("coreProgram", roundtrips::<program::CoreProgram>),
        ("elision", roundtrips::<program::ElisionCertificate>),
        ("rulePayloadV3", roundtrips::<program::RulePayloadV3>),
        ("totalityReport", roundtrips::<program::TotalityReport>),
        ("footprintMap", roundtrips::<program::FootprintMap>),
        ("ifcSummary", roundtrips::<label::IfcSummary>),
        ("actionContractV2", roundtrips::<claims::ActionContractV2>),
        ("claimDelta", roundtrips::<claims::ClaimDelta>),
        ("claimView", roundtrips::<claims::ClaimView>),
        ("matchReport", roundtrips::<matching::MatchReport>),
        ("matchSteps", roundtrips::<Vec<matching::MatchStep>>),
        ("proofOutcomes", roundtrips::<Vec<proof::ProofOutcome>>),
        ("originMap", roundtrips::<proof::OriginMap>),
        ("viewIrV2", roundtrips::<view::ViewIrV2>),
    ];
    let mut unreleased = corpus["actionContractV2"].clone();
    unreleased["unreleased"] = serde_json::json!(true);
    assert!(serde_json::from_value::<claims::ActionContractV2>(unreleased).is_err());
    let listed = corpus["invalidIntRanges"].as_array().unwrap();
    crate::assert_hegel(64, |tc| {
        let n = tc.draw(gs::integers::<i64>());
        let seed = tc.draw(gs::integers::<u64>());
        let exact = IntRange { lo: n, hi: n };
        let wire = serde_json::to_value(exact).unwrap();
        assert_eq!(
            serde_json::from_value::<IntRange>(wire.clone()).unwrap(),
            exact
        );
        let wrong = if n.unsigned_abs() < 1_u64 << 53 {
            serde_json::json!(n.to_string())
        } else {
            serde_json::json!(n)
        };
        let signed = serde_json::json!(format!("+{}", n.unsigned_abs()));
        let padded = serde_json::json!(format!("0{n}"));
        let generated = [wrong, signed, padded].map(|lo| {
            let mut bad = wire.clone();
            bad["lo"] = lo;
            bad
        });
        for raw in generated.iter().chain(listed) {
            assert!(
                serde_json::from_value::<IntRange>(raw.clone()).is_err(),
                "{raw}"
            );
        }
        for (key, roundtrip) in contracts {
            let text = super::support::reordered_json(&corpus[key], seed);
            let outcome = roundtrip(&text).map_err(|error| error.to_string());
            assert_eq!(outcome, Ok(true), "{key}");
        }
    });
}

#[test]
fn exact_core_integer_roundtrips_through_the_envelope_tree() {
    crate::assert_hegel(256, |tc| {
        let n = tc.draw(gs::integers::<i64>());
        let wire = serde_json::to_value(program::Literal::Int(n)).unwrap();
        assert_eq!(wire["value"].is_string(), n.unsigned_abs() >= 1_u64 << 53);
        let tree: norn_ir::JsonValue = serde_json::from_value(wire).unwrap();
        let value: program::Literal =
            serde_json::from_slice(&canonical_json_of(&tree).unwrap()).unwrap();
        assert_eq!(value, program::Literal::Int(n));
    });
}

#[test]
fn idx_vec_hands_out_dense_ids_with_checked_reads() {
    crate::assert_hegel(256, |tc| {
        let items = tc.draw(gs::vecs(gs::integers::<u32>()).max_size(15));
        let mut values = IdxVec::<ValueId, u32>::new();
        let ids: Vec<ValueId> = items
            .iter()
            .map(|item| values.push(*item).unwrap())
            .collect();
        assert_eq!(
            ids.iter()
                .map(|id| values.get(*id).copied())
                .collect::<Vec<_>>(),
            items.iter().copied().map(Some).collect::<Vec<_>>()
        );
        assert_eq!(
            values.get(ValueId::from_raw(u32::try_from(items.len()).unwrap())),
            None
        );
    });
}

#[test]
fn label_set_deserialization_defaults_omitted_integrity_to_untrusted()
-> Result<(), Box<dyn std::error::Error>> {
    let omitted: label::LabelSet =
        serde_json::from_str(r#"{"level":0,"bits":0,"localOnly":false}"#)?;
    assert_eq!(omitted.integrity, label::IntegrityLevel::Untrusted);

    let explicit_trusted: label::LabelSet =
        serde_json::from_str(r#"{"level":0,"bits":0,"localOnly":false,"integrity":"trusted"}"#)?;
    assert_eq!(explicit_trusted.integrity, label::IntegrityLevel::Trusted);

    let explicit_untrusted: label::LabelSet =
        serde_json::from_str(r#"{"level":0,"bits":0,"localOnly":false,"integrity":"untrusted"}"#)?;
    assert_eq!(
        explicit_untrusted.integrity,
        label::IntegrityLevel::Untrusted
    );

    let wire = serde_json::to_value(label::LabelSet::default())?;
    assert_eq!(wire.get("integrity"), Some(&serde_json::json!("trusted")));
    let roundtripped: label::LabelSet = serde_json::from_value(wire)?;
    assert_eq!(roundtripped, label::LabelSet::default());
    Ok(())
}
