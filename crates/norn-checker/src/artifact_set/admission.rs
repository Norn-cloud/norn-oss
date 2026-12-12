use std::collections::BTreeSet;

use norn_ir::{ArtifactEnvelope, ArtifactKind};

use crate::Diagnostic;
use crate::entity_artifacts::{EntityArtifactSetContext, check_entity_layer_with_markings};
use crate::entity_scopes::AdmissionViews;

use super::pack_instances::check_pack_instances;
use super::parallel::{join, workers};
use super::timing::{CheckPhase, Observe};
use super::{Ring0ArtifactSetPhases, normalize_artifacts, resolve_artifact_set, scope_findings};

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
    let mut layout = Vec::new();
    let norm = observe.run(CheckPhase::NormalizeCandidates, || {
        normalize_artifacts(artifacts, &mut layout)
    });
    let base = observe.run(CheckPhase::NormalizeBase, || {
        normalize_artifacts(context.base, &mut layout)
    });
    let ctx = EntityArtifactSetContext {
        base: &base,
        ..*context
    };
    let resolution = observe.run(CheckPhase::Resolve, || resolve_artifact_set(&norm, &base));
    let kinds: BTreeSet<_> = norm.iter().map(ArtifactEnvelope::kind).collect();
    let set = SetPasses {
        artifacts: &norm,
        context: &ctx,
        kinds: &kinds,
        observe,
    };
    let views = AdmissionViews::new(&norm, &base, ctx.registry);
    let raw_pins = (context.base, artifacts);
    let lanes = if norm.len() >= 24 { workers(4) } else { 1 };
    let (per_artifact, (resolved_ok, pre_ux_set, mut post_ux_set, units)) = join(
        lanes > 1,
        || {
            observe.run(CheckPhase::PerArtifact, || {
                norm.iter().map(local).collect::<Vec<_>>()
            })
        },
        || match &resolution {
            Ok(_) => {
                let (pre, post, units) = set.resolved(raw_pins, lanes, &views);
                (true, pre, post, units)
            }
            Err(resolution) => {
                let mut post = set.markings();
                post.extend(resolution.iter().cloned());
                (false, Vec::new(), post, set.units())
            }
        },
    );
    post_ux_set.extend(layout);
    post_ux_set.extend(units);
    let concepts = kinds.contains(&ArtifactKind::DefinedConcept);
    post_ux_set.extend(observe.when(concepts, CheckPhase::ConceptCycles, || {
        crate::defined_concepts::check_cycles(&norm, &base)
    }));
    post_ux_set.extend(observe.when(concepts, CheckPhase::Concepts, || {
        crate::defined_concepts::check_admission(&norm, &ctx)
    }));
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
        crate::red_team::check_admission(&norm, views.registered())
    }));
    let after = if resolved_ok {
        let clean = !per_artifact
            .iter()
            .flatten()
            .chain(&pre_ux_set)
            .chain(&post_ux_set)
            .any(Diagnostic::is_error);
        after_ring0(&norm, &ctx, views.registered(), clean)
    } else {
        T::default()
    };
    (
        Ring0ArtifactSetPhases {
            resolved_ok,
            normalized_artifacts: norm,
            normalized_base: base,
            per_artifact,
            pre_ux_set,
            post_ux_set,
        },
        after,
    )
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
            (((actions, rules), later), mapping),
        ) = join(
            lanes > 2,
            || self.independent(views.registered()),
            || {
                join(
                    lanes > 3 && self.has_mappings(),
                    || {
                        join(
                            lanes > 3 && !self.has_mappings(),
                            || self.actions_and_rules(views.registered()),
                            || self.later(raw_pins, views),
                        )
                    },
                    || self.mapping(),
                )
            },
        );
        (
            early
                .into_iter()
                .chain(actions)
                .chain(consumption)
                .chain(rules)
                .chain(mapping)
                .collect(),
            markings
                .into_iter()
                .chain(deontic)
                .chain(later)
                .chain(formal)
                .collect(),
            units,
        )
    }

    fn has_mappings(&self) -> bool {
        self.kinds.contains(&ArtifactKind::Mapping)
            || self.kinds.contains(&ArtifactKind::SourceSchema)
    }

    fn markings(&self) -> Vec<Diagnostic> {
        self.observe.run(CheckPhase::Markings, || {
            crate::markings::check_references(self.artifacts, self.context.base)
        })
    }

    fn units(&self) -> Vec<Diagnostic> {
        self.observe.run(CheckPhase::Units, || {
            crate::unit_admission::check(self.artifacts, self.context.base)
        })
    }

    fn independent(&self, views: &crate::entity_scopes::ScopedViews<'a>) -> Independent {
        let artifacts = self.artifacts;
        let base = self.context.base;
        let observe = self.observe;
        let mut markings = self.markings();
        markings.extend(crate::ifc::check(artifacts, base, views));
        let mut early = observe.run(CheckPhase::EntityModel, || {
            check_entity_layer_with_markings(artifacts, self.context, markings.clone(), views)
        });
        early.extend(observe.run(CheckPhase::ReferenceScopes, || {
            scope_findings(artifacts, base)
        }));
        early.extend(observe.run(CheckPhase::V2Programs, || {
            crate::v2_ext::check(artifacts, base)
        }));
        early.extend(observe.when(
            self.kinds.contains(&ArtifactKind::Connector),
            CheckPhase::ToolEffects,
            || {
                let mut findings = crate::tool_effect::check_artifact_set(artifacts, base);
                findings.extend(crate::webhook_binding::check_set(artifacts, base));
                findings
            },
        ));
        early.extend(observe.when(
            self.kinds.contains(&ArtifactKind::BusinessPack)
                || base.iter().any(|a| a.kind() == ArtifactKind::BusinessPack),
            CheckPhase::PackInstances,
            || check_pack_instances(artifacts, base),
        ));
        early.extend(observe.run(CheckPhase::QuantityLedger, || {
            artifacts
                .iter()
                .filter_map(|artifact| {
                    crate::quantity_ledger::bound_declaration(artifact, artifacts, base)
                        .err()
                        .map(|error| *error)
                })
                .collect::<Vec<_>>()
        }));
        early.extend(observe.when(
            self.kinds.contains(&ArtifactKind::Rule),
            CheckPhase::DecisionClosure,
            || crate::jdm_profile::check_sub_decision_closures(artifacts, base),
        ));
        let consumption = observe.when(
            self.kinds.contains(&ArtifactKind::Entity)
                || self.kinds.contains(&ArtifactKind::Action),
            CheckPhase::Consumption,
            || crate::consumption::check_consumption_set(artifacts, base),
        );
        let deontic = observe.run(CheckPhase::DeonticOrder, || {
            crate::deontic::check_declared_order_set(artifacts, base)
        });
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

    fn actions_and_rules(
        &self,
        views: &crate::entity_scopes::ScopedViews<'a>,
    ) -> (Vec<Diagnostic>, Vec<Diagnostic>) {
        let artifacts = self.artifacts;
        let ctx = self.context;
        let observe = self.observe;
        let has_rules = self.kinds.contains(&ArtifactKind::Rule);
        let mut actions = observe.when(
            [
                ArtifactKind::Action,
                ArtifactKind::Entity,
                ArtifactKind::Policy,
            ]
            .iter()
            .any(|kind| self.kinds.contains(kind)),
            CheckPhase::Actions,
            || crate::action_set::check_action_set_in(artifacts, ctx, views),
        );
        actions.extend(observe.when(has_rules, CheckPhase::LifecycleWrites, || {
            crate::lifecycle_writes::check_lifecycle_write_set_in(artifacts, ctx, views)
        }));

        let mut rules = observe.when(has_rules, CheckPhase::DecisionLinks, || {
            crate::decision_links::check_decision_links_set_in(artifacts, ctx, views)
        });
        rules.extend(observe.when(has_rules, CheckPhase::RuleBindings, || {
            crate::rule_bindings::check_rule_binding_set(artifacts, ctx, views)
        }));
        rules.extend(observe.when(has_rules, CheckPhase::SourceCommands, || {
            crate::source_commands::check_set(artifacts, ctx)
        }));
        rules.extend(observe.when(
            has_rules || self.kinds.contains(&ArtifactKind::Policy),
            CheckPhase::PrincipalInputs,
            || crate::principal_inputs::check_set(artifacts, ctx),
        ));

        (actions, rules)
    }

    fn later(
        &self,
        raw_pins: (&'a [ArtifactEnvelope], &'a [ArtifactEnvelope]),
        views: &AdmissionViews<'a>,
    ) -> Vec<Diagnostic> {
        let artifacts = self.artifacts;
        let ctx = self.context;
        let base = ctx.base;
        let observe = self.observe;
        let mut later = observe.when(
            self.kinds.contains(&ArtifactKind::Law)
                || base.iter().any(|a| a.kind() == ArtifactKind::Law),
            CheckPhase::Laws,
            || {
                crate::verification::check_law_set_in(
                    artifacts,
                    base,
                    ctx.registry,
                    views.registered(),
                )
            },
        );
        later.extend(observe.run(CheckPhase::CorePreservation, || {
            crate::core_preservation::check_core_preservation_set_in(
                artifacts,
                ctx,
                raw_pins,
                views.registered(),
            )
        }));
        later.extend(observe.when(
            self.kinds.contains(&ArtifactKind::Labels)
                || base.iter().any(|a| a.kind() == ArtifactKind::Labels),
            CheckPhase::Labels,
            || crate::labels::check_label_set(artifacts, base, views.plain()),
        ));
        later.extend(observe.when(
            self.kinds.contains(&ArtifactKind::Derived),
            CheckPhase::Transforms,
            || {
                crate::transform::check_transform_set_in(
                    artifacts,
                    base,
                    ctx.registry,
                    views.registered(),
                )
            },
        ));
        later.extend(observe.when(
            self.kinds.contains(&ArtifactKind::Model),
            CheckPhase::Models,
            || crate::model::check_model_set(artifacts, base, views.plain()),
        ));
        later
    }

    fn mapping(&self) -> Vec<Diagnostic> {
        self.observe
            .when(self.has_mappings(), CheckPhase::Mappings, || {
                crate::mapping::check_mapping_artifacts(
                    self.artifacts,
                    self.context.base,
                    self.context.registry,
                )
            })
    }
}
