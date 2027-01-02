use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::{
    authz::{
        AccessRequest, Authorizer, AutomationGrantRequest, Operation, ReadCapability, ReadRequest,
        RefusalDetailRequest, VerifiedAutomationGrant, read_denied,
    },
    declared_reads::ROW_MARKER,
    fork_access::{ForkAnswer, ForkOperation, ForkQuestion, MainSight},
    fork_access_core::{self, Sides, Sight, Source, Use, Verdict},
    host::DevHost,
    policy::PolicyEngine,
    refusal::{Refusal, codes},
};
use norn_cell::engine::SqlEngine;
use norn_kernel::{
    ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest, ActionReadTypeAuthzRequest,
    result_reconciliation::{ResultAuthzRequest, ResultDenial},
};

thread_local! {
    static VIEW: RefCell<Option<Arc<MainView>>> = const { RefCell::new(None) };
    static FIRING: RefCell<Option<Firing>> = const { RefCell::new(None) };
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Firing {
    action_id: String,
    as_timer: bool,
}

pub(crate) struct PreviewExecution<'h, E: SqlEngine>(&'h DevHost<E>);

struct Unfiring(Option<Firing>);

impl Drop for Unfiring {
    fn drop(&mut self) {
        FIRING.set(self.0.take());
    }
}

impl<'h, E: SqlEngine> PreviewExecution<'h, E> {
    pub(crate) fn admit(host: &'h DevHost<E>, actor: &str) -> Result<Self, Refusal> {
        host.authorizer.authorize(&AccessRequest {
            scope: host.scope(),
            actor: Some(actor),
            operation: Operation::WriteDefinitions,
        })?;
        let open = {
            let cell = host.cell()?;
            let state = cell.owner().fork_state().map_err(Refusal::host)?;
            state.is_some_and(norn_cell::ForkState::is_open)
        };
        if !open || VIEW.with_borrow(Option::is_none) {
            return Err(not_permitted());
        }
        norn_cell::fork_reads::saw_every_source();
        Ok(Self(host))
    }

    pub(crate) const fn host(&self) -> &'h DevHost<E> {
        self.0
    }

    pub(crate) fn firing<T>(
        &self,
        action_id: &str,
        deliver: impl FnOnce(&'h DevHost<E>) -> T,
    ) -> T {
        let _before = Unfiring(FIRING.replace(Some(Firing {
            action_id: action_id.to_owned(),
            as_timer: false,
        })));
        deliver(self.0)
    }
}

fn fired(ask: impl FnOnce(&str) -> bool) -> Option<bool> {
    FIRING.with_borrow(|firing| {
        firing
            .as_ref()
            .filter(|firing| firing.as_timer)
            .map(|firing| ask(&firing.action_id))
    })
}

