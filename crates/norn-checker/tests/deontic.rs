//! Regression checks for conservative normative lowering.
use norn_checker::deontic::{LawLoweringRefusal, check_requirement, lower_deontic_law};
use norn_ir::LawModality;
use norn_ir::deontic::{DeonticModality, DeonticRule};
use serde_json::json;

fn obligation() -> Result<DeonticRule, serde_json::Error> {
    serde_json::from_value(json!({
        "law": {
            "lawVersion":"0.1", "id":"sales.approve", "owner":"policy-board",
            "severity":"error", "rationale":"Manager approval within 48 hours over 10000",
            "provenance":{"source":"authoring_sdk"},
            "scope":{"root":{"kind":"app","id":"sales"},"objectTypes":["commerce.SalesOrder"]},
            "subject":"commerce.SalesOrder", "condition":"self.total > 10000",
            "modality":{"kind":"eventually"},
            "timing":{"kind":"within","millis":"172800000"},
            "response":{"kind":"predicate","expression":"self.managerApproved == true"}
        },
        "modality":"obligation", "authorityId":"sales-board", "authorityVersion":"1",
        "source":{"artifactId":"sales.rules","pointer":"/rules/0","bytes":{"start":0,"end":48}}
    }))
}

#[test]
fn lowering_preserves_every_law_slot_and_source() {
    let rule = obligation().expect("typed fixture");
    let lowered = lower_deontic_law(&rule).expect("supported obligation");
    assert_eq!(lowered.law, rule.law);
    assert_eq!(lowered.source, rule.source);
    assert_eq!(lowered.authority_id, "sales-board");
    assert_eq!(lowered.authority_version, "1");
}

#[test]
fn permission_is_never_misrepresented_as_a_required_action() {
    let mut rule = obligation().expect("typed fixture");
    rule.modality = DeonticModality::Permission;
    assert_eq!(
        lower_deontic_law(&rule),
        Err(LawLoweringRefusal::Permission)
    );
}

#[test]
fn preference_and_exception_are_not_erased() {
    let mut rule = obligation().expect("typed fixture");
    rule.defeated_by.push("sales.emergency".into());
    assert_eq!(
        lower_deontic_law(&rule),
        Err(LawLoweringRefusal::Defeasible)
    );
    rule.defeated_by.clear();
    rule.exceptions.push(
        serde_json::from_value(json!({
            "id":"emergency", "overrides":"sales.approve", "condition":"self.emergency == true",
            "rationale":"Emergencies skip approval",
            "source":{"artifactId":"sales.rules","pointer":"/rules/0/exceptions/0"}
        }))
        .expect("exception"),
    );
    assert_eq!(
        lower_deontic_law(&rule),
        Err(LawLoweringRefusal::Defeasible)
    );
}

#[test]
fn prohibition_requires_never_and_no_deadline() {
    let mut rule = obligation().expect("typed fixture");
    rule.modality = DeonticModality::Prohibition;
    assert_eq!(
        lower_deontic_law(&rule),
        Err(LawLoweringRefusal::ModalityMismatch)
    );
    rule.law.modality = LawModality::Never {};
    assert_eq!(
        lower_deontic_law(&rule),
        Err(LawLoweringRefusal::ProhibitionTiming)
    );
    rule.law.timing = None;
    assert!(lower_deontic_law(&rule).is_ok());
}

#[test]
fn malformed_source_and_unknown_fields_are_refused() {
    let mut rule = obligation().expect("typed fixture");
    rule.source.bytes.as_mut().expect("range").start = 49;
    assert_eq!(
        lower_deontic_law(&rule),
        Err(LawLoweringRefusal::InvalidSource)
    );
    let mut wire = serde_json::to_value(obligation().expect("typed fixture")).expect("wire");
    wire["implicitOverride"] = json!(true);
    assert!(serde_json::from_value::<DeonticRule>(wire).is_err());
}

#[test]
fn l1_fragment_never_strengthens_eventually_or_erases_timing() {
    use norn_checker::deontic::lower_theorem_candidate;
    let mut rule = obligation().expect("typed fixture");
    assert_eq!(
        lower_theorem_candidate(&rule),
        Err(LawLoweringRefusal::UnsupportedProofFragment)
    );
    rule.law.timing = None;
    assert_eq!(
        lower_theorem_candidate(&rule),
        Err(LawLoweringRefusal::UnsupportedProofFragment)
    );
    rule.law.modality = LawModality::Always {};
    assert_eq!(
        lower_theorem_candidate(&rule).expect("candidate only").law,
        rule.law
    );
}

#[test]
fn source_pointers_obey_rfc6901_escaping() {
    let mut rule = obligation().expect("typed fixture");
    for pointer in ["/rules/~2", "/rules/~", "rules/0"] {
        rule.source.pointer = pointer.into();
        assert_eq!(
            lower_deontic_law(&rule),
            Err(LawLoweringRefusal::InvalidSource)
        );
    }
    for pointer in ["", "/rules/~0~1", "/rules/0"] {
        rule.source.pointer = pointer.into();
        assert!(lower_deontic_law(&rule).is_ok());
    }
}

#[allow(clippy::expect_used, reason = "test-only typed requirement fixture")]
fn requirement() -> norn_ir::deontic::StructuredRequirement {
    use norn_ir::deontic::{RequirementTiming, RequirementWording};
    let mut norm = obligation().expect("fixture");
    norm.law.modality = LawModality::Always {};
    norm.law.timing = None;
    norm.law.condition = Some(norn_ir::ZenExpression("input.active".into()));
    norm.law.response = norn_ir::LawResponse::Predicate {
        expression: norn_ir::ZenExpression("input.quantity >= 0.00".into()),
    };
    norn_ir::deontic::StructuredRequirement {
        norm,
        timing: RequirementTiming::SameCommit,
        wording: serde_json::from_str::<RequirementWording>(include_str!(
            "../../../fixtures/wording/locales.json"
        ))
        .expect("complete locale data"),
    }
}

#[allow(clippy::expect_used, reason = "test-only typed environment fixture")]
fn requirement_env() -> norn_expr::ZenTypeEnv {
    use norn_expr::{EntityDefinitions, EnvOptions, Type, ZenTypeEnv};
    ZenTypeEnv::from_artifact_set(&EntityDefinitions::default(), EnvOptions::default())
        .expect("environment")
        .bind_input(std::collections::BTreeMap::from([
            ("active".into(), Type::Bool),
            ("quantity".into(), Type::Number),
        ]))
        .expect("input")
}

#[test]
fn law_contained_pack_requirement_refuses_unsupported_scope() {
    use norn_checker::deontic::{RequirementRefusal, check_requirement};
    let mut requirement = requirement();
    requirement.norm.law.scope.root = norn_ir::LawRoot::Pack("toy.unknown".to_owned());
    assert_eq!(
        check_requirement(&requirement, &requirement_env()),
        Err(RequirementRefusal::InvalidBinding)
    );
}

#[test]
fn structured_safety_preserves_grades_timing_sources_and_precedence() {
    use norn_checker::deontic::check_requirement;
    use norn_checker::norm_precedence::{ConstitutionLayer, GroundedNorm, check_norm_precedence};
    use norn_ir::deontic::{RequirementTiming, StructuredRequirement};
    use std::collections::BTreeSet;
    for grade in [
        DeonticModality::Obligation,
        DeonticModality::Permission,
        DeonticModality::Prohibition,
    ] {
        for timing in [
            RequirementTiming::SameCommit,
            RequirementTiming::EveryCommittedState,
        ] {
            let mut r = requirement();
            r.norm.modality = grade;
            r.norm.law.modality = if grade == DeonticModality::Prohibition {
                LawModality::Never {}
            } else {
                LawModality::Always {}
            };
            r.timing = timing;
            check_requirement(&r, &requirement_env()).expect("structural only");
            let ir = serde_json::to_string(&r).expect("wire");
            assert_eq!(
                serde_json::from_str::<StructuredRequirement>(&ir).expect("typed"),
                r
            );
            if grade == DeonticModality::Permission {
                assert_eq!(
                    lower_deontic_law(&r.norm),
                    Err(LawLoweringRefusal::Permission)
                );
            }
            let grounded = GroundedNorm {
                id: r.norm.law.id,
                modality: r.norm.modality,
                authority: (r.norm.authority_id, r.norm.authority_version),
                authority_level: Some(1),
                enacted: 0,
                applicable: BTreeSet::from([0, 1]),
                excepted: BTreeSet::from([1]),
            };
            let origin = norn_checker::consistency::RuleOrigin {
                artifact_id: Some(r.norm.source.artifact_id),
                pointer: r.norm.source.pointer,
            };
            let contexts = check_norm_precedence(
                &[grounded],
                &[origin],
                &[ConstitutionLayer::Company],
                &[],
                &BTreeSet::new(),
                2,
                100,
            )
            .expect("declared precedence");
            let obligations = &contexts.first().expect("applicable").obligations;
            assert_eq!(obligations.is_empty(), grade != DeonticModality::Obligation);
            assert_eq!(contexts.get(1).expect("excepted").survivors.len(), 0);
        }
    }
}

#[test]
fn structured_fragment_refuses_progress_mismatches_and_untyped_predicates() {
    use norn_checker::deontic::{RequirementRefusal as R, check_requirement};
    let env = requirement_env();
    let mut r = requirement();
    for modality in [
        LawModality::Eventually {},
        LawModality::Until {
            predicate: norn_ir::ZenExpression("true".into()),
        },
    ] {
        r.norm.law.modality = modality;
        assert_eq!(check_requirement(&r, &env), Err(R::UnsupportedTiming));
    }
    r = requirement();
    r.norm.law.timing = Some(norn_ir::LawTiming::Within { millis: "1".into() });
    assert_eq!(
        check_requirement(&r, &env).expect_err("deadline").code(),
        "law.validation.unsupported_temporal"
    );
    r = requirement();
    r.norm.modality = DeonticModality::Prohibition;
    assert_eq!(check_requirement(&r, &env), Err(R::ModalityMismatch));
    for expression in [
        "input.quantity",
        "input.missing == 1",
        "input.quantity == 'kg'",
    ] {
        r = requirement();
        r.norm.law.condition = Some(norn_ir::ZenExpression(expression.into()));
        assert_eq!(check_requirement(&r, &env), Err(R::PredicateType));
    }
    r = requirement();
    r.wording.0.get_mut("ar").expect("Arabic").response.clear();
    assert_eq!(
        check_requirement(&r, &env),
        Err(R::Wording("law.wording.incomplete_locale"))
    );
    r = requirement();
    r.norm.law.response = norn_ir::LawResponse::Action {
        artifact_id: "future.action".into(),
    };
    assert_eq!(check_requirement(&r, &env), Err(R::UnsupportedResponse));
}

