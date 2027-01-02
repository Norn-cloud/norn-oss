use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use norn_cell::{
    CellError, EmergencyAccess, HeldRecords, HeldSoFar, HeldTexts, HostReader, HostStore,
    MAIN_WORLD, Model, ObjectRecord, day_in, engine::SqlEngine,
};
use norn_ir::{MembershipRoot, PropertyId, RuntimeObject, RuntimeValue};
use norn_kernel::LogicalTime;
use norn_kernel::authz::ActorKind;

use super::sign_ins::SignIns;
use super::{ActionCell, DevHost};
use crate::clock::ManualClock;
use crate::object_routes::{RowVisibilityCache, StoreState};
use crate::policy::{self, LocalActor, PolicyObjectAccess};
use crate::principal::is_reserved_principal;
use crate::refusal::{Refusal, codes};

#[cfg(all(test, not(target_arch = "wasm32")))]
mod law;

const EMERGENCY_MS: u64 = 8 * 60 * 60 * 1_000;
const LONGEST_ENTRY_TEXT: usize = 500;

static NEXT_DOOR: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Admission {
    door: u64,
    state: StoreState,
    day: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Standing {
    Open,
    Member(String),
    Emergency,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Losing {
    pub every: BTreeSet<String>,
    pub caller: Option<String>,
    pub named: bool,
    pub owners_stay: bool,
    pub cut_short: bool,
}

#[derive(Default)]
pub(crate) struct SavedCallers {
    pub held: HeldTexts,
    pub all: bool,
    pub members: Members,
}

#[derive(Default)]
pub(crate) struct Members(Vec<(HeldRecords, Vec<MembershipRoot>)>);

impl Members {
    pub(super) fn read_on<E: SqlEngine>(
        &mut self,
        host: &DevHost<E>,
        store: &HostStore<E>,
        a_turn: usize,
    ) -> bool {
        let Some(caller) = policy::person_to_admit(None) else {
            self.0.clear();
            return true;
        };
        let (reader, mut left) = (store.read(), a_turn);
        self.0.retain_mut(|(held, roots)| {
            let checks = roots
                .iter()
                .map(|root| withholds(host, &reader, (root, &caller.user_id)));
            let Ok(mut checks) = checks.collect::<Result<Vec<_>, _>>() else {
                return false;
            };
            let told = store.read_held_records(held, left, |record| {
                checks.iter_mut().any(|withheld| withheld(record))
            });
            if matches!(told, Ok(HeldSoFar::Some)) {
                left = 0;
            }
            matches!(told, Ok(HeldSoFar::Some | HeldSoFar::All))
        });
        left > 0
    }

    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) fn held_whole<E: SqlEngine>(&self, reader: &HostReader<'_, E>) -> Vec<&str> {
        self.0
            .iter()
            .map(|(held, _roots)| held)
            .filter(|held| matches!(reader.any_held(held, |_record| false), Ok(Some(false))))
            .map(HeldRecords::object_type)
            .collect()
    }

    fn any<E: SqlEngine>(
        &self,
        reader: &HostReader<'_, E>,
        object_type: &str,
        mut accepts: impl FnMut(&ObjectRecord) -> bool,
    ) -> Result<bool, Refusal> {
        let mut lists = self.0.iter().map(|(held, _roots)| held);
        if let Some(held) = lists.find(|held| held.object_type() == object_type)
            && let Some(any) = reader.any_held(held, &mut accepts).map_err(Refusal::host)?
        {
            return Ok(any);
        }
        reader
            .any_of_type(MAIN_WORLD, object_type, accepts)
            .map_err(Refusal::host)
    }
}

#[derive(Clone, Copy)]
enum Lookup<'a> {
    Indexed,
    EveryRecord(&'a Members),
}

pub(super) struct Door {
    id: u64,
    clock: Arc<ManualClock>,
    saved: Mutex<Option<(StoreState, LogicalTime)>>,
    emergency: OnceLock<EmergencyAccess>,
    pub(super) sign_ins: SignIns,
}

impl Door {
    pub(super) fn new(clock: Arc<ManualClock>) -> Self {
        Self {
            id: NEXT_DOOR.fetch_add(1, Ordering::Relaxed),
            clock,
            saved: Mutex::new(None),
            emergency: OnceLock::new(),
            sign_ins: SignIns::default(),
        }
    }

    pub(super) fn admit<E: SqlEngine>(&self, cell: &ActionCell<E>) -> Result<(), Refusal> {
        self.admit_at(cell, || StoreState::now(&cell.owner().read()))
    }

    pub(super) fn admit_at<E: SqlEngine>(
        &self,
        cell: &ActionCell<E>,
        state: impl FnOnce() -> Result<StoreState, Refusal>,
    ) -> Result<(), Refusal> {
        self.sign_ins.admit(cell)?;
        let Some(root) = cell.owner().model().membership() else {
            return Ok(());
        };
        if !policy::has_person() {
            return Ok(());
        }
        let reader = cell.owner().read();
        let state = state()?;
        self.keep_up(&reader, state)?;
        if self.emergency.get().is_some()
            && policy::person_to_admit(None).is_some_and(|caller| self.is_let_in(cell, &caller))
        {
            return Ok(());
        }
        let admission = Admission {
            door: self.id,
            state,
            day: self.today(cell, root)?,
        };
        let Some(caller) = policy::person_to_admit(Some(&admission)) else {
            return Ok(());
        };
        if !has_access(&reader, root, &caller, &admission.day, Lookup::Indexed)? {
            return Err(no_active_access());
        }
        policy::remember_admission(admission);
        Ok(())
    }

    pub(super) fn admits_person<E: SqlEngine>(
        &self,
        cell: &ActionCell<E>,
        person: &str,
    ) -> Result<bool, Refusal> {
        let Some(root) = cell.owner().model().membership() else {
            return Ok(true);
        };
        let person = LocalActor::new(person, vec!["owner".to_owned()]);
        let day = self.today(cell, root)?;
        has_access(&cell.owner().read(), root, &person, &day, Lookup::Indexed)
    }

    pub(super) fn standing<E: SqlEngine>(
        &self,
        cell: &ActionCell<E>,
        caller: &LocalActor,
    ) -> Result<Standing, Refusal> {
        let Some(root) = cell.owner().model().membership() else {
            return Ok(Standing::Open);
        };
        if self.is_let_in(cell, caller) {
            return Ok(Standing::Emergency);
        }
        self.today(cell, root).map(Standing::Member)
    }

    pub(super) fn admit_request<E: SqlEngine>(&self, cell: &ActionCell<E>) -> Result<(), Refusal> {
        if cell.owner().model().membership().is_some() && !policy::has_person() {
            return Err(no_active_access());
        }
        self.admit(cell)
    }

    pub(super) fn members_needed<E: SqlEngine>(
        &self,
        cell: &ActionCell<E>,
        candidate: &Model,
    ) -> Members {
        let model = cell.owner().model();
        let (installed, next) = (model.membership(), candidate.membership());
        let mut members = Members::default();
        if installed == next || next.is_none() || !policy::has_person() {
            return members;
        }
        for root in [installed, next].into_iter().flatten() {
            let of = root.object_type.as_str();
            let mut lists = members.0.iter_mut();
            if let Some((_held, roots)) = lists.find(|(held, _roots)| held.object_type() == of) {
                roots.push(root.clone());
            } else if model.has_type(of)
                && installed.is_none_or(|held| held == root || self.may_change(cell, held))
            {
                members.0.push((HeldRecords::of(of), vec![root.clone()]));
            }
        }
        members
    }

    fn may_change<E: SqlEngine>(&self, cell: &ActionCell<E>, root: &MembershipRoot) -> bool {
        let (Some(caller), Ok(day)) = (policy::person_to_admit(None), self.today(cell, root))
        else {
            return false;
        };
        if self.is_let_in(cell, &caller) {
            return true;
        }
        let (reader, object_type) = (cell.owner().read(), root.object_type.as_str());
        if matches!(has_records(&reader, object_type), Ok(false)) {
            return caller.has_any(&["owner"]);
        }
        let judged: Vec<&str> = root.properties().map(PropertyId::as_str).collect();
        let own = (root.subject.as_str(), caller.user_id.as_str());
        reader
            .any_holding(MAIN_WORLD, object_type, own, &judged, |values| {
                root.keeps(values, &day)
            })
            .unwrap_or(false)
    }

    pub(super) fn admit_declaration<E: SqlEngine>(
        &self,
        host: &DevHost<E>,
        cell: &ActionCell<E>,
        candidate: &Model,
        members: &Members,
    ) -> Result<(), Refusal> {
        let installed = cell.owner().model().membership();
        let Some(root) = candidate.membership() else {
            if installed.is_none() {
                return Ok(());
            }
            return Err(Refusal::new(
                http::StatusCode::CONFLICT,
                codes::DECLARATION_KEPT,
                "These definitions leave out who may use this workspace.",
                "the installed set has a membership declaration and this one has none; add the installed declaration to the definitions",
            ));
        };
        if installed == Some(root) || policy::is_starting() {
            return keeper_stays(
                &cell.owner().read(),
                members,
                root,
                &self.today(cell, root)?,
            );
        }
        let Some(caller) = policy::person_to_admit(None).filter(|_caller| policy::has_person())
        else {
            return if installed.is_some() {
                Err(no_active_access())
            } else {
                keeper_stays(
                    &cell.owner().read(),
                    members,
                    root,
                    &self.today(cell, root)?,
                )
            };
        };
        if let Some(held) = installed
            && !self.is_let_in(cell, &caller)
            && !is_keeper(
                &cell.owner().read(),
                members,
                held,
                &caller,
                &self.today(cell, held)?,
            )?
        {
            return Err(Refusal::new(
                http::StatusCode::FORBIDDEN,
                codes::KEEPER_REQUIRED,
                "Only someone who can restore access may change who has it.",
                "the installed membership declaration names no record of this caller as a keeper that is in force today without an end date",
            ));
        }
        let day = self.today(cell, root)?;
        let reader = cell.owner().read();
        if reads_withheld(host, &reader, members, (root, &caller.user_id))? {
            return Err(Refusal::new(
                http::StatusCode::FORBIDDEN,
                codes::CONFIDENTIAL_RECORDS,
                "Some of the records this declaration would read are confidential to you.",
                "let someone who may read the named properties of every record of this type install the membership declaration",
            ));
        }
        if !has_access(&reader, root, &caller, &day, Lookup::EveryRecord(members))? {
            return Err(Refusal::new(
                http::StatusCode::CONFLICT,
                codes::INSTALLER_WITHOUT_ACCESS,
                "Installing this would end your own access.",
                "the membership declaration finds no record of you that is in force today; add one first, or let someone with a record install it",
            ));
        }
        keeper_stays(&reader, members, root, &day)
    }

    pub(super) fn losing_access<E: SqlEngine>(
        &self,
        host: &DevHost<E>,
        cell: &ActionCell<E>,
        candidate: &Model,
        saved: &SavedCallers,
    ) -> Result<Losing, Refusal> {
        let Some(next) = new_membership(cell, candidate) else {
            return Ok(Losing::default());
        };
        let caller = may_name_callers(host, cell, &saved.members)?;
        let (reader, installed) = (cell.owner().read(), cell.owner().model().membership());
        let let_in = |root: &MembershipRoot| {
            admitted(&reader, &saved.members, root, &self.today(cell, root)?)
        };
        let before = installed.map(let_in).transpose()?;
        let after = let_in(next)?;
        let owners_stay = !has_records(&reader, next.object_type.as_str())?;
        let ends = |id: &&String| {
            !is_reserved_principal(id)
                && before.as_ref().is_none_or(|held| held.contains(*id))
                && !after.contains(*id)
        };
        Ok(Losing {
            every: saved.held.texts().iter().filter(ends).cloned().collect(),
            named: caller.is_some(),
            caller: caller.map(|caller| caller.user_id),
            owners_stay,
            cut_short: !saved.all,
        })
    }

    pub(super) fn open_for<E: SqlEngine>(
        &self,
        cell: &mut ActionCell<E>,
        (person, operator, reason): (&str, &str, &str),
    ) -> Result<EmergencyAccess, Refusal> {
        if cell.owner().model().membership().is_none() {
            return Err(Refusal::invalid(
                "the installed definitions have no membership declaration, so nobody needs emergency access",
            ));
        }
        if person.strip_prefix("user:").is_none_or(str::is_empty) {
            return Err(Refusal::invalid(
                "emergency access is for one person, named by their full id (user:ada)",
            ));
        }
        if ![person, operator, reason].into_iter().all(stated) {
            return Err(Refusal::invalid(
                "emergency access needs the person, the operator and a reason, each on one line of at most 500 bytes without spaces around it",
            ));
        }
        if self.emergency.get().is_some() {
            return Err(Refusal::invalid("this start already lets one person in"));
        }
        let from = self.now(cell);
        cell.advance_to(LogicalTime::from_millis(from));
        let entry = EmergencyAccess {
            person: person.to_owned(),
            operator: operator.to_owned(),
            reason: reason.to_owned(),
            from,
            until: from.saturating_add(EMERGENCY_MS),
        };
        let _recorded = cell
            .record_emergency_access(&entry)
            .map_err(Refusal::host)?;
        Ok(self.emergency.get_or_init(|| entry).clone())
    }

    fn is_let_in<E: SqlEngine>(&self, cell: &ActionCell<E>, caller: &LocalActor) -> bool {
        self.emergency.get().is_some_and(|entry| {
            caller.actor_kind == ActorKind::User
                && caller.user_id == entry.person
                && self.now(cell) < entry.until
        })
    }

    pub(super) fn reads(&self) -> bool {
        self.clock.is_held()
    }

    pub(super) fn follow<E: SqlEngine>(&self, cell: &ActionCell<E>) {
        self.clock.advance_to(cell.now().as_millis());
    }

    fn keep_up<E: SqlEngine>(
        &self,
        reader: &HostReader<'_, E>,
        state: StoreState,
    ) -> Result<(), Refusal> {
        if !self.clock.is_held() {
            return Ok(());
        }
        let mut saved = self.saved.lock().map_err(Refusal::host)?;
        let at = match *saved {
            Some((known, at)) if known == state => at,
            _ => LogicalTime::from_millis(reader.saved_at().map_err(Refusal::host)?),
        };
        *saved = Some((state, at));
        drop(saved);
        self.clock.raise_held(at);
        Ok(())
    }

    fn now<E: SqlEngine>(&self, cell: &ActionCell<E>) -> u64 {
        self.clock.not_before(cell.now()).as_millis()
    }

    fn today<E: SqlEngine>(
        &self,
        cell: &ActionCell<E>,
        root: &MembershipRoot,
    ) -> Result<String, Refusal> {
        day_in(self.now(cell), &root.timezone).map_err(Refusal::host)
    }
}

pub(super) fn stated(text: &str) -> bool {
    !text.is_empty()
        && text.trim() == text
        && text.len() <= LONGEST_ENTRY_TEXT
        && !text.chars().any(char::is_control)
}

fn no_active_access() -> Refusal {
    Refusal::new(
        http::StatusCode::FORBIDDEN,
        codes::NO_ACTIVE_ACCESS,
        "You have no active access to this company.",
        "the installed membership declaration finds no record of this caller that is in force today",
    )
}

fn keeper_stays<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    members: &Members,
    root: &MembershipRoot,
    day: &str,
) -> Result<(), Refusal> {
    let object_type = root.object_type.as_str();
    let ever_had_members =
        reader.has_had_members().map_err(Refusal::host)? || has_records(reader, object_type)?;
    let has_keeper = || {
        Ok::<_, Refusal>(
            reader.model().has_type(object_type)
                && members.any(reader, object_type, |record| {
                    root.keeps(&record.values, day)
                })?,
        )
    };
    if ever_had_members && !has_keeper()? {
        return Err(Refusal::from_cell_error(&CellError::LastKeeper));
    }
    Ok(())
}

