use super::store::Files;
use similar::{TextDiff, TextMerge};
use std::collections::BTreeSet;
use std::fmt::Write as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Change {
    Added,
    Removed,
    Modified,
}

impl Change {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Modified => "modified",
        }
    }
}

pub(super) fn changes(from: &Files, to: &Files) -> Vec<(String, Change)> {
    let paths: BTreeSet<&String> = from.keys().chain(to.keys()).collect();
    paths
        .into_iter()
        .filter_map(|path| match (from.get(path), to.get(path)) {
            (None, Some(_)) => Some((path.clone(), Change::Added)),
            (Some(_), None) => Some((path.clone(), Change::Removed)),
            (Some(old), Some(new)) if old != new => Some((path.clone(), Change::Modified)),
            (Some(_) | None, Some(_) | None) => None,
        })
        .collect()
}

pub(super) fn unified(path: &str, old: Option<&[u8]>, new: Option<&[u8]>) -> String {
    let old_text = old.map(std::str::from_utf8);
    let new_text = new.map(std::str::from_utf8);
    match (old_text, new_text) {
        (Some(Err(_)), _) | (_, Some(Err(_))) => format!("Binary file {path} differs\n"),
        (old_text, new_text) => {
            let before = old_text.and_then(Result::ok).unwrap_or_default();
            let after = new_text.and_then(Result::ok).unwrap_or_default();
            let left = if old.is_some() {
                format!("a/{path}")
            } else {
                "/dev/null".to_owned()
            };
            let right = if new.is_some() {
                format!("b/{path}")
            } else {
                "/dev/null".to_owned()
            };
            TextDiff::from_lines(before, after)
                .unified_diff()
                .context_radius(3)
                .header(&left, &right)
                .to_string()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Merged {
    pub(super) files: Files,
    pub(super) conflicts: Vec<(String, &'static str)>,
}

pub(super) struct Labels<'a> {
    pub(super) base: &'a str,
    pub(super) theirs: &'a str,
}

pub(super) fn three_way(base: &Files, ours: &Files, theirs: &Files, labels: &Labels<'_>) -> Merged {
    let paths: BTreeSet<&String> = base
        .keys()
        .chain(ours.keys())
        .chain(theirs.keys())
        .collect();
    let mut files = Files::new();
    let mut conflicts = Vec::new();
    for path in paths {
        let (result, conflict) =
            merge_file(base.get(path), ours.get(path), theirs.get(path), labels);
        if let Some(bytes) = result {
            files.insert(path.clone(), bytes);
        }
        if let Some(reason) = conflict {
            conflicts.push((path.clone(), reason));
        }
    }
    Merged { files, conflicts }
}

type FileMerge = (Option<Vec<u8>>, Option<&'static str>);

fn merge_file(
    base: Option<&Vec<u8>>,
    ours: Option<&Vec<u8>>,
    theirs: Option<&Vec<u8>>,
    labels: &Labels<'_>,
) -> FileMerge {
    if ours == base || ours == theirs {
        return (theirs.cloned(), None);
    }
    if theirs == base {
        return (ours.cloned(), None);
    }
    match (base, ours, theirs) {
        (Some(_), None, Some(upstream)) => (
            Some(upstream.clone()),
            Some("deleted locally, changed upstream"),
        ),
        (Some(_), Some(local), None) => (
            Some(local.clone()),
            Some("changed locally, removed upstream"),
        ),
        (base, Some(local), Some(upstream)) => text_merge(base, local, upstream, labels),
        (None | Some(_), None, None | Some(_)) | (None, Some(_), None) => {
            (ours.or(theirs).cloned(), Some("unexpected merge state"))
        }
    }
}

fn conflict_block(local: &str, upstream: &str, theirs_label: &str) -> String {
    let mut text = String::from("<<<<<<< local\n");
    text.push_str(local);
    if !local.is_empty() && !local.ends_with('\n') {
        text.push('\n');
    }
    text.push_str("=======\n");
    text.push_str(upstream);
    if !upstream.is_empty() && !upstream.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(">>>>>>> ");
    text.push_str(theirs_label);
    text.push('\n');
    text
}

fn text_merge(
    base: Option<&Vec<u8>>,
    local: &[u8],
    upstream: &[u8],
    labels: &Labels<'_>,
) -> FileMerge {
    let base_text = base.map_or(Ok(""), |bytes| std::str::from_utf8(bytes));
    let (Ok(base_text), Ok(local_text), Ok(upstream_text)) = (
        base_text,
        std::str::from_utf8(local),
        std::str::from_utf8(upstream),
    ) else {
        return (
            Some(local.to_vec()),
            Some("binary file changed on both sides; kept the local copy"),
        );
    };
    if base.is_none() && local != upstream && (local.is_empty() || upstream.is_empty()) {
        let text = conflict_block(local_text, upstream_text, labels.theirs);
        return (Some(text.into_bytes()), Some("added on both sides"));
    }
    let mut merge = TextMerge::from_lines(base_text, local_text, upstream_text);
    merge.labels(labels.base, "local", labels.theirs);
    let conflicted = merge.is_conflicted();
    let mut text = String::new();
    let _written = write!(text, "{merge}");
    let reason = conflicted.then_some(if base.is_some() {
        "changed on both sides"
    } else {
        "added on both sides"
    });
    (Some(text.into_bytes()), reason)
}

pub(super) fn needs_explicit_resolution(reason: &str) -> bool {
    !matches!(reason, "changed on both sides" | "added on both sides")
}

pub(super) fn has_markers(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    text.split(['\n', '\r'])
        .any(|line| line.starts_with("<<<<<<< local") || line.starts_with(">>>>>>> upstream "))
}
