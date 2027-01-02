use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use norn_cell::InstalledDefinitionSet;
use serde_json::value::RawValue;

use super::{
    Candidate, DefinitionInstall, active_set, authorize_write, not_admitted, preflight_version,
    prepare_change, submission,
};
use crate::actions::v2::native::ScenarioActions;
use crate::change_lock::ChangeLock;
use crate::host::Members;
use crate::kernel_set;
use crate::local_cell::{LocalCell, ScenarioBase, ScenarioCell};
use crate::policy::with_actor;
use crate::refusal::Refusal;
use crate::runtime::{encode_apply_body, scenario::ScenarioPack};

impl Candidate {
    fn change(&self) -> DefinitionInstall<'_> {
        DefinitionInstall {
            model: &self.model,
            input: self.input.clone(),
            disclosure_catalog: self.disclosure_catalog.as_ref(),
            snapshot: None,
            members: Members::default(),
            by: None,
        }
    }
}

#[derive(Clone)]
enum Checked {
    Admitted(Arc<Candidate>),
    Rejected(Arc<Refusal>),
}

pub struct ScenarioBatch<'a> {
    base: &'a ScenarioBase,
    artifacts: &'a [Box<RawValue>],
    compiled: ScenarioPack,
    actions: Arc<ScenarioActions>,
    checked: Mutex<Option<Checked>>,
    admissions: AtomicUsize,
}

impl<'a> ScenarioBatch<'a> {
    #[must_use]
    pub fn new(base: &'a ScenarioBase, artifacts: &'a [Box<RawValue>]) -> Self {
        Self {
            base,
            artifacts,
            compiled: ScenarioPack::new(),
            actions: Arc::default(),
            checked: Mutex::new(None),
            admissions: AtomicUsize::new(0),
        }
    }

    #[must_use]
    pub fn admissions(&self) -> usize {
        self.admissions.load(Ordering::Relaxed)
    }

    pub fn open(&self, clock_ms: u64) -> Result<ScenarioCell, Refusal> {
        let inner = self.base.fresh(clock_ms)?;
        if !self.artifacts.is_empty() {
            let (owner, scope) = inner.startup_owner();
            crate::policy::at_startup(|| {
                with_actor(Some(&owner), || {
                    authorize_write(inner.host(), &scope, Some(&owner.user_id))?;
                    self.install(&inner)
                })
            })?;
            self.compiled.refresh(&inner)?;
        }
        self.actions.attach(inner.host())?;
        Ok(ScenarioCell { inner })
    }

    fn install(&self, cell: &LocalCell) -> Result<(), Refusal> {
        let host = cell.host();
        let changes = ChangeLock::default();
        let turn = changes.whenever_free();
        let mut slot = self.checked.lock().map_err(Refusal::host)?;
        if let Some(checked) = slot.clone() {
            drop(slot);
            return match checked {
                Checked::Rejected(refusal) => Err((*refusal).clone()),
                Checked::Admitted(prepared) => prepared.install_fresh(cell),
            };
        }
        let active = Arc::new(active_set(host)?);
        let body = encode_apply_body(self.artifacts, active.version);
        self.admissions.fetch_add(1, Ordering::Relaxed);
        let result = submission(host.scope(), &body);
        let result = match &result {
            Ok((_, added)) => kernel_set::AcceptedSets::default()
                .admit(&turn, &active, added)
                .map_err(|refusal| not_admitted(refusal, added.artifacts())),
            Err(refusal) => Err(refusal.clone()),
        };
        let accepted = match result {
            Ok(valid) => valid,
            Err(refusal) => {
                *slot = Some(Checked::Rejected(Arc::new(refusal.clone())));
                return Err(refusal);
            }
        };
        let checked = prepare_change(host, active, &accepted, super::Mode::Plan, None, None)?;
        let mut change = checked.change();
        change.set_time(cell, &checked.active);
        let _installed =
            change.install_if_changed(host, &checked.active, checked.plan.unchanged)?;
        *slot = Some(Checked::Admitted(Arc::new(checked)));
        Ok(())
    }
}

impl DefinitionInstall<'_> {
    fn set_time(&mut self, cell: &LocalCell, active: &InstalledDefinitionSet) {
        let next = active.installed_at.saturating_add(1);
        self.input.installed_at = cell.clock_ms().max(next);
    }
}

impl Candidate {
    fn install_fresh(&self, cell: &LocalCell) -> Result<(), Refusal> {
        let host = cell.host();
        let mut active = active_set(host)?;
        let installed_at = active.installed_at;
        active.installed_at = self.active.installed_at;
        if active != *self.active {
            return Err(Refusal::host("scenario base changed after admission"));
        }
        active.installed_at = installed_at;
        host.check_pack_seal(&active, &self.input.canonical_set)?;
        let mut change = self.change();
        change.input.installed_at = installed_at.saturating_add(1);
        {
            let guard = host.cell()?;
            let store = guard.owner();
            kernel_set::check_retained_disclosure(store, change.disclosure_catalog)?;
            if !self.plan.unchanged {
                preflight_version(store, change.model, &change.input, active.version)?;
            }
        }
        change.set_time(cell, &active);
        let _installed = change.install_if_changed(host, &active, self.plan.unchanged)?;
        Ok(())
    }
}
