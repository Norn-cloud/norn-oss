//! LAW-LINK-1: the link targets a governing law reads, from the store.
//!
//! Recovery re-evaluates a finding against the subject's *current* link and
//! its target's current values ([`CurrentLinks`]): either side may have
//! changed. Verifying a finding retained in history replays the evaluation
//! against the exact target versions the finding pinned ([`PinnedLinks`]),
//! so a later change to the target never alters what was proven.
//! LAW-LINK-MANY-1: an inverse role reads every source whose link targets the
//! subject; a finding pins each source it read as `role/key`.

use std::collections::BTreeMap;

use norn_ir::{FactRef, ObjectTypeName};
use norn_kernel::FactKey;
use norn_kernel::governing_laws::{LawEvaluationError, LinkTargets, LinkedTarget};

use crate::StoreReader;
use crate::engine::SqlEngine;

fn unreadable(link: &str, error: impl std::fmt::Display) -> LawEvaluationError {
    LawEvaluationError::Unsupported(format!(
        "LAW-LINK-1: the target of {link} cannot be read: {error}"
    ))
}

/// A subject's live link targets in `world`, as the store holds them now.
pub(crate) struct CurrentLinks<'r, 'c, S: SqlEngine> {
    pub(crate) reader: &'r StoreReader<'c, S>,
    pub(crate) world: &'r str,
    pub(crate) subject: FactKey,
}

impl<S: SqlEngine> LinkTargets for CurrentLinks<'_, '_, S> {
    fn target(&mut self, link: &str) -> Result<Option<LinkedTarget>, LawEvaluationError> {
        let subject_type = self.subject.object_type.as_str();
        let edges = self
            .reader
            .links_touching(self.world, subject_type, &self.subject.key)
            .map_err(|error| unreadable(link, error))?;
        let mut targets = edges.into_iter().filter(|edge| {
            edge.link == link
                && edge.source == self.subject.key
                && self.reader.model().is_a(subject_type, &edge.source_type)
        });
        let Some(edge) = targets.next() else {
            return Ok(None);
        };
        if targets.next().is_some() {
            return Err(unreadable(link, "more than one target on a to-one link"));
        }
        let record = self
            .reader
            .object(self.world, &edge.target_type, &edge.target)
            .map_err(|error| unreadable(link, error))?
            .ok_or_else(|| unreadable(link, "the target is absent"))?;
        Ok(Some(LinkedTarget {
            key: FactKey::new(record.object_type.as_str(), record.id.clone()),
            version: record.version,
            values: record.values,
        }))
    }

    fn targets(&mut self, link: &str) -> Result<Vec<LinkedTarget>, LawEvaluationError> {
        let subject_type = self.subject.object_type.as_str();
        let edges = self
            .reader
            .links_touching(self.world, subject_type, &self.subject.key)
            .map_err(|error| unreadable(link, error))?;
        let mut found = Vec::new();
        for edge in edges {
            if edge.link != link
                || edge.source != self.subject.key
                || !self.reader.model().is_a(subject_type, &edge.source_type)
            {
                continue;
            }
            let record = self
                .reader
                .object(self.world, &edge.target_type, &edge.target)
                .map_err(|error| unreadable(link, error))?
                .ok_or_else(|| unreadable(link, "a target is absent"))?;
            found.push(LinkedTarget {
                key: FactKey::new(record.object_type.as_str(), record.id.clone()),
                version: record.version,
                values: record.values,
            });
        }
        Ok(found)
    }

    fn sources(
        &mut self,
        role: &str,
        source: &ObjectTypeName,
        link: &str,
    ) -> Result<Vec<LinkedTarget>, LawEvaluationError> {
        let subject_type = self.subject.object_type.as_str();
        let edges = self
            .reader
            .links_touching(self.world, subject_type, &self.subject.key)
            .map_err(|error| unreadable(role, error))?;
        let mut found = Vec::new();
        for edge in edges {
            if edge.link != link
                || edge.target != self.subject.key
                || !self.reader.model().is_a(subject_type, &edge.target_type)
            {
                continue;
            }
            let record = self
                .reader
                .object(self.world, &edge.source_type, &edge.source)
                .map_err(|error| unreadable(role, error))?
                .ok_or_else(|| unreadable(role, "a source is absent"))?;
            if !self
                .reader
                .model()
                .is_a(record.object_type.as_str(), source.as_str())
            {
                continue;
            }
            found.push(LinkedTarget {
                key: FactKey::new(record.object_type.as_str(), record.id.clone()),
                version: record.version,
                values: record.values,
            });
        }
        Ok(found)
    }
}

/// The exact target versions a retained finding pinned, by link id.
pub(crate) struct PinnedLinks<'r, 'c, S: SqlEngine> {
    pub(crate) reader: &'r StoreReader<'c, S>,
    pub(crate) world: &'r str,
    pub(crate) links: BTreeMap<String, FactRef>,
}

