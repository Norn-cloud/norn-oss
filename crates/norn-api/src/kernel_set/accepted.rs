use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use norn_ir::{ArtifactEnvelope, JsonValue};

use super::{
    AdmittedSet, KernelRefusal, admit_over, resolved_base_ids, retained_artifacts, scope_reports,
    verification_advice,
};
use crate::refusal::RefusalDiagnostic;

const ACCEPTED_SETS: usize = 2;
const UNDECIDED: [&str; 5] = [
    "invalid",
    "unavailable",
    "incomplete",
    "evaluationErrors",
    "decodeErrors",
];

struct Submitted {
    live: String,
    live_receipt: Option<String>,
    added: Vec<ArtifactEnvelope>,
}

pub(crate) struct AcceptedSet {
    submitted: Submitted,
    admitted: AdmittedSet,
    advice: OnceLock<Vec<RefusalDiagnostic>>,
}

#[derive(Default)]
pub(crate) struct AcceptedSets(Mutex<VecDeque<Arc<AcceptedSet>>>);

impl AcceptedSet {
    pub(crate) fn check(
        live: &str,
        live_receipt: Option<&str>,
        added: &[ArtifactEnvelope],
    ) -> Result<Self, KernelRefusal> {
        let admitted = admit_over(live, live_receipt, added)?;
        Ok(Self {
            submitted: Submitted {
                live: live.to_owned(),
                live_receipt: live_receipt.map(str::to_owned),
                added: added.to_vec(),
            },
            admitted,
            advice: OnceLock::new(),
        })
    }

    pub(crate) const fn admitted(&self) -> &AdmittedSet {
        &self.admitted
    }

    pub(crate) fn advice(&self) -> Result<Vec<RefusalDiagnostic>, String> {
        if let Some(advice) = self.advice.get() {
            return Ok(advice.clone());
        }
        let artifacts = retained_artifacts(&self.admitted.canonical_set)?;
        let advice = installed_advice(&artifacts, &self.admitted)?;
        if decided(&advice) {
            let _kept = self.advice.set(advice.clone());
        }
        Ok(advice)
    }
}

impl Submitted {
    fn is(&self, live: &str, receipt: Option<&str>, added: &[ArtifactEnvelope]) -> bool {
        self.live == live && self.live_receipt.as_deref() == receipt && self.added == added
    }
}

impl AcceptedSets {
    pub(crate) fn admit(
        &self,
        live: &str,
        live_receipt: Option<&str>,
        added: &[ArtifactEnvelope],
    ) -> Result<Arc<AcceptedSet>, KernelRefusal> {
        let same = |kept: &&Arc<AcceptedSet>| {
            let submitted = &kept.submitted;
            submitted.is(live, live_receipt, added)
        };
        let fresh = || AcceptedSet::check(live, live_receipt, added).map(Arc::new);
        if !added.iter().all(equal_only_if_identical) {
            return fresh();
        }
        if let Some(accepted) = self.kept().iter().find(same) {
            return Ok(Arc::clone(accepted));
        }
        let accepted = fresh()?;
        let mut kept = self.kept();
        while kept.len() >= ACCEPTED_SETS {
            let _oldest = kept.pop_front();
        }
        kept.push_back(Arc::clone(&accepted));
        drop(kept);
        Ok(accepted)
    }

    pub(crate) fn forget_other_than(&self, live: &str, live_receipt: Option<&str>) {
        self.kept().retain(|kept| {
            kept.submitted.live == live && kept.submitted.live_receipt.as_deref() == live_receipt
        });
    }

    fn kept(&self) -> MutexGuard<'_, VecDeque<Arc<AcceptedSet>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn equal_only_if_identical(artifact: &ArtifactEnvelope) -> bool {
    fn signed_zero(value: &JsonValue) -> bool {
        match value {
            JsonValue::Number(number) => number.to_bits() == (-0.0_f64).to_bits(),
            JsonValue::Array(items) => items.iter().any(signed_zero),
            JsonValue::Object(fields) => fields.values().any(signed_zero),
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::String(_) => false,
        }
    }
    !signed_zero(&artifact.payload.to_json_value())
}

pub(crate) fn installed_advice(
    artifacts: &[ArtifactEnvelope],
    admitted: &AdmittedSet,
) -> Result<Vec<RefusalDiagnostic>, String> {
    let installed = resolved_base_ids(&admitted.receipt, artifacts)?;
    let (base, project): (Vec<_>, Vec<_>) = artifacts
        .iter()
        .cloned()
        .partition(|artifact| installed.contains(&artifact.artifact_id));
    Ok(verification_advice(scope_reports(
        &project,
        &base,
        &BTreeSet::new(),
    )))
}

