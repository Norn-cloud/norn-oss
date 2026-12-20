use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_cell::{CellError, LedgerHead, engine::SqlEngine, store::guest::GuestSnapshot};
use serde::{Deserialize, Serialize};

use super::{
    Authority, Credential, GuestActivity, GuestApproval, GuestBinding, GuestChange, GuestScope,
    GuestSelection, GuestSubmission,
    admission::{GrantVersion, Person},
    denied, seconds, stale, valid_id, valid_subject,
};
use crate::{CellRuntime, refusal::Refusal};

const AUDIT_WINDOW: usize = 100;
const MAX_BATCH: usize = 256;
const MAX_FIELDS: usize = 32;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Customer {
    pub issuer: String,
    pub subject: String,
    pub person_id: String,
}

#[derive(Clone)]
pub(super) struct Grant {
    pub binding: GuestBinding,
    pub approval: GuestApproval,
    pub sponsor: Customer,
    pub issued_at: u64,
    pub revoked: bool,
}

impl GuestBinding {
    fn version(&self) -> GrantVersion<'_> {
        GrantVersion {
            grant: &self.grant_id,
            generation: self.generation,
            revision: self.revision,
        }
    }
}

impl Customer {
    pub(super) fn person(&self) -> Person<'_> {
        Person {
            issuer: &self.issuer,
            subject: &self.subject,
            local: &self.person_id,
        }
    }
}

