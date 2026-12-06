//! Typed target and cardinality descriptors for lowered OWL link members.

use std::collections::{BTreeMap, BTreeSet};

use crate::owl_model::Restriction;

pub(super) fn reaches(
    edges: &BTreeMap<String, BTreeMap<String, usize>>,
    from: &str,
    to: &str,
) -> bool {
    let mut stack = vec![from];
    let mut seen = BTreeSet::new();
    while let Some(node) = stack.pop() {
        if node == to {
            return true;
        }
        if seen.insert(node) {
            stack.extend(
                edges
                    .get(node)
                    .into_iter()
                    .flat_map(BTreeMap::keys)
                    .map(String::as_str),
            );
        }
    }
    false
}

/// The functional-syntax keyword of a counting restriction.
pub(super) fn describe_restriction(kind: &Restriction) -> String {
    match kind {
        Restriction::Some => "a someValuesFrom restriction".to_owned(),
        Restriction::Min(n) => format!("a qualified min {n}"),
        Restriction::Max(n) => format!("a qualified max {n}"),
        Restriction::Exact(n) => format!("a qualified exactly {n}"),
        Restriction::All | Restriction::HasValue(_) | Restriction::HasSelf => {
            "the restriction".to_owned()
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum LinkTarget<'a> {
    Range(Option<&'a str>),
    Filler(&'a str),
}

impl<'a> LinkTarget<'a> {
    pub(super) const fn into_parts(self) -> (Option<&'a str>, bool) {
        match self {
            Self::Range(range) => (range, true),
            Self::Filler(iri) => (Some(iri), false),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum LinkCardinality {
    OptionalMany,
    RequiredMany,
    OptionalOne,
    RequiredOne,
}

impl LinkCardinality {
    pub(super) const fn from_upper_bound(most: Option<u64>, required: bool) -> Self {
        match (most, required) {
            (Some(1), false) => Self::OptionalOne,
            (Some(1), true) => Self::RequiredOne,
            (_, false) => Self::OptionalMany,
            (_, true) => Self::RequiredMany,
        }
    }

    pub(super) const fn into_flags(self) -> (bool, bool) {
        match self {
            Self::OptionalMany => (false, false),
            Self::RequiredMany => (false, true),
            Self::OptionalOne => (true, false),
            Self::RequiredOne => (true, true),
        }
    }
}
