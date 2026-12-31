use http::StatusCode;
use norn_cell::{
    InstalledDefinitionSet,
    engine::SqlEngine,
    store::guest::{DefinitionReview, GuestFence},
};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind,
    canonical::domain_hash_hex,
    v2::view::{SortDirection, ViewIrV2},
};
use serde_json::{Value, value::RawValue};
use sha2::{Digest as _, Sha256};

use super::{
    GuestDraft, GuestPreflight, GuestPublish, GuestReceipt, GuestReview, GuestScope,
    GuestSelection, GuestSubmission, GuestViewOrder, GuestViewSettings, denied,
    journal::{Customer, Event, Grant, StoredProposal},
    routes::{Request, decode},
    seconds, stale, valid_id,
};
use crate::{
    LocalActor,
    cell_definitions::{DefinitionsApplied, refused},
    change_lock::Turn,
    kernel_set,
    policy::{PolicyObjectAccess, with_actor},
    provision::tenant_artifacts,
    refusal::Refusal,
    route_table::Installing,
    scope::ScopeQuery,
};

fn unsupported() -> Refusal {
    Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "guest.unsupported_change",
        "the proposed change is outside the supported review scope",
        "submit one compiled staging entity changing only the approved view's order or default page size",
    )
}

struct Target {
    active: InstalledDefinitionSet,
    rest: Value,
    view: ViewIrV2,
}

fn split_view(artifact: &ArtifactEnvelope, view_id: &str) -> Result<(Value, ViewIrV2), Refusal> {
    if artifact.kind() != ArtifactKind::Entity {
        return Err(unsupported());
    }
    let mut document = serde_json::to_value(artifact).map_err(Refusal::host)?;
    let views = document
        .pointer_mut("/payload/extensions/norn.v2~11.0.0/views")
        .and_then(Value::as_array_mut)
        .ok_or_else(unsupported)?;
    let mut matching = views
        .iter_mut()
        .filter(|v| v.get("viewId").and_then(Value::as_str) == Some(view_id));
    let selected = matching.next().ok_or_else(unsupported)?.take();
    if matching.next().is_some() {
        return Err(unsupported());
    }
    let view = serde_json::from_value(selected).map_err(|_error| unsupported())?;
    Ok((document, view))
}

fn target<E: SqlEngine>(request: &Request<'_, E>, grant: &Grant) -> Result<Target, Refusal> {
    let GuestScope::Proposal {
        artifact_id,
        view_id,
        version,
    } = &grant.approval.scope
    else {
        return Err(denied());
    };
    let cell = request.runtime.scope();
    if cell.environment_id != "staging"
        || kernel_set::is_reserved(artifact_id)
        || cfg!(target_arch = "wasm32")
    {
        return Err(denied());
    }
    let active = request
        .runtime
        .host()
        .active_definitions()?
        .ok_or_else(denied)?;
    if active.version != *version
        || request
            .snapshot
            .definitions()
            .is_none_or(|(v, id)| *v != *version || id != &active.receipt_sha256)
        || kernel_set::base_ids(active.admission_receipt.as_deref())
            .map_err(Refusal::host)?
            .contains(artifact_id)
    {
        return Err(denied());
    }
    let artifact = kernel_set::retained_artifacts(&active.canonical_set)
        .map_err(Refusal::host)?
        .into_iter()
        .find(|a| a.artifact_id == *artifact_id && a.scope == cell.as_scope_ref())
        .ok_or_else(denied)?;
    let (rest, view) = split_view(&artifact, view_id).map_err(|_error| denied())?;
    Ok(Target { active, rest, view })
}

pub(super) fn authorize_customer_view<E: SqlEngine>(
    request: &Request<'_, E>,
    grant: &Grant,
    actor: &LocalActor,
) -> Result<(), Refusal> {
    let GuestScope::Proposal { view_id, .. } = &grant.approval.scope else {
        return Err(denied());
    };
    with_actor(Some(actor), || {
        crate::view_routes::authorize_view(
            request.runtime.host(),
            (&request.query, Some(&actor.user_id)),
            view_id,
            &PolicyObjectAccess,
        )
        .map(drop)
        .map_err(|_refusal| denied())
    })
}

pub(super) fn check_scope<E: SqlEngine>(
    request: &Request<'_, E>,
    grant: &Grant,
) -> Result<(), Refusal> {
    target(request, grant).map(|_| ())
}