pub(super) fn new_membership<'c, E: SqlEngine>(
    cell: &ActionCell<E>,
    candidate: &'c Model,
) -> Option<&'c MembershipRoot> {
    let held = cell.owner().model();
    candidate
        .membership()
        .filter(|next| held.membership() != Some(*next))
        .filter(|_next| held.has_type(norn_kernel::ACTION_CALL_TYPE))
}

fn may_name_callers<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &ActionCell<E>,
    members: &Members,
) -> Result<Option<LocalActor>, Refusal> {
    let Some(caller) = policy::person_to_admit(None).filter(|who| host.audits(&who.user_id)) else {
        return Ok(None);
    };
    let (reader, installed) = (cell.owner().read(), cell.owner().model().membership());
    let withheld = match installed {
        Some(held) => reads_withheld(host, &reader, members, (held, &caller.user_id))?,
        None => false,
    };
    Ok((!withheld).then_some(caller))
}

fn reads_withheld<E: SqlEngine>(
    host: &DevHost<E>,
    reader: &HostReader<'_, E>,
    members: &Members,
    (root, caller): (&MembershipRoot, &str),
) -> Result<bool, Refusal> {
    let object_type = root.object_type.as_str();
    if !reader.model().has_type(object_type) {
        return Ok(false);
    }
    let withheld = withholds(host, reader, (root, caller))?;
    members.any(reader, object_type, withheld)
}

