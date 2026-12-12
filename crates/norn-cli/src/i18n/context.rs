//! Project context used when validating generated lexicon artifacts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use norn_authoring::v2;
use serde_json::Value;

pub(super) struct Project {
    pub(super) context: String,
    pub(super) scope: BTreeMap<String, String>,
    pub(super) roots: Vec<PathBuf>,
    pub(super) options: v2::Options,
    pub(super) strict_anchoring: bool,
}

use crate::authoring::{ExplicitScope, InvocationBudget, TrustedDir, base_packs};

/// Builds the same base context that `norn check --source` reads from the
/// project's manifest before checking the generated lexicon.
pub(super) fn check_context(source: &Path) -> Result<Project, String> {
    let root = if source.is_dir() {
        source
    } else {
        source
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
    };
    let start = TrustedDir::open(root)?;
    let found = crate::authoring::find_norn_app_root_from_dir(&start, None)?;
    let app_root = found
        .as_ref()
        .map_or(&start, |matched| matched.as_dir(&start));
    let mut budget = InvocationBudget::new();
    let (manifest_base_packs, strict_anchoring) =
        base_packs::read_manifest_check_options_from_dir(app_root, &mut budget)?;
    let manifest = crate::authoring::read_norn_manifest_from_dir(app_root, &mut budget)?;
    let org = manifest.as_ref().and_then(|value| value.org_id.as_deref());
    let env = manifest
        .as_ref()
        .and_then(|value| value.environment_id.as_deref());
    let scope = base_packs::BasePackScope {
        scope: ExplicitScope { org, env },
        forbid_unsafe_zen: false,
        tool_root: None,
        boundary_root: None,
    };
    let context = base_packs::merge_base_packs_into_context(
        "{}",
        Some(app_root),
        &manifest_base_packs,
        &[],
        &scope,
        &mut budget,
    )
    .map_err(|failure| match failure {
        crate::authoring::AuthoringFailure::Diagnostics(message)
        | crate::authoring::AuthoringFailure::Io(message) => message,
    })?;
    let parsed: Value = serde_json::from_str(&context).map_err(|err| err.to_string())?;
    let base = parsed
        .get("base")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let options = v2::Options {
        base_objects: v2::base_objects_from_envelopes(base),
        ..v2::Options::default()
    };
    let roots = match &manifest {
        Some(app) if source.is_dir() && app_root.display_path() == root => {
            app.sources.iter().map(|dir| root.join(dir)).collect()
        }
        _ => vec![source.to_path_buf()],
    };
    let scope = [("orgId", org), ("environmentId", env)]
        .into_iter()
        .filter_map(|(key, value)| value.map(|s| (key.to_owned(), s.to_owned())))
        .collect();
    Ok(Project {
        context,
        scope,
        roots,
        options,
        strict_anchoring,
    })
}