impl<S: SqlEngine> LinkTargets for PinnedLinks<'_, '_, S> {
    fn target(&mut self, link: &str) -> Result<Option<LinkedTarget>, LawEvaluationError> {
        let Some(pinned) = self.links.get(link) else {
            return Ok(None);
        };
        let record = self
            .reader
            .object_at_version(
                self.world,
                pinned.object_type.as_str(),
                &pinned.key,
                pinned.version,
            )
            .map_err(|error| unreadable(link, error))?
            .ok_or_else(|| unreadable(link, "the pinned version is a tombstone"))?;
        Ok(Some(LinkedTarget {
            key: FactKey::new(record.object_type.as_str(), record.id),
            version: record.version,
            values: record.values,
        }))
    }

    fn targets(&mut self, link: &str) -> Result<Vec<LinkedTarget>, LawEvaluationError> {
        self.sources(link, &ObjectTypeName(String::new()), link)
    }

    fn sources(
        &mut self,
        role: &str,
        _source: &ObjectTypeName,
        _link: &str,
    ) -> Result<Vec<LinkedTarget>, LawEvaluationError> {
        let prefix = format!("{role}/");
        let mut found = Vec::new();
        for (name, pinned) in &self.links {
            if !name.starts_with(&prefix) {
                continue;
            }
            let record = self
                .reader
                .object_at_version(
                    self.world,
                    pinned.object_type.as_str(),
                    &pinned.key,
                    pinned.version,
                )
                .map_err(|error| unreadable(role, error))?
                .ok_or_else(|| unreadable(role, "a pinned source version is a tombstone"))?;
            found.push(LinkedTarget {
                key: FactKey::new(record.object_type.as_str(), record.id),
                version: record.version,
                values: record.values,
            });
        }
        Ok(found)
    }
}

/// ASOF-KNOWLEDGE-1: historical governing-law recovery must never fall back to
/// live [`CurrentLinks`]. Until cutoff-indexed link history is qualified, any
/// attempt to traverse a forward link or inverse role at a knowledge cutoff
/// fails closed and records that a linked lookup was attempted.
pub(crate) struct FailClosedAsOfLinks {
    frontier: u64,
    attempted: bool,
}

impl FailClosedAsOfLinks {
    pub(crate) const fn new(frontier: u64) -> Self {
        Self {
            frontier,
            attempted: false,
        }
    }

    pub(crate) const fn attempted(&self) -> bool {
        self.attempted
    }
}

impl LinkTargets for FailClosedAsOfLinks {
    fn target(&mut self, link: &str) -> Result<Option<LinkedTarget>, LawEvaluationError> {
        self.attempted = true;
        Err(LawEvaluationError::Unsupported(format!(
            "ASOF-KNOWLEDGE-1: link `{link}` cannot be evaluated at knowledge frontier {} without cutoff-indexed link history",
            self.frontier
        )))
    }

    fn targets(&mut self, link: &str) -> Result<Vec<LinkedTarget>, LawEvaluationError> {
        self.attempted = true;
        Err(LawEvaluationError::Unsupported(format!(
            "ASOF-KNOWLEDGE-1: to-many link `{link}` cannot be evaluated at knowledge frontier {} without cutoff-indexed link history",
            self.frontier
        )))
    }

    fn sources(
        &mut self,
        role: &str,
        _source: &ObjectTypeName,
        _link: &str,
    ) -> Result<Vec<LinkedTarget>, LawEvaluationError> {
        self.attempted = true;
        Err(LawEvaluationError::Unsupported(format!(
            "ASOF-KNOWLEDGE-1: inverse link role `{role}` cannot be evaluated at knowledge frontier {} without cutoff-indexed link history",
            self.frontier
        )))
    }
}

/// The target versions a finding's outcome pinned (empty for a law that read
/// no link, or whose links had no target).
pub(crate) fn pinned_links(finding: &norn_ir::DataQualityFinding) -> BTreeMap<String, FactRef> {
    finding.links.clone()
}

impl<S: SqlEngine> StoreReader<'_, S> {
    /// LAW-LINK-1 / LAW-LINK-MANY-1 over stored rows: evaluate the governing
    /// laws `catalog` retains for `subject` on `values`, reading each link a
    /// law reads from the links stored in `world` now (a to-one target, or an
    /// inverse role's sources). A host checking candidate laws against live
    /// data uses this, so a law that reads a link is evaluated, never skipped.
    ///
    /// # Errors
    /// As [`norn_kernel::governing_laws::evaluate_linked`]: an unreadable
    /// link, unsupported semantics or exhausted fuel.
    pub fn evaluate_laws_linked(
        &self,
        catalog: &norn_kernel::TypeCatalog<'_>,
        world: &str,
        subject: &FactKey,
        values: &norn_kernel::cell_host::JsonObject,
        remaining: &mut norn_kernel::TurnFuel,
    ) -> Result<Vec<norn_kernel::governing_laws::LawFailure>, LawEvaluationError> {
        norn_kernel::governing_laws::evaluate_linked(
            catalog,
            subject,
            values,
            &mut CurrentLinks {
                reader: self,
                world,
                subject: subject.clone(),
            },
            remaining,
        )
    }
}
