use std::cell::OnceCell;
use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use norn_cell::store::DefinitionSnapshot;
use norn_cell::{InstalledDefinitionSet, Model};
use norn_ir::ArtifactEnvelope;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use super::{
    Admission, KernelRefusal, Serving, admit_over_artifacts, resolved_base_ids, retained_artifacts,
    scope_reports, verification_advice,
};
use crate::cell_definitions::{Difference, difference};
use crate::change_lock::Turn;
use crate::refusal::{Refusal, RefusalDiagnostic};
use crate::scope::CellScope;

const ACCEPTED_SETS: usize = 2;
const LISTED_PAIRS: usize = 100;
const ACCEPTED_TEXT_BYTES: usize = 16 << 20;
const UNDECIDED: [&str; 5] = [
    "invalid",
    "unavailable",
    "incomplete",
    "evaluationErrors",
    "decodeErrors",
];

type TextDigest = [u8; 32];

fn digest(text: &str) -> TextDigest {
    Sha256::digest(text.as_bytes()).into()
}

pub(crate) struct Submission {
    artifacts: Vec<ArtifactEnvelope>,
    texts: Vec<TextDigest>,
}

impl Submission {
    pub(crate) fn read(
        scope: &CellScope,
        sources: &[impl std::ops::Deref<Target = RawValue>],
        refused: fn(Vec<RefusalDiagnostic>) -> Refusal,
    ) -> Result<Self, Refusal> {
        Ok(Self {
            artifacts: crate::provision::tenant_artifacts(scope, sources, refused)?,
            texts: sources.iter().map(|source| digest(source.get())).collect(),
        })
    }

    pub(crate) fn artifacts(&self) -> &[ArtifactEnvelope] {
        &self.artifacts
    }
}

#[derive(PartialEq, Eq)]
struct Live {
    set: TextDigest,
    receipt: Option<TextDigest>,
}

impl Live {
    fn of(installed: &InstalledDefinitionSet) -> Self {
        Self {
            set: digest(&installed.canonical_set),
            receipt: installed.admission_receipt.as_deref().map(digest),
        }
    }
}

struct AcceptedSet {
    live: Live,
    added: Vec<TextDigest>,
    admission: Admission,
    advice: OnceLock<Vec<RefusalDiagnostic>>,
    difference: OnceLock<Difference>,
    served: OnceLock<(Serving, Model)>,
    upgrade: OnceLock<BTreeSet<String>>,
    undated: OnceLock<()>,
}

impl AcceptedSet {
    fn text_bytes(&self) -> usize {
        self.admission
            .canonical_set
            .len()
            .saturating_add(self.admission.receipt.len())
    }
}

pub(crate) struct Accepted<'a> {
    _turn: &'a Turn<'a>,
    kept: Arc<AcceptedSet>,
    installed: Arc<InstalledDefinitionSet>,
    submission: &'a Submission,
    before: OnceCell<Vec<ArtifactEnvelope>>,
    after: OnceCell<Vec<ArtifactEnvelope>>,
    base_model: Option<Model>,
}

fn opened<'a>(
    cell: &'a OnceCell<Vec<ArtifactEnvelope>>,
    canonical_set: &str,
) -> Result<&'a [ArtifactEnvelope], String> {
    if let Some(artifacts) = cell.get() {
        return Ok(artifacts);
    }
    let artifacts = retained_artifacts(canonical_set)?;
    Ok(cell.get_or_init(|| artifacts))
}

impl<'a> Accepted<'a> {
    fn check(
        turn: &'a Turn<'a>,
        installed: &Arc<InstalledDefinitionSet>,
        live: Live,
        submission: &'a Submission,
    ) -> Result<Self, KernelRefusal> {
        let before =
            retained_artifacts(&installed.canonical_set).map_err(KernelRefusal::Invalid)?;
        let (admitted, canonical_after) = admit_over_artifacts(
            turn,
            &before,
            installed.admission_receipt.as_deref(),
            submission.artifacts(),
        )?;
        let (after, base_model) = match canonical_after {
            Some(artifacts) => (OnceCell::from(artifacts), Some(admitted.model)),
            None => (OnceCell::new(), None),
        };
        Ok(Self {
            _turn: turn,
            kept: Arc::new(AcceptedSet {
                live,
                added: submission.texts.clone(),
                admission: admitted.admission,
                advice: OnceLock::new(),
                difference: OnceLock::new(),
                served: OnceLock::new(),
                upgrade: OnceLock::new(),
                undated: OnceLock::new(),
            }),
            installed: Arc::clone(installed),
            submission,
            before: OnceCell::from(before),
            after,
            base_model,
        })
    }

