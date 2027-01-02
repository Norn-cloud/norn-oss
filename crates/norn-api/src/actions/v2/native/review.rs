use std::cell::Cell;
use std::collections::BTreeMap;

use http::StatusCode;
use norn_cell::compute::lineage::{keyed_lineage_handle, keyed_receipt_handle};
use norn_cell::{
    ActionSight, CellError, MAIN_WORLD, RefusedAcceptance, SealBinding, SealPurpose, ShownSeal,
    engine::SqlEngine,
};
use norn_ir::provenance::FactRef;
use norn_kernel::action_commit::v2_exec::review::{
    Accepted as AcceptedContent, Finding, Proposal, Stopped, accept_stored, evidence_state,
    propose_current, propose_stored,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::actions::{MAX_ACTION_BODY_BYTES, confidential, timers::V2ActionDecl};
use crate::authz::{
    AccessRequest, KernelAuthorizer, Operation, ReadCapability, RefusalDetailRequest,
};
use crate::host::{ActionCell, DevHost};
use crate::object_routes::{
    ObjectAccess, not_found, permitted, question_sources_permitted, row_and_sources_readable,
    snapshot_moved, unless_failed, version_of,
};
use crate::privacy::Opening;
use crate::refusal::{Refusal, codes::HOST_ERROR};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    definitions_version: u64,
    evidence: FactRef,
    acceptance: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Reviewed {
    ok: bool,
    definitions_version: u64,
    evidence: FactRef,
    proposal: Proposal,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::actions::v2) enum Step {
    Show,
    Open,
    Accept,
}

impl Step {
    pub(in crate::actions::v2) fn named(verb: &str) -> Option<Self> {
        match verb {
            "review" => Some(Self::Show),
            "open-review" => Some(Self::Open),
            "accept-review" => Some(Self::Accept),
            _ => None,
        }
    }
}

const ACCEPTABLE_FOR_MS: u64 = 8 * 60 * 60 * 1_000;
const DIGEST_BYTES: usize = 64;
const EVIDENCE: &str = "$review";

struct Accepted {
    digest: String,
    until: u64,
    opened: bool,
    versions: Vec<u64>,
}

impl Accepted {
    fn stands(&self, digest: &str, now: u64) -> bool {
        self.digest == digest && now < self.until
    }

    fn encode(&self) -> Vec<u8> {
        let mut content = self.digest.as_bytes().to_vec();
        content.extend(self.until.to_be_bytes());
        content.push(u8::from(self.opened));
        content.extend(
            self.versions
                .iter()
                .flat_map(|version| version.to_be_bytes()),
        );
        content
    }

    fn decode(content: &[u8]) -> Option<Self> {
        let (digest, rest) = content.split_first_chunk::<DIGEST_BYTES>()?;
        let (until, rest) = rest.split_first_chunk::<8>()?;
        let (opened, rest) = rest.split_first()?;
        let (versions, rest) = rest.as_chunks::<8>();
        (rest.is_empty() && *opened <= 1).then_some(())?;
        Some(Self {
            digest: std::str::from_utf8(digest).ok()?.to_owned(),
            until: u64::from_be_bytes(*until),
            opened: *opened == 1,
            versions: versions.iter().copied().map(u64::from_be_bytes).collect(),
        })
    }
}

fn sight<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &ActionCell<E>,
    reader: &str,
    declared: Option<&V2ActionDecl>,
    (evidence, opened): (&FactRef, BTreeMap<String, bool>),
    (proposal, versions): (&Proposal, &[u64]),
) -> ActionSight {
    let ids: BTreeMap<String, String> = proposal
        .facts
        .iter()
        .map(|(binding, fact)| (binding.clone(), fact.key.clone()))
        .collect();
    let given = std::iter::once(EVIDENCE)
        .chain(proposal.facts.keys().map(String::as_str))
        .map(str::to_owned)
        .zip(versions.iter().copied())
        .collect();
    let records = super::subjects(cell, declared, &ids)
        .and_then(|mut subjects| {
            subjects.push(crate::seen::Subject {
                binding: EVIDENCE.to_owned(),
                object_type: evidence.object_type.as_str().to_owned(),
                id: evidence.key.clone(),
                written: Vec::new(),
            });
            let mut sights =
                crate::seen::ShownNow::new(host, cell.owner(), reader, (&[], &subjects))?
                    .sights(subjects, &given)?;
            if let Some(sight) = sights.get_mut(EVIDENCE) {
                sight.opened = opened;
            }
            Ok(sights)
        })
        .map_err(|refusal| refusal.code);
    ActionSight {
        call: proposal.recorded_as().to_owned(),
        records,
    }
}

