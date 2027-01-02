use std::collections::BTreeSet;

use norn_ir::{ArtifactEnvelope, ArtifactKind};

use crate::Diagnostic;
use crate::entity_artifacts::{EntityArtifactSetContext, check_entity_layer_with_markings};
use crate::entity_scopes::AdmissionViews;

use super::parallel::{join, workers};
use super::timing::{CheckPhase, Observe};
use super::{Ring0ArtifactSetPhases, resolve_artifact_set_with_scopes};

pub(super) fn check_findings_only(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
    local: &mut impl FnMut(&ArtifactEnvelope) -> Vec<Diagnostic>,
    observe: Observe<'_>,
) -> (Vec<Vec<Diagnostic>>, Vec<Diagnostic>, Vec<Diagnostic>) {
    let (_resolved_ok, per_artifact, pre_ux_set, post_ux_set, ()) =
        run_phases_borrowed(artifacts, context, local, observe, |_, _, _, _| ());
    (per_artifact, pre_ux_set, post_ux_set)
}

pub(super) fn check_phases<T: Default>(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
    local: &mut impl FnMut(&ArtifactEnvelope) -> Vec<Diagnostic>,
    observe: Observe<'_>,
    after_ring0: impl for<'a> FnOnce(
        &'a [ArtifactEnvelope],
        &EntityArtifactSetContext<'a>,
        &crate::entity_scopes::ScopedViews<'a>,
        bool,
    ) -> T,
) -> (Ring0ArtifactSetPhases, T) {
    let (resolved_ok, per_artifact, pre_ux_set, post_ux_set, after) =
        run_phases_borrowed(artifacts, context, local, observe, after_ring0);
    (
        Ring0ArtifactSetPhases {
            resolved_ok,
            normalized_artifacts: artifacts.to_vec(),
            normalized_base: context.base.to_vec(),
            per_artifact,
            pre_ux_set,
            post_ux_set,
        },
        after,
    )
}

fn run_phases_borrowed<T: Default>(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
    local: &mut impl FnMut(&ArtifactEnvelope) -> Vec<Diagnostic>,
    observe: Observe<'_>,
    after_ring0: impl for<'a> FnOnce(
        &'a [ArtifactEnvelope],
        &EntityArtifactSetContext<'a>,
        &crate::entity_scopes::ScopedViews<'a>,
        bool,
    ) -> T,
) -> (
    bool,
    Vec<Vec<Diagnostic>>,
    Vec<Diagnostic>,
    Vec<Diagnostic>,
    T,
) {
    let base = context.base;
    let resolution = observe.run(CheckPhase::Resolve, || {
        resolve_artifact_set_with_scopes(artifacts, base)
    });
    let kinds: BTreeSet<_> = artifacts.iter().map(ArtifactEnvelope::kind).collect();
    let set = SetPasses {
        artifacts,
        context,
        kinds: &kinds,
        observe,
    };
    let views = AdmissionViews::new(artifacts, base, context.registry);
    let raw_pins = (base, artifacts);
    let lanes = if artifacts.len() >= 24 { workers(4) } else { 1 };
    let (per_artifact, (resolved_ok, pre_ux_set, mut post_ux_set, units)) = join(
        lanes > 1,
        || {
            observe.run(CheckPhase::PerArtifact, || {
                artifacts.iter().map(local).collect::<Vec<_>>()
            })
        },
        || match &resolution {
            Ok((_, scope_diags)) => {
                let (pre, post, units) = set.resolved(raw_pins, lanes, &views, scope_diags);
                (true, pre, post, units)
            }
            Err(resolution) => {
                let mut post = set.markings();
                post.retain(|finding| {
                    !crate::policy_targets::may_come_from_a_missing_pack(finding)
                });
                post.extend(resolution.iter().cloned());
                (false, Vec::new(), post, set.units())
            }
        },
    );
    post_ux_set.extend(units);
    let red_team_eligible = resolved_ok
        && !per_artifact.iter().flatten().any(Diagnostic::is_error)
        && [
            ArtifactKind::Entity,
            ArtifactKind::Action,
            ArtifactKind::Policy,
        ]
        .iter()
        .any(|kind| kinds.contains(kind));
    post_ux_set.extend(observe.when(red_team_eligible, CheckPhase::RedTeam, || {
        crate::red_team::check_admission(artifacts, views.registered())
    }));
    let after = if resolved_ok {
        let clean = !per_artifact
            .iter()
            .flatten()
            .chain(&pre_ux_set)
            .chain(&post_ux_set)
            .any(Diagnostic::is_error);
        after_ring0(artifacts, context, views.registered(), clean)
    } else {
        T::default()
    };
    (resolved_ok, per_artifact, pre_ux_set, post_ux_set, after)
}