#[test]
fn structured_nested_bindings_must_identify_real_slots() {
    use norn_checker::deontic::{RequirementRefusal as R, check_requirement};
    let mut r = requirement();
    r.norm.exceptions.push(norn_ir::deontic::RuleException {
        id: "exception".into(),
        overrides: r.norm.law.id.clone(),
        rationale: "exception".into(),
        condition: norn_ir::ZenExpression("input.active".into()),
        source: r.norm.source.clone(),
    });
    r.norm.law.response = norn_ir::LawResponse::Invariant {
        object_type: "example.Type".into(),
        invariant_id: "nonnegative".into(),
    };
    let scope = &mut r.norm.law.scope;
    scope.commitments.push("example.Commitment".into());
    r.norm.defeated_by.push("preferred.norm".into());
    scope.lifecycle_states.push(norn_ir::LawStateScope {
        object_type: "example.Type".into(),
        property: "status".into(),
        states: vec!["posted".into()],
    });
    let wire = serde_json::to_value(r).expect("typed fixture");
    let exception = wire.pointer("/norm/exceptions/0").expect("exception");
    for (pointer, value) in [
        ("/norm/exceptions", json!([exception, exception])),
        ("/norm/law/owner", json!("")),
        ("/norm/law/scope/root/id", json!("")),
        ("/norm/law/scope/objectTypes/0", json!(" ")),
        ("/norm/exceptions/0/id", json!("")),
        ("/norm/exceptions/0/source/pointer", json!("/~2")),
        ("/norm/exceptions/0/source/artifactId", json!("")),
        ("/norm/law/response/objectType", json!("")),
        ("/norm/law/response/invariantId", json!(" ")),
        ("/norm/law/scope/commitments/0", json!("")),
        ("/norm/defeatedBy/0", json!("")),
        ("/norm/law/scope/lifecycleStates/0/property", json!("")),
        ("/norm/law/scope/lifecycleStates/0/states", json!([])),
    ] {
        let mut invalid = wire.clone();
        *invalid.pointer_mut(pointer).expect("declared slot") = value;
        let invalid = serde_json::from_value(invalid).expect("shape");
        assert_eq!(
            check_requirement(&invalid, &requirement_env()),
            Err(R::InvalidBinding)
        );
        if pointer == "/norm/exceptions" {
            let view = norn_ir::requirement_display::RequirementView {
                requirement: invalid,
                locale: "ar".into(),
            };
            assert!(view.slots().is_err());
        }
    }
}

#[allow(clippy::expect_used, reason = "typed physics corpus fixture")]
fn physics_requirement(row: &str) -> (norn_ir::deontic::StructuredRequirement, [&str; 4]) {
    use norn_ir::deontic::RequirementTiming;
    let columns: [&str; 12] = row
        .split('\t')
        .collect::<Vec<_>>()
        .try_into()
        .expect("twelve typed slots");
    let [
        id,
        scope_en,
        scope_ar,
        component_en,
        component_ar,
        expression,
        en,
        ar,
        prohibited,
        when_en,
        when_ar,
        condition,
    ] = columns;
    let prohibited = prohibited.parse::<bool>().expect("grade flag");
    let mut r = requirement();
    r.norm.law.id = format!("core.{id}");
    r.norm.law.condition = Some(norn_ir::ZenExpression(condition.into()));
    r.norm.law.rationale = en.into();
    r.norm.authority_id = "core.physics".into();
    r.norm.source.artifact_id = "core.physics.conformance".into();
    r.norm.source.pointer = format!("/requirements/{id}");
    r.norm.source.bytes = None;
    r.norm.law.subject = "conformance.RequirementContext".into();
    r.norm.law.scope.object_types = vec![r.norm.law.subject.clone()];
    r.norm.law.scope.root = norn_ir::LawRoot::App("physics-conformance".into());
    r.norm.law.response = norn_ir::LawResponse::Predicate {
        expression: norn_ir::ZenExpression(expression.into()),
    };
    if prohibited {
        r.norm.modality = DeonticModality::Prohibition;
        r.norm.law.modality = LawModality::Never {};
    }
    if prohibited || id == "commitment" {
        r.timing = RequirementTiming::EveryCommittedState;
    }
    for (tag, scope, component, response, activation) in [
        ("en", scope_en, component_en, en, when_en),
        ("ar", scope_ar, component_ar, ar, when_ar),
    ] {
        let w = r.wording.0.get_mut(tag).expect("declared locale");
        w.scope = scope.into();
        w.component = component.into();
        w.response = response.into();
        w.activation = activation.into();
    }
    (r, [expression, en, ar, condition])
}

#[test]
fn core_physics_bilingual_views_round_trip_one_semantic_target() {
    use norn_expr::{EntityDefinitions, EnvOptions, Type, ZenTypeEnv};
    use norn_ir::requirement_display::RequirementView;
    use std::collections::BTreeMap;
    // Bounded, partitioned authoring inputs; not aggregate-law admission or preservation.
    let corpus = include_str!("../../../docs/platform/structured-physics.tsv");
    assert_eq!(corpus.lines().count(), 8);
    let mut fields = BTreeMap::new();
    for name in "external loss available held funded".split_whitespace() {
        fields.insert(name.into(), Type::Number);
    }
    for name in "committed ledgerCommitted proposed wasTerminal terminal custodyChanged ownershipTransfer correctionCommitted consumed produced recorded open custodyRecorded edited deleted linked inverse"
        .split_whitespace()
    {
        fields.insert(name.into(), Type::Bool);
    }
    for name in ["ownerBefore", "ownerAfter"] {
        fields.insert(name.into(), Type::text());
    }
    for name in ["inputs", "outputs"] {
        fields.insert(name.into(), Type::List(Box::new(Type::Number)));
    }
    let env = ZenTypeEnv::from_artifact_set(&EntityDefinitions::default(), EnvOptions::default())
        .expect("env")
        .bind_input(fields)
        .expect("typed corpus inputs");
    for row in corpus.lines() {
        let (mut r, [expression, en, ar, condition]) = physics_requirement(row);
        assert!(r.norm.law.id != "core.history" || condition == "true");
        norn_checker::deontic::check_requirement(&r, &env).expect("closed corpus");
        let mut ids = Vec::new();
        for locale in ["en", "ar"] {
            let view = RequirementView {
                requirement: r.clone(),
                locale: locale.into(),
            };
            let slots = view.slots().expect("safety display");
            assert!(slots.iter().any(|s| s.text.contains(expression)));
            let activation = slots.get(1).expect("activation");
            assert!(activation.id.ends_with("/condition") && activation.text.contains(condition));
            let response = slots
                .iter()
                .find(|s| s.id.ends_with("/response"))
                .expect("response slot");
            let expected = if locale == "ar" { ar } else { en };
            assert!(response.text.contains(expected));
            assert!(slots.iter().all(|s| s.id.starts_with(&r.norm.law.id)));
            assert_eq!(
                view.direction().expect("declared direction"),
                if locale == "ar" { "rtl" } else { "ltr" }
            );
            ids.push(slots.iter().map(|s| s.id.clone()).collect::<Vec<_>>());
            let encoded = serde_json::to_string(&view).expect("view wire");
            let decoded: RequirementView = serde_json::from_str(&encoded).expect("view decode");
            assert_eq!(decoded, view);
        }
        assert_eq!(ids.first(), ids.get(1));
        r.norm.law.condition = Some(norn_ir::ZenExpression(
            "input.ownerBefore == 'x\u{2069}'".into(),
        ));
        norn_checker::deontic::check_requirement(&r, &env).expect("typed bidi literal");
        let mut view = RequirementView {
            requirement: r,
            locale: "ar".into(),
        };
        let slots = view.slots().expect("escaped controls");
        let activation = slots
            .iter()
            .find(|s| s.id.ends_with("/condition"))
            .expect("activation");
        assert!(activation.text.contains("\\u{2069}"));
        assert_eq!(activation.text.matches('\u{2069}').count(), 1);
        view.requirement.norm.law.modality = LawModality::Eventually {};
        assert_eq!(view.slots(), Err("law.validation.unsupported_temporal"));
    }
}

#[test]
#[allow(clippy::expect_used, reason = "locale conformance fixtures")]
fn wording_third_locale_is_data_only_and_unknown_locale_refuses() {
    use norn_ir::{deontic::RequirementWording, requirement_display::RequirementView};
    let mut r = requirement();
    let french: RequirementWording =
        serde_json::from_str(include_str!("../../../fixtures/wording/french.json"))
            .expect("complete French vocabulary");
    r.wording.0.extend(french.0);
    check_requirement(&r, &requirement_env())
        .expect("French admitted without language-specific code");
    let mut view = RequirementView {
        requirement: r.clone(),
        locale: "fr".into(),
    };
    let slots = view.slots().expect("French rendered");
    assert_eq!(slots.get(3).expect("grade").text, "doit");
    assert_eq!(slots.first().expect("scope").label, "Portée");
    assert_eq!(view.direction(), Ok("ltr"));
    assert_eq!(view.requirement.norm, r.norm);
    view.locale = "FR".into();
    assert_eq!(
        view.slots().expect("BCP 47 case-insensitive identity"),
        slots
    );
    view.locale = "fr-CA".into();
    assert_eq!(view.slots(), Err("law.wording.unknown_locale"));
    assert_eq!(view.direction(), Err("law.wording.unknown_locale"));
    // Direction is declared data, independently of the language tag.
    view.locale = "fr".into();
    view.requirement
        .wording
        .0
        .get_mut("fr")
        .expect("French")
        .direction = norn_ir::deontic::TextDirection::Rtl;
    assert_eq!(view.direction(), Ok("rtl"));
}

#[test]
#[allow(clippy::expect_used, reason = "locale refusal fixtures")]
fn wording_incomplete_locale_refuses_even_when_rendering_another_locale() {
    use norn_ir::{deontic::RequirementWording, requirement_display::RequirementView};
    let mut r = requirement();
    r.wording.0.get_mut("ar").expect("Arabic").response.clear();
    assert_eq!(
        check_requirement(&r, &requirement_env())
            .expect_err("incomplete Arabic")
            .code(),
        "law.wording.incomplete_locale"
    );
    let view = RequirementView {
        requirement: r,
        locale: "en".into(),
    };
    assert_eq!(view.slots(), Err("law.wording.incomplete_locale"));
    let wire: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/wording/locales.json"))
            .expect("fixture");
    for pointer in ["/ar", "/ar/labels", "/ar/terms"] {
        let keys: Vec<_> = wire
            .pointer(pointer)
            .expect("record")
            .as_object()
            .expect("record")
            .keys()
            .cloned()
            .collect();
        for key in keys {
            let mut missing = wire.clone();
            missing
                .pointer_mut(pointer)
                .expect("record")
                .as_object_mut()
                .expect("record")
                .remove(&key);
            let error = serde_json::from_value::<RequirementWording>(missing)
                .expect_err("missing required field");
            assert!(
                error.to_string().contains("law.wording.incomplete_locale"),
                "{pointer}/{key}: {error}"
            );
        }
    }
}

