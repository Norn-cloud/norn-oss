use std::collections::{BTreeMap, BTreeSet};

use norn_cell::engine::SqlEngine;
use serde::Serialize;
use utoipa::ToSchema;

use super::ActivityEntry;
use crate::host::DevHost;
use crate::refusal::Refusal;

const SESSION_GAP_MS: u64 = 5 * 60 * 1_000;

#[doc = " Edits one person or service made to one `T.prose` field, each within five minutes of the one before."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct WritingSession {
    actor: String,
    object_type: String,
    id: String,
    field: String,
    #[doc = " Time of the first edit, in milliseconds since 1970 UTC."]
    started_at: u64,
    #[doc = " Time of the last edit, in milliseconds since 1970 UTC."]
    ended_at: u64,
    edit_count: usize,
    #[doc = " The edits, latest first; each is also an entry of this page."]
    edits: Vec<WritingEdit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct WritingEdit {
    commit: u64,
    at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Target {
    object_type: String,
    id: String,
    field: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Edit {
    target: Target,
    actor: String,
    commit: u64,
    at: u64,
}

impl WritingSession {
    fn of(edit: Edit) -> Self {
        Self {
            actor: edit.actor,
            object_type: edit.target.object_type,
            id: edit.target.id,
            field: edit.target.field,
            started_at: edit.at,
            ended_at: edit.at,
            edit_count: 1,
            edits: vec![WritingEdit {
                commit: edit.commit,
                at: edit.at,
            }],
        }
    }

    fn admits(&self, edit: &Edit) -> bool {
        self.actor == edit.actor && self.started_at.abs_diff(edit.at) <= SESSION_GAP_MS
    }

    fn take(&mut self, edit: &Edit) {
        self.started_at = edit.at.min(self.started_at);
        self.ended_at = edit.at.max(self.ended_at);
        self.edit_count = self.edit_count.saturating_add(1);
        self.edits.push(WritingEdit {
            commit: edit.commit,
            at: edit.at,
        });
    }
}

fn grouped(latest_first: impl IntoIterator<Item = Edit>) -> Vec<WritingSession> {
    let mut sessions: Vec<WritingSession> = Vec::new();
    let mut open: BTreeMap<Target, usize> = BTreeMap::new();
    for edit in latest_first {
        let current = open.get(&edit.target).copied();
        if let Some(session) = current.and_then(|place| sessions.get_mut(place))
            && session.admits(&edit)
        {
            session.take(&edit);
        } else {
            open.insert(edit.target.clone(), sessions.len());
            sessions.push(WritingSession::of(edit));
        }
    }
    sessions
}

type Fields = BTreeMap<String, (String, String)>;

#[cfg(not(target_arch = "wasm32"))]
fn edited_fields<E: SqlEngine>(
    host: &DevHost<E>,
    actions: &BTreeSet<&str>,
) -> Result<Fields, Refusal> {
    let edits = crate::actions::v2::native::prose::under_epoch(host, actions)?;
    Ok(edits
        .into_iter()
        .map(|(action, edit)| (action, (edit.object_type, edit.field)))
        .collect())
}

#[cfg(target_arch = "wasm32")]
fn edited_fields<E: SqlEngine>(
    _host: &DevHost<E>,
    _actions: &BTreeSet<&str>,
) -> Result<Fields, Refusal> {
    Err(Refusal::invalid(
        "groupProseSessions is not available on this host",
    ))
}

fn edit(entry: &ActivityEntry, fields: &Fields) -> Option<Edit> {
    let change = entry.change.as_ref()?;
    let (taken, field) = change.actions.iter().find_map(|taken| {
        let (object_type, field) = fields.get(&taken.action_id)?;
        (*object_type == entry.object_type && entry.changed_properties.contains(field))
            .then_some((taken, field))
    })?;
    Some(Edit {
        target: Target {
            object_type: entry.object_type.clone(),
            id: entry.id.clone(),
            field: field.clone(),
        },
        actor: taken.actor.clone(),
        commit: change.commit,
        at: change.at,
    })
}

pub(super) fn asked(text: Option<&str>) -> Result<bool, Refusal> {
    match text {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(Refusal::invalid("groupProseSessions is true or false")),
    }
}

pub(super) fn of_page<E: SqlEngine>(
    host: &DevHost<E>,
    disclosed: &[ActivityEntry],
) -> Result<Vec<WritingSession>, Refusal> {
    let actions: BTreeSet<&str> = disclosed
        .iter()
        .filter_map(|entry| entry.change.as_ref())
        .flat_map(|change| &change.actions)
        .map(|taken| taken.action_id.as_str())
        .collect();
    if actions.is_empty() {
        return Ok(Vec::new());
    }
    let fields = edited_fields(host, &actions)?;
    Ok(grouped(
        disclosed.iter().filter_map(|entry| edit(entry, &fields)),
    ))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::collections::BTreeSet;

    use hegel::generators as gs;

    use super::{Edit, Fields, SESSION_GAP_MS, Target, WritingSession, edit, grouped};
    use crate::object_routes::activity::{
        ActivityEntry, Attribution, ChangeAction, ChangeKind, RecordChange,
    };

    #[derive(Debug, Clone)]
    struct Made {
        edit: Edit,
        seen: bool,
    }

    fn history(tc: &hegel::TestCase) -> Vec<Made> {
        let either = |left: &str, right: &str| {
            tc.draw(gs::sampled_from(vec![left.to_owned(), right.to_owned()]))
        };
        let mut at = 0_u64;
        let count = tc.draw(crate::ints(0_u64, 24));
        let mut made: Vec<Made> = (1..=count)
            .map(|commit| {
                let gap = tc.draw(gs::sampled_from(vec![
                    0,
                    1,
                    SESSION_GAP_MS,
                    SESSION_GAP_MS.saturating_add(1),
                ]));
                at = at.saturating_add(gap);
                Made {
                    edit: Edit {
                        target: Target {
                            object_type: "desk.Ticket".to_owned(),
                            id: either("a", "b"),
                            field: either("note", "memo"),
                        },
                        actor: either("user:ada", "user:bo"),
                        commit,
                        at,
                    },
                    seen: tc.draw(gs::booleans()),
                }
            })
            .collect();
        made.reverse();
        made
    }

    fn joined(earlier: &Edit, later: &Edit) -> bool {
        earlier.actor == later.actor && later.at.abs_diff(earlier.at) <= SESSION_GAP_MS
    }

    fn sessions_of(edits: &[Edit]) -> BTreeSet<Vec<u64>> {
        let targets: BTreeSet<&Target> = edits.iter().map(|edit| &edit.target).collect();
        targets
            .into_iter()
            .flat_map(|target| {
                let own: Vec<&Edit> = edits.iter().filter(|edit| edit.target == *target).collect();
                own.chunk_by(|later, earlier| joined(earlier, later))
                    .map(|run| run.iter().map(|edit| edit.commit).collect())
                    .collect::<Vec<Vec<u64>>>()
            })
            .collect()
    }

    fn commits(session: &WritingSession) -> Vec<u64> {
        session.edits.iter().map(|edit| edit.commit).collect()
    }

    fn entry(made: &Made) -> ActivityEntry {
        let edit = &made.edit;
        let action = |field: &str| ChangeAction {
            action_id: format!("desk.ticket.{field}.edit"),
            actor: edit.actor.clone(),
        };
        ActivityEntry {
            object_type: edit.target.object_type.clone(),
            id: edit.target.id.clone(),
            day: "1970-01-01".to_owned(),
            partial: false,
            changed_properties: vec![edit.target.field.clone()],
            change: made.seen.then(|| RecordChange {
                commit: edit.commit,
                at: edit.at,
                definitions_version: 1,
                kind: ChangeKind::Changed,
                attribution: Attribution::Recorded,
                actions: vec![action(&edit.target.field)],
                fields: Vec::new(),
            }),
        }
    }

    #[hegel::test(crate::hegel_cases(256))]
    fn a_session_is_one_actor_on_one_field_without_a_longer_gap(tc: hegel::TestCase) {
        let edits: Vec<Edit> = history(&tc).into_iter().map(|made| made.edit).collect();
        let sessions = grouped(edits.clone());
        let found: BTreeSet<Vec<u64>> = sessions.iter().map(commits).collect();
        assert_eq!(found, sessions_of(&edits));
        assert_eq!(found.len(), sessions.len());
        for session in &sessions {
            assert_eq!(session.edit_count, session.edits.len());
            let last = session.edits.first().map(|edit| edit.at);
            let first = session.edits.last().map(|edit| edit.at);
            assert_eq!(last, Some(session.ended_at));
            assert_eq!(first, Some(session.started_at));
        }
    }

    #[hegel::test(crate::hegel_cases(256))]
    fn an_edit_that_is_not_disclosed_leaves_no_trace(tc: hegel::TestCase) {
        let made = history(&tc);
        let fields: Fields = ["note", "memo"]
            .map(|field| {
                let action = format!("desk.ticket.{field}.edit");
                (action, ("desk.Ticket".to_owned(), field.to_owned()))
            })
            .into();
        let read = |made: &[Made]| {
            let entries: Vec<ActivityEntry> = made.iter().map(entry).collect();
            grouped(entries.iter().filter_map(|entry| edit(entry, &fields)))
        };
        let seen: Vec<Made> = made.iter().filter(|made| made.seen).cloned().collect();
        let sessions = read(&made);
        assert_eq!(sessions, read(&seen));
        let counted: usize = sessions.iter().map(|session| session.edit_count).sum();
        assert_eq!(counted, seen.len());
    }
}