struct SetPasses<'a> {
    artifacts: &'a [ArtifactEnvelope],
    context: &'a EntityArtifactSetContext<'a>,
    kinds: &'a BTreeSet<ArtifactKind>,
    observe: Observe<'a>,
}

struct Independent {
    early: Vec<Diagnostic>,
    consumption: Vec<Diagnostic>,
    markings: Vec<Diagnostic>,
    deontic: Vec<Diagnostic>,
    formal: Vec<Diagnostic>,
    units: Vec<Diagnostic>,
}

impl<'a> SetPasses<'a> {
    fn resolved(
        &self,
        raw_pins: (&'a [ArtifactEnvelope], &'a [ArtifactEnvelope]),
        lanes: usize,
        views: &AdmissionViews<'a>,
        scope_diags: &[Diagnostic],
    ) -> (Vec<Diagnostic>, Vec<Diagnostic>, Vec<Diagnostic>) {
        let (
            Independent {
                early,
                consumption,
                markings,
                deontic,
                formal,
                units,
            },
            later,
        ) = join(
            lanes > 2,
            || self.independent(views.registered(), scope_diags),
            || self.later(raw_pins, views),
        );
        (
            early.into_iter().chain(consumption).collect(),
            markings
                .into_iter()
                .chain(deontic)
                .chain(later)
                .chain(formal)
                .collect(),
            units,
        )
    }

    fn markings(&self) -> Vec<Diagnostic> {
        self.observe.run(CheckPhase::Markings, || {
            let mut findings = crate::markings::check_references(self.artifacts, self.context.base);
            findings.extend(crate::policy_targets::check(
                self.artifacts,
                self.context.base,
            ));
            findings.extend(crate::personal::check(self.artifacts, self.context.base));
            findings
        })
    }

    fn units(&self) -> Vec<Diagnostic> {
        self.observe.run(CheckPhase::Units, || {
            crate::unit_admission::check(self.artifacts, self.context.base)
        })
    }

    fn independent(
        &self,
        views: &crate::entity_scopes::ScopedViews<'a>,
        scope_diags: &[Diagnostic],
    ) -> Independent {
        let artifacts = self.artifacts;
        let base = self.context.base;
        let observe = self.observe;
        let markings = self.markings();
        let mut early = observe.run(CheckPhase::EntityModel, || {
            check_entity_layer_with_markings(artifacts, self.context, markings.clone(), views)
        });
        early.extend(observe.run(CheckPhase::ReferenceScopes, || scope_diags.to_vec()));
        early.extend(observe.when(
            self.kinds.contains(&ArtifactKind::BusinessPack)
                || base.iter().any(|a| a.kind() == ArtifactKind::BusinessPack),
            CheckPhase::PackInstances,
            || super::pack_instances::check_pack_instances(artifacts, base),
        ));
        early.extend(observe.run(CheckPhase::V2Programs, || {
            let mut findings = crate::v2_ext::check_all_scoped(artifacts, base, views);
            if !findings.iter().any(Diagnostic::is_error) {
                findings.extend(crate::obligations::conservation::check_artifact_set(
                    artifacts, base,
                ));
            }
            findings.extend(crate::v2_ext::standing_laws::check(artifacts, base));
            findings.extend(crate::v2_ext::interface_links::check(artifacts, base));
            findings
        }));
        early.extend(observe.when(
            self.kinds.contains(&ArtifactKind::Connector),
            CheckPhase::ToolEffects,
            || {
                let mut findings = crate::tool_effect::check_artifact_set(artifacts);
                findings.extend(crate::webhook_binding::check_set(artifacts, base));
                findings
            },
        ));
        let consumption = Vec::new();
        let deontic = Vec::new();
        let formal = observe.run(CheckPhase::Formal, || {
            artifacts
                .iter()
                .flat_map(crate::formal::admission::check)
                .collect()
        });
        Independent {
            early,
            consumption,
            markings,
            deontic,
            formal,
            units: self.units(),
        }
    }

    fn later(
        &self,
        raw_pins: (&'a [ArtifactEnvelope], &'a [ArtifactEnvelope]),
        views: &AdmissionViews<'a>,
    ) -> Vec<Diagnostic> {
        let artifacts = self.artifacts;
        let base = self.context.base;
        let observe = self.observe;
        let _ = raw_pins;
        let mut findings = observe.when(
            self.kinds.contains(&ArtifactKind::Membership)
                || base.iter().any(|a| a.kind() == ArtifactKind::Membership),
            CheckPhase::Membership,
            || crate::membership::check_set(artifacts, base, views.registered()),
        );
        findings.extend(observe.when(
            self.kinds.contains(&ArtifactKind::Labels)
                || base.iter().any(|a| a.kind() == ArtifactKind::Labels),
            CheckPhase::Labels,
            || crate::labels::check_label_set(artifacts, base, views.plain()),
        ));
        findings
    }
}