fn rejected(finding: &Finding) -> String {
    json!({"ok":false,"finding":finding}).to_string()
}

fn turned_down() -> String {
    json!({
        "ok": false,
        "finding": Finding::StaleEvidence,
        "message": "The evidence changed. Review it again.",
    })
    .to_string()
}

fn refused<E: SqlEngine>(
    cell: &mut ActionCell<E>,
    (key, code, saving): (&[u8], Option<&str>, &Cell<bool>),
    acceptance: &RefusedAcceptance,
) -> Result<String, Refusal> {
    saving.set(true);
    let attempt = keyed_lineage_handle(
        key,
        &format!(
            "norn.review.refused/1:{}:{}",
            acceptance.version,
            code.unwrap_or_default()
        ),
    );
    cell.record_refused_acceptance(&attempt, acceptance)
        .map(|_recorded| turned_down())
        .map_err(Refusal::host)
}

pub(in crate::actions::v2) fn http<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    access: &dyn ObjectAccess,
    action: &str,
    body: &str,
    now: u64,
    step: Step,
) -> (StatusCode, String) {
    let saving = Cell::new(false);
    let answer = review(host, actor, access, action, body, now, (step, &saving));
    let answer = answer.map_err(|refusal| {
        if saving.get() && refusal.code == HOST_ERROR {
            let cause = refusal.extra.and_then(|extra| extra.cause);
            confidential::save_unconfirmed(
                "It isn't confirmed whether the request was saved. Send it again.",
                "send the same request again",
            )
            .with_cause(cause.unwrap_or_default())
        } else {
            refusal
        }
    });
    match answer {
        Ok(value) => (StatusCode::OK, value),
        Err(error) => super::wire::denied(
            StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            &error,
        ),
    }
}

fn found<T>(answer: Result<T, Stopped<CellError>>) -> Result<Result<T, Finding>, Refusal> {
    match answer {
        Ok(value) => Ok(Ok(value)),
        Err(Stopped::Host(error)) if error.is_storage_failure() => Err(Refusal::host(error)),
        Err(stopped) => Ok(Err(stopped.finding())),
    }
}

fn readable<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &ActionCell<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    fact: &FactRef,
    evidence: bool,
) -> Result<bool, Refusal> {
    let reader = cell.owner().read();
    let row = reader.object(MAIN_WORLD, fact.object_type.as_str(), &fact.key);
    let Some(row) = unless_failed(row)?.flatten() else {
        return Ok(false);
    };
    let rows = reader.run_question_sources_batch(MAIN_WORLD, vec![row]);
    let Some((row, sources)) = unless_failed(rows)?.and_then(|mut rows| rows.pop()) else {
        return Ok(false);
    };
    Ok(
        row_and_sources_readable(host, access, actor, &row, &sources)
            && permitted(host, access, actor, &row, ReadCapability::Sources)
            && question_sources_permitted(host, access, actor, &sources, ReadCapability::Sources)
            && (evidence
                || unless_failed(reader.observation_is_quarantined(MAIN_WORLD, &row))?
                    == Some(false)),
    )
}