fn decided(advice: &[RefusalDiagnostic]) -> bool {
    advice.iter().all(|row| {
        let check = row
            .witness
            .as_ref()
            .and_then(|witness| witness.get("check"));
        check
            .and_then(serde_json::Value::as_str)
            .is_some_and(|check| !UNDECIDED.contains(&check))
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::unwrap_used, reason = "the first drawn set must be accepted")]
mod tests {
    use super::{
        ACCEPTED_SETS, AcceptedSet, AcceptedSets, decided, equal_only_if_identical,
        installed_advice,
    };
    use crate::kernel_set::{
        AdmittedSet, KernelRefusal, admit_kernel_set, admit_over, retained_artifacts,
        verification_advice,
    };
    use hegel::generators as gs;
    use norn_ir::ArtifactEnvelope;
    use serde_json::{Value, json};
    use std::sync::Arc;

    fn entity(name: &str) -> Value {
        let text =
            |id: &str| json!({"id":id,"type":{"kind":"text"},"constraints":{"maxLength":40}});
        json!({
            "irVersion":"0.1","artifactId":format!("demo.{name}.entity"),"kind":"entity",
            "name":name,"namespace":"demo","scope":{},"version":"1.0.0","lifecycle":"draft",
            "provenance":{"source":"authoring_sdk"},"dependencies":[],
            "payload":{"entityVersion":"2.0","objectType":{"name":format!("demo.{name}"),
                "properties":[text("a"),text("b"),text("c")]}}
        })
    }

    fn seen(result: Result<&AdmittedSet, &KernelRefusal>) -> Result<[String; 5], String> {
        result
            .map(|set| {
                [
                    set.canonical_set.clone(),
                    set.receipt.clone(),
                    set.receipt_sha256.clone(),
                    set.model.model_hash().to_owned(),
                    format!("{:?}", set.diagnostics),
                ]
            })
            .map_err(|refusal| format!("{refusal:?}"))
    }

    fn change(tc: &hegel::TestCase, input: &mut [String; 3]) {
        let [_, _, added] = input;
        match tc.draw(crate::ints::<u8>(0, 3)) {
            0 => {
                let mut items: Vec<Value> = serde_json::from_str(added).unwrap_or_default();
                items.reverse();
                *added = Value::from(items).to_string();
            }
            1 => {
                let number = tc.draw(gs::from_regex("-?[0-9]{1,2}(\\.0)?").fullmatch(true));
                *added = added.replacen("40", &number, 1);
            }
            _ => {
                let text = input.get_mut(tc.draw(crate::ints::<usize>(0, 2))).unwrap();
                let at = tc.draw(crate::ints::<usize>(0, text.len().saturating_sub(1)));
                let put = tc.draw(gs::from_regex("[a-zA-Z0-9 .-]").fullmatch(true));
                text.replace_range(at..at.saturating_add(1), &put);
            }
        }
    }

    #[hegel::test(crate::hegel_cases(48))]
    fn a_kept_result_is_the_full_check_of_exactly_that_input(tc: hegel::TestCase) {
        let first: Vec<ArtifactEnvelope> =
            serde_json::from_value(json!([entity("Prior")])).unwrap();
        let live = admit_kernel_set(&first).unwrap();
        let sets = AcceptedSets::default();
        let mut asked = vec![[
            live.canonical_set,
            live.receipt,
            json!([entity("New"), entity("Other")]).to_string(),
        ]];
        for step in 0..tc.draw(crate::ints::<usize>(2, 9)) {
            let last = asked.len().saturating_sub(1);
            let mut input = asked
                .get(tc.draw(crate::ints::<usize>(0, last)))
                .unwrap()
                .clone();
            if step > 0 && tc.draw(gs::booleans()) {
                change(&tc, &mut input);
            }
            asked.push(input.clone());
            let [set, receipt, added] = &input;
            let Ok(added) = serde_json::from_str::<Vec<ArtifactEnvelope>>(added) else {
                continue;
            };
            if tc.draw(crate::ints::<u8>(0, 5)) == 0 {
                sets.forget_other_than(set, Some(receipt));
                assert!(sets.kept().iter().all(|kept| kept.submitted.live == *set));
            }
            let kept = sets.admit(set, Some(receipt), &added);
            let full = admit_over(set, Some(receipt), &added);
            assert_eq!(
                seen(kept.as_deref().map(AcceptedSet::admitted)),
                seen(full.as_ref())
            );
            assert!(step > 0 || kept.is_ok());
            assert!(sets.kept().len() <= ACCEPTED_SETS);
            let (Ok(kept), Ok(full)) = (kept, full) else {
                continue;
            };
            assert!(kept.submitted.is(set, Some(receipt), &added));
            let artifacts = retained_artifacts(&full.canonical_set).unwrap();
            let advice = installed_advice(&artifacts, &full).unwrap();
            assert!(step > 0 || !advice.is_empty());
            assert_eq!(kept.advice().unwrap(), advice);
            assert_eq!(kept.advice().unwrap(), advice);
            let again = sets.admit(set, Some(receipt), &added).unwrap();
            assert_eq!(
                Arc::ptr_eq(&kept, &again),
                added.iter().all(equal_only_if_identical)
            );
        }
    }

    #[hegel::test(crate::hegel_cases(48))]
    fn advice_of_an_unfinished_analysis_is_never_kept(tc: hegel::TestCase) {
        let mut unfinished = false;
        let mut row = |engine: &str, bad: &str, errors: &[&str]| {
            let failed = tc.draw(gs::booleans());
            let mut report = json!({"status": if failed { bad } else { "complete" },
                "findings":[{"code":"example"}],"nonTrivialDuplicates":[{"waived":false}]});
            unfinished |= failed && bad != "complete";
            for error in errors {
                let broken = tc.draw(gs::booleans());
                unfinished |= broken;
                let rows = if broken {
                    json!(["example"])
                } else {
                    json!([])
                };
                report
                    .as_object_mut()
                    .unwrap()
                    .insert((*error).to_owned(), rows);
            }
            (engine.to_owned(), report)
        };
        let mut checks = serde_json::Map::from_iter([
            row("anchoring", "unavailable", &[]),
            row("structural", "unavailable", &["decodeErrors"]),
            row("governance", "invalid", &["evaluationErrors"]),
            row("dependencyMarkings", "incomplete", &[]),
            row("redTeam", "complete", &["evaluationErrors", "decodeErrors"]),
        ]);
        if let Some(markings) = checks.get_mut("dependencyMarkings") {
            markings["diagnostic"] = json!("example");
        }
        let advice = verification_advice(vec![json!({"checks": checks})]);
        assert_eq!(decided(&advice), !unfinished);
    }
}
