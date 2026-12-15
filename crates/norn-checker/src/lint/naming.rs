//! Naming convention lint rules (`NORN-NAME-001`..`NORN-NAME-003`).

use super::finding;
use super::model::{LintSet, Owned};
use crate::Diagnostic;

/// Diagnostic codes of the naming rules.
pub mod codes {
    pub const PLURAL_TYPE_NAME: &str = "ontology.lint.plural_type_name";
    pub const REDUNDANT_MEMBER_PREFIX: &str = "ontology.lint.redundant_member_prefix";
    pub const VERSIONED_NAME: &str = "ontology.lint.versioned_name";
}

const TYPE_COPY_MARKERS: [&str; 5] = ["Legacy", "Copy", "Old", "Tmp", "Temp"];
const MEMBER_COPY_MARKERS: [&str; 5] = ["legacy", "copy", "old", "tmp", "temp"];

#[must_use]
pub(crate) fn lint_naming(set: &LintSet<'_>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for o in set.candidate_object_types() {
        let members = o
            .def
            .properties
            .iter()
            .enumerate()
            .map(|(i, p)| ("properties", i, p.id.as_str()))
            .chain(
                o.def
                    .links
                    .iter()
                    .enumerate()
                    .map(|(i, l)| ("links", i, l.id.as_str())),
            );
        lint_named(
            "object type",
            o.def.name.as_str(),
            o.def.name.local_name(),
            members,
            o,
            &mut out,
        );
    }
    for o in set.interfaces.iter().filter(|o| o.is_candidate()) {
        let name = o.def.name.as_str();
        let local = name.rsplit_once('.').map_or(name, |(_, l)| l);
        let members = o
            .def
            .properties
            .iter()
            .enumerate()
            .map(|(i, p)| ("properties", i, p.id.as_str()))
            .chain(
                o.def
                    .links
                    .iter()
                    .enumerate()
                    .map(|(i, l)| ("links", i, l.id.as_str())),
            );
        lint_named("interface", name, local, members, o, &mut out);
    }
    out
}

fn lint_named<'m, T>(
    what: &str,
    name: &str,
    local: &str,
    members: impl Iterator<Item = (&'static str, usize, &'m str)>,
    owned: &Owned<'_, T>,
    out: &mut Vec<Diagnostic>,
) {
    let ptr = Some(owned.at("/name"));
    if looks_plural(local) {
        out.push(finding(
            codes::PLURAL_TYPE_NAME,
            format!("{what} {name} has a plural local name; name the concept for one instance"),
            &owned.artifact.artifact_id,
            ptr.clone(),
        ));
    }
    if let Some(marker) = type_version_marker(local) {
        out.push(finding(
            codes::VERSIONED_NAME,
            format!(
                "{what} {name} carries the version or copy marker {marker:?}; version the artifact, not the concept's name"
            ),
            &owned.artifact.artifact_id,
            ptr,
        ));
    }
    let prefix = format!("{}_", snake_case(local));
    for (col, pos, id) in members {
        let ptr = Some(owned.at(&format!("/{col}/{pos}/id")));
        if id.starts_with(&prefix) {
            out.push(finding(
                codes::REDUNDANT_MEMBER_PREFIX,
                format!(
                    "member {id} of {name} repeats the type name as a prefix; the type already qualifies it"
                ),
                &owned.artifact.artifact_id,
                ptr.clone(),
            ));
        }
        if let Some(marker) = member_version_marker(id) {
            out.push(finding(
                codes::VERSIONED_NAME,
                format!(
                    "member {id} of {name} carries the version or copy marker {marker:?}; version the artifact, not the member's name"
                ),
                &owned.artifact.artifact_id,
                ptr,
            ));
        }
    }
}

pub(crate) fn snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut chars = name.chars().peekable();
    let mut prev: Option<char> = None;
    while let Some(c) = chars.next() {
        if c.is_ascii_uppercase() {
            let after_lower = prev.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit());
            let acronym_end = prev.is_some_and(|p| p.is_ascii_uppercase())
                && chars.peek().is_some_and(char::is_ascii_lowercase);
            if after_lower || acronym_end {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
        prev = Some(c);
    }
    out
}

fn looks_plural(local: &str) -> bool {
    let mut rev = local.chars().rev();
    matches!((rev.next(), rev.next()), (Some('s'), Some(b)) if !matches!(b, 's' | 'u' | 'i'))
}

fn ends_lower_or_digit(stem: &str) -> bool {
    stem.chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

fn type_version_marker(local: &str) -> Option<String> {
    let no_digits = local.trim_end_matches(|c: char| c.is_ascii_digit());
    if no_digits.len() < local.len()
        && let Some(stem) = no_digits.strip_suffix('V')
        && ends_lower_or_digit(stem)
    {
        return local.strip_prefix(stem).map(str::to_owned);
    }
    TYPE_COPY_MARKERS
        .iter()
        .find(|m| local.strip_suffix(**m).is_some_and(ends_lower_or_digit))
        .map(|m| (*m).to_owned())
}

fn member_version_marker(id: &str) -> Option<String> {
    let (_, last) = id.rsplit_once('_')?;
    let ver = last
        .strip_prefix('v')
        .is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()));
    (ver || MEMBER_COPY_MARKERS.contains(&last)).then(|| last.to_owned())
}
