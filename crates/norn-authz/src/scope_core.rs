#![doc = " Canonical scope dimensions shared by authorization request projections."]
#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ScopeDimension {
    Org,
    Tenant,
    Workspace,
    Environment,
    BusinessUnit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct ScopeNamespace<T> {
    pub(crate) tenant: Option<T>,
    pub(crate) workspace: Option<T>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct ScopeDimensions<T> {
    pub(crate) org: T,
    pub(crate) namespace: ScopeNamespace<T>,
    pub(crate) environment: Option<T>,
    pub(crate) business_unit: Option<T>,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn label_spec(dimension: ScopeDimension) -> Seq<char> {
        match dimension {
            ScopeDimension::Org => "org"@,
            ScopeDimension::Tenant => "tenant"@,
            ScopeDimension::Workspace => "workspace"@,
            ScopeDimension::Environment => "environment"@,
            ScopeDimension::BusinessUnit => "businessUnit"@,
        }
    }

    proof fn label_injective(a: ScopeDimension, b: ScopeDimension)
        requires a != b,
        ensures label_spec(a) != label_spec(b),
    {
        broadcast use vstd::string::axiom_new_strlit_view_id;
    }

    spec fn append_dimension<T>(
        prefix: Seq<(ScopeDimension, T)>, dimension: ScopeDimension, value: Option<T>,
    ) -> Seq<(ScopeDimension, T)> {
        match value {
            Some(value) => prefix.push((dimension, value)),
            None => prefix,
        }
    }

    spec fn dimensions_spec<T>(scope: ScopeDimensions<T>) -> Seq<(ScopeDimension, T)> {
        let dimensions = seq![(ScopeDimension::Org, scope.org)];
        let dimensions = append_dimension(dimensions, ScopeDimension::Tenant, scope.namespace.tenant);
        let dimensions = append_dimension(dimensions, ScopeDimension::Workspace, scope.namespace.workspace);
        let dimensions = append_dimension(dimensions, ScopeDimension::Environment, scope.environment);
        append_dimension(dimensions, ScopeDimension::BusinessUnit, scope.business_unit)
    }

    spec fn dimension_value<T>(scope: ScopeDimensions<T>, dimension: ScopeDimension) -> Option<T> {
        match dimension {
            ScopeDimension::Org => Some(scope.org),
            ScopeDimension::Tenant => scope.namespace.tenant,
            ScopeDimension::Workspace => scope.namespace.workspace,
            ScopeDimension::Environment => scope.environment,
            ScopeDimension::BusinessUnit => scope.business_unit,
        }
    }

    broadcast proof fn append_dimension_contains<T>(
        prefix: Seq<(ScopeDimension, T)>, dimension: ScopeDimension, value: Option<T>,
        entry: (ScopeDimension, T),
    )
        ensures #[trigger] append_dimension(prefix, dimension, value).contains(entry)
            <==> prefix.contains(entry) || (dimension == entry.0 && value == Some(entry.1)),
    {
        broadcast use vstd::seq_lib::lemma_seq_contains_after_push;
    }

    proof fn dimensions_contains<T>(scope: ScopeDimensions<T>, dimension: ScopeDimension, value: T)
        ensures dimensions_spec(scope).contains((dimension, value))
            <==> dimension_value(scope, dimension) == Some(value),
    {
        broadcast use {
            append_dimension_contains,
            vstd::seq_lib::lemma_seq_contains_after_push,
            vstd::seq_lib::lemma_seq_empty_contains_nothing,
        };
    }

    proof fn dimension_value_injective<T>(
        a: ScopeDimensions<T>, b: ScopeDimensions<T>, dimension: ScopeDimension,
    )
        requires dimensions_spec(a) == dimensions_spec(b),
        ensures dimension_value(a, dimension) == dimension_value(b, dimension),
    {
        if let Some(value) = dimension_value(a, dimension) {
            dimensions_contains(a, dimension, value);
            dimensions_contains(b, dimension, value);
        } else if let Some(value) = dimension_value(b, dimension) {
            dimensions_contains(a, dimension, value);
            dimensions_contains(b, dimension, value);
        }
    }

    proof fn dimensions_injective<T>(a: ScopeDimensions<T>, b: ScopeDimensions<T>)
        requires dimensions_spec(a) == dimensions_spec(b),
        ensures a == b,
    {
        dimension_value_injective(a, b, ScopeDimension::Org);
        dimension_value_injective(a, b, ScopeDimension::Tenant);
        dimension_value_injective(a, b, ScopeDimension::Workspace);
        dimension_value_injective(a, b, ScopeDimension::Environment);
        dimension_value_injective(a, b, ScopeDimension::BusinessUnit);
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl ScopeDimension {
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
        #![verifier::proof_note("label_spec")]
        r@ == label_spec(self),
    ))]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Org => "org",
            Self::Tenant => "tenant",
            Self::Workspace => "workspace",
            Self::Environment => "environment",
            Self::BusinessUnit => "businessUnit",
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("dimensions_spec")]
    r@ == dimensions_spec(scope),
    r@.len() >= 1 && r@[0] == (ScopeDimension::Org, scope.org),
))]
pub(crate) fn collect_dimensions<T: Copy>(scope: ScopeDimensions<T>) -> Vec<(ScopeDimension, T)> {
    let mut dimensions = Vec::with_capacity(5);
    dimensions.push((ScopeDimension::Org, scope.org));
    if let Some(tenant) = scope.namespace.tenant {
        dimensions.push((ScopeDimension::Tenant, tenant));
    }
    if let Some(workspace) = scope.namespace.workspace {
        dimensions.push((ScopeDimension::Workspace, workspace));
    }
    if let Some(environment) = scope.environment {
        dimensions.push((ScopeDimension::Environment, environment));
    }
    if let Some(business_unit) = scope.business_unit {
        dimensions.push((ScopeDimension::BusinessUnit, business_unit));
    }
    dimensions
}
