//! the declared entity read policies of a cell's active definitions,
//! decided on the hosted (Durable Object and Rivet) and dev hosts by the
//! shared kernel PDP evaluator in [`norn_api::declared_reads`].

use std::sync::{Arc, RwLock};

use norn_api::declared_reads::{self, ReadCaller};
use norn_api::host::DevHost;
use norn_cell::engine::SqlEngine;
use norn_ir::{ArtifactEnvelope, ObjectTypeDef};
use norn_kernel::authz::{AccessRequest, ScopeKey};

use crate::policy::Caller;
use crate::seed::SeedError;

pub use norn_api::declared_reads::{
    COLLECTION_MARKER, ROW_MARKER, ReadStage, collection_attributes, row_attributes,
};

fn as_read_caller(caller: &Caller) -> ReadCaller<'_> {
    ReadCaller {
        subject_id: &caller.subject_id,
        roles: &caller.roles,
        actor_kind: caller.actor_kind,
        attributes: &caller.attributes,
    }
}

/// The declared read rules of one definitions revision.
#[derive(Debug)]
pub struct DeclaredReads(declared_reads::DeclaredReads);

impl DeclaredReads {
    /// No declared rule: every type keeps the host's own read policy.
    #[must_use]
    pub fn none() -> Self {
        Self(declared_reads::DeclaredReads::none())
    }

    /// Compile the declared rules for the served types and their interfaces.
    ///
    /// # Errors
    /// The model or rules cannot be compiled.
    pub fn compile(
        types: &[ObjectTypeDef],
        artifacts: &[ArtifactEnvelope],
    ) -> Result<Self, SeedError> {
        declared_reads::DeclaredReads::compile(types, artifacts)
            .map(Self)
            .map_err(SeedError)
    }

    /// Whether declared rules decide reads of `object_type`.
    #[must_use]
    pub fn governs(&self, object_type: &str) -> bool {
        self.0.governs(object_type)
    }

    /// Whether explicit `norn.read` / `norn.read.slice` policies for
    /// `object_type` and its concrete subtypes are independent of stored row
    /// values, relations, context, markings, and entitlements.
    #[must_use]
    pub fn is_row_independent(&self, object_type: &str) -> bool {
        self.0.is_row_independent(object_type)
    }

    pub(crate) fn governs_range(&self, object_type: &str) -> bool {
        self.0.governs_range(object_type)
    }

    /// Whether the declared rules let `caller` read what `access` asks: that
    /// row with the values it carries when it carries [`ROW_MARKER`]; its
    /// collection when it carries [`COLLECTION_MARKER`] (a question gate,
    /// whose id is the question) or its id is its type; else a row. `true`
    /// for a type no declared rule governs.
    #[must_use]
    pub fn permits_request(&self, caller: &Caller, access: &AccessRequest) -> bool {
        self.0.permits_request(&as_read_caller(caller), access)
    }

    /// Whether the declared read or purpose-scoped slice-read rules let `caller`
    /// read `access` inside an action slice. `true` for an ungoverned type.
    #[must_use]
    pub fn permits_slice_request(&self, caller: &Caller, access: &AccessRequest) -> bool {
        self.0
            .permits_slice_request(&as_read_caller(caller), access)
    }

    /// Whether the declared rules let `caller` read every row of the type
    /// `access` names at once, whatever their values. `true` for a type no
    /// declared rule governs.
    #[must_use]
    pub fn unconditional(&self, caller: &Caller, access: &AccessRequest) -> bool {
        self.0.unconditional(&as_read_caller(caller), access)
    }

    /// Whether the declared read or slice-read rules let `caller` read every
    /// row of the type `access` names at once inside an action slice/aggregate.
    #[must_use]
    pub fn unconditional_slice(&self, caller: &Caller, access: &AccessRequest) -> bool {
        self.0.unconditional_slice(&as_read_caller(caller), access)
    }

    /// Whether the declared rules let `caller` read `(object_type, id)` in
    /// `resource_scope` at `stage`, asked in `scope` for `capability`. `true`
    /// for a type no declared rule governs; every error denies.
    #[must_use]
    pub fn permits(
        &self,
        caller: &Caller,
        scope: Option<&ScopeKey>,
        target: (&str, &str, &ScopeKey),
        capability: &str,
        stage: ReadStage<'_>,
    ) -> bool {
        self.0
            .permits(&as_read_caller(caller), scope, target, capability, stage)
    }

