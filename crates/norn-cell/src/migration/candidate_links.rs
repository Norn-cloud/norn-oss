//! Migration candidate view of a subject's live link targets and sources.

use norn_checker::EffectiveCatalog;
use norn_ir::ObjectTypeName;
use norn_kernel::governing_laws::{LawEvaluationError, LinkTargets, LinkedTarget};

use crate::engine::SqlEngine;
use crate::model::Model;

use super::overlay_candidate_object_values;

/// A subject's live link targets as the migration candidate will hold them:
/// the stored links (a link type the candidate adds has none yet), each
/// target's values overlaid with the candidate's materialized defaults.
pub(super) struct CandidateLinks<'r, 'c, E: SqlEngine> {
    pub(super) links: crate::link_laws::CurrentLinks<'r, 'c, E>,
    pub(super) engine: &'r E,
    pub(super) previous: &'r Model,
    pub(super) candidate: &'r Model,
    pub(super) catalog: &'r EffectiveCatalog,
}

impl<E: SqlEngine> CandidateLinks<'_, '_, E> {
    fn overlay(&self, mut target: LinkedTarget) -> Result<LinkedTarget, LawEvaluationError> {
        overlay_candidate_object_values(
            self.engine,
            self.previous,
            self.candidate,
            self.catalog,
            self.links.world,
            &target.key.key,
            target.key.object_type.as_str(),
            &mut target.values,
        )
        .map_err(|error| {
            LawEvaluationError::Unsupported(format!(
                "a linked object's candidate values cannot be read: {error}"
            ))
        })?;
        Ok(target)
    }
}

impl<E: SqlEngine> LinkTargets for CandidateLinks<'_, '_, E> {
    fn target(&mut self, link: &str) -> Result<Option<LinkedTarget>, LawEvaluationError> {
        match self.links.target(link)? {
            Some(target) => self.overlay(target).map(Some),
            None => Ok(None),
        }
    }

    fn targets(&mut self, link: &str) -> Result<Vec<LinkedTarget>, LawEvaluationError> {
        self.links
            .targets(link)?
            .into_iter()
            .map(|target| self.overlay(target))
            .collect()
    }

    fn sources(
        &mut self,
        role: &str,
        source: &ObjectTypeName,
        link: &str,
    ) -> Result<Vec<LinkedTarget>, LawEvaluationError> {
        self.links
            .sources(role, source, link)?
            .into_iter()
            .map(|target| self.overlay(target))
            .collect()
    }
}