    pub(crate) fn admission(&self) -> &Admission {
        &self.kept.admission
    }

    pub(crate) fn added(&self) -> &[ArtifactEnvelope] {
        self.submission.artifacts()
    }

    fn before(&self) -> Result<&[ArtifactEnvelope], String> {
        opened(&self.before, &self.installed.canonical_set)
    }

    pub(crate) fn after(&self) -> Result<&[ArtifactEnvelope], String> {
        opened(&self.after, self.admission().canonical_set())
    }

    pub(crate) fn advice(&self) -> Result<Vec<RefusalDiagnostic>, String> {
        if let Some(advice) = self.kept.advice.get() {
            return Ok(advice.clone());
        }
        let advice = installed_advice(self.after()?, self.admission().receipt())?;
        if decided(&advice) {
            let _kept = self.kept.advice.set(advice.clone());
        }
        Ok(advice)
    }

    pub(crate) fn difference(&self) -> Result<Difference, Refusal> {
        if let Some(found) = self.kept.difference.get() {
            return Ok(found.clone());
        }
        let found = difference(self.added(), self.before().map_err(Refusal::host)?)?;
        let _kept = self.kept.difference.set(found.clone());
        Ok(found)
    }

    pub(crate) fn served(&self, serving: Serving) -> Result<Model, Refusal> {
        if let Some((kept, model)) = self.kept.served.get()
            && *kept == serving
        {
            return Ok(model.clone());
        }
        let after = self.after().map_err(Refusal::host)?;
        let model = if let Some(base) = &self.base_model {
            if serving.serves_actions() {
                super::prepare_action_model_keeping(base, after, serving)
                    .map_err(|refusal| Refusal::host(refusal.message))?
            } else {
                base.clone()
            }
        } else {
            crate::host::reopen_artifacts(after, serving)?
        };
        let _kept = self.kept.served.set((serving, model.clone()));
        Ok(model)
    }

    pub(crate) fn upgrade(
        &self,
        approved: &BTreeSet<String>,
    ) -> Result<Vec<norn_checker::Diagnostic>, String> {
        if self.kept.upgrade.get() == Some(approved) {
            return Ok(Vec::new());
        }
        let findings = norn_checker::formal::check_upgrade(self.before()?, self.after()?, approved);
        if findings.is_empty() {
            let _kept = self.kept.upgrade.set(approved.clone());
        }
        Ok(findings)
    }

    pub(crate) fn law_dates(&self, at: u64) -> Result<Vec<String>, Refusal> {
        if self.kept.undated.get().is_some() {
            return Ok(Vec::new());
        }
        let after = self.after().map_err(Refusal::host)?;
        let dates = DefinitionSnapshot::law_dates(after, at).map_err(Refusal::from_compute)?;
        if dates.is_empty() {
            let _kept = self.kept.undated.set(());
        }
        Ok(dates)
    }
}

#[derive(Default)]
pub(crate) struct AcceptedSets(Mutex<VecDeque<Arc<AcceptedSet>>>);