impl From<&ViewIrV2> for GuestViewSettings {
    fn from(view: &ViewIrV2) -> Self {
        Self {
            default_limit: view.default_limit,
            order_by: view
                .order_by
                .iter()
                .map(|sort| GuestViewOrder {
                    column: sort.column.clone(),
                    descending: sort.direction == SortDirection::Desc,
                })
                .collect(),
        }
    }
}

struct Candidate {
    selection: GuestSelection,
    before: GuestViewSettings,
    after: GuestViewSettings,
    version: u64,
}

fn validate<'a, E: SqlEngine>(
    request: &Request<'a, E>,
    grant: &Grant,
    draft: &GuestDraft,
) -> Result<(Candidate, Turn<'a>), Refusal> {
    if !valid_id(&draft.proposal_id)
        || norn_ir::canonical::nfc(&draft.artifact_json) != draft.artifact_json
    {
        return Err(unsupported());
    }
    let Target {
        active,
        rest,
        mut view,
    } = target(request, grant)?;
    kernel_set::reject_lossy_ir_numbers(&draft.artifact_json).map_err(|_error| unsupported())?;
    let raw = RawValue::from_string(draft.artifact_json.clone()).map_err(|_error| unsupported())?;
    let tenant = tenant_artifacts(request.runtime.scope(), &[raw], refused)
        .map_err(|_error| unsupported())?;
    let artifact = tenant.first().ok_or_else(unsupported)?;
    let (remaining, proposed) = split_view(artifact, &view.view_id)?;
    let before = GuestViewSettings::from(&view);
    if rest != remaining || view == proposed {
        return Err(unsupported());
    }
    view.default_limit = proposed.default_limit;
    view.order_by.clone_from(&proposed.order_by);
    if view != proposed || view.default_limit == 0 || view.default_limit > view.max_limit {
        return Err(unsupported());
    }
    let turn = request.runtime.definition_turn()?;
    let admitted = kernel_set::admit_over(
        &turn,
        &active.canonical_set,
        active.admission_receipt.as_deref(),
        &tenant,
    )
    .map_err(|_refusal| unsupported())?;
    request
        .runtime
        .host()
        .check_pack_seal(&active, admitted.canonical_set())
        .map_err(|_refusal| denied())?;
    let digest = domain_hash_hex(
        b"norn.guest.proposal/1",
        &(
            request.runtime.scope(),
            &grant.binding,
            &grant.approval,
            &grant.sponsor,
            request.snapshot.definitions(),
            &draft.proposal_id,
            format!("{:x}", Sha256::digest(draft.artifact_json.as_bytes())),
            admitted.receipt_sha256(),
        ),
    )
    .map_err(Refusal::host)?;
    let candidate = Candidate {
        selection: GuestSelection {
            grant: grant.binding.clone(),
            proposal_id: draft.proposal_id.clone(),
            digest,
        },
        before,
        after: GuestViewSettings::from(&proposed),
        version: active.version,
    };
    Ok((candidate, turn))
}

fn pin<E: SqlEngine>(
    request: &Request<'_, E>,
    selection: &GuestSelection,
) -> Result<String, Refusal> {
    let cell = request.runtime.host().cell()?;
    let snapshot = cell
        .owner()
        .definition_snapshot(&selection.digest)
        .map_err(Refusal::host)?;
    Ok(snapshot.handle().to_owned())
}

fn retained<E: SqlEngine>(
    request: &Request<'_, E>,
    proposal: &StoredProposal,
) -> Result<GuestSubmission, Refusal> {
    let raw = request
        .runtime
        .host()
        .cell()?
        .retained_guest_event(&request.snapshot, proposal.commit_seq)
        .map_err(|_error| stale())?;
    let Event::Proposed {
        selection,
        submission,
    } = norn_ir::runtime::decode(&raw).map_err(|_error| denied())?
    else {
        return Err(denied());
    };
    if selection != proposal.selection {
        return Err(denied());
    }
    Ok(*submission)
}