#[test]
#[allow(clippy::expect_used, reason = "locale boundary fixtures")]
fn wording_tags_duplicates_and_nonblank_text_are_strict() {
    use norn_ir::deontic::RequirementWording;
    let wire: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/wording/french.json"))
            .expect("fixture");
    let entry = wire.get("fr").expect("French");
    for tag in [
        "en_US",
        "",
        "en--US",
        "en-123456789",
        "fr-CA-CA",
        "de-CH-1901-1901",
        "en-u-ca-gregory-u-nu-latn",
        "en-x",
    ] {
        let text = serde_json::json!({tag: entry});
        assert!(
            serde_json::from_value::<RequirementWording>(text).is_err(),
            "{tag}"
        );
    }
    for tag in [
        "fr",
        "fr-CA",
        "zh-Hant-TW",
        "en-US-u-ca-gregory",
        "x-demo",
        "i-klingon",
    ] {
        assert!(
            serde_json::from_value::<RequirementWording>(serde_json::json!({tag: entry})).is_ok(),
            "{tag}"
        );
    }
    for (a, b) in [("fr", "fr"), ("fr", "FR")] {
        let text = format!("{{\"{a}\":{entry},\"{b}\":{entry}}}");
        assert!(
            serde_json::from_str::<RequirementWording>(&text)
                .expect_err("duplicate locale")
                .to_string()
                .contains("law.wording.duplicate_locale")
        );
    }
    for pointer in [
        "/fr/scope",
        "/fr/response",
        "/fr/labels/source",
        "/fr/terms/permission",
    ] {
        let mut blank = wire.clone();
        *blank.pointer_mut(pointer).expect("text") = serde_json::json!(" \t\n");
        assert!(
            serde_json::from_value::<RequirementWording>(blank)
                .expect_err("blank text")
                .to_string()
                .contains("law.wording.incomplete_locale")
        );
    }
}

proptest::proptest! {
    #[test]
    fn wording_locale_round_trip_preserves_semantics_and_rendering(text in "[^\\p{C}]{1,80}") {
        use norn_ir::requirement_display::RequirementView;
        let mut r = requirement();
        let original = r.norm.clone();
        if let Some(w) = r.wording.0.get_mut("en") { w.response = format!("response {text}"); }
        let view = RequirementView { requirement: r, locale: "en".into() };
        let encoded = serde_json::to_string(&view);
        proptest::prop_assert!(encoded.is_ok());
        if let Ok(encoded) = encoded {
            let decoded = serde_json::from_str::<RequirementView>(&encoded);
            proptest::prop_assert!(decoded.is_ok());
            if let Ok(decoded) = decoded {
                proptest::prop_assert_eq!(&decoded.requirement.norm, &original);
                proptest::prop_assert_eq!(view.slots(), decoded.slots());
            }
        }
    }
}

#[test]
fn native_order_preserves_explicit_defeat_and_own_exception() {
    use norn_checker::deontic::lower_declared_order;
    use norn_checker::norm_precedence::{ConstitutionLayer, check_norm_precedence};
    use std::collections::BTreeSet;
    let mut low = obligation().expect("fixture");
    low.law.modality = LawModality::Always {};
    low.law.timing = None;
    low.law.condition = Some(norn_ir::ZenExpression("true".into()));
    low.law.response = norn_ir::LawResponse::Predicate {
        expression: norn_ir::ZenExpression("true".into()),
    };
    let mut high = low.clone();
    high.law.id = "sales.block".into();
    high.source.pointer = "/rules/1".into();
    high.modality = DeonticModality::Prohibition;
    high.law.modality = LawModality::Never {};
    low.defeated_by.push(high.law.id.clone());
    let rules = [low.clone(), high.clone()];
    let grounded = lower_declared_order(&rules, &norn_expr::schema::Schema::Boolean)
        .expect("native declarations lower");
    assert_eq!(grounded.edges, vec![(1, 0)]);
    let layers = [ConstitutionLayer::Company; 2];
    assert!(
        check_norm_precedence(
            &grounded.norms,
            &grounded.origins,
            &layers,
            &grounded.edges,
            &BTreeSet::new(),
            grounded.contexts,
            1000
        )
        .is_ok()
    );
    low.defeated_by.clear();
    let tied = lower_declared_order(
        &[low.clone(), high.clone()],
        &norn_expr::schema::Schema::Boolean,
    )
    .expect("ties lower without resolution");
    assert!(
        check_norm_precedence(
            &tied.norms,
            &tied.origins,
            &layers,
            &tied.edges,
            &BTreeSet::new(),
            tied.contexts,
            1000
        )
        .is_err()
    );
    low.exceptions.push(norn_ir::deontic::RuleException {
        id: "explicit".into(),
        overrides: low.law.id.clone(),
        rationale: "explicit".into(),
        condition: norn_ir::ZenExpression("true".into()),
        source: low.source.clone(),
    });
    let excepted = lower_declared_order(&[low.clone(), high], &norn_expr::schema::Schema::Boolean)
        .expect("explicit exceptions lower");
    assert_eq!(excepted.norms[0].excepted, excepted.norms[0].applicable);
    assert_eq!(excepted.norms[1].excepted.len(), 0);
    low.defeated_by.push("missing".into());
    assert!(lower_declared_order(&[low], &norn_expr::schema::Schema::Boolean).is_err());
}

#[test]
fn native_order_refuses_unbounded_and_temporal_grounding() {
    use norn_checker::deontic::lower_declared_order;
    let mut rule = obligation().expect("fixture");
    assert!(lower_declared_order(&[rule.clone()], &norn_expr::schema::Schema::Boolean).is_err());
    rule.law.modality = LawModality::Always {};
    rule.law.timing = None;
    assert!(lower_declared_order(&[rule], &norn_expr::schema::Schema::Integer).is_err());
}

#[allow(clippy::expect_used, reason = "test fixture loader")]
fn p2p_core_base() -> Vec<norn_ir::ArtifactEnvelope> {
    let core =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/core/artifacts");
    let artifacts: Vec<norn_ir::ArtifactEnvelope> = [
        "Agent",
        "AgentRole",
        "Resource",
        "Commitment",
        "Hold",
        "EconomicEvent",
        "LedgerEffect",
        "Claim",
        "HoldableResource",
        "ValuedEvent",
        "ValuedLedgerEffect",
        "ReversibleEvent",
        "TimeInterval",
    ]
    .map(|i| format!("core.{i}.interface.json"))
    .into_iter()
    .chain(
        [
            "core.EconomicEvent.reversal_matches_original.law.json",
            "core.Hold.measure_matches_resource.law.json",
            "core.HoldableResource.open_holds_within_quantity.law.json",
            "core.ReversibleEvent.no_reversal_of_reversal.law.json",
            "core.ReversibleEvent.reversal_flag_requires_link.law.json",
            "core.ValuedEvent.effects_balance.law.json",
            "core.ValuedLedgerEffect.currency_matches_event.law.json",
            "core.value_types.entity.json",
            "std.value_types.entity.json",
            "core.units.json",
            "core.time.json",
        ]
        .map(str::to_owned),
    )
    .map(|name| {
        serde_json::from_str(&std::fs::read_to_string(core.join(name)).expect("core"))
            .expect("envelope")
    })
    .collect();
    artifacts
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "typed admission test fixture"
)]
fn admission_fixture() -> (serde_json::Value, DeonticRule, DeonticRule) {
    let mut wire: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("../../../fixtures/law-ir/entities.json"))
            .expect("fixture");
    let mut entity = wire.remove(0);
    entity["payload"]["objectType"] =
        json!({"name":"erpnext.SalesOrder","properties":[{"id":"paid","type":{"kind":"boolean"}}]});
    let mut low = obligation().expect("rule");
    low.law.modality = LawModality::Always {};
    low.law.timing = None;
    low.law.condition = None;
    low.law.subject = "erpnext.SalesOrder".into();
    low.law.scope.object_types = vec!["erpnext.SalesOrder".into()];
    low.law.response = norn_ir::LawResponse::Predicate {
        expression: norn_ir::ZenExpression("self.paid".into()),
    };
    low.source.artifact_id = "erpnext.SalesOrder.entity".into();
    low.source.pointer = "/payload/extensions/norn.normative~11.0.0/0".into();
    let mut high = low.clone();
    high.law.id = "sales.block".into();
    high.source.pointer = "/payload/extensions/norn.normative~11.0.0/1".into();
    high.modality = DeonticModality::Prohibition;
    high.law.modality = LawModality::Never {};
    (entity, low, high)
}

#[test]
fn ordinary_admission_runs_native_declared_order() {
    use norn_checker::{EntityArtifactSetContext, check_artifact_set};
    use std::collections::BTreeSet;
    let (entity, mut low, mut high) = admission_fixture();
    let registry = BTreeSet::new();
    let run = |rules: &[DeonticRule]| {
        let mut candidate = entity.clone();
        candidate["payload"]["extensions"] = json!({norn_checker::deontic::NORMATIVE_SLOT:rules});
        let artifact: norn_ir::ArtifactEnvelope =
            serde_json::from_value(candidate).expect("artifact");
        check_artifact_set(
            &[artifact],
            &EntityArtifactSetContext {
                registry: &registry,
                base: &[],
                tenant: None,
            },
        )
    };
    assert_eq!(run(&[]), [], "no declarations unchanged");
    let tie = run(&[low.clone(), high.clone()]);
    assert!(
        tie.iter()
            .any(|d| d.message.contains("sales.approve") && d.message.contains("sales.block")),
        "{tie:?}"
    );
    assert!(tie.iter().filter(|d| d.is_error()).all(|d| {
        d.message.contains("Canonical attempted/base SHA256:")
            && d.message.contains("candidate-only relaxation proposals")
            && d.message.contains("Query budget:")
    }));
    low.defeated_by.push(high.law.id.clone());
    assert_eq!(run(&[low.clone(), high.clone()]), []);
    high.defeated_by.push(low.law.id.clone());
    assert!(
        run(&[low.clone(), high.clone()])
            .iter()
            .any(norn_checker::Diagnostic::is_error)
    );
    high.defeated_by.clear();
    low.defeated_by.clear();
    low.exceptions.push(norn_ir::deontic::RuleException {
        id: "exempt".into(),
        overrides: low.law.id.clone(),
        rationale: "exempt".into(),
        condition: norn_ir::ZenExpression("true".into()),
        source: low.source.clone(),
    });
    assert_eq!(run(&[low.clone(), high.clone()]), []);
    let mut missing = low.clone();
    missing.defeated_by = vec!["missing".into()];
    assert!(
        run(&[missing])
            .iter()
            .any(norn_checker::Diagnostic::is_error)
    );
    let many: Vec<_> = (0..65).map(|_| low.clone()).collect();
    assert!(
        run(&many)
            .iter()
            .any(|d| d.code.as_str() == "consistency.diagnosis.unknown")
    );
}

