#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum ReadCapability {
    Population,
    Values,
    Sources,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct ScopeFields<'a> {
    pub(crate) org: &'a str,
    pub(crate) tenant: Option<&'a str>,
    pub(crate) workspace: Option<&'a str>,
    pub(crate) environment: Option<&'a str>,
    pub(crate) business_unit: Option<&'a str>,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct RowFields<'a> {
    pub(crate) object_type: &'a str,
    pub(crate) id: &'a str,
    pub(crate) scope: &'a str,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct MappedReadFields<'a> {
    pub(crate) actor: &'a str,
    pub(crate) subject_id: &'a str,
    pub(crate) requested_type: &'a str,
    pub(crate) resource_type: &'a str,
    pub(crate) resource_id: &'a str,
    pub(crate) row: Option<RowFields<'a>>,
    pub(crate) physical_scope: &'a str,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub closed spec fn capability_name(capability: ReadCapability) -> Seq<char> {
        match capability {
            ReadCapability::Population => "norn.read.population"@,
            ReadCapability::Values => "norn.read.values"@,
            ReadCapability::Sources => "norn.read.sources"@,
        }
    }

    closed spec fn optional_text(left: Option<&str>, right: Option<&str>) -> bool {
        match left {
            Some(value) => match right {
                Some(other) => value@ == other@,
                None => false,
            },
            None => right.is_none(),
        }
    }

    pub(crate) closed spec fn scope_equal(left: ScopeFields, right: ScopeFields) -> bool {
        left.org@ == right.org@
            && optional_text(left.tenant, right.tenant)
            && optional_text(left.workspace, right.workspace)
            && optional_text(left.environment, right.environment)
            && optional_text(left.business_unit, right.business_unit)
    }

    #[verifier::verify]
    proof fn capabilities_do_not_alias(a: ReadCapability, b: ReadCapability)
        ensures (capability_name(a) == capability_name(b)) == (a == b),
    {
        broadcast use vstd::string::axiom_new_strlit_view_id;
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures result@ == capability_name(capability),))]
pub const fn read_capability_name(capability: ReadCapability) -> &'static str {
    match capability {
        ReadCapability::Population => "norn.read.population",
        ReadCapability::Values => "norn.read.values",
        ReadCapability::Sources => "norn.read.sources",
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures result == optional_text(left, right),))]
fn same_optional_text(left: Option<&str>, right: Option<&str>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left == right,
        (None, None) => true,
        _ => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures result == scope_equal(left, right),))]
fn same_scope_fields(left: ScopeFields<'_>, right: ScopeFields<'_>) -> bool {
    left.org == right.org
        && same_optional_text(left.tenant, right.tenant)
        && same_optional_text(left.workspace, right.workspace)
        && same_optional_text(left.environment, right.environment)
        && same_optional_text(left.business_unit, right.business_unit)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (
        input.subject_id@ == input.actor@
            && match input.row {
                Some(row) => input.requested_type@ == row.object_type@
                    && input.resource_type@ == row.object_type@
                    && input.resource_id@ == row.id@
                    && row.scope@ == input.physical_scope@,
                None => input.resource_type@ == input.requested_type@
                    && input.resource_id@ == input.requested_type@,
            }
    ),
))]
pub(crate) fn mapped_read_matches(input: MappedReadFields<'_>) -> bool {
    if input.subject_id != input.actor {
        return false;
    }
    match input.row {
        Some(row) => {
            input.requested_type == row.object_type
                && input.resource_type == row.object_type
                && input.resource_id == row.id
                && row.scope == input.physical_scope
        }
        None => {
            input.resource_type == input.requested_type && input.resource_id == input.requested_type
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (request.is_some()
        && scope_equal(request.unwrap(), physical)
        && scope_equal(resource, physical)
        && (capability != ReadCapability::Population || action_id@ == "norn.read"@)),
))]
pub(crate) fn scoped_read_matches(
    request: Option<ScopeFields<'_>>,
    resource: ScopeFields<'_>,
    physical: ScopeFields<'_>,
    capability: ReadCapability,
    action_id: &str,
) -> bool {
    let Some(scope) = request else {
        return false;
    };
    same_scope_fields(scope, physical)
        && same_scope_fields(resource, physical)
        && (!matches!(capability, ReadCapability::Population) || action_id == "norn.read")
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (active_subject@ == subject@ && action@ == "norn.read"@
        && requested@ == capability_name(capability)),
))]
pub(crate) fn policy_read_matches(
    active_subject: &str,
    subject: &str,
    capability: ReadCapability,
    requested: &str,
    action: &str,
) -> bool {
    active_subject == subject
        && action == "norn.read"
        && requested == read_capability_name(capability)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == ((match version {
        None => true,
        Some(revision) => revision == installed_version,
    }) && (match identity {
        None => !required,
        Some((active, receipt)) => active == installed_version && receipt@ == installed_receipt@,
    })),
))]
pub(crate) fn retained_authority_matches(
    installed_version: u64,
    installed_receipt: &str,
    required: bool,
    version: Option<u64>,
    identity: Option<(u64, &str)>,
) -> bool {
    let valid = match version {
        Some(revision) => revision == installed_version,
        None => true,
    };
    valid
        && match identity {
            Some((active, receipt)) => active == installed_version && receipt == installed_receipt,
            None => !required,
        }
}