    /// Like [`Self::permits`], also honoring explicit `norn.read.slice` rules
    /// for action slice reads.
    #[must_use]
    pub fn permits_slice(
        &self,
        caller: &Caller,
        scope: Option<&ScopeKey>,
        target: (&str, &str, &ScopeKey),
        capability: &str,
        stage: ReadStage<'_>,
    ) -> bool {
        self.0
            .permits_slice(&as_read_caller(caller), scope, target, capability, stage)
    }
}

/// The declared read rules a host decides by, and the definitions version
/// they were compiled from.
#[derive(Debug)]
pub struct ReadsState {
    from: CompiledFrom,
    reads: Result<Arc<DeclaredReads>, String>,
}

impl Default for ReadsState {
    fn default() -> Self {
        Self {
            from: CompiledFrom::Nothing,
            reads: Ok(Arc::new(DeclaredReads::none())),
        }
    }
}

impl ReadsState {
    /// The compiled rules, or `None` when they failed (fail closed).
    #[must_use]
    pub fn reads(&self) -> Option<Arc<DeclaredReads>> {
        self.reads.as_ref().ok().map(Arc::clone)
    }

    /// The active definitions version the rules were compiled from, if any.
    #[must_use]
    pub const fn version(&self) -> Option<u64> {
        match self.from {
            CompiledFrom::Version(version) => version,
            CompiledFrom::Nothing => None,
        }
    }

    /// Why the rules failed, if they did.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.reads.as_ref().err().map(String::as_str)
    }
}

/// Where a host's declared read rules are installed.
pub type ReadsSlot = Arc<RwLock<ReadsState>>;

/// The declared rules in `slot`, or `None` (deny) when they failed or the
/// slot is poisoned.
#[must_use]
pub fn current(slot: &RwLock<ReadsState>) -> Option<Arc<DeclaredReads>> {
    slot.read().ok().and_then(|state| state.reads())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompiledFrom {
    Nothing,
    Version(Option<u64>),
}

fn install(slot: &RwLock<ReadsState>, from: CompiledFrom, reads: Result<DeclaredReads, String>) {
    let state = ReadsState {
        from,
        reads: reads.map(Arc::new),
    };
    match slot.write() {
        Ok(mut guard) => *guard = state,
        Err(poisoned) => *poisoned.into_inner() = state,
    }
}

/// The declared read rules of the retained definitions `artifacts`, compiled
/// against the model a host serves them with.
///
/// # Errors
/// The model or the rules do not compile.
pub fn compile_artifacts(artifacts: &[ArtifactEnvelope]) -> Result<DeclaredReads, String> {
    declared_reads::DeclaredReads::compile_artifacts(artifacts).map(DeclaredReads)
}

/// [`compile_artifacts`] of one revision's canonical set.
///
/// # Errors
/// The set does not decode, or [`compile_artifacts`] fails.
pub fn compile_set(canonical_set: &str) -> Result<DeclaredReads, String> {
    declared_reads::DeclaredReads::compile_set(canonical_set).map(DeclaredReads)
}

/// Recompile `slot` from `host`'s active definitions when their version
/// changed (or the last compile failed). Definitions that cannot be read
/// install a failure: every read then denies until they can.
pub fn refresh<E: SqlEngine>(slot: &RwLock<ReadsState>, host: &DevHost<E>) {
    let version = match host.active_definitions_version() {
        Ok(version) => version,
        Err(refusal) => {
            install(slot, CompiledFrom::Nothing, Err(refusal.explanation));
            return;
        }
    };
    let fresh = slot
        .read()
        .is_ok_and(|state| state.from == CompiledFrom::Version(version) && state.reads.is_ok());
    if fresh {
        return;
    }
    let compiled = match host.active_definitions() {
        Err(refusal) => Err(refusal.explanation),
        Ok(None) => Ok(DeclaredReads::none()),
        Ok(Some(active)) => compile_set(&active.canonical_set),
    };
    install(slot, CompiledFrom::Version(version), compiled);
}

#[cfg(test)]
#[path = "reads_tests.rs"]
pub(crate) mod tests;