#[test]
fn ordinary_admission_protects_base_and_refuses_cross_layer_wins() {
    use norn_checker::{EntityArtifactSetContext, check_artifact_set};
    use std::collections::BTreeSet;
    for scenario in ["protected", "higher-wins", "undeclared"] {
        let (entity, mut low, mut high) = admission_fixture();
        if scenario == "protected" {
            low.defeated_by.push(high.law.id.clone());
            low.exceptions.push(norn_ir::deontic::RuleException {
                id: "masked".into(),
                overrides: low.law.id.clone(),
                rationale: "masked".into(),
                condition: norn_ir::ZenExpression("true".into()),
                source: low.source.clone(),
            });
        } else if scenario == "higher-wins" {
            high.defeated_by.push(low.law.id.clone());
        }
        let mut installed = entity.clone();
        installed["payload"]["extensions"] = json!({norn_checker::deontic::NORMATIVE_SLOT:[low]});
        let base: norn_ir::ArtifactEnvelope = serde_json::from_value(installed).expect("base");
        let mut candidate = entity;
        candidate["artifactId"] = json!("candidate.entity");
        candidate["payload"]["objectType"]["name"] = json!("candidate.Subject");
        high.source.artifact_id = "candidate.entity".into();
        high.source.pointer = "/payload/extensions/norn.normative~11.0.0/0".into();
        candidate["dependencies"] = json!([{"artifactId":"erpnext.SalesOrder.entity","kind":"entity","version":"0.1.0","required":true}]);
        candidate["payload"]["extensions"] = json!({norn_checker::deontic::NORMATIVE_SLOT:[high]});
        let artifact = serde_json::from_value(candidate).expect("candidate");
        let findings = check_artifact_set(
            &[artifact],
            &EntityArtifactSetContext {
                registry: &BTreeSet::new(),
                base: &[base],
                tenant: None,
            },
        );
        assert!(
            findings
                .iter()
                .any(|d| d.code.as_str() == "consistency.normative.conflict"
                    && d.message.contains("sales.approve")
                    && d.message.contains("sales.block")),
            "{scenario}: {findings:?}"
        );
    }
}

#[test]
fn native_order_rejects_incomplete_law_identities() {
    use norn_checker::deontic::lower_declared_order;
    let mut rule = obligation().expect("fixture");
    rule.law.timing = None;
    rule.law.modality = LawModality::Always {};
    rule.law.condition = Some(norn_ir::ZenExpression("true".into()));
    rule.law.response = norn_ir::LawResponse::Predicate {
        expression: norn_ir::ZenExpression("true".into()),
    };
    assert!(lower_declared_order(&[rule.clone()], &norn_expr::schema::Schema::Boolean).is_ok());
    for slot in ["owner", "subject", "root", "types", "long"] {
        let mut broken = rule.clone();
        match slot {
            "long" => broken.law.id = "x".repeat(257),
            "owner" => broken.law.owner.clear(),
            "subject" => broken.law.subject.clear(),
            "root" => broken.law.scope.root = norn_ir::LawRoot::App(String::new()),
            _ => broken.law.scope.object_types.clear(),
        }
        assert!(lower_declared_order(&[broken], &norn_expr::schema::Schema::Boolean).is_err());
    }
}

#[test]
fn live_diagnosis_exhaustion_refuses_without_partial_repairs() {
    use norn_checker::{EntityArtifactSetContext, check_artifact_set};
    use std::collections::BTreeSet;
    let (mut entity, low, high) = admission_fixture();
    let rules: Vec<_> = (0..32)
        .map(|index| {
            let mut rule = if index % 2 == 0 {
                low.clone()
            } else {
                high.clone()
            };
            rule.law.id = format!("rule-{index}");
            rule.source.pointer = format!("/payload/extensions/norn.normative~11.0.0/{index}");
            rule
        })
        .collect();
    entity["payload"]["extensions"] = json!({norn_checker::deontic::NORMATIVE_SLOT:rules});
    let artifact = serde_json::from_value(entity).expect("candidate");
    let findings = check_artifact_set(
        &[artifact],
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &[],
            tenant: None,
        },
    );
    assert!(
        findings
            .iter()
            .any(|d| d.code.as_str() == "consistency.diagnosis.unknown"),
        "{findings:?}"
    );
    assert!(
        findings
            .iter()
            .all(|d| !d.message.contains("relaxation proposals"))
    );
}

#[test]
fn live_normative_unsupported_carriers_and_mixed_laws_refuse() {
    use norn_checker::{EntityArtifactSetContext, check_artifact_set};
    use std::collections::BTreeSet;
    for scenario in ["version", "carrier", "mixed"] {
        let (mut entity, low, _) = admission_fixture();
        let slot = if scenario == "version" {
            "norn.normative/2.0.0"
        } else {
            norn_checker::deontic::NORMATIVE_SLOT
        };
        entity["payload"]["extensions"] = json!({slot:[low]});
        if scenario == "carrier" {
            let object = entity["payload"]["objectType"].take();
            entity["payload"]
                .as_object_mut()
                .expect("payload")
                .remove("objectType");
            entity["payload"]["interface"] = object;
        }
        let laws: Vec<norn_ir::ArtifactEnvelope> =
            serde_json::from_str(include_str!("../../../fixtures/law-ir/laws.json")).expect("laws");
        let base = if scenario == "mixed" { &laws[..1] } else { &[] };
        let artifact = serde_json::from_value(entity).expect("candidate");
        let findings = check_artifact_set(
            &[artifact],
            &EntityArtifactSetContext {
                registry: &BTreeSet::new(),
                base,
                tenant: None,
            },
        );
        assert!(
            findings
                .iter()
                .any(|d| d.code.as_str() == "consistency.diagnosis.unknown"),
            "{scenario}: {findings:?}"
        );
    }
}

#[test]
fn live_diagnosis_pins_reproduce_and_change_with_attempted_source() {
    use norn_checker::{EntityArtifactSetContext, check_artifact_set};
    use std::collections::BTreeSet;
    let (mut entity, low, high) = admission_fixture();
    entity["payload"]["extensions"] = json!({norn_checker::deontic::NORMATIVE_SLOT:[low, high]});
    let run = |value| {
        let artifact = serde_json::from_value(value).expect("candidate");
        check_artifact_set(
            &[artifact],
            &EntityArtifactSetContext {
                registry: &BTreeSet::new(),
                base: &[],
                tenant: None,
            },
        )
        .into_iter()
        .map(|d| d.message)
        .collect::<Vec<_>>()
    };
    let original = run(entity.clone());
    assert_eq!(original, run(entity.clone()));
    assert!(
        original
            .iter()
            .all(|message| message.contains("profile SHA256:"))
    );
    entity["name"] = json!("edited");
    assert_ne!(original, run(entity));
}

#[test]
fn admitted_normative_resolution_survives_installation() {
    use norn_checker::{EntityArtifactSetContext, check_artifact_set};
    use std::collections::BTreeSet;
    let (mut entity, mut low, high) = admission_fixture();
    low.defeated_by.push(high.law.id.clone());
    entity["payload"]["extensions"] = json!({norn_checker::deontic::NORMATIVE_SLOT:[low,high]});
    let installed: norn_ir::ArtifactEnvelope = serde_json::from_value(entity).expect("installed");
    let registry = BTreeSet::new();
    assert_eq!(
        check_artifact_set(
            std::slice::from_ref(&installed),
            &EntityArtifactSetContext {
                registry: &registry,
                base: &[],
                tenant: None
            }
        ),
        []
    );
    assert_eq!(
        check_artifact_set(
            &[],
            &EntityArtifactSetContext {
                registry: &registry,
                base: std::slice::from_ref(&installed),
                tenant: None
            }
        ),
        []
    );
    let (mut unrelated, _, _) = admission_fixture();
    unrelated["artifactId"] = json!("unrelated.entity");
    unrelated["payload"]["objectType"]["name"] = json!("unrelated.Subject");
    let unrelated = serde_json::from_value(unrelated).expect("unrelated");
    assert_eq!(
        check_artifact_set(
            &[unrelated],
            &EntityArtifactSetContext {
                registry: &registry,
                base: std::slice::from_ref(&installed),
                tenant: None
            }
        ),
        []
    );
    // A candidate cannot redeclare the inherited law under its existing identity.
    let (_, mut replacement, high) = admission_fixture();
    replacement.defeated_by.push(high.law.id);
    let mut candidate = serde_json::to_value(&installed).expect("wire");
    candidate["artifactId"] = json!("candidate.entity");
    candidate["payload"]["objectType"]["name"] = json!("candidate.Subject");
    candidate["dependencies"] = json!([{
        "artifactId": installed.artifact_id,
        "version": installed.version,
        "kind": "entity",
        "required": true
    }]);
    replacement.source.artifact_id = "candidate.entity".into();
    let mut run = |replacement: &DeonticRule| {
        candidate["payload"]["extensions"] =
            json!({norn_checker::deontic::NORMATIVE_SLOT:[replacement]});
        check_artifact_set(
            &[serde_json::from_value(candidate.clone()).expect("candidate")],
            &EntityArtifactSetContext {
                registry: &registry,
                base: std::slice::from_ref(&installed),
                tenant: None,
            },
        )
    };
    let findings = run(&replacement);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].code.as_str(), "consistency.diagnosis.unknown");
    assert_eq!(
        findings[0]
            .message
            .split_once(" Canonical attempted/base SHA256:")
            .expect("diagnosis provenance")
            .0,
        "Normative admission refused: Expression(\"invalid normative source or binding\"). Limits: 64 declarations, 256 contexts, 8192 evaluations, 4096 diagnosis queries."
    );
    // Changing only the identity reaches conflict diagnosis instead of refusing lowering.
    replacement.law.id = "sales.candidate".into();
    let findings = run(&replacement);
    assert_ne!(findings, []);
    assert!(
        findings
            .iter()
            .all(|d| d.code.as_str() == "consistency.normative.conflict"),
        "{findings:?}"
    );
}