#[derive(Debug)]
pub(crate) struct MainView {
    operation: ForkOperation,
    reads_definitions: bool,
    audits: bool,
    explains: bool,
    reveals: BTreeSet<String>,
    declassifies: BTreeSet<String>,
    sights: BTreeMap<String, MainSight>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Reading {
    pub(crate) asked: BTreeSet<String>,
    pub(crate) one_by_one: bool,
    pub(crate) needs_all: bool,
    pub(crate) needs_every: bool,
    pub(crate) tested: Option<BTreeSet<String>>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Lineage {
    pub(crate) kinds: BTreeMap<String, BTreeSet<String>>,
    pub(crate) edges: BTreeSet<(String, String)>,
    pub(crate) changed: BTreeSet<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Plan {
    pub(crate) question: ForkQuestion,
    pub(crate) reading: Reading,
    pub(crate) lineage: Lineage,
}

pub(crate) fn not_permitted() -> Refusal {
    Refusal::new(
        http::StatusCode::FORBIDDEN,
        "fork.not_permitted",
        "this copy cannot do that for you",
        "a copy uses what you may see in the main workspace now; this needs more",
    )
}

pub(crate) fn behind() -> Refusal {
    Refusal::new(
        http::StatusCode::CONFLICT,
        "fork.behind",
        "the main workspace has removed records this copy still uses",
        "make the copy again from the main workspace",
    )
}

pub(crate) fn unusable() -> Refusal {
    Refusal::new(
        http::StatusCode::CONFLICT,
        "fork.unusable",
        "this copy cannot be used",
        "make a new copy from the main workspace",
    )
}

impl Lineage {
    fn steps(&self, name: &str) -> BTreeSet<&str> {
        self.edges
            .iter()
            .filter(|(target, _)| target == name)
            .map(|(_, source)| source.as_str())
            .chain(
                self.kinds
                    .get(name)
                    .into_iter()
                    .flatten()
                    .map(String::as_str),
            )
            .collect()
    }

    pub(crate) fn reach(&self, asked: &BTreeSet<String>) -> BTreeSet<String> {
        let mut reached = asked.clone();
        let mut waiting: Vec<String> = asked.iter().cloned().collect();
        while let Some(name) = waiting.pop() {
            for source in self.steps(&name) {
                if reached.insert(source.to_owned()) {
                    waiting.push(source.to_owned());
                }
            }
        }
        reached
    }
}

fn certified(
    plan: &Plan,
    asked: &BTreeSet<String>,
    reached: &BTreeSet<String>,
    whole: impl Fn(&str) -> bool,
) -> bool {
    let names: Vec<&str> = reached.iter().map(String::as_str).collect();
    let node = |name: &str| names.binary_search(&name).unwrap_or(names.len());
    let asked: Vec<usize> = asked.iter().map(|name| node(name)).collect();
    let edges: Vec<(usize, usize)> = names
        .iter()
        .flat_map(|name| {
            plan.lineage
                .steps(name)
                .into_iter()
                .map(|source| (node(name), node(source)))
                .collect::<Vec<_>>()
        })
        .collect();
    let marked = vec![true; names.len()];
    let whole: Vec<bool> = names.iter().map(|name| whole(name)).collect();
    fork_access_core::sources_are_whole(&asked, &edges, &marked, &whole)
}

const fn grade(sight: &MainSight) -> Sight {
    match sight {
        MainSight::Unknown | MainSight::Nothing | MainSight::Empty => Sight::Nothing,
        MainSight::Listed { .. } => Sight::Listed,
        MainSight::Whole { .. } => Sight::Whole,
    }
}

fn told(answer: &ForkAnswer, name: &str) -> MainSight {
    match answer.sources.get(name) {
        None | Some(MainSight::Unknown)
            if answer.every_type && !crate::fork_access::is_own_record(name) =>
        {
            MainSight::Whole {
                removed: BTreeSet::new(),
                behind: false,
                marked: BTreeSet::new(),
                sourced: answer.every_source,
            }
        }
        None => MainSight::Nothing,
        Some(sight) => sight.clone(),
    }
}

type Sights = BTreeMap<String, MainSight>;

fn uses(
    plan: &Plan,
    answer: &ForkAnswer,
    asked: &BTreeSet<String>,
) -> Result<(Sights, bool), Refusal> {
    let reached = plan.lineage.reach(asked);
    let sights: Sights = reached
        .iter()
        .map(|name| (name.clone(), told(answer, name)))
        .collect();
    let changed = reached
        .iter()
        .any(|name| plan.lineage.changed.contains(name));
    let whole = certified(plan, asked, &reached, |name| {
        sights.get(name).map(grade) == Some(Sight::Whole)
    });
    if changed && !whole {
        return Err(not_permitted());
    }
    let used = if plan.reading.one_by_one {
        Use::OneByOne
    } else {
        Use::Together
    };
    let mut is_behind = false;
    for sight in sights.values() {
        let cleared = match (sight, &plan.reading.tested) {
            (MainSight::Listed { cleared, .. }, Some(tested)) => tested.is_subset(cleared),
            (MainSight::Listed { .. }, None) => false,
            (
                MainSight::Unknown
                | MainSight::Nothing
                | MainSight::Empty
                | MainSight::Whole { .. },
                _,
            ) => true,
        };
        match fork_access_core::usable(Source {
            sight: grade(sight),
            used,
            cleared,
            changed,
            behind: matches!(sight, MainSight::Whole { behind: true, .. }),
        }) {
            Verdict::Usable => {}
            Verdict::Behind => is_behind = true,
            Verdict::Refused => return Err(not_permitted()),
        }
    }
    Ok((sights, is_behind))
}

pub(crate) fn judge(
    plan: &Plan,
    digest: &str,
    answer: ForkAnswer,
) -> Result<(MainView, BTreeSet<String>), Refusal> {
    if answer.question != digest || !answer.permitted {
        return Err(not_permitted());
    }
    let defines = plan.question.operation == ForkOperation::Define;
    if plan.reading.needs_every && !answer.every_type {
        return Err(not_permitted());
    }
    let unused = |name: &str| {
        defines
            && answer.sources.get(name) == Some(&MainSight::Empty)
            && !plan.lineage.changed.contains(name)
    };
    let asked: BTreeSet<String> = plan
        .reading
        .asked
        .iter()
        .filter(|name| !unused(name))
        .cloned()
        .collect();
    let usable: BTreeSet<String> = asked
        .iter()
        .filter(|name| {
            plan.reading.needs_all
                || uses(plan, &answer, &BTreeSet::from([(*name).clone()])).is_ok()
        })
        .cloned()
        .collect();
    if usable.is_empty() && !asked.is_empty() {
        return Err(not_permitted());
    }
    let (sights, is_behind) = uses(plan, &answer, &usable)?;
    if is_behind {
        return Err(behind());
    }
    let view = MainView {
        operation: plan.question.operation.clone(),
        reads_definitions: answer.reads_definitions,
        audits: answer.audits,
        explains: answer.explains,
        reveals: answer.reveals,
        declassifies: answer.declassifies,
        sights,
    };
    Ok((view, usable))
}

struct Previous(Option<Arc<MainView>>);

impl Drop for Previous {
    fn drop(&mut self) {
        VIEW.set(self.0.take());
    }
}

pub(crate) fn with_view<T>(view: MainView, work: impl FnOnce() -> T) -> T {
    let _previous = Previous(VIEW.replace(Some(Arc::new(view))));
    work()
}

fn main_allows(ask: impl FnOnce(&MainView) -> bool) -> (bool, bool) {
    VIEW.with_borrow(|view| {
        view.as_ref().map_or((false, false), |view| {
            (true, fired(|_action| true).unwrap_or_else(|| ask(view)))
        })
    })
}

fn both(ask: impl FnOnce(&MainView) -> bool, candidate: impl FnOnce() -> bool) -> bool {
    let (bound, main) = main_allows(ask);
    fork_access_core::releases(Sides {
        bound,
        uncovered: false,
        main,
        candidate: bound && main && candidate(),
    })
}

fn keeps(object_type: &str, property: &str, marked: bool) -> bool {
    if fired(|_action| true).is_some() {
        return true;
    }
    VIEW.with_borrow(|view| {
        view.as_ref()
            .is_none_or(|view| match view.sights.get(object_type) {
                None | Some(MainSight::Unknown | MainSight::Nothing | MainSight::Empty) => false,
                Some(MainSight::Listed { cleared, .. }) => cleared.contains(property),
                Some(MainSight::Whole { marked: known, .. }) => marked || !known.contains(property),
            })
    })
}

pub(crate) fn conceal(
    row: &mut norn_cell::ObjectRecord,
    markings: &BTreeMap<String, Vec<String>>,
) -> Vec<String> {
    let hidden: BTreeSet<String> = row
        .values
        .keys()
        .filter(|property| {
            let marked = markings.get(*property).is_none_or(|ids| !ids.is_empty());
            !keeps(&row.object_type, property, marked)
        })
        .cloned()
        .collect();
    row.values
        .retain(|property, _value| !hidden.contains(property));
    hidden.into_iter().collect()
}

impl MainView {
    fn sees(&self, object_type: &str, id: &str) -> bool {
        match self.sights.get(object_type) {
            None | Some(MainSight::Unknown | MainSight::Nothing | MainSight::Empty) => false,
            Some(MainSight::Listed { ids, .. }) => ids.contains(id),
            Some(MainSight::Whole { removed, .. }) => !removed.contains(id),
        }
    }

    fn sees_all(&self, object_type: &str) -> bool {
        matches!(
            self.sights.get(object_type),
            Some(MainSight::Whole { removed, .. }) if removed.is_empty()
        )
    }

    fn sees_sources(&self, object_type: &str) -> bool {
        self.sees_all(object_type)
            && matches!(
                self.sights.get(object_type),
                Some(MainSight::Whole { sourced: true, .. })
            )
    }

    fn sees_every(&self, capability: ReadCapability, object_type: &str) -> bool {
        if capability == ReadCapability::Sources {
            self.sees_sources(object_type)
        } else {
            self.sees_all(object_type)
        }
    }

    fn sees_some(&self, object_type: &str) -> bool {
        matches!(
            self.sights.get(object_type),
            Some(MainSight::Listed { .. } | MainSight::Whole { .. })
        )
    }

    fn allows_read(&self, request: &ReadRequest<'_>) -> bool {
        let resource = request.access.resource();
        if request.capability == ReadCapability::Sources
            || resource.id == norn_cell::compute::ALL_MEMBERS
        {
            return self.sees_every(request.capability, &resource.object_type);
        }
        if resource.id == resource.object_type && !resource.attributes.contains_key(ROW_MARKER) {
            return self.sees_some(&resource.object_type);
        }
        self.sees(&resource.object_type, &resource.id)
    }

    fn acts(&self, action_id: &str) -> bool {
        matches!(&self.operation, ForkOperation::Act { action_id: asked, .. } if asked == action_id)
    }

    fn admits(&self, operation: &Operation) -> bool {
        match operation {
            Operation::ReadDefinitions => self.reads_definitions,
            Operation::CallAction(action_id) => self.acts(action_id),
            Operation::WriteDefinitions => self.operation == ForkOperation::Define,
            Operation::QueryStorage
            | Operation::ManageStorage
            | Operation::EndSignIns
            | Operation::StartRun(_)
            | Operation::ProvisionCell
            | Operation::SyncSource(_)
            | Operation::ManageConnection(_)
            | Operation::RevokeConnectionGrant(_)
            | Operation::Decide { .. } => false,
        }
    }
}

#[derive(Clone)]
pub(crate) struct InFork(pub(crate) PolicyEngine);

fn refused_action() -> ActionDenial {
    ActionDenial::Forbidden {
        reason: codes::AUTHZ_DENIED.into(),
    }
}

#[deny(clippy::missing_trait_methods)]
impl Authorizer for InFork {
    fn verifies_mandate(&self, actor: &str, evidence: &norn_ir::RuntimeObject) -> bool {
        both(
            |_admitted| true,
            || self.0.verifies_mandate(actor, evidence),
        )
    }

    fn with_timer_principal(
        &self,
        deliver: &mut dyn FnMut() -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        let firing = FIRING.with_borrow(Clone::clone).ok_or_else(read_denied)?;
        self.0.with_timer_principal(&mut || {
            let _before = Unfiring(FIRING.replace(Some(Firing {
                as_timer: true,
                ..firing.clone()
            })));
            deliver()
        })
    }

    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        both(
            |view| view.allows_read(request),
            || self.0.read(request).is_ok(),
        )
        .then_some(())
        .ok_or_else(read_denied)
    }

    fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
        both(
            |view| view.sees_every(request.capability, &request.access.resource().object_type),
            || self.0.read_unconditional(request),
        )
    }

    fn read_is_row_independent(&self, object_type: &str) -> bool {
        both(
            |view| view.sees_all(object_type),
            || self.0.read_is_row_independent(object_type),
        )
    }

    fn supports_action_reference_lineage(&self, action: &norn_ir::ActionRoot) -> bool {
        self.0.supports_action_reference_lineage(action)
    }

    fn judged_fields(
        &self,
        action: Option<&norn_ir::ActionRoot>,
        object_type: &str,
    ) -> Option<BTreeSet<String>> {
        self.0.judged_fields(action, object_type)
    }

    fn action(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        let mut denial = refused_action();
        if fired(|action| action != request.action.action_id) == Some(true) {
            return Err(denial);
        }
        both(
            |view| view.acts(&request.action.action_id),
            || match self.0.action(request) {
                Ok(()) => true,
                Err(refused) => {
                    denial = refused;
                    false
                }
            },
        )
        .then_some(())
        .ok_or(denial)
    }

    fn refuses_caller(&self, request: &ActionAuthzRequest<'_>) -> bool {
        !both(
            |view| view.acts(&request.action.action_id),
            || !self.0.refuses_caller(request),
        )
    }

    fn hides_target(&self, request: &ActionAuthzRequest<'_>) -> bool {
        !both(
            |view| view.sees(request.target.object_type.as_str(), &request.target.key),
            || !self.0.hides_target(request),
        )
    }

    fn action_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        both(
            |view| view.sees(request.target.object_type.as_str(), &request.target.key),
            || self.0.action_read(request).is_ok(),
        )
        .then_some(())
        .ok_or(ActionDenial::Invisible)
    }