fn withholds<'a, 'r, E: SqlEngine>(
    host: &'a DevHost<E>,
    reader: &'a HostReader<'r, E>,
    (root, caller): (&'a MembershipRoot, &'a str),
) -> Result<impl FnMut(&ObjectRecord) -> bool + use<'a, 'r, E>, Refusal> {
    let marked = reader.applies_markings().map_err(Refusal::host)?;
    let reveals = move |marking: &String| {
        marking != norn_ir::marking_wire::UNREADABLE_MARKING && host.reveals(caller, marking)
    };
    let mut rows = RowVisibilityCache::new(host, &PolicyObjectAccess, caller);
    Ok(move |record: &ObjectRecord| {
        if rows.decide(record) != (true, true) {
            return true;
        }
        if !marked {
            return false;
        }
        let (of, id) = (record.object_type.as_str(), record.id.as_str());
        let Ok(Some((fields, occurrence))) =
            reader.field_and_occurrence_markings(MAIN_WORLD, of, id, Some(record.version))
        else {
            return true;
        };
        !occurrence.iter().all(reveals)
            || root.properties().any(|property| {
                fields.get(property.as_str()).map_or_else(
                    || record.values.contains_key(property.as_str()),
                    |markings| !markings.iter().all(reveals),
                )
            })
    })
}