#[test]
fn all_four_normative_cores_retain_their_attribution() {
    use norn_checker::{EntityArtifactSetContext, check_artifact_set};
    use std::collections::BTreeSet;
    let (mut entity, low, high) = admission_fixture();
    let rules: Vec<_> = (0..4)
        .map(|index| {
            let mut rule = if index < 2 { low.clone() } else { high.clone() };
            rule.law.id = format!("rule-{index}");
            rule.source.pointer = format!("/payload/extensions/norn.normative~11.0.0/{index}");
            rule
        })
        .collect();
    entity["payload"]["extensions"] = json!({norn_checker::deontic::NORMATIVE_SLOT:rules});
    let artifact = serde_json::from_value(entity).expect("candidate");
    let findings = check_artifact_set(
        &[artifact],
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &[],
            tenant: None,
        },
    );
    for left in 0..2 {
        for right in 2..4 {
            let pair = format!("rule-{left}, rule-{right}");
            assert_eq!(
                findings
                    .iter()
                    .filter(|d| d.code.as_str() == "consistency.normative.conflict"
                        && d.message.contains(&pair))
                    .count(),
                2,
                "{findings:?}"
            );
        }
    }
}

#[test]
fn live_repairs_account_for_removed_transitive_priorities() {
    use norn_checker::{EntityArtifactSetContext, check_artifact_set};
    use std::collections::BTreeSet;
    let (mut entity, mut a, mut c) = admission_fixture();
    let mut b = a.clone();
    a.law.id = "A".into();
    b.law.id = "B".into();
    c.law.id = "C".into();
    a.defeated_by.clear();
    b.defeated_by = vec!["A".into(), "B".into()];
    c.defeated_by = vec!["B".into()];
    b.source.pointer = "/payload/extensions/norn.normative~11.0.0/1".into();
    c.source.pointer = "/payload/extensions/norn.normative~11.0.0/2".into();
    entity["payload"]["extensions"] = json!({norn_checker::deontic::NORMATIVE_SLOT:[a,b,c]});
    let artifact = serde_json::from_value(entity).expect("candidate");
    let findings = check_artifact_set(
        &[artifact],
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &[],
            tenant: None,
        },
    );
    assert!(
        !findings
            .iter()
            .any(|d| d.code.as_str() == "consistency.diagnosis.unknown"),
        "{findings:?}"
    );
    assert!(
        findings
            .iter()
            .any(|d| d.message.contains(r#"[["A", "B"], ["B", "C"]]"#)),
        "{findings:?}"
    );
}

#[test]
#[allow(clippy::expect_used, reason = "locale conformance fixtures")]
fn wording_pack_term_is_required_in_every_declared_locale_for_both_views() {
    use norn_ir::requirement_display::RequirementView;
    let mut r = requirement();
    r.norm.law.scope.root = norn_ir::LawRoot::Pack("toy.root".to_owned());
    for entry in r.wording.0.values_mut() {
        entry.terms.pack = Some("pack".to_owned());
    }
    for requested in ["en", "ar"] {
        let complete = RequirementView {
            requirement: r.clone(),
            locale: requested.to_owned(),
        };
        assert!(complete.slots().is_ok());
        assert!(complete.direction().is_ok());
        for incomplete in ["en", "ar"] {
            for value in [None, Some(" ".to_owned())] {
                let mut view = complete.clone();
                view.requirement
                    .wording
                    .0
                    .get_mut(incomplete)
                    .expect("declared locale")
                    .terms
                    .pack = value;
                assert_eq!(view.slots(), Err("law.wording.incomplete_locale"));
                assert_eq!(view.direction(), Err("law.wording.incomplete_locale"));
            }
        }
    }
}

#[test]
fn normative_subject_names_cannot_be_installed_twice() {
    use norn_checker::{EntityArtifactSetContext, check_artifact_set};
    use std::collections::BTreeSet;
    let (entity, _, _) = admission_fixture();
    let mut other = entity.clone();
    other["artifactId"] = json!("other.entity");
    let installed = serde_json::from_value(entity).expect("installed");
    let candidate = serde_json::from_value(other).expect("candidate");
    let findings = check_artifact_set(
        &[candidate],
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &[installed],
            tenant: None,
        },
    );
    assert!(
        findings
            .iter()
            .any(|d| d.code.as_str() == "object_type.validation.shadows_base"),
        "{findings:?}"
    );
}

/// An admissible LAW-WITHIN-1 requirement: paid within 30 days of `post`.
#[allow(clippy::expect_used, reason = "test-only LAW-WITHIN-1 fixture")]
fn within_requirement() -> norn_ir::deontic::StructuredRequirement {
    use norn_ir::deontic::{RequirementTiming, RetriggerPolicy, WithinTiming};
    let mut r = requirement();
    r.norm.law.modality = LawModality::Eventually {};
    r.norm.law.timing = Some(norn_ir::LawTiming::Within {
        millis: "2592000000".into(),
    });
    r.norm.law.condition = None;
    r.norm.law.response = norn_ir::LawResponse::Predicate {
        expression: norn_ir::ZenExpression("input.active".into()),
    };
    r.timing = RequirementTiming::Within(WithinTiming {
        trigger: "post".into(),
        retrigger: RetriggerPolicy::KeepFirst,
        cancel: Some(norn_ir::ZenExpression("input.quantity < 0".into())),
        accountable: "receivables".into(),
        calendar: None,
    });
    for w in r.wording.0.values_mut() {
        w.terms.within = Some("within".into());
    }
    r
}

/// Replace the `within` window with raw decimal text.
fn set_millis(r: &mut norn_ir::deontic::StructuredRequirement, millis: &str) {
    r.norm.law.timing = Some(norn_ir::LawTiming::Within {
        millis: millis.into(),
    });
}

/// LAW-WITHIN-1 admits its exact shape, round-trips and renders the window.
#[test]
fn within_admits_only_an_untimed_free_obligation_to_eventually_respond() {
    use norn_checker::deontic::RequirementRefusal as R;
    use norn_ir::deontic::StructuredRequirement;
    let env = requirement_env();
    let ok = within_requirement();
    check_requirement(&ok, &env).expect("structural within obligation");
    let wire = serde_json::to_value(&ok).expect("wire");
    assert_eq!(wire["timing"]["within"]["retrigger"], "keep_first");
    let decoded: StructuredRequirement = serde_json::from_value(wire).expect("typed");
    assert_eq!(decoded, ok);
    let view = norn_ir::requirement_display::RequirementView {
        requirement: ok,
        locale: "en".into(),
    };
    let rendered = norn_checker::deontic::render_requirement(&view)
        .expect("rendered")
        .remove(4)
        .text;
    assert!(rendered.contains("2592000000 ms; post"), "{rendered}");
    let mut missing = within_requirement();
    if let Some(w) = missing.wording.0.values_mut().last() {
        w.terms.within = None;
    }
    assert_eq!(
        check_requirement(&missing, &env),
        Err(R::Wording("law.wording.incomplete_locale"))
    );
    let view = norn_ir::requirement_display::RequirementView {
        requirement: missing,
        locale: "en".into(),
    };
    assert_eq!(
        norn_checker::deontic::render_requirement(&view).err(),
        Some("law.wording.incomplete_locale")
    );
    // Lowering never drops the activation policy; theorem lowering stays closed.
    let ok = within_requirement();
    assert_eq!(
        norn_checker::deontic::lower_requirement(&ok),
        Err(LawLoweringRefusal::ActivationTiming)
    );
    assert_eq!(
        norn_checker::deontic::lower_theorem_candidate(&ok.norm),
        Err(LawLoweringRefusal::UnsupportedProofFragment)
    );
}

type WithinCase = (
    fn(&mut norn_ir::deontic::StructuredRequirement),
    norn_checker::deontic::RequirementRefusal,
);

/// Every variation of the LAW-WITHIN-1 shape refuses with a typed reason.
#[allow(clippy::too_many_lines, reason = "one table row per refusal case")]
#[test]
fn within_refuses_every_variation_with_a_typed_reason() {
    use norn_checker::deontic::RequirementRefusal as R;
    use norn_ir::deontic::{CalendarPin, RequirementTiming};
    let env = requirement_env();
    let cases: [WithinCase; 22] = [
        (
            |r| set_millis(r, &((1u64 << 63) + 1).to_string()),
            R::InvalidDuration,
        ),
        (|r| set_millis(r, &u64::MAX.to_string()), R::InvalidDuration),
        (
            |r| r.norm.modality = DeonticModality::Prohibition,
            R::ModalityMismatch,
        ),
        (
            |r| {
                r.norm.exceptions.push(norn_ir::deontic::RuleException {
                    id: "waived".into(),
                    overrides: r.norm.law.id.clone(),
                    rationale: "waived".into(),
                    condition: norn_ir::ZenExpression("input.active".into()),
                    source: r.norm.source.clone(),
                });
            },
            R::UnsupportedActivation,
        ),
        (
            |r| {
                r.norm
                    .law
                    .scope
                    .lifecycle_states
                    .push(norn_ir::LawStateScope {
                        object_type: r.norm.law.subject.clone(),
                        property: "status".into(),
                        states: vec!["posted".into()],
                    });
            },
            R::UnsupportedActivation,
        ),
        (
            |r| r.norm.law.scope.commitments.push("billing".into()),
            R::UnsupportedActivation,
        ),
        (
            |r| {
                r.norm.law.response = norn_ir::LawResponse::Action {
                    artifact_id: "pay".into(),
                }
            },
            R::UnsupportedResponse,
        ),
        (
            |r| {
                r.norm.law.response = norn_ir::LawResponse::Transition {
                    object_type: "t".into(),
                    property: "status".into(),
                    transition_id: "pay".into(),
                }
            },
            R::UnsupportedResponse,
        ),
        (|r| set_millis(r, "0"), R::InvalidDuration),
        (|r| set_millis(r, "030"), R::InvalidDuration),
        (
            |r| set_millis(r, "18446744073709551616"),
            R::InvalidDuration,
        ),
        (
            |r| r.norm.modality = DeonticModality::Permission,
            R::ModalityMismatch,
        ),
        (|r| r.norm.law.timing = None, R::UnsupportedTiming),
        (
            |r| r.norm.law.modality = LawModality::Always {},
            R::UnsupportedTiming,
        ),
        (
            |r| r.timing = RequirementTiming::SameCommit,
            R::UnsupportedTiming,
        ),
        (
            |r| r.norm.law.condition = Some(norn_ir::ZenExpression("input.active".into())),
            R::UnsupportedActivation,
        ),
        (
            |r| r.norm.defeated_by.push("other".into()),
            R::UnsupportedActivation,
        ),
        (
            |r| {
                r.norm.law.response = norn_ir::LawResponse::Invariant {
                    object_type: "t".into(),
                    invariant_id: "i".into(),
                }
            },
            R::UnsupportedResponse,
        ),
        (
            |r| {
                if let RequirementTiming::Within(w) = &mut r.timing {
                    w.calendar = Some(CalendarPin {
                        id: "c".into(),
                        version: "1".into(),
                    });
                }
            },
            R::UnsupportedCalendar,
        ),
        (
            |r| {
                if let RequirementTiming::Within(w) = &mut r.timing {
                    w.trigger = " ".into();
                }
            },
            R::InvalidBinding,
        ),
        (
            |r| {
                if let RequirementTiming::Within(w) = &mut r.timing {
                    w.accountable = String::new();
                }
            },
            R::InvalidBinding,
        ),
        (
            |r| {
                if let RequirementTiming::Within(w) = &mut r.timing {
                    w.cancel = Some(norn_ir::ZenExpression("input.quantity".into()));
                }
            },
            R::PredicateType,
        ),
    ];
    // The cap itself is admitted: 2^63 − 1 + 2^63 = u64::MAX never overflows.
    let mut boundary = within_requirement();
    set_millis(
        &mut boundary,
        &norn_checker::deontic::MAX_WITHIN_MILLIS.to_string(),
    );
    check_requirement(&boundary, &env).expect("largest admitted window");
    assert!(norn_checker::deontic::lower_requirement(&requirement()).is_ok());
    for (index, (mutate, refusal)) in cases.into_iter().enumerate() {
        let mut r = within_requirement();
        mutate(&mut r);
        assert_eq!(check_requirement(&r, &env), Err(refusal), "case {index}");
    }
}