#[utoipa::path(post, path = "/v1/guest/proposals:preflight", operation_id = "preflight_guest_proposal", params(ScopeQuery),
    request_body = GuestDraft, responses((status = 200, description = "Review scope and preflight for these exact bytes", body = GuestPreflight),
    (status = 400, description = "Invalid request", body = Refusal),
    (status = 401, description = "Signed identity required", body = Refusal),
    (status = 403, description = "Guest proposal unavailable", body = Refusal),
    (status = 409, description = "Proposal already submitted", body = Refusal),
    (status = 422, description = "Unsupported change", body = Refusal),
    (status = 503, description = "Another change of definitions is still being checked (`defs.busy`, retryable)", body = Refusal)))]
pub(super) fn preflight<E: SqlEngine>(
    request: &Request<'_, E>,
    body: &str,
) -> Result<GuestPreflight, Refusal> {
    let grant = request.guest()?;
    let draft: GuestDraft = decode(body)?;
    let selection = validate(request, grant, &draft)?.0.selection;
    if request.journal.proposal(&selection).is_some() {
        return Err(stale());
    }
    let preflight = pin(request, &selection)?;
    request.check_snapshot(grant.approval.expires_at)?;
    Ok(GuestPreflight {
        selection,
        preflight,
    })
}

#[utoipa::path(post, path = "/v1/guest/proposals", operation_id = "submit_guest_proposal", params(ScopeQuery),
    request_body = GuestSubmission, responses((status = 200, description = "Durable submission or authenticated replay", body = GuestReceipt),
    (status = 400, description = "Invalid request", body = Refusal),
    (status = 401, description = "Signed identity required", body = Refusal),
    (status = 403, description = "Guest proposal unavailable", body = Refusal),
    (status = 409, description = "Proposal or preflight changed", body = Refusal),
    (status = 422, description = "Unsupported change", body = Refusal),
    (status = 503, description = "Another change of definitions is still being checked (`defs.busy`, retryable)", body = Refusal)))]
pub(super) fn submit<E: SqlEngine>(
    request: &Request<'_, E>,
    body: &str,
) -> Result<GuestReceipt, Refusal> {
    let grant = request.guest()?;
    if !crate::guest::admission::permits(request.session(), super::admission::Channel::Proposal) {
        return Err(denied());
    }
    let submission: GuestSubmission = decode(body)?;
    let selection = validate(request, grant, &submission.draft)?.0.selection;
    if let Some(prior) = request.journal.proposal(&selection) {
        if selection != prior.selection || prior.published {
            return Err(stale());
        }
        let previous = retained(request, prior)?;
        if previous.draft != submission.draft || previous.preflight != submission.preflight {
            return Err(stale());
        }
        request.check_snapshot(grant.approval.expires_at)?;
        return Ok(GuestReceipt {
            selection,
            commit_seq: prior.commit_seq,
            replayed: true,
        });
    }
    if pin(request, &selection)? != submission.preflight {
        return Err(stale());
    }
    let event = Event::Proposed {
        selection: selection.clone(),
        submission: Box::new(submission),
    };
    let commit_seq = request.commit(&event, grant.approval.expires_at)?;
    Ok(GuestReceipt {
        selection,
        commit_seq,
        replayed: false,
    })
}

pub(crate) struct Publication<'a> {
    fence: GuestFence<'a>,
    event: Value,
}

impl<'a> Publication<'a> {
    pub(crate) fn attach(self, review: DefinitionReview<'a>) -> (DefinitionReview<'a>, Value) {
        (review.with_guest(self.fence), self.event)
    }
}

struct Review<'a> {
    turn: Turn<'a>,
    candidate: Candidate,
    grant: Grant,
    customer: Customer,
    actor: LocalActor,
    draft: GuestDraft,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Change<'a> {
    artifacts: [&'a RawValue; 1],
    expected_version: u64,
    impact_context: String,
    expected_snapshot: Option<&'a str>,
}

impl Review<'_> {
    fn definitions(&self, expected: Option<&str>) -> Result<String, Refusal> {
        if !crate::guest::admission::independent(self.grant.person(), self.customer.person()) {
            return Err(denied());
        }
        let context = domain_hash_hex(
            b"norn.guest.publish/1",
            &(&self.candidate.selection, &self.customer),
        )
        .map_err(Refusal::host)?;
        let artifact =
            RawValue::from_string(self.draft.artifact_json.clone()).map_err(Refusal::host)?;
        serde_json::to_string(&Change {
            artifacts: [&artifact],
            expected_version: self.candidate.version,
            impact_context: context,
            expected_snapshot: expected,
        })
        .map_err(Refusal::host)
    }
}