fn review<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    access: &dyn ObjectAccess,
    action_id: &str,
    body: &str,
    now: u64,
    (step, saving): (Step, &Cell<bool>),
) -> Result<String, Refusal> {
    let subject = super::verified_subject(host, actor)?;
    if body.len() > MAX_ACTION_BODY_BYTES {
        return Err(Refusal::invalid("review request too large"));
    }
    let request: Request = serde_json::from_str(body).map_err(|_error| {
        Refusal::invalid("expected definitionsVersion and a versioned evidence reference")
    })?;
    if (step == Step::Accept) != request.acceptance.is_some()
        || request
            .acceptance
            .as_ref()
            .is_some_and(|s| s.trim().is_empty())
    {
        return Err(Refusal::invalid(
            "acceptance is required only on accept-review",
        ));
    }
    let _epoch = host.definition_read()?;
    let mut mount = host.hosted_v2.lock().map_err(Refusal::host)?;
    let mut cell = host.cell()?;
    let mut snapshot = version_of(&cell.owner().read())?;
    if access
        .read_version()
        .is_some_and(|pin| pin != snapshot.told())
    {
        return Err(snapshot_moved());
    }
    access.within_snapshot();
    let retained = super::installed(&mut mount, &cell, Some(request.definitions_version))?;
    let key = crate::actions::v2::receipt_key(host)?;
    drop(mount);
    retained.check_authority(host)?;
    host.authorizer.authorize(&AccessRequest {
        scope: host.scope(),
        actor: Some(&subject),
        operation: Operation::CallAction(action_id.to_owned()),
    })?;
    let artifact = retained.actions.get(action_id).ok_or_else(not_found)?;
    let action = artifact.root()?;
    let seal = ShownSeal::new(key, SealPurpose::ApprovalShown).map_err(Refusal::host)?;
    let place = format!(
        "{}\0{MAIN_WORLD}\0{action_id}\0{}",
        host.scope().key(),
        retained.receipt_sha256
    );
    let reader = subject.clone();
    let binding = SealBinding {
        object_type: request.evidence.object_type.as_str(),
        object_id: &request.evidence.key,
        scope: &place,
        reader: &reader,
        definitions_version: retained.version,
    };
    let shown = match &request.acceptance {
        None => None,
        Some(text) => match seal
            .open(&binding, text)
            .and_then(|content| Accepted::decode(&content))
        {
            None => return Ok(turned_down()),
            shown => shown,
        },
    };
    if !readable(host, &cell, access, &subject, &request.evidence, true)? {
        return Err(not_found());
    }
    let msg = super::unmarked(super::request(action_id, r#"{"ids":{}}"#, true)?)?;
    let mut call = super::build_call(
        host,
        artifact,
        action,
        msg,
        (subject, cell.owner().world()),
        now,
    );
    call.input.clear();
    if step != Step::Show {
        cell.advance_to(call.turn.now);
    }
    let model = cell.owner().model().clone();
    let catalog = model.action_catalog();
    let authority = KernelAuthorizer(
        host.authorizer.as_ref(),
        host.scope(),
        Some(&retained.policy),
        None,
    );
    let shown_evidence = FactRef::new(
        request.evidence.object_type.as_str(),
        &request.evidence.key,
        shown
            .as_ref()
            .and_then(|shown| shown.versions.first().copied())
            .unwrap_or(request.evidence.version),
    );
    let attempted = (key.as_slice(), request.acceptance.as_deref(), saving);
    let mut refusal = RefusedAcceptance {
        action_id: action_id.to_owned(),
        object_type: shown_evidence.object_type.as_str().to_owned(),
        key: shown_evidence.key.clone(),
        version: shown_evidence.version,
        actor: reader.clone(),
    };
    let state = evidence_state(&*cell, &catalog, &call, &authority, &request.evidence);
    let state = match found(state)? {
        Err(Finding::Unavailable | Finding::InvalidMapping) => return Err(not_found()),
        Err(_) if step == Step::Accept => return refused(&mut cell, attempted, &refusal),
        Err(finding) => return Ok(rejected(&finding)),
        Ok(state) => state,
    };
    refusal.version = state.version;
    if step != Step::Accept && state.version != request.evidence.version {
        return Ok(rejected(&Finding::StaleEvidence));
    }
    let accepted = |hash: &str| {
        let receipt = format!("sha256:{}", keyed_receipt_handle(key.as_slice(), hash));
        json!({"ok":true,"receiptHash":receipt}).to_string()
    };
    let recorded_as = |digest: &str| {
        keyed_lineage_handle(key.as_slice(), &format!("norn.review.accepted/1:{digest}"))
    };
    let protected = !state.markings.is_empty();
    if let (Some(shown), Some(decided)) = (&shown, &state.decided) {
        retained.check_authority(host)?;
        if decided.recorded_as.as_ref() != Some(&recorded_as(&shown.digest)) {
            return Ok(rejected(&Finding::Replay));
        }
        return super::super::original_receipt(cell.owner(), action_id, &decided.idempotency_key)
            .map(|stored| accepted(&stored.hash))
            .map_err(|_error| super::receipt_unavailable());
    }
    let opening = Opening {
        actor: &reader,
        evidence: &shown_evidence,
        property: state.property.as_str(),
    };
    if protected && step == Step::Open {
        saving.set(true);
        opening.record(
            host,
            &mut cell,
            state.markings.clone(),
            format!("Opened the review of {action_id}"),
        )?;
        snapshot = version_of(&cell.owner().read())?;
    }
    let opened = !protected
        || step == Step::Open
        || shown.as_ref().is_some_and(|shown| shown.opened)
        || opening.recorded(&cell.owner().read())?;
    let result = cell
        .with_definitions_version(retained.version, |cell| {
            if shown.is_some() {
                propose_current(cell, &catalog, &call, &authority, &request.evidence)
            } else {
                propose_stored(cell, &catalog, &call, &authority, &request.evidence)
            }
        })
        .map_err(Refusal::host)?;
    let result = found(result)?;
    let facts = result.iter().flat_map(|proposal| proposal.facts.values());
    let mut readable_facts = true;
    for fact in facts {
        readable_facts = readable_facts && readable(host, &cell, access, &call.actor, fact, false)?;
    }
    if version_of(&cell.owner().read())? != snapshot {
        return Err(snapshot_moved());
    }
    retained.check_authority(host)?;
    let detail = host
        .authorizer
        .disclose_refusal_detail(&RefusalDetailRequest {
            scope: host.scope(),
            actor: &call.actor,
            action_id,
        });
    let sealed = |digest: String, versions: Vec<u64>| {
        let content = Accepted {
            digest,
            until: now.saturating_add(ACCEPTABLE_FOR_MS),
            opened,
            versions,
        };
        seal.seal(&binding, &content.encode(), |nonce| {
            crate::actions::v2::entropy(nonce)
        })
        .map_err(Refusal::host)
    };
    if protected && step == Step::Show {
        let (digest, mut versions) = match (result, readable_facts) {
            (Ok(mut proposal), true) => (proposal.acceptance.take(), proposal.versions().collect()),
            (Ok(_) | Err(_), _) => (None, vec![request.evidence.version]),
        };
        versions.resize(state.compared_records, 0);
        let acceptance = state
            .decided
            .is_none()
            .then(|| sealed(digest.unwrap_or_else(|| "0".repeat(DIGEST_BYTES)), versions))
            .transpose()?;
        return Ok(json!({
            "ok": true,
            "definitionsVersion": retained.version,
            "evidence": request.evidence,
            "protected": {"property": state.property, "opened": opened},
            "finding": state.decided.as_ref().map(|_| Finding::Replay),
            "acceptance": acceptance,
        })
        .to_string());
    }
    let blocked = !readable_facts || result.is_err();
    if step == Step::Accept && blocked {
        return refused(&mut cell, attempted, &refusal);
    }
    if !readable_facts {
        return Err(not_found());
    }
    let mut proposal = match result {
        Err(Finding::Unavailable | Finding::InvalidMapping) => return Err(not_found()),
        Err(finding) => return Ok(json!({"ok":false, "finding":finding}).to_string()),
        Ok(proposal) => proposal,
    };
    let digest = proposal.acceptance.take();
    if let Some(shown) = shown {
        let Some(digest) = digest.filter(|digest| shown.stands(digest, now)) else {
            return refused(&mut cell, attempted, &refusal);
        };
        let sight = sight(
            host,
            &cell,
            &reader,
            artifact.declaration()?,
            (
                &request.evidence,
                protected
                    .then(|| (state.property.as_str().to_owned(), opened))
                    .into_iter()
                    .collect(),
            ),
            (&proposal, &shown.versions),
        );
        if let Err(code) = &sight.records {
            return Err(Refusal::host(code));
        }
        let _kept = cell.owner().keep_sight(sight).map_err(Refusal::host)?;
        saving.set(true);
        let outcome = cell
            .with_definitions_version(retained.version, |cell| {
                accept_stored(
                    cell,
                    &catalog,
                    &call,
                    &authority,
                    &request.evidence,
                    AcceptedContent {
                        content: &digest,
                        recorded_as: &recorded_as(&digest),
                    },
                )
            })
            .map_err(Refusal::host)?;
        return match found(outcome)? {
            Ok(norn_kernel::ActionOutcome::Committed { receipt, .. }) => {
                let stored = cell
                    .owner()
                    .read()
                    .receipt_at(receipt.seq.0)
                    .map_err(|_error| super::receipt_unavailable())?
                    .ok_or_else(super::receipt_unavailable)?;
                Ok(accepted(&stored.hash))
            }
            Ok(norn_kernel::ActionOutcome::Replayed { .. }) | Err(Finding::Replay) => {
                Ok(rejected(&Finding::Replay))
            }
            Err(_) => refused(&mut cell, attempted, &refusal),
        };
    }
    let shown = proposal
        .result
        .keys()
        .map(|binding| {
            let fact = proposal.facts.get(binding).ok_or_else(not_found)?;
            Ok(crate::seen::Subject {
                binding: binding.clone(),
                object_type: fact.object_type.as_str().to_owned(),
                id: fact.key.clone(),
                written: Vec::new(),
            })
        })
        .collect::<Result<Vec<_>, Refusal>>()?;
    let shown_now = crate::seen::ShownNow::new(host, cell.owner(), &reader, (&[], &shown))?;
    for (binding, values) in &mut proposal.result {
        let fact = proposal.facts.get(binding).ok_or_else(not_found)?;
        let withheld = shown_now.withhold((fact.object_type.as_str(), &fact.key), values)?;
        if !withheld.is_empty() {
            proposal
                .not_revealed
                .entry(binding.clone())
                .or_default()
                .extend(withheld);
        }
    }
    proposal.acceptance = digest
        .map(|digest| sealed(digest, proposal.versions().collect()))
        .transpose()?;
    if !detail && let Some(Finding::Contradiction { code }) = &mut proposal.finding {
        *code = "action.precondition".into();
    }
    serde_json::to_string(&Reviewed {
        ok: true,
        definitions_version: retained.version,
        evidence: request.evidence,
        proposal,
    })
    .map_err(Refusal::host)
}

#[cfg(test)]
mod tests {
    use hegel::generators as gs;

    use super::{Accepted, DIGEST_BYTES};

    #[hegel::test(crate::hegel_cases(128))]
    fn an_accepted_code_reads_back_whole_or_not_at_all(tc: hegel::TestCase) {
        let digit = tc.draw(gs::integers::<u8>().min_value(b'0').max_value(b'9'));
        let digest = char::from(digit).to_string().repeat(DIGEST_BYTES);
        let until = tc.draw(gs::integers::<u64>());
        let versions = tc.draw(gs::vecs(gs::integers::<u64>()).max_size(6));
        let opened = tc.draw(gs::booleans());
        let cut = tc.draw(gs::integers::<usize>().min_value(1).max_value(7));
        let content = Accepted {
            digest: digest.clone(),
            until,
            opened,
            versions: versions.clone(),
        }
        .encode();
        let read = |content: &[u8]| {
            Accepted::decode(content)
                .map(|code| (code.digest, code.until, code.opened, code.versions))
        };
        let [same, close, early] = std::array::from_fn(|_| tc.draw(gs::booleans()));
        let now = if close {
            until.saturating_sub(u64::from(early))
        } else {
            tc.draw(gs::integers::<u64>())
        };
        let asked = if same {
            digest.clone()
        } else {
            "a".repeat(DIGEST_BYTES)
        };
        assert_eq!(
            Accepted::decode(&content).map(|code| code.stands(&asked, now)),
            Some(same && now < until)
        );
        assert_eq!(read(&content), Some((digest, until, opened, versions)));
        assert_eq!(read(&[content.as_slice(), &vec![0; cut]].concat()), None);
    }
}