/// Activation identity is a canonical digest of the whole key, and recorded
/// events decode strictly.
#[test]
fn activation_identity_is_canonical_and_events_are_closed() {
    use norn_ir::deontic::{ActivationEvent, ActivationKey};
    let key = ActivationKey {
        law_id: "a:b".into(),
        law_digest: "0".repeat(64),
        origin: "billing.app".into(),
        subject_id: "c".into(),
        trigger_seq: 7,
    };
    let id = key.id().expect("canonical");
    assert_eq!((id.len(), key.id().expect("canonical")), (64, id.clone()));
    // Moving a separator between fields must change the identity.
    let shifted = ActivationKey {
        law_id: "a".into(),
        subject_id: "b:c".into(),
        ..key.clone()
    };
    let other_origin = ActivationKey {
        origin: "other.app".into(),
        ..key
    };
    for other in [shifted, other_origin] {
        assert_ne!(other.id().expect("canonical"), id);
    }
    let event = json!({"kind":"retrigger_ignored","activationId":id,"atSeq":8});
    assert!(serde_json::from_value::<ActivationEvent>(event.clone()).is_ok());
    let mut extra = event;
    extra["silentPass"] = json!(true);
    assert!(serde_json::from_value::<ActivationEvent>(extra).is_err());
}

#[allow(clippy::expect_used, reason = "test-only typed exception fixture")]
fn law_exception(id: &str, overrides: &str, condition: &str) -> norn_ir::LawException {
    serde_json::from_value(json!({
        "id": id, "overrides": overrides, "condition": condition,
        "rationale": format!("{id} is exempt"),
        "source": {"artifactId": "sales.rules", "pointer": "/rules/0/law/exceptions"}
    }))
    .expect("exception")
}

#[test]
fn exceptions_have_one_home_on_a_rule_or_its_law() {
    use norn_checker::deontic::{RequirementRefusal as R, check_requirement, exception_home};
    use norn_checker::law_exceptions::{ExceptionTreeRefusal, codes};
    // R4: a law-level tree is still defeasible for whole-law lowering.
    let mut rule = obligation().expect("fixture");
    rule.law.exceptions.push(law_exception(
        "emergency",
        "sales.approve",
        "self.emergency == true",
    ));
    assert_eq!(
        lower_deontic_law(&rule),
        Err(LawLoweringRefusal::Defeasible)
    );
    assert_eq!(exception_home(&rule), Some(rule.law.exceptions.as_slice()));
    rule.exceptions.push(law_exception(
        "emergency",
        "sales.approve",
        "self.emergency == true",
    ));
    assert_eq!(
        lower_deontic_law(&rule),
        Err(LawLoweringRefusal::ExceptionHome)
    );
    assert_eq!(exception_home(&rule), None);

    let mut r = requirement();
    let law_id = r.norm.law.id.clone();
    r.norm
        .law
        .exceptions
        .push(law_exception("idle", &law_id, "input.active == false"));
    assert_eq!(check_requirement(&r, &requirement_env()), Ok(()));
    r.norm
        .exceptions
        .push(law_exception("idle", &law_id, "input.active == false"));
    let refusal = check_requirement(&r, &requirement_env()).expect_err("two homes");
    assert_eq!(refusal, R::ExceptionHome);
    assert_eq!(refusal.code(), codes::TWO_HOMES);
    let view = norn_ir::requirement_display::RequirementView {
        requirement: r.clone(),
        locale: "ar".into(),
    };
    assert!(view.slots().is_err());
    r.norm.exceptions.clear();
    // An invariant identity is unconditional: no exception may lift it, from
    // either home, exactly as law admission refuses it.
    let mut invariant = r.clone();
    invariant.norm.law.response = norn_ir::LawResponse::Invariant {
        object_type: "example.Type".into(),
        invariant_id: "nonnegative".into(),
    };
    let refusal = check_requirement(&invariant, &requirement_env()).expect_err("invariant");
    assert_eq!(refusal, R::ExceptionResponse);
    assert_eq!(refusal.code(), codes::UNSUPPORTED_RESPONSE);
    invariant.norm.exceptions = std::mem::take(&mut invariant.norm.law.exceptions);
    assert_eq!(
        check_requirement(&invariant, &requirement_env()),
        Err(R::ExceptionResponse)
    );
    invariant.norm.exceptions.clear();
    assert_eq!(check_requirement(&invariant, &requirement_env()), Ok(()));
    r.norm.law.exceptions[0].overrides = "missing".into();
    let refusal = check_requirement(&r, &requirement_env()).expect_err("dangling");
    assert_eq!(
        refusal,
        R::ExceptionTree(ExceptionTreeRefusal::DanglingOverride(0))
    );
    assert_eq!(refusal.code(), codes::DANGLING_OVERRIDE);
    r.norm.law.exceptions[0].overrides = law_id;
    r.norm.law.exceptions[0].condition = norn_ir::ZenExpression("input.quantity".into());
    assert_eq!(
        check_requirement(&r, &requirement_env()),
        Err(R::PredicateType)
    );
}

#[test]
fn native_order_folds_a_law_exception_tree() {
    use norn_checker::deontic::lower_declared_order;
    let mut low = obligation().expect("fixture");
    low.law.modality = LawModality::Always {};
    low.law.timing = None;
    low.law.condition = None;
    low.law.response = norn_ir::LawResponse::Predicate {
        expression: norn_ir::ZenExpression("true".into()),
    };
    let id = low.law.id.clone();
    low.law.exceptions = vec![
        law_exception("a", &id, "true"),
        law_exception("b", &id, "true"),
    ];
    let both = lower_declared_order(&[low.clone()], &norn_expr::schema::Schema::Boolean)
        .expect("overlapping siblings lower");
    assert_eq!(both.norms[0].excepted, both.norms[0].applicable);
    // A matching child removes only its own parent; the sibling still lifts.
    low.law.exceptions.push(law_exception("not_a", "a", "true"));
    let sibling = lower_declared_order(&[low.clone()], &norn_expr::schema::Schema::Boolean)
        .expect("nested tree lowers");
    assert_eq!(sibling.norms[0].excepted, sibling.norms[0].applicable);
    // Without the sibling the child re-enables the law everywhere.
    low.law.exceptions.remove(1);
    let reenabled = lower_declared_order(&[low.clone()], &norn_expr::schema::Schema::Boolean)
        .expect("nested tree lowers");
    assert_eq!(reenabled.norms[0].excepted.len(), 0);
    assert_ne!(reenabled.norms[0].applicable.len(), 0);
    // A malformed tree or two homes never ground.
    let mut dangling = low.clone();
    dangling.law.exceptions[1].overrides = "missing".into();
    assert!(lower_declared_order(&[dangling], &norn_expr::schema::Schema::Boolean).is_err());
    let mut two = low.clone();
    two.exceptions.push(law_exception("c", &id, "true"));
    assert!(lower_declared_order(&[two], &norn_expr::schema::Schema::Boolean).is_err());
    // A non-Boolean condition anywhere in the tree refuses, even under a
    // parent that does not match.
    low.law.exceptions[0].condition = norn_ir::ZenExpression("false".into());
    low.law.exceptions[1].condition = norn_ir::ZenExpression("1".into());
    assert!(lower_declared_order(&[low], &norn_expr::schema::Schema::Boolean).is_err());
}

#[test]
fn layer_protection_reads_law_exception_trees_in_both_directions() {
    use norn_checker::{EntityArtifactSetContext, check_artifact_set};
    use std::collections::BTreeSet;
    // R1: only declared exceptions narrow a rule; a clash between layers is
    // refused whichever layer is higher, and an exception that a child
    // re-enables does not narrow anything.
    for (exempt_base, reenabled) in [(false, false), (false, true), (true, false), (true, true)] {
        let (entity, mut low, mut high) = admission_fixture();
        let narrowed = if exempt_base { &mut low } else { &mut high };
        let id = narrowed.law.id.clone();
        narrowed
            .law
            .exceptions
            .push(law_exception("narrow", &id, "true"));
        if reenabled {
            narrowed
                .law
                .exceptions
                .push(law_exception("unless_paid", "narrow", "self.paid"));
            narrowed.law.exceptions.push(law_exception(
                "unless_unpaid",
                "narrow",
                "self.paid == false",
            ));
        }
        let mut installed = entity.clone();
        installed["payload"]["extensions"] = json!({norn_checker::deontic::NORMATIVE_SLOT:[low]});
        let base: norn_ir::ArtifactEnvelope = serde_json::from_value(installed).expect("base");
        let mut candidate = entity;
        candidate["artifactId"] = json!("candidate.entity");
        candidate["payload"]["objectType"]["name"] = json!("candidate.Subject");
        high.source.artifact_id = "candidate.entity".into();
        high.source.pointer = "/payload/extensions/norn.normative~11.0.0/0".into();
        candidate["dependencies"] = json!([{"artifactId":"erpnext.SalesOrder.entity","kind":"entity","version":"0.1.0","required":true}]);
        candidate["payload"]["extensions"] = json!({norn_checker::deontic::NORMATIVE_SLOT:[high]});
        let artifact = serde_json::from_value(candidate).expect("candidate");
        let findings = check_artifact_set(
            &[artifact],
            &EntityArtifactSetContext {
                registry: &BTreeSet::new(),
                base: &[base],
                tenant: None,
            },
        );
        // Every error is the expected conflict, and one appears exactly when
        // the child re-enables the base rule; informational notes may remain.
        let errors: Vec<_> = findings.iter().filter(|d| d.is_error()).collect();
        assert!(
            errors
                .iter()
                .all(|d| d.code.as_str() == "consistency.normative.conflict"),
            "base exempt {exempt_base}, re-enabled {reenabled}: {findings:?}"
        );
        assert_eq!(
            !errors.is_empty(),
            reenabled,
            "base exempt {exempt_base}, re-enabled {reenabled}: {findings:?}"
        );
    }
}