    fn action_read_type(
        &self,
        request: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        both(
            |view| view.sees_all(request.object_type.as_str()),
            || self.0.action_read_type(request).is_ok(),
        )
        .then_some(())
        .ok_or(ActionDenial::Invisible)
    }

    fn has_connector_duty(
        &self,
        _actor: &str,
        _duty: norn_ir::access::ConnectorDuty,
        _connector: &str,
    ) -> bool {
        false
    }

    fn model_changed(&self, object_types: &[norn_ir::ObjectTypeDef]) {
        self.0.model_changed(object_types);
    }

    fn verified_principal(&self, actor: &str) -> Option<norn_cell::flow_run::RunStarter> {
        self.0.verified_principal(actor)
    }

    fn authority_version(&self) -> Option<u64> {
        self.0.authority_version()
    }

    fn authority_identity(&self) -> Option<(u64, String)> {
        self.0.authority_identity()
    }

    fn requires_authority_identity(&self) -> bool {
        self.0.requires_authority_identity()
    }

    fn authority_failure(&self) -> Option<String> {
        self.0.authority_failure()
    }

    fn admits_model(&self, object_types: &[norn_ir::ObjectTypeDef]) -> Result<(), Refusal> {
        self.0.admits_model(object_types)
    }

    fn reveal(&self, actor: &str, marking_id: &str) -> bool {
        both(
            |view| view.reveals.contains(marking_id),
            || self.0.reveal(actor, marking_id),
        )
    }