impl AcceptedSets {
    pub(crate) fn admit<'a>(
        &self,
        turn: &'a Turn<'a>,
        installed: &Arc<InstalledDefinitionSet>,
        submission: &'a Submission,
    ) -> Result<Accepted<'a>, KernelRefusal> {
        let live = Live::of(installed);
        let same = |kept: &&Arc<AcceptedSet>| kept.live == live && kept.added == submission.texts;
        let found = self.kept().iter().find(same).cloned();
        if let Some(kept) = found {
            return Ok(Accepted {
                _turn: turn,
                kept,
                installed: Arc::clone(installed),
                submission,
                before: OnceCell::new(),
                after: OnceCell::new(),
                base_model: None,
            });
        }
        let accepted = Accepted::check(turn, installed, live, submission)?;
        self.keep(&accepted.kept);
        Ok(accepted)
    }

    fn keep(&self, accepted: &Arc<AcceptedSet>) {
        let Some(room) = ACCEPTED_TEXT_BYTES.checked_sub(accepted.text_bytes()) else {
            return;
        };
        let mut kept = self.kept();
        while kept.len() >= ACCEPTED_SETS
            || kept.iter().map(|set| set.text_bytes()).sum::<usize>() > room
        {
            let _oldest = kept.pop_front();
        }
        kept.push_back(Arc::clone(accepted));
    }

    pub(crate) fn forget_other_than(&self, installed: &InstalledDefinitionSet) {
        let live = Live::of(installed);
        self.kept().retain(|kept| kept.live == live);
    }

    pub(crate) fn forget_all(&self) {
        self.kept().clear();
    }

    fn kept(&self) -> MutexGuard<'_, VecDeque<Arc<AcceptedSet>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) fn installed_advice(
    artifacts: &[ArtifactEnvelope],
    receipt: &str,
) -> Result<Vec<RefusalDiagnostic>, String> {
    let installed = resolved_base_ids(receipt, artifacts)?;
    let (base, project): (Vec<_>, Vec<_>) = artifacts
        .iter()
        .cloned()
        .partition(|artifact| installed.contains(&artifact.artifact_id));
    Ok(verification_advice(scope_reports(
        &project,
        &base,
        &BTreeSet::new(),
        Some(LISTED_PAIRS),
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
        ACCEPTED_SETS, Accepted, AcceptedSets, Live, Submission, decided, installed_advice,
    };
    use crate::cell_definitions::difference;
    use crate::change_lock::ChangeLock;
    use crate::host::reopen_model;
    use crate::kernel_set::{
        Admission, KernelRefusal, Serving, admit_kernel_set, admit_over, retained_artifacts,
        verification_advice,
    };
    use crate::refusal::Refusal;
    use hegel::generators as gs;
    use norn_cell::InstalledDefinitionSet;
    use norn_cell::store::DefinitionSnapshot;
    use norn_ir::ArtifactEnvelope;
    use serde_json::value::RawValue;
    use serde_json::{Value, json};
    use std::collections::BTreeSet;
    use std::sync::Arc;

    fn definition(kind: &str, name: &str, payload: &Value) -> Value {
        json!({
            "irVersion":"0.1","artifactId":format!("demo.{name}.{kind}"),"kind":kind,
            "name":name,"namespace":"demo","scope":{},"version":"1.0.0","lifecycle":"draft",
            "provenance":{"source":"authoring_sdk"},"dependencies":[],"payload":payload
        })
    }

    fn entity(name: &str) -> Value {
        let text =
            |id: &str| json!({"id":id,"type":{"kind":"text"},"constraints":{"maxLength":40}});
        definition(
            "entity",
            name,
            &json!({"entityVersion":"2.0","objectType":{"name":format!("demo.{name}"),
                "properties":[text("a"),text("b"),text("c")]}}),
        )
    }

    fn closed_setting() -> Value {
        definition(
            "setting",
            "closed",
            &json!({"settingVersion":"0.1","settingKey":"demo.closed","valueType":"text",
                "value":"closed","effectiveFrom":"2020-01-01T00:00:00Z",
                "review":{"state":"draft"},"scopeRequired":[]}),
        )
    }

    fn with_dated_law(name: &str) -> Value {
        let text = json!({"kind":"text","maxBytes":160});
        let laws = json!({"norn.v2/1.0.0":{"laws":[{
            "ruleId":format!("demo.{name}.open"),"ruleVersion":"3","params":{},
            "output":{"kind":"bool"},
            "slice":[{"name":"self","objectType":format!("demo.{name}"),"key":"triggerObject"}],
            "program":{"params":[],"body":{"result":2,"lets":[
                {"id":0,"ty":text,"op":{"kind":"read","path":{"alias":"self","property":"a"}}},
                {"id":1,"ty":text,"op":{"kind":"read-setting","key":"demo.closed"}},
                {"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":0,"rhs":1}}
            ]}}
        }]}});
        let mut entity = entity(name);
        let payload = entity
            .pointer_mut("/payload")
            .and_then(Value::as_object_mut);
        payload.unwrap().insert("extensions".to_owned(), laws);
        entity
    }

    fn seen(result: Result<&Admission, &KernelRefusal>) -> Result<[String; 4], String> {
        result
            .map(|set| {
                [
                    set.canonical_set.clone(),
                    set.receipt.clone(),
                    set.receipt_sha256.clone(),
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
            serde_json::from_value(json!([with_dated_law("Prior"), closed_setting()])).unwrap();
        let live = admit_kernel_set(&first).unwrap();
        let sets = AcceptedSets::default();
        let changes = ChangeLock::default();
        let turn = changes.whenever_free();
        let scope = crate::scope::demo_scope();
        let mut asked = vec![[
            live.canonical_set().to_owned(),
            live.receipt().to_owned(),
            json!([with_dated_law("New"), entity("Other"), entity("Prior")]).to_string(),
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
            let Ok(added) = serde_json::from_str::<Vec<Box<RawValue>>>(added) else {
                continue;
            };
            let Ok(added) = Submission::read(&scope, &added, |_| Refusal::host("example")) else {
                continue;
            };
            let installed = Arc::new(InstalledDefinitionSet {
                version: 1,
                receipt_sha256: String::new(),
                admission_receipt: Some(receipt.clone()),
                canonical_set: set.clone(),
                registry: Vec::new(),
                model_hash: String::new(),
                ddl_hash: String::new(),
                installed_at: 1,
                commit_seq: 1,
                layout: None,
                layout_revision: 0,
            });
            if tc.draw(crate::ints::<u8>(0, 5)) == 0 {
                sets.forget_other_than(&installed);
                let live = Live::of(&installed);
                assert!(sets.kept().iter().all(|kept| kept.live == live));
            }
            let kept = sets.admit(&turn, &installed, &added);
            let full = admit_over(&turn, set, Some(receipt), added.artifacts());
            assert_eq!(
                seen(kept.as_ref().map(Accepted::admission)),
                seen(full.as_ref().map(|full| &**full))
            );
            assert!(step > 0 || kept.is_ok());
            assert!(sets.kept().len() <= ACCEPTED_SETS);
            let (Ok(kept), Ok(full)) = (kept, full) else {
                continue;
            };
            let before = retained_artifacts(set).unwrap();
            let after = retained_artifacts(full.canonical_set()).unwrap();
            let advice = installed_advice(&after, full.receipt()).unwrap();
            assert!(step > 0 || !advice.is_empty());
            let law = "demo.Prior.open".to_owned();
            let mut approvals = [BTreeSet::new(), BTreeSet::from([law])].map(|approved| {
                let upgrade = norn_checker::formal::check_upgrade(&before, &after, &approved);
                assert!(step > 0 || upgrade.is_empty() != approved.is_empty());
                (approved, upgrade)
            });
            let mut servings = [Serving::ACTIONS, Serving::of(full.model())];
            if tc.draw(gs::booleans()) {
                approvals.reverse();
            }
            if tc.draw(gs::booleans()) {
                servings.reverse();
            }
            let dates = [(); 2].map(|()| {
                let at = tc.draw(crate::ints::<u64>(0, 4_102_444_800_000));
                let dates =
                    DefinitionSnapshot::law_dates(&after, at).map_err(Refusal::from_compute);
                assert!(step > 0 || dates.as_ref().is_ok_and(|dates| !dates.is_empty()));
                (at, dates)
            });
            let again = sets.admit(&turn, &installed, &added).unwrap();
            assert!(Arc::ptr_eq(&kept.kept, &again.kept));
            for accepted in [&kept, &again] {
                assert_eq!(accepted.advice().unwrap(), advice);
                assert_eq!(
                    accepted.difference().unwrap(),
                    difference(added.artifacts(), &before).unwrap()
                );
                for serving in servings {
                    let served = accepted.served(serving).unwrap();
                    let model = reopen_model(full.canonical_set(), serving).unwrap();
                    assert_eq!(served.model_hash(), model.model_hash());
                    assert_eq!(served.ddl_hash(), model.ddl_hash());
                }
                for (approved, upgrade) in &approvals {
                    assert_eq!(&accepted.upgrade(approved).unwrap(), upgrade);
                }
                for (at, expected) in &dates {
                    assert_eq!(&accepted.law_dates(*at), expected);
                }
            }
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