impl Grant {
    pub(super) fn person(&self) -> Person<'_> {
        Person {
            issuer: &self.sponsor.issuer,
            subject: &self.approval.subject,
            local: &self.approval.person_id,
        }
    }

    pub(super) fn live(&self, now: u64) -> bool {
        !self.revoked && now >= self.issued_at && now < self.approval.expires_at
    }

    pub(super) fn independent(&self, customer: &Customer) -> bool {
        crate::guest::admission::independent(self.person(), customer.person())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Event {
    Change {
        customer: Customer,
        change: Box<GuestChange>,
    },
    Evidence {
        grant: GuestBinding,
        allowed: bool,
    },
    Proposed {
        selection: GuestSelection,
        submission: Box<GuestSubmission>,
    },
    Published {
        customer: Customer,
        selection: GuestSelection,
        snapshot: String,
    },
}

pub(super) struct StoredProposal {
    pub selection: GuestSelection,
    pub commit_seq: u64,
    pub published: bool,
}

#[derive(Default)]
pub(crate) struct Journal {
    unavailable: bool,
    head: Option<LedgerHead>,
    people: BTreeMap<(String, String), String>,
    grants: BTreeMap<String, Grant>,
    proposals: BTreeMap<(GuestBinding, String), StoredProposal>,
    activities: BTreeMap<String, VecDeque<GuestActivity>>,
}

impl GuestScope {
    pub(super) fn valid(&self, environment: &str) -> bool {
        match self {
            Self::Evidence {
                object_type,
                object_id,
                version,
                fields,
            } => {
                valid_id(object_type)
                    && valid_subject(object_id)
                    && *version > 0
                    && (1..=MAX_FIELDS).contains(&fields.len())
                    && fields.iter().all(|field| valid_id(field))
                    && fields.iter().collect::<BTreeSet<_>>().len() == fields.len()
            }
            Self::Proposal {
                artifact_id,
                view_id,
                version,
            } => {
                environment == "staging"
                    && *version > 0
                    && valid_id(artifact_id)
                    && valid_id(view_id)
            }
        }
    }
}

impl Journal {
    pub(super) fn load<E: SqlEngine>(
        &mut self,
        runtime: &CellRuntime<E>,
    ) -> Result<GuestSnapshot, Refusal> {
        if self.unavailable {
            return Err(denied());
        }
        let start = self.head.clone().unwrap_or_else(LedgerHead::genesis);
        let cell = runtime.host().cell()?;
        let loaded = cell.guest_snapshot(&start, |seq, at, data| {
            let event: Event = norn_ir::runtime::decode(data).map_err(CellError::Encoding)?;
            self.apply(event, seq, at, &runtime.scope().environment_id)
                .map_err(|_refusal| CellError::ComputeRefused("guest.history_unavailable"))
        });
        let snapshot = match loaded {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.unavailable = true;
                return Err(Refusal::host(error));
            }
        };
        self.head = Some(snapshot.head.clone());
        if snapshot.definitions.is_none()
            || runtime.host().authorizer.authority_identity() != snapshot.definitions
        {
            return Err(denied());
        }
        Ok(snapshot)
    }

    fn activity(
        &mut self,
        seq: u64,
        at: u64,
        actor: &str,
        operation: &str,
        grant: GuestBinding,
        proposal: Option<GuestSelection>,
    ) {
        let history = self.activities.entry(grant.grant_id.clone()).or_default();
        if history.len() > AUDIT_WINDOW {
            history.pop_front();
        }
        history.push_back(GuestActivity {
            commit_seq: seq,
            at_ms: at,
            person_id: actor.to_owned(),
            operation: operation.to_owned(),
            proposal,
            grant,
        });
    }

    pub(super) fn audit(&self, id: &str) -> Result<(&Grant, Vec<GuestActivity>, bool), Refusal> {
        let grant = self.grants.get(id).ok_or_else(denied)?;
        let history = self.activities.get(id).ok_or_else(denied)?;
        Ok((
            grant,
            history.iter().rev().take(AUDIT_WINDOW).cloned().collect(),
            history.len() > AUDIT_WINDOW,
        ))
    }

    pub(super) fn proposal(&self, selection: &GuestSelection) -> Option<&StoredProposal> {
        self.proposals
            .get(&(selection.grant.clone(), selection.proposal_id.clone()))
    }

    fn proposal_grant(&self, selection: &GuestSelection, at: u64) -> Result<Grant, Refusal> {
        let grant = self.selected(&selection.grant)?;
        if !matches!(grant.approval.scope, GuestScope::Proposal { .. }) || !grant.live(seconds(at))
        {
            return Err(denied());
        }
        Ok(grant)
    }

    fn apply(&mut self, event: Event, seq: u64, at: u64, env: &str) -> Result<(), Refusal> {
        match event {
            Event::Change { customer, change } => {
                let (operation, grants) = self.transition(&customer, &change, seconds(at), env)?;
                self.people.insert(
                    (customer.issuer.clone(), customer.subject),
                    customer.person_id.clone(),
                );
                for grant in grants {
                    self.people.insert(
                        (grant.sponsor.issuer.clone(), grant.approval.subject.clone()),
                        grant.approval.person_id.clone(),
                    );
                    self.activity(
                        seq,
                        at,
                        &customer.person_id,
                        operation,
                        grant.binding.clone(),
                        None,
                    );
                    self.grants.insert(grant.binding.grant_id.clone(), grant);
                }
            }
            Event::Proposed {
                selection,
                submission,
            } => {
                let grant = self.proposal_grant(&selection, at)?;
                if self.proposal(&selection).is_some()
                    || !valid_id(&selection.proposal_id)
                    || selection.proposal_id != submission.draft.proposal_id
                    || submission.preflight.is_empty()
                {
                    return Err(denied());
                }
                self.proposals.insert(
                    (selection.grant.clone(), selection.proposal_id.clone()),
                    StoredProposal {
                        selection: selection.clone(),
                        commit_seq: seq,
                        published: false,
                    },
                );
                self.activity(
                    seq,
                    at,
                    &grant.approval.person_id,
                    "proposed",
                    grant.binding,
                    Some(selection),
                );
            }
            Event::Published {
                customer,
                selection,
                snapshot,
            } => {
                let grant = self.proposal_grant(&selection, at)?;
                if !self.customer_matches(&customer)
                    || !grant.independent(&customer)
                    || customer.issuer != grant.sponsor.issuer
                    || snapshot.is_empty()
                {
                    return Err(denied());
                }
                let proposal = self
                    .proposals
                    .get_mut(&(selection.grant.clone(), selection.proposal_id.clone()))
                    .filter(|p| p.selection == selection && !p.published)
                    .ok_or_else(denied)?;
                proposal.published = true;
                self.people.insert(
                    (customer.issuer, customer.subject),
                    customer.person_id.clone(),
                );
                self.activity(
                    seq,
                    at,
                    &customer.person_id,
                    "published",
                    grant.binding,
                    Some(selection),
                );
            }
            Event::Evidence { grant, allowed } => {
                let current = self.grants.get(&grant.grant_id).ok_or_else(denied)?;
                if allowed && (current.binding != grant || !current.live(seconds(at))) {
                    return Err(denied());
                }
                let actor = current.approval.person_id.clone();
                self.activity(
                    seq,
                    at,
                    &actor,
                    if allowed { "evidenceRead" } else { "refused" },
                    grant,
                    None,
                );
            }
        }
        Ok(())
    }

    fn matches(&self, issuer: &str, subject: &str, person: &str) -> bool {
        valid_id(person)
            && valid_subject(subject)
            && !issuer.trim().is_empty()
            && self
                .people
                .get(&(issuer.to_owned(), subject.to_owned()))
                .is_none_or(|id| id == person)
    }

    pub(super) fn customer_matches(&self, customer: &Customer) -> bool {
        self.matches(&customer.issuer, &customer.subject, &customer.person_id)
    }

    pub(super) fn named<'a>(
        &self,
        credential: &'a Credential,
    ) -> Option<(&Grant, &'a GuestBinding)> {
        let Authority::Guest(binding) = &credential.authority else {
            return None;
        };
        let grant = self.grants.get(&binding.grant_id)?;
        (grant.sponsor.issuer == credential.issuer && grant.approval.subject == credential.subject)
            .then_some((grant, binding))
    }

    pub(super) fn resolve(&self, credential: &Credential, now: u64) -> Result<&Grant, Refusal> {
        let (current, binding) = self.named(credential).ok_or_else(denied)?;
        if !crate::guest::admission::current_grant(
            current.binding.version(),
            binding.version(),
            current.issued_at,
            credential.issued_at,
            now,
            current.approval.expires_at,
            current.revoked,
        ) {
            return Err(denied());
        }
        Ok(current)
    }

    pub(super) fn selected(&self, binding: &GuestBinding) -> Result<Grant, Refusal> {
        self.grants
            .get(&binding.grant_id)
            .filter(|grant| grant.binding == *binding)
            .cloned()
            .ok_or_else(stale)
    }

    fn valid_expiry(now: u64, expires_at: u64) -> bool {
        expires_at > now && expires_at.checked_mul(1000).is_some()
    }

    pub(super) fn transition(
        &self,
        customer: &Customer,
        change: &GuestChange,
        now: u64,
        env: &str,
    ) -> Result<(&'static str, Vec<Grant>), Refusal> {
        if !self.customer_matches(customer) {
            return Err(denied());
        }
        let (operation, mut grants) = match change {
            GuestChange::Approve { approval } => {
                if !valid_id(&approval.grant_id)
                    || self.grants.contains_key(&approval.grant_id)
                    || !self.matches(&customer.issuer, &approval.subject, &approval.person_id)
                    || !valid_id(&approval.firm_id)
                    || !valid_id(&approval.engagement_id)
                    || norn_kernel::validate_accountable_person(Some(&approval.purpose)).is_none()
                    || !approval.scope.valid(env)
                    || !Self::valid_expiry(now, approval.expires_at)
                {
                    return Err(denied());
                }
                let grant = Grant {
                    binding: GuestBinding {
                        grant_id: approval.grant_id.clone(),
                        generation: 1,
                        revision: 0,
                    },
                    approval: approval.as_ref().clone(),
                    sponsor: customer.clone(),
                    issued_at: now,
                    revoked: false,
                };
                ("approved", vec![grant])
            }
            GuestChange::Renew { grant, expires_at }
            | GuestChange::Reissue { grant, expires_at } => {
                let mut current = self.selected(grant)?;
                let reissue = matches!(change, GuestChange::Reissue { .. });
                if current.sponsor.issuer != customer.issuer
                    || current.live(now) == reissue
                    || !Self::valid_expiry(now, *expires_at)
                    || (!reissue && *expires_at <= current.approval.expires_at)
                {
                    return Err(denied());
                }
                if reissue {
                    current.binding.generation = current
                        .binding
                        .generation
                        .checked_add(1)
                        .ok_or_else(denied)?;
                }
                current.sponsor = customer.clone();
                current.issued_at = now;
                current.approval.expires_at = *expires_at;
                current.revoked = false;
                (if reissue { "reissued" } else { "renewed" }, vec![current])
            }
            GuestChange::Revoke { grant } => {
                let current = self.selected(grant)?;
                if current.revoked {
                    return Err(stale());
                }
                ("revoked", vec![current])
            }
            GuestChange::RevokeEngagement {
                firm_id,
                engagement_id,
            } => {
                let selected = self
                    .grants
                    .values()
                    .filter(|grant| {
                        !grant.revoked
                            && grant.approval.firm_id == *firm_id
                            && grant.approval.engagement_id == *engagement_id
                    })
                    .take(MAX_BATCH.saturating_add(1))
                    .cloned()
                    .collect::<Vec<_>>();
                if selected.is_empty() || selected.len() > MAX_BATCH {
                    return Err(stale());
                }
                ("revoked", selected)
            }
        };
        for grant in &mut grants {
            if matches!(
                change,
                GuestChange::Revoke { .. } | GuestChange::RevokeEngagement { .. }
            ) {
                grant.revoked = true;
            } else if !grant.independent(customer) {
                return Err(denied());
            }
            grant.binding.revision = grant.binding.revision.checked_add(1).ok_or_else(denied)?;
        }
        Ok((operation, grants))
    }
}