    fn declassify(&self, actor: &str, marking_id: &str) -> bool {
        both(
            |view| view.declassifies.contains(marking_id),
            || self.0.declassify(actor, marking_id),
        )
    }

    fn audits(&self, actor: &str) -> bool {
        both(|view| view.audits, || self.0.audits(actor))
    }

    fn disclose_refusal_detail(&self, request: &RefusalDetailRequest<'_>) -> bool {
        both(
            |view| view.explains,
            || self.0.disclose_refusal_detail(request),
        )
    }

    fn authorize_automation_grant(
        &self,
        _request: &AutomationGrantRequest<'_>,
    ) -> Result<VerifiedAutomationGrant, Refusal> {
        Err(read_denied())
    }

    fn result(&self, _request: &ResultAuthzRequest<'_>) -> Result<(), ResultDenial> {
        Err(ResultDenial {
            reason: codes::AUTHZ_DENIED.into(),
        })
    }

    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        let its_own = |action: &str| matches!(&request.operation, Operation::CallAction(asked) if asked == action);
        if fired(its_own) == Some(false) {
            return Err(read_denied());
        }
        both(
            |view| view.admits(&request.operation),
            || self.0.authorize(request).is_ok(),
        )
        .then_some(())
        .ok_or_else(read_denied)
    }
}
