//! The typed transition from snapshot checks to checks over a sealed commit.
use super::edges::{
    check_acyclic_links, check_cardinality, check_endpoints, check_required_links, live_links_after,
};
use super::law_subjects::check_governing_laws;
use super::post_state::{PostState, VersionPlan};
use super::pre::{
    check_accounting_postings, check_delivery, check_event_limit, check_immutable, check_shape,
    check_versions,
};
use crate::cell_host::{CellCommit, CommitError, CommitVersions, FactKey, LinkKey, LinkMutation};
use crate::commit_check::{InvariantAdmissionError, check_invariants, check_link_authority};
use crate::commit_order::{CommitStage, CommitStages, run_stages};
use crate::creator_stamp::{KernelTrust as Trust, check_protected};
use crate::lifecycle_init::check_lifecycle_writes;
use crate::{CommitModel, CommitView, ObservationAuthorization};
use std::collections::{BTreeMap, BTreeSet};

struct PreStages<'c, 'a, V: ?Sized> {
    model: CommitModel<'c, 'a>,
    view: &'c V,
    trust: Trust<'c>,
}
struct PostStages<'c, 'a, V: ?Sized> {
    post: PostState<'c, 'a, V>,
    links: BTreeMap<FactKey, BTreeSet<LinkKey>>,
    applied_exceptions: Vec<crate::commit_check::CommitLawAudit>,
}
enum Phase<'c, 'a, V: ?Sized> {
    Pre(PreStages<'c, 'a, V>),
    Post(PostStages<'c, 'a, V>),
}
struct LocalStages<'c, 'a, E, C, T, V: ?Sized> {
    phase: Phase<'c, 'a, V>,
    commit: &'c CellCommit<E, C, T>,
    authorization: Option<&'c ObservationAuthorization>,
}

pub(crate) fn check_commit_local_with_audit<E: 'static, C, T, V: CommitView + ?Sized>(
    commit: &CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
    authorization: Option<&ObservationAuthorization>,
    trust: Trust<'_>,
) -> Result<(CommitVersions, Vec<crate::commit_check::CommitLawAudit>), CommitError<V::Error>> {
    let mut stages = LocalStages {
        commit,
        authorization,
        phase: Phase::Pre(PreStages { model, view, trust }),
    };
    run_stages(&mut stages)?;
    match stages.phase {
        Phase::Post(stages) => Ok((stages.post.into_versions(), stages.applied_exceptions)),
        Phase::Pre(_) => unreachable!("run_stages completed without Versions"),
    }
}

pub(crate) fn check_commit_local<E: 'static, C, T, V: CommitView + ?Sized>(
    commit: &CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
    authorization: Option<&ObservationAuthorization>,
    trust: Trust<'_>,
) -> Result<CommitVersions, CommitError<V::Error>> {
    check_commit_local_with_audit(commit, model, view, authorization, trust)
        .map(|(versions, _)| versions)
}

impl<E: 'static, C, T, V: CommitView + ?Sized> CommitStages<CommitError<V::Error>>
    for LocalStages<'_, '_, E, C, T, V>
{
    fn run(&mut self, stage: CommitStage) -> Result<(), CommitError<V::Error>> {
        let commit = self.commit;
        let authorization = self.authorization;
        match &mut self.phase {
            Phase::Pre(pre) => {
                let (model, view, trust) = (pre.model, pre.view, pre.trust);
                match stage {
                    CommitStage::EventLimit => check_event_limit(commit, authorization),
                    CommitStage::Shape => check_shape(commit, model, view, trust.owned_rows())
                        .and_then(|()| check_protected(commit, model, view, authorization, trust)),
                    CommitStage::Accounting => check_accounting_postings(commit, model, view),
                    CommitStage::Delivery => check_delivery(commit, view),
                    CommitStage::Immutable => check_immutable(commit, model, view),
                    CommitStage::Versions => {
                        check_versions(commit, model, view, authorization)?;
                        check_lifecycle_writes(commit, model, view, authorization, trust)?;
                        let plan = VersionPlan::checked(&commit.writes, &commit.links)?;
                        self.phase = Phase::Post(PostStages {
                            post: PostState::seal(commit, model, view, plan)?,
                            links: BTreeMap::new(),
                            applied_exceptions: Vec::new(),
                        });
                        Ok(())
                    }
                    CommitStage::LinkAuthority
                    | CommitStage::Endpoints
                    | CommitStage::LinkValues
                    | CommitStage::Cardinality
                    | CommitStage::RequiredLinks
                    | CommitStage::Acyclic
                    | CommitStage::Invariants
                    | CommitStage::Laws => unreachable!("post stage before Versions"),
                }
            }
            Phase::Post(stages) => {
                let post = &stages.post;
                match stage {
                    CommitStage::LinkAuthority => check_link_authority(commit, post, authorization),
                    CommitStage::Endpoints => {
                        stages.links = live_links_after(commit, post)?;
                        check_endpoints(commit, post, &stages.links)
                    }
                    CommitStage::LinkValues => {
                        for write in &commit.links {
                            if let LinkMutation::Add { values } = &write.mutation {
                                let concrete =
                                    post.concrete(&write.key.source)?.ok_or_else(|| {
                                        CommitError::DanglingLink {
                                            key: Box::new(write.key.clone()),
                                            missing: write.key.source.clone(),
                                        }
                                    })?;
                                post.model().link_values(&concrete, &write.key, values)?;
                            }
                        }
                        Ok(())
                    }
                    CommitStage::Cardinality => check_cardinality(commit, post, &stages.links),
                    CommitStage::RequiredLinks => {
                        check_required_links(commit, post, authorization)?;
                        super::path_equations::check_path_equations(commit, post)
                    }
                    CommitStage::Acyclic => check_acyclic_links(commit, post),
                    CommitStage::Invariants => check_invariants(commit, post, authorization)
                        .map_err(InvariantAdmissionError::into_commit_error),
                    CommitStage::Laws => check_governing_laws(
                        commit,
                        post,
                        authorization,
                        &mut stages.applied_exceptions,
                    ),
                    CommitStage::EventLimit
                    | CommitStage::Shape
                    | CommitStage::Accounting
                    | CommitStage::Delivery
                    | CommitStage::Immutable
                    | CommitStage::Versions => unreachable!("pre stage after Versions"),
                }
            }
        }
    }
}
