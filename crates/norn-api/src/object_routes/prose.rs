#[cfg(not(target_arch = "wasm32"))]
mod governed;

use norn_cell::engine::SqlEngine;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[cfg(target_arch = "wasm32")]
use self::unavailable as governed;
use super::ObjectAccess;
use crate::actions::ActionReceipt;
use crate::host::DevHost;
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

#[derive(Debug, Clone, Copy)]
pub struct ProseAt<'a> {
    pub object_type: &'a str,
    pub id: &'a str,
    pub field: &'a str,
}

pub(crate) struct Caller<'a> {
    pub(crate) scope: &'a ScopeQuery,
    pub(crate) actor: Option<&'a str>,
    pub(crate) access: &'a dyn ObjectAccess,
}

#[doc = " The saved text of one `T.prose` field."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProseText {
    #[doc = " The saved text; empty when an optional field is unset."]
    pub text: String,
    #[doc = " The record version the text was read at; send it back as `baseVersion`."]
    pub version: u64,
    #[doc = " The most UTF-8 bytes the field holds."]
    pub max_bytes: usize,
    #[doc = " Always true."]
    pub prose: bool,
    #[doc = " Whether the caller could commit an edit of this field now."]
    pub can_edit: bool,
}

#[doc = " One splice: at `pos`, put `insert` and take away the next `delete` characters."]
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProseOp {
    #[doc = " Position in the text at `baseVersion`, counted in Unicode scalar values."]
    pub pos: usize,
    #[doc = " How many Unicode scalar values to take away; 0 when absent."]
    #[serde(default)]
    pub delete: usize,
    #[doc = " Text to put before them; empty when absent."]
    #[serde(default)]
    pub insert: String,
}

#[doc = " Splices made against one version of a `T.prose` field."]
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProseChange {
    #[doc = " The version the splices were made against."]
    pub base_version: u64,
    #[doc = " 1 to 256 splices in ascending order that do not overlap. Every position refers to the text at `baseVersion`."]
    pub ops: Vec<ProseOp>,
    #[doc = " Key of this edit; the same edit sent again with it answers with the first commit."]
    pub idempotency_key: String,
    #[doc = " Not recorded by a generated edit action, so an edit that states one is refused."]
    #[serde(default)]
    pub reason: Option<String>,
}

#[doc = " The text a committed or replayed edit left."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProseEdited {
    #[doc = " The text this edit saved, including the edits it was moved over."]
    pub text: String,
    #[doc = " The record version this edit wrote."]
    pub version: u64,
    #[doc = " Whether later versions than `baseVersion` were taken into account."]
    pub rebased: bool,
    #[doc = " The receipt of the generated edit action."]
    pub receipt: ActionReceipt,
}

#[utoipa::path(get, path = "/v1/objects/{type}/{id}/text/{field}", operation_id = "get_prose_text",
    params(ScopeQuery,
        ("type" = String, Path, description = "The object type name; percent-escapes are decoded."),
        ("id" = String, Path, description = "The object identity; percent-escapes are decoded."),
        ("field" = String, Path, description = "The `T.prose` property; percent-escapes are decoded.")
    ),
    responses(
        (status = 200, description = "The saved text of a `T.prose` field the caller can read, the version to edit it against and whether the caller could edit it now.", body = ProseText),
        (status = 400, description = "Invalid path or query parameter", body = Refusal),
        (status = 403, description = "Scope or authority denied", body = Refusal),
        (status = 404, description = "The object is absent or not readable, or the field is unknown, not `T.prose`, protected by a marking or withheld (`object.not_found`); these are not told apart. The value of a protected field is read through the reveal endpoint, which records the disclosure.", body = Refusal),
        (status = 409, description = "The cell committed while the read ran (`object.snapshot_moved`, retryable)", body = Refusal)
    )
)]
pub fn get_prose_text<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    at: ProseAt<'_>,
    access: &dyn ObjectAccess,
    now_ms: u64,
) -> Result<ProseText, Refusal> {
    let caller = Caller {
        scope,
        actor,
        access,
    };
    governed::read(host, &caller, at, now_ms)
}

#[utoipa::path(post, path = "/v1/objects/{type}/{id}/text/{field}", operation_id = "edit_prose_text",
    params(ScopeQuery,
        ("type" = String, Path, description = "The object type name; percent-escapes are decoded."),
        ("id" = String, Path, description = "The object identity; percent-escapes are decoded."),
        ("field" = String, Path, description = "The `T.prose` property; percent-escapes are decoded.")
    ),
    request_body = ProseChange,
    responses(
        (status = 200, description = "The edit was committed, or had been before, by the generated edit action of the field. When the record moved on since `baseVersion`, the splices were first moved over the difference between each saved text and the next; they did not overlap a change, and an insert at the place of an earlier insert goes after it.", body = ProseEdited),
        (status = 400, description = "Invalid path, query parameter, body, splice list or idempotency key", body = Refusal),
        (status = 403, description = "Scope or authority denied, or the caller may not edit the field. This is decided before `baseVersion`, the positions and the length are looked at.", body = Refusal),
        (status = 404, description = "The field cannot be read by the caller, for the same reasons and with the same answer as a read", body = Refusal),
        (status = 409, description = "`prose.base_stale` (retryable): the edit cannot be moved to the current text. Either `baseVersion` is unknown or more than 128 versions back, a version since then is not open to the caller, or a change since then overlaps the edit or leaves its place unclear. The answer does not state which; `currentVersion` names the version to read again. `object.snapshot_moved` (retryable): the cell kept changing. Otherwise the idempotency key belongs to another edit.", body = Refusal),
        (status = 413, description = "The edited text is longer than the field holds (`prose.too_long`)", body = Refusal),
        (status = 422, description = "The edit action refused, for example because the text is unchanged", body = Refusal)
    )
)]
pub fn edit_prose_text<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    at: ProseAt<'_>,
    change: &ProseChange,
    access: &dyn ObjectAccess,
    now_ms: u64,
) -> Result<ProseEdited, Refusal> {
    let caller = Caller {
        scope,
        actor,
        access,
    };
    governed::write(host, &caller, at, change, now_ms)
}

#[cfg(target_arch = "wasm32")]
mod unavailable {
    use norn_cell::engine::SqlEngine;

    use super::{Caller, ProseAt, ProseChange, ProseEdited, ProseText};
    use crate::host::DevHost;
    use crate::object_routes::collection;
    use crate::refusal::Refusal;

    fn refused<E: SqlEngine>(
        host: &DevHost<E>,
        caller: &Caller<'_>,
        at: ProseAt<'_>,
    ) -> Result<Refusal, Refusal> {
        let (scope, actor) = (caller.scope, caller.actor);
        collection(host, scope, actor, at.object_type, caller.access)?;
        Ok(Refusal::invalid("the native action host is unavailable"))
    }

    pub(super) fn read<E: SqlEngine>(
        host: &DevHost<E>,
        caller: &Caller<'_>,
        at: ProseAt<'_>,
        _now_ms: u64,
    ) -> Result<ProseText, Refusal> {
        Err(refused(host, caller, at)?)
    }

    pub(super) fn write<E: SqlEngine>(
        host: &DevHost<E>,
        caller: &Caller<'_>,
        at: ProseAt<'_>,
        _change: &ProseChange,
        _now_ms: u64,
    ) -> Result<ProseEdited, Refusal> {
        Err(refused(host, caller, at)?)
    }
}
