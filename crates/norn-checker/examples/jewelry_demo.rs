//! Admission-only jewelry authoring and rendering correspondence.
use std::{collections::BTreeSet, error::Error, io::Read as _};

use norn_checker::obligations::{ApprovedContract, ChallengeError, DefinitionSource};
use norn_checker::{EntityArtifactSetContext, check_artifact_set};
use norn_ir::deontic::{
    DeonticModality, DeonticRule, RequirementTiming, RequirementWording, RuleSourceSpan,
    StructuredRequirement,
};
use norn_ir::requirement_display::RequirementView;
use norn_ir::{ArtifactEnvelope, ArtifactKind, ArtifactPayload, LawIR, LawResponse};
use serde_json::json;

type DemoResult<T> = Result<T, Box<dyn Error>>;

fn target_wording() -> DemoResult<RequirementWording> {
    let mut wording: RequirementWording =
        serde_json::from_str(include_str!("../../../fixtures/wording/locales.json"))?;
    for (tag, scope, activation, component, response) in [
        (
            "en",
            "Each melt in this app",
            "When the melt is posted",
            "Its fine-metal mass measurements",
            "Input fine mass equals output fine mass plus recorded fine-metal loss",
        ),
        (
            "ar",
            "كل عملية صهر في هذا التطبيق",
            "عندما تكون عملية الصهر مُرحَّلة",
            "قياسات كتلة المعدن الخالص للعملية",
            "كتلة المعدن الخالص الداخلة تساوي مجموع كتلته الخارجة وكتلة الفاقد المُسجَّل منه",
        ),
    ] {
        let entry = wording.0.get_mut(tag).ok_or("missing declared locale")?;
        entry.scope = scope.into();
        entry.activation = activation.into();
        entry.component = component.into();
        entry.response = response.into();
    }
    Ok(wording)
}

fn target_requirement(law: LawIR) -> DemoResult<StructuredRequirement> {
    Ok(StructuredRequirement {
        norm: DeonticRule {
            source: RuleSourceSpan {
                artifact_id: format!("{}.law", law.id),
                pointer: "/payload".into(),
                bytes: None,
            },
            authority_id: law.owner.clone(),
            authority_version: "0.1.0".into(),
            law,
            modality: DeonticModality::Obligation,
            exceptions: vec![],
            defeated_by: vec![],
        },
        timing: RequirementTiming::EveryCommittedState,
        wording: target_wording()?,
    })
}

fn authored_law(artifacts: &[ArtifactEnvelope]) -> DemoResult<LawIR> {
    let envelope = artifacts
        .iter()
        .find(|a| {
            a.artifact_id == "demo.fine_mass_conservation.law" && a.kind() == ArtifactKind::Law
        })
        .ok_or("missing TS-authored conservation law")?;
    Ok(serde_json::from_value(serde_json::to_value(
        envelope.payload.to_json_value(),
    )?)?)
}

fn refusal_probe(
    artifacts: &[ArtifactEnvelope],
    predicate: norn_ir::v2::core::CoreProgram,
) -> DemoResult<Vec<ArtifactEnvelope>> {
    let mut edited = artifacts.to_vec();
    let mut law = authored_law(artifacts)?;
    let LawResponse::Predicate { expression } = &mut law.response else {
        return Err("refusal probe requires the authored predicate law".into());
    };
    *expression = predicate;
    let envelope = edited
        .iter_mut()
        .find(|a| a.artifact_id == "demo.fine_mass_conservation.law")
        .ok_or("missing authored law for refusal probe")?;
    envelope.payload = ArtifactPayload::from_kind_json(
        &ArtifactKind::Law,
        serde_json::from_str(&serde_json::to_string(&law)?)?,
    )?;
    Ok(edited)
}

fn source(artifacts: &[ArtifactEnvelope]) -> DemoResult<DefinitionSource> {
    Ok(DefinitionSource::parse(
        &serde_json::to_string(artifacts)?,
        &serde_json::to_string(&unit_catalog()?)?,
    )?)
}

fn unit_catalog() -> DemoResult<[ArtifactEnvelope; 1]> {
    Ok([serde_json::from_str(include_str!(
        "../../../registry/core/artifacts/core.units.json"
    ))?])
}

fn rehearse(input: &str, mut stdout: impl std::io::Write) -> DemoResult<()> {
    if input.len() > 1_048_576 {
        return Err("demo input exceeds 1 MiB".into());
    }
    let base = unit_catalog()?;
    let exact = DefinitionSource::parse(input, &serde_json::to_string(&base)?)?;
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_str(input)?;
    let law = authored_law(&artifacts)?;
    let registry = BTreeSet::new();
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &base,
        tenant: None,
    };
    let diagnostics = check_artifact_set(&artifacts, &context);
    if diagnostics.iter().any(norn_checker::Diagnostic::is_error) {
        return Err(format!("admission: {diagnostics:?}").into());
    }
    writeln!(
        stdout,
        "CURRENT: admitted measurement schema, lifecycle and pointwise law (no runtime claim)"
    )?;
    writeln!(stdout, "{}", serde_json::to_string_pretty(&artifacts)?)?;
    writeln!(
        stdout,
        "TARGET (#58): Rust bilingual authoring adapter for {}; CURRENT: real EN/AR views (display only):",
        law.id
    )?;
    let requirement = target_requirement(law)?;
    for locale in ["en", "ar"] {
        let view = RequirementView {
            requirement: requirement.clone(),
            locale: locale.into(),
        };
        writeln!(stdout, "{locale:?} direction={}", view.direction()?)?;
        for slot in view.slots()? {
            writeln!(stdout, "{} | {}: {}", slot.id, slot.label, slot.text)?;
        }
    }
    let authority = ApprovedContract::approve(
        &exact,
        &registry,
        json!({"expression":"norn-zen/6","execution":"unqualified"}),
        json!({"scope":"local admission example, not deployment authority"}),
        json!({"required":"unknown; no solver result supplied"}),
    )?;
    let challenge = authority.challenge(&exact, &registry)?;
    writeln!(
        stdout,
        "Checker-generated obligations {}; no handwritten theorem or proof:",
        challenge.sha256()
    )?;
    writeln!(
        stdout,
        "{}",
        serde_json::to_string_pretty(challenge.body())?
    )?;
    #[rustfmt::skip]
    let always_true: norn_ir::v2::core::CoreProgram = serde_json::from_value(json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}}],"result":0}}))?;
    let edited = source(&refusal_probe(&artifacts, always_true)?)?;
    if authority.challenge(&edited, &registry).err() != Some(ChallengeError::LawChanged) {
        return Err("protected-law edit did not refuse".into());
    }
    writeln!(
        stdout,
        "CURRENT: protected-law edit refused: LawChanged (challenge boundary only)"
    )?;
    #[rustfmt::skip]
    let missing_prop: norn_ir::v2::core::CoreProgram = serde_json::from_value(json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"missing"}}},{"id":1,"ty":{"kind":"int","lo":1,"hi":1},"op":{"kind":"const","value":{"kind":"int","value":1}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}],"result":2}}))?;
    let refused = check_artifact_set(&refusal_probe(&artifacts, missing_prop)?, &context);
    if !refused.iter().any(norn_checker::Diagnostic::is_error) {
        return Err("invalid property binding was admitted".into());
    }
    writeln!(stdout, "CURRENT: invalid law diagnostics: {refused:?}")?;
    Ok(())
}

fn main() -> DemoResult<()> {
    let mut input = String::new();
    std::io::stdin()
        .take(1_048_577)
        .read_to_string(&mut input)?;
    rehearse(&input, std::io::stdout().lock())
}