fn admitted<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    members: &Members,
    root: &MembershipRoot,
    day: &str,
) -> Result<BTreeSet<String>, Refusal> {
    let mut ids: BTreeSet<String> = root.without_record.iter().cloned().collect();
    let object_type = root.object_type.as_str();
    if reader.model().has_type(object_type) {
        let _every_record_seen = members.any(reader, object_type, |record| {
            if let Some(RuntimeValue::String(id)) = record.values.get(root.subject.as_str())
                && root.in_force(&record.values, day)
            {
                ids.insert(id.clone());
            }
            false
        })?;
    }
    Ok(ids)
}

fn has_records<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    object_type: &str,
) -> Result<bool, Refusal> {
    Ok(reader.model().has_type(object_type)
        && reader
            .ever_held(MAIN_WORLD, object_type)
            .map_err(Refusal::host)?)
}

fn is_keeper<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    members: &Members,
    root: &MembershipRoot,
    caller: &LocalActor,
    day: &str,
) -> Result<bool, Refusal> {
    let (id, object_type) = (caller.user_id.as_str(), root.object_type.as_str());
    let kept =
        |record: &ObjectRecord| root.is_of(&record.values, id) && root.keeps(&record.values, day);
    if !has_records(reader, object_type)? {
        return Ok(caller.has_any(&["owner"]));
    }
    members.any(reader, object_type, kept)
}