#[test]
fn ordinary_admission_upgrades_flat_legacy_exceptions() {
    // A rule stored before exception trees carries `{ id, condition, source }`
    // exceptions. They still admit, with the same meaning: each lifts its rule.
    use norn_checker::{EntityArtifactSetContext, check_artifact_set};
    use std::collections::BTreeSet;
    let (entity, low, high) = admission_fixture();
    let registry = BTreeSet::new();
    let run = |rules: serde_json::Value| {
        let mut candidate = entity.clone();
        candidate["payload"]["extensions"] = json!({norn_checker::deontic::NORMATIVE_SLOT:rules});
        let artifact: norn_ir::ArtifactEnvelope =
            serde_json::from_value(candidate).expect("artifact");
        check_artifact_set(
            &[artifact],
            &EntityArtifactSetContext {
                registry: &registry,
                base: &[],
                tenant: None,
            },
        )
    };
    let legacy = |condition: &str| {
        let mut rules = json!([low.clone(), high.clone()]);
        rules[0]["exceptions"] = json!([{
            "id": "exempt", "condition": condition, "source": low.source.clone()
        }]);
        rules
    };
    // Lifted everywhere: no clash, exactly as the tree form with the law as parent.
    assert_eq!(run(legacy("true")), []);
    // Never lifted: the clash stays.
    assert!(
        run(legacy("false"))
            .iter()
            .any(norn_checker::Diagnostic::is_error)
    );
    // A partial new shape is not upgraded and refuses.
    let mut partial = legacy("true");
    partial[0]["exceptions"][0]["overrides"] = json!(low.law.id.clone());
    assert!(run(partial).iter().any(norn_checker::Diagnostic::is_error));
}

#[test]
fn installed_flat_legacy_exceptions_admit_through_the_base_decode() {
    // An installed (base) `norn.normative/1.0.0` rule stored with flat
    // `{ id, condition, source }` exceptions still decodes during artifact-set
    // admission, and admits exactly like the same rule in tree form.
    use norn_checker::{EntityArtifactSetContext, check_artifact_set};
    use std::collections::BTreeSet;
    let codes = |base_rule: serde_json::Value| {
        let (entity, _low, mut high) = admission_fixture();
        let mut installed = entity.clone();
        installed["payload"]["extensions"] =
            json!({norn_checker::deontic::NORMATIVE_SLOT:[base_rule]});
        let base: norn_ir::ArtifactEnvelope = serde_json::from_value(installed).expect("base");
        let mut candidate = entity;
        candidate["artifactId"] = json!("candidate.entity");
        candidate["payload"]["objectType"]["name"] = json!("candidate.Subject");
        high.source.artifact_id = "candidate.entity".into();
        high.source.pointer = "/payload/extensions/norn.normative~11.0.0/0".into();
        candidate["dependencies"] = json!([{"artifactId":"erpnext.SalesOrder.entity","kind":"entity","version":"0.1.0","required":true}]);
        candidate["payload"]["extensions"] = json!({norn_checker::deontic::NORMATIVE_SLOT:[high]});
        let artifact = serde_json::from_value(candidate).expect("candidate");
        let findings = check_artifact_set(
            &[artifact],
            &EntityArtifactSetContext {
                registry: &BTreeSet::new(),
                base: &[base],
                tenant: None,
            },
        );
        let refused = findings
            .iter()
            .any(|d| d.message.contains("Normative admission refused"));
        let mut found: Vec<String> = findings
            .iter()
            .map(|d| d.code.as_str().to_owned())
            .collect();
        found.sort();
        (refused, found)
    };
    let (_entity, low, _high) = admission_fixture();
    for condition in ["true", "false"] {
        let mut flat = serde_json::to_value(&low).expect("rule");
        flat["exceptions"] =
            json!([{"id": "exempt", "condition": condition, "source": low.source.clone()}]);
        let mut tree = flat.clone();
        tree["exceptions"][0]["overrides"] = json!(low.law.id.clone());
        tree["exceptions"][0]["rationale"] =
            json!(norn_checker::deontic::LEGACY_EXCEPTION_RATIONALE);
        let (refused, legacy) = codes(flat);
        assert!(!refused, "{condition}: the flat base rule must decode");
        assert_eq!(
            legacy,
            codes(tree).1,
            "{condition}: same meaning as the tree form"
        );
    }
    // A partly upgraded base exception is not guessed at: decoding refuses.
    let mut partial = serde_json::to_value(&low).expect("rule");
    partial["exceptions"] = json!([{
        "id": "exempt", "condition": "true", "source": low.source,
        "overrides": low.law.id
    }]);
    assert!(codes(partial).0);
}

#[test]
fn a_defeasible_within_is_admitted_only_with_a_cancellation_proof() {
    use norn_checker::deontic::{
        DefeasibleWithinRefusal, RequirementRefusal as R, check_defeasible_requirement,
    };
    let env = requirement_env();
    let mut defeasible = within_requirement();
    let law_id = defeasible.norm.law.id.clone();
    defeasible
        .norm
        .law
        .exceptions
        .push(law_exception("exempt", &law_id, "input.active"));
    // Reading B is still the law without a proof.
    assert_eq!(
        check_requirement(&defeasible, &env),
        Err(R::UnsupportedActivation)
    );
    let chart = |pay: bool| -> norn_ir::Lifecycle {
        let mut transitions = vec![
            json!({"id": "post", "from": ["draft"], "to": "posted"}),
            json!({"id": "write_off", "from": ["posted"], "to": "written_off"}),
        ];
        if pay {
            transitions.push(json!({"id": "pay", "from": ["posted"], "to": "paid"}));
        }
        serde_json::from_value(json!({
            "property": "status", "initial": ["draft"], "terminal": ["paid", "written_off"],
            "endings": [
                {"state": "paid", "outcome": "completed"},
                {"state": "written_off", "outcome": "cancelled"}
            ],
            "transitions": transitions
        }))
        .expect("lifecycle")
    };
    let states: Vec<String> = ["draft", "posted", "paid", "written_off"]
        .map(str::to_owned)
        .to_vec();
    check_defeasible_requirement(&defeasible, &env, &chart(true), &states)
        .expect("posted can still be paid");
    let refused = check_defeasible_requirement(&defeasible, &env, &chart(false), &states)
        .expect_err("posted can only be written off");
    assert_eq!(refused.code(), "lifecycle.soundness.cancellation_dead_end");
    let DefeasibleWithinRefusal::CancellationDeadEnd(failure) = refused else {
        panic!("a cancellation refusal");
    };
    assert_eq!(failure.states, ["posted"]);
    assert_eq!(failure.unreachable, ["posted"]);
    // The proof relaxes only the exception: a condition or defeat edge still refuses.
    let mut conditioned = defeasible.clone();
    conditioned.norm.law.condition = Some(norn_ir::ZenExpression("input.active".into()));
    assert_eq!(
        check_defeasible_requirement(&conditioned, &env, &chart(true), &states),
        Err(DefeasibleWithinRefusal::Requirement(
            R::UnsupportedActivation
        ))
    );
    // The trigger must be a transition of the subject's lifecycle.
    let mut unbound = defeasible.clone();
    if let norn_ir::deontic::RequirementTiming::Within(within) = &mut unbound.timing {
        within.trigger = "settle".into();
    }
    assert_eq!(
        check_defeasible_requirement(&unbound, &env, &chart(true), &states),
        Err(DefeasibleWithinRefusal::Requirement(R::InvalidBinding))
    );
    check_defeasible_requirement(&within_requirement(), &env, &chart(false), &states)
        .expect("no exception, no proof needed");
}

fn p2p_entity(
    name: &str,
    object: &serde_json::Value,
    base: &[norn_ir::ArtifactEnvelope],
    pins: &[&str],
) -> serde_json::Value {
    let dependencies: Vec<_> = base
        .iter()
        .filter(|a| a.kind() == norn_ir::ArtifactKind::Entity)
        .map(|a| (a.artifact_id.as_str(), a.version.as_str()))
        .chain(pins.iter().map(|id| (*id, "0.1.0")))
        .map(|(id, version)| json!({"artifactId": id, "version": version, "kind": "entity", "required": true}))
        .collect();
    let (suffix, key) = if object.get("role").is_some() {
        ("interface", "interface")
    } else {
        ("entity", "objectType")
    };
    json!({"irVersion": "0.1", "artifactId": format!("{name}.{suffix}"), "kind": "entity", "namespace": "p2p",
        "name": name, "version": "0.1.0", "lifecycle": "active", "scope": {}, "dependencies": dependencies,
        "provenance": {"source": "authoring_sdk"}, "payload": {"entityVersion": "2.0", key: object.clone()}})
}