fn reviewed<'a, E: SqlEngine>(
    request: &Request<'a, E>,
    selection: &GuestSelection,
) -> Result<Review<'a>, Refusal> {
    let (customer, actor) = request.customer()?;
    let grant = request.journal.selected(&selection.grant)?;
    if !grant.live(seconds(request.now_ms)) || !grant.independent(&customer) {
        return Err(denied());
    }
    authorize_customer_view(request, &grant, &actor)?;
    let proposal = request
        .journal
        .proposal(selection)
        .filter(|stored| !stored.published && stored.selection == *selection)
        .ok_or_else(stale)?;
    let draft = retained(request, proposal)?.draft;
    let (candidate, turn) = validate(request, &grant, &draft)?;
    if candidate.selection != *selection {
        return Err(stale());
    }
    Ok(Review {
        turn,
        candidate,
        grant,
        customer,
        actor,
        draft,
    })
}

#[utoipa::path(post, path = "/v1/guest/proposals:review", operation_id = "review_guest_proposal", params(ScopeQuery),
    request_body = GuestSelection, responses((status = 200, description = "Exact proposal and independent customer impact review", body = GuestReview),
    (status = 400, description = "Invalid request", body = Refusal),
    (status = 401, description = "Signed identity required", body = Refusal),
    (status = 403, description = "Review unavailable", body = Refusal),
    (status = 409, description = "Review is stale", body = Refusal),
    (status = 422, description = "Unsupported change", body = Refusal),
    (status = 503, description = "Another change of definitions is still being checked (`defs.busy`, retryable)", body = Refusal)))]
pub(super) fn review<E: SqlEngine>(
    request: &Request<'_, E>,
    body: &str,
) -> Result<GuestReview, Refusal> {
    let selection: GuestSelection = decode(body)?;
    let change = reviewed(request, &selection)?;
    let plan = request.runtime.plan_in_turn(
        &change.turn,
        &request.query,
        Some(&change.actor),
        &change.definitions(None)?,
    )?;
    if plan.impact_snapshot.is_none()
        || plan.unchanged
        || plan.changed.len() != 1
        || !plan.added.is_empty()
    {
        return Err(stale());
    }
    request.check_snapshot(change.grant.approval.expires_at)?;
    Ok(GuestReview {
        selection,
        draft: change.draft,
        scope: change.grant.approval.scope,
        before: change.candidate.before,
        after: change.candidate.after,
        plan,
    })
}

#[utoipa::path(post, path = "/v1/guest/proposals:publish", operation_id = "publish_guest_proposal", params(ScopeQuery),
    request_body = GuestPublish, responses((status = 200, description = "Change installed by the reviewing customer", body = DefinitionsApplied),
    (status = 400, description = "Invalid request", body = Refusal),
    (status = 401, description = "Signed identity required", body = Refusal),
    (status = 403, description = "Publication unavailable", body = Refusal),
    (status = 409, description = "Review is stale", body = Refusal),
    (status = 422, description = "Unsupported change", body = Refusal),
    (status = 503, description = "Another change of definitions is still being checked (`defs.busy`, retryable)", body = Refusal)))]
pub(super) fn publish<E: SqlEngine>(
    request: &Request<'_, E>,
    by: &Installing,
    body: &str,
) -> Result<DefinitionsApplied, Refusal> {
    let GuestPublish {
        selection,
        expected_snapshot,
    } = decode(body)?;
    let change = reviewed(request, &selection)?;
    let body = change.definitions(Some(&expected_snapshot))?;
    let expires_at = change.grant.approval.expires_at;
    request.check_snapshot(expires_at)?;
    let event = Event::Published {
        customer: change.customer,
        selection,
        snapshot: expected_snapshot,
    };
    let live =
        |at_ms| request.live(expires_at) && seconds(at_ms) < expires_at.min(request.token_expiry());
    let publication = Publication {
        fence: request.snapshot.fence(&live),
        event: serde_json::to_value(event).map_err(Refusal::host)?,
    };
    request.runtime.apply_in_turn(
        by,
        &change.turn,
        &request.query,
        Some(&change.actor),
        &body,
        Some(publication),
    )
}