fn has_access<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    root: &MembershipRoot,
    caller: &LocalActor,
    day: &str,
    lookup: Lookup<'_>,
) -> Result<bool, Refusal> {
    let id = caller.user_id.as_str();
    if root.needs_no_record(id) {
        return Ok(true);
    }
    let object_type = root.object_type.as_str();
    if !reader.model().has_type(object_type) {
        return Ok(caller.has_any(&["owner"]));
    }
    let judged: Vec<&str> = root.properties().map(PropertyId::as_str).collect();
    let any = |of: &str, accepts: &dyn Fn(&RuntimeObject) -> bool| match lookup {
        Lookup::Indexed => reader
            .any_holding(
                MAIN_WORLD,
                object_type,
                (root.subject.as_str(), of),
                &judged,
                accepts,
            )
            .map_err(Refusal::host),
        Lookup::EveryRecord(members) => {
            members.any(reader, object_type, |record| accepts(&record.values))
        }
    };
    let in_force = |of: &str| any(of, &|values| root.admits(values, of, day));
    if in_force(id)? {
        return Ok(true);
    }
    if let Some(person) = caller.responsible.as_deref() {
        let own_record = reader
            .any_stored(MAIN_WORLD, object_type, (root.subject.as_str(), id))
            .map_err(Refusal::host)?;
        return Ok(!own_record && (root.needs_no_record(person) || in_force(person)?));
    }
    Ok(caller.has_any(&["owner"])
        && !reader
            .ever_held(MAIN_WORLD, object_type)
            .map_err(Refusal::host)?)
}