fn p2p_norm(id: &str, index: usize, modality: &str, condition: &str) -> serde_json::Value {
    let source = |i: usize| json!({"artifactId": "p2p.VendorInvoice.entity", "pointer": format!("/payload/extensions/norn.normative~11.0.0/{i}")});
    json!({
        "law": {"lawVersion": "0.1", "id": id, "owner": "p2p", "severity": "error", "rationale": "invoice-approval-1",
            "provenance": {"source": "authoring_sdk"}, "subject": "p2p.VendorInvoice", "condition": condition,
            "scope": {"root": {"kind": "company", "id": "acme"}, "objectTypes": ["p2p.VendorInvoice"]},
            "modality": {"kind": if modality == "prohibition" { "never" } else { "always" }},
            "response": {"kind": "predicate", "expression": "self.status == 'approved'"}},
        "modality": modality, "authorityId": "p2p.policy", "authorityVersion": "2026-12-01", "source": source(index),
        "exceptions": if modality == "prohibition" { json!([{"id": "authorized_prepayment", "overrides": id,
            "rationale": "prepayment agreement", "condition": "self.prepayment_authorized == true", "source": source(index)}]) } else { json!([]) }
    })
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test fixture builder"
)]
fn p2p_set(
    rules: &serde_json::Value,
    extra: Vec<serde_json::Value>,
) -> Vec<norn_checker::Diagnostic> {
    use norn_checker::{EntityArtifactSetContext, check_artifact_set};
    let base = p2p_core_base();
    let one = |target: &str| json!({"target": target, "cardinality": {"to": "one", "from": "many", "required": true}});
    let link = |id: &str, target: &str| {
        let mut l = one(target);
        l["id"] = json!(id);
        l
    };
    let prop = |id: &str, ty: serde_json::Value| json!({"id": id, "type": ty});
    let r#ref = |name: &str| json!({"kind": "ref", "name": name});
    let enumeration = |values: &[&str]| json!({"kind": "enum", "values": values.iter().map(|v| json!({"value": v})).collect::<Vec<_>>()});
    let party = p2p_entity(
        "p2p.Party",
        &json!({"name": "p2p.Party", "implements": ["core.Agent"], "properties": [
        prop("display_name", r#ref("core.display_name")), prop("kind", enumeration(&["person", "organization", "system"]))]}),
        &base,
        &[],
    );
    let mut unit = prop("unit", r#ref("ucum.unit_code"));
    unit["constraints"] = json!({"nullable": true});
    let mut currency = prop("currency", r#ref("core.code"));
    currency["constraints"] = json!({"nullable": true});
    let mut resource = link("resource", "core.Resource");
    resource["cardinality"]["required"] = json!(false);
    let order_line = p2p_entity(
        "p2p.OrderLine",
        &json!({"name": "p2p.OrderLine", "implements": ["core.Commitment"], "properties": [
        prop("status", enumeration(&["requested", "promised", "fulfilled", "cancelled", "breached"])),
        prop("due_at", r#ref("iso8601.timestamp")), prop("quantity", r#ref("core.quantity")), unit, currency],
        "links": [link("provider", "p2p.Party"), link("receiver", "p2p.Party"), resource]}),
        &base,
        &[],
    );
    let mut arises_from = link("arises_from", "p2p.OrderLine");
    arises_from["inverse"] = json!("invoices");
    let billable = p2p_entity(
        "p2p.Billable",
        &json!({"name": "p2p.Billable", "role": "thing"}),
        &base,
        &[],
    );
    let mut invoice = p2p_entity(
        "p2p.VendorInvoice",
        &json!({"name": "p2p.VendorInvoice", "implements": ["core.Claim", "p2p.Billable"],
        "properties": [prop("amount", r#ref("core.money_amount")), prop("currency", r#ref("core.code")),
            prop("due_date", r#ref("iso8601.date")), prop("invoice_ref", json!({"kind": "text"})),
            prop("quantity_gap", json!({"kind": "integer"})), prop("status", enumeration(&["submitted", "matched", "approved", "prepaid"])),
            prop("receipt_matched", json!({"kind": "boolean"})), prop("prepayment_authorized", json!({"kind": "boolean"}))],
        "links": [arises_from, link("debtor", "p2p.Party"), link("creditor", "p2p.Party")],
        "lifecycles": [{"property": "status", "initial": ["submitted"], "terminal": ["approved", "prepaid"], "transitions": [
            {"id": "match", "from": ["submitted"], "to": "matched"}, {"id": "approve", "from": ["matched", "submitted"], "to": "approved"},
            {"id": "approve_prepayment", "from": ["submitted"], "to": "prepaid"}]}]}),
        &base,
        &[
            "p2p.Party.entity",
            "p2p.OrderLine.entity",
            "p2p.Billable.interface",
        ],
    );
    invoice["payload"]["extensions"] = json!({
        "norn.path-equations/1.0.0": [{"id": "line_buyer", "left": ["debtor"], "right": ["arises_from", "receiver"]}],
        norn_checker::deontic::NORMATIVE_SLOT: rules});
    let candidates: Vec<norn_ir::ArtifactEnvelope> = [party, order_line, billable, invoice]
        .into_iter()
        .chain(extra)
        .map(|value| serde_json::from_value(value).expect("artifact"))
        .collect();
    check_artifact_set(
        &candidates,
        &EntityArtifactSetContext {
            registry: &std::collections::BTreeSet::new(),
            base: &base,
            tenant: None,
        },
    )
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test fixture builder"
)]
fn p2p_reaching_law(subject: &str, response: serde_json::Value) -> serde_json::Value {
    let mut law: serde_json::Value = serde_json::from_str(include_str!(
        "../../../registry/core/artifacts/core.ReversibleEvent.reversal_flag_requires_link.law.json"
    ))
    .expect("law");
    law["artifactId"] = json!(format!("{subject}.reaching.law"));
    law["namespace"] = json!("p2p");
    law["payload"]["id"] = json!(format!("{subject}.reaching"));
    law["payload"]["subject"] = json!(subject);
    law["payload"]["scope"] =
        json!({"root": {"kind": "entity", "id": subject}, "objectTypes": [subject]});
    law["payload"]
        .as_object_mut()
        .expect("payload")
        .remove("condition");
    law["payload"]["response"] = response;
    serde_json::from_value::<norn_ir::LawIR>(law["payload"].clone()).expect("valid LawIR");
    law
}

fn p2p_router(base: &[norn_ir::ArtifactEnvelope], law: &str) -> Vec<serde_json::Value> {
    let line = |id: &str| json!({"id": id, "target": "p2p.OrderLine", "cardinality": {"to": "one", "from": "many", "required": true}});
    vec![
        p2p_entity(
            "p2p.Router",
            &json!({"name": "p2p.Router", "properties": [{"id": "use_primary", "type": {"kind": "boolean"}}],
                "links": [line("primary_line"), line("backup_line")]}),
            base,
            &["p2p.OrderLine.entity"],
        ),
        p2p_reaching_law(
            "p2p.Router",
            json!({"kind": "predicate", "expression": law}),
        ),
    ]
}

fn p2p_intersection_ledger(base: &[norn_ir::ArtifactEnvelope]) -> Vec<serde_json::Value> {
    let invoice = |target: &str| json!({"id": "invoice", "target": target, "cardinality": {"to": "one", "from": "many", "required": true}});
    vec![
        p2p_entity(
            "p2p.ClaimRef",
            &json!({"name": "p2p.ClaimRef", "role": "thing", "links": [invoice("core.Claim")]}),
            base,
            &[],
        ),
        p2p_entity(
            "p2p.BillRef",
            &json!({"name": "p2p.BillRef", "role": "thing", "links": [invoice("p2p.Billable")]}),
            base,
            &["p2p.Billable.interface"],
        ),
        p2p_entity(
            "p2p.Ledger",
            &json!({"name": "p2p.Ledger", "role": "thing", "extends": ["p2p.ClaimRef", "p2p.BillRef"]}),
            base,
            &["p2p.ClaimRef.interface", "p2p.BillRef.interface"],
        ),
        p2p_reaching_law(
            "p2p.Ledger",
            json!({"kind": "predicate", "expression": "self.invoice != null"}),
        ),
    ]
}

fn errors(findings: &[norn_checker::Diagnostic]) -> Vec<(String, String)> {
    findings
        .iter()
        .filter(|d| d.is_error())
        .map(|d| (d.code.as_str().to_owned(), d.message.clone()))
        .collect()
}

#[test]
fn p2p_claim_invoice_norms_admit_exactly_the_closed_fragment() {
    let unmatched = |condition| p2p_norm("p2p.unmatched_approval", 0, "prohibition", condition);
    let prepayment = p2p_norm(
        "p2p.prepayment_approval",
        1,
        "permission",
        "self.prepayment_authorized == true",
    );
    let admitted = p2p_set(
        &json!([unmatched("self.receipt_matched == false"), prepayment]),
        Vec::new(),
    );
    assert_eq!(
        errors(&admitted),
        [],
        "core laws on unrelated types are set aside"
    );
    let mut unexcepted = unmatched("self.receipt_matched == false");
    unexcepted["exceptions"] = json!([]);
    let conflict = errors(&p2p_set(&json!([unexcepted, prepayment]), Vec::new()));
    assert!(
        conflict
            .iter()
            .any(|(code, m)| code != "consistency.diagnosis.unknown"
                && m.contains("p2p.unmatched_approval")
                && m.contains("p2p.prepayment_approval")),
        "{conflict:?}"
    );
    let unrelated = errors(&p2p_set(
        &json!([unmatched("self.receipt_matched == false")]),
        p2p_router(&p2p_core_base(), "self.use_primary == true"),
    ));
    assert!(
        unrelated
            .iter()
            .all(|(code, _)| !code.starts_with("consistency.")),
        "{unrelated:?}"
    );
}

#[test]
fn p2p_claim_invoice_norms_refuse_outside_the_closed_fragment() {
    let unmatched = |condition| p2p_norm("p2p.unmatched_approval", 0, "prohibition", condition);
    let predicate = |expression: &str| json!({"kind": "predicate", "expression": expression});
    let base = p2p_core_base();
    for (condition, extra, needle) in [
        (
            "self.arises_from.status == 'fulfilled'",
            vec![],
            "linked, nested or dynamic",
        ),
        (
            "self[self.status] == true",
            vec![],
            "linked, nested or dynamic",
        ),
        (
            "self.quantity_gap != 0",
            vec![],
            "not a closed Boolean or enum",
        ),
        ("self.amount > 0", vec![], "not a closed Boolean or enum"),
        (
            "self.invoice_ref == 'x'",
            vec![],
            "not a closed Boolean or enum",
        ),
        ("self.missing == true", vec![], "not a stored property"),
        ("actor.subjectId == 'x'", vec![], "reads `actor`"),
        (
            "self.status",
            vec![],
            "not Boolean over the closed subject domain",
        ),
        (
            "self.receipt_matched == false",
            vec![p2p_reaching_law("core.Claim", predicate("self.amount > 0"))],
            "mixed ordinary LawIR",
        ),
        (
            "self.receipt_matched == false",
            vec![p2p_reaching_law(
                "p2p.OrderLine",
                predicate("len(self.invoices) == 0"),
            )],
            "mixed ordinary LawIR",
        ),
        (
            "self.receipt_matched == false",
            vec![p2p_reaching_law(
                "p2p.OrderLine",
                json!({"kind": "action", "artifactId": "p2p.invoice.approve"}),
            )],
            "mixed ordinary LawIR",
        ),
        (
            "self.receipt_matched == false",
            vec![{
                let mut law = p2p_reaching_law("p2p.OrderLine", predicate("true"));
                law["payload"]["modality"] =
                    json!({"kind": "until", "predicate": "len(self.invoices) == 0"});
                law
            }],
            "mixed ordinary LawIR",
        ),
        (
            "self.receipt_matched == false",
            p2p_router(
                &base,
                "len((self.use_primary ? self.primary_line : self.backup_line).invoices) == 0",
            ),
            "mixed ordinary LawIR",
        ),
        (
            "self.receipt_matched == false",
            p2p_intersection_ledger(&base),
            "mixed ordinary LawIR",
        ),
    ] {
        let refused = errors(&p2p_set(&json!([unmatched(condition)]), extra));
        assert!(
            refused
                .iter()
                .any(|(code, m)| code == "consistency.diagnosis.unknown" && m.contains(needle)),
            "{condition}: {refused:?}"
        );
    }
}
