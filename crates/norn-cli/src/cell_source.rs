use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::Value;
use serde_json::value::RawValue;

use crate::authoring::{
    AuthoringFailure, InvocationBudget, PinnedSourceTarget, TrustedDir, compile_source_to_json,
    find_norn_app_root_from_dir, open_source_target_pinned,
};
use crate::cell::{Artifact, Target};

const TARGET_FIELDS: &[&str] = &["url", "org", "env", "tokenEnv"];
const TARGET_EXAMPLE: &str = r#"Example norn.json: "targets": { "staging": { "url": "https://cell.example.com", "org": "org_demo", "env": "staging", "tokenEnv": "NORN_TOKEN" } }"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedTarget {
    pub(crate) url: String,
    pub(crate) org: String,
    pub(crate) env: String,
    pub(crate) token_env: Option<String>,
    pub(crate) email: Option<String>,
    pub(crate) password_env: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct ManifestTargetProfile {
    url: Option<String>,
    scope: ManifestScope,
    token_env: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct ManifestScope {
    org: Option<String>,
    env: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct ManifestTargets {
    default_target: Option<String>,
    scope_org: Option<String>,
    scope_env: Option<String>,
    profiles: BTreeMap<String, ManifestTargetProfile>,
}

pub(crate) fn resolve_target(target: &Target) -> Result<ResolvedTarget, String> {
    let manifest = load_enclosing_manifest_targets(target)?;

    let profile = select_target_profile(target.profile.as_deref(), manifest.as_ref())?;

    let url = pick_non_empty(
        target.destination.url.as_deref(),
        profile.and_then(|p| p.url.as_deref()),
    )
    .ok_or_else(|| {
        format!(
            "missing required --url (pass --url or configure targets.<name>.url in norn.json). {TARGET_EXAMPLE}"
        )
    })?;
    let org = pick_non_empty(
        target.destination.org.as_deref(),
        profile
            .and_then(|p| p.scope.org.as_deref())
            .or_else(|| manifest.as_ref().and_then(|m| m.scope_org.as_deref())),
    )
    .ok_or_else(|| {
        format!(
            "missing required --org (pass --org or configure targets.<name>.org / scope.orgId in norn.json). {TARGET_EXAMPLE}"
        )
    })?;
    let env = pick_non_empty(
        target.destination.env.as_deref(),
        profile
            .and_then(|p| p.scope.env.as_deref())
            .or_else(|| manifest.as_ref().and_then(|m| m.scope_env.as_deref())),
    )
    .ok_or_else(|| {
        format!(
            "missing required --env (pass --env or configure targets.<name>.env / scope.environmentId in norn.json). {TARGET_EXAMPLE}"
        )
    })?;

    let token_env = if target.credentials.email.is_some() {
        None
    } else {
        pick_non_empty(
            target.credentials.token_env.as_deref(),
            profile.and_then(|p| p.token_env.as_deref()),
        )
    };

    Ok(ResolvedTarget {
        url,
        org,
        env,
        token_env,
        email: target.credentials.email.clone(),
        password_env: target.credentials.password_env.clone(),
    })
}

pub(crate) fn compile_source_artifacts(
    source_path: &Path,
    resolved: &ResolvedTarget,
    forbid_unsafe_zen: bool,
    tool_root: Option<&Path>,
) -> Result<Vec<Artifact>, String> {
    let compiled = compile_source_to_json(
        source_path,
        &resolved.org,
        &resolved.env,
        forbid_unsafe_zen,
        tool_root,
    )
    .map_err(|failure| match failure {
        AuthoringFailure::Diagnostics(doc) => doc,
        AuthoringFailure::Io(message) => message,
    })?;
    let raw_artifacts: Vec<Box<RawValue>> = serde_json::from_str(&compiled).map_err(|err| {
        format!(
            "{}: compiled output is not a JSON array: {err}",
            source_path.display()
        )
    })?;
    if raw_artifacts.is_empty() {
        return Err(format!(
            "{}: compiled zero artifacts",
            source_path.display()
        ));
    }
    Ok(raw_artifacts)
}

pub(crate) fn remove_remote_shadowed_source_stubs(
    artifacts: &[Artifact],
    refusal: &Value,
) -> Option<Vec<Artifact>> {
    if refusal.get("code")?.as_str()? != "defs.refused" {
        return None;
    }
    let diagnostics = refusal.get("diagnostics")?.as_array()?;
    if diagnostics.is_empty() {
        return None;
    }
    let mut shadowed = BTreeSet::new();
    for diagnostic in diagnostics {
        let severity = diagnostic.get("severity")?.as_str()?;
        if severity == "warning" || severity == "info" {
            continue;
        }
        if severity != "error"
            || diagnostic.get("code")?.as_str()? != "interface.validation.shadows_base"
        {
            return None;
        }
        let pointer = diagnostic.pointer("/span/pointer")?.as_str()?;
        let tail = pointer.strip_prefix("/artifacts/")?;
        let (index, path) = tail.split_once('/')?;
        if path != "payload/interface/name" {
            return None;
        }
        let index = index.parse::<usize>().ok()?;
        let artifact = artifacts.get(index)?;
        let value: Value = serde_json::from_str(artifact.get()).ok()?;
        if value.get("kind")?.as_str()? != "entity"
            || !value
                .get("payload")?
                .get("extensions")?
                .get(norn_authoring::v2::EXTENSION_KEY)?
                .get("synthesizedStub")?
                .as_bool()?
            || value
                .pointer("/payload/interface/name")?
                .as_str()?
                .is_empty()
        {
            return None;
        }
        shadowed.insert(index);
    }
    if shadowed.is_empty() {
        return None;
    }
    Some(
        artifacts
            .iter()
            .enumerate()
            .filter(|(index, _)| !shadowed.contains(index))
            .map(|(_, artifact)| artifact.clone())
            .collect(),
    )
}

fn pick_non_empty(primary: Option<&str>, fallback: Option<&str>) -> Option<String> {
    primary
        .or(fallback)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn select_target_profile<'a>(
    requested: Option<&str>,
    manifest: Option<&'a ManifestTargets>,
) -> Result<Option<&'a ManifestTargetProfile>, String> {
    if let Some(name) = requested {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("--target must be a non-empty target profile name".to_owned());
        }
        let targets = manifest.ok_or_else(|| {
            format!(
                "--target `{trimmed}` requested, but no enclosing norn.json was found. Run from the app directory or pass --url, --org and --env. {TARGET_EXAMPLE}"
            )
        })?;
        let profile = targets
            .profiles
            .get(trimmed)
            .ok_or_else(|| unknown_target_message("target profile", trimmed, targets))?;
        return Ok(Some(profile));
    }
    let Some(targets) = manifest else {
        return Ok(None);
    };
    let Some(default_name) = targets.default_target.as_deref() else {
        return Ok(None);
    };
    let profile = targets.profiles.get(default_name).ok_or_else(|| {
        unknown_target_message("norn.json `defaultTarget`", default_name, targets)
    })?;
    Ok(Some(profile))
}

fn unknown_target_message(what: &str, name: &str, targets: &ManifestTargets) -> String {
    let known: Vec<&str> = targets.profiles.keys().map(String::as_str).collect();
    let listed = if known.is_empty() {
        "none".to_owned()
    } else {
        known.join(", ")
    };
    format!(
        "{what} `{name}` was not found in norn.json `targets`{}. Known targets: {listed}. {TARGET_EXAMPLE}",
        crate::local::suggest::did_you_mean(name, &known)
    )
}

fn load_enclosing_manifest_targets(target: &Target) -> Result<Option<ManifestTargets>, String> {
    let seed = target
        .source_input
        .source
        .as_deref()
        .or_else(|| target.paths.first().map(PathBuf::as_path));
    if let Some(seed_path) = seed
        && let Some(found) = find_manifest_from_path(seed_path)?
    {
        return Ok(Some(found));
    }
    let cwd = std::env::current_dir().map_err(|err| format!("current directory: {err}"))?;
    find_manifest_from_path(&cwd)
}

fn find_manifest_from_path(path: &Path) -> Result<Option<ManifestTargets>, String> {
    let start_dir = match open_source_target_pinned(path) {
        Ok(PinnedSourceTarget::Directory(dir)) => dir,
        Ok(PinnedSourceTarget::File { parent_dir, .. }) => parent_dir,
        Err(err) => {
            if err.contains("symlink") {
                return Err(err);
            }
            return Ok(None);
        }
    };
    let Some(app_root) = find_norn_app_root_from_dir(&start_dir, None)? else {
        return Ok(None);
    };
    read_manifest_targets(app_root.as_dir(&start_dir))
}

fn read_manifest_targets(app_root: &TrustedDir) -> Result<Option<ManifestTargets>, String> {
    let mut budget = InvocationBudget::new();
    let Some(raw) = app_root.try_read_regular_file_rel(Path::new("norn.json"), &mut budget)? else {
        return Ok(None);
    };
    let manifest_display = app_root.display_path().join("norn.json");
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|err| format!("{}: invalid JSON: {err}", manifest_display.display()))?;
    parse_manifest_targets(&parsed, &manifest_display).map(Some)
}

fn parse_manifest_targets(
    parsed: &Value,
    manifest_display: &Path,
) -> Result<ManifestTargets, String> {
    let default_target = if let Some(raw) = parsed.get("defaultTarget") {
        let Some(name) = raw.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(format!(
                "{}: `defaultTarget` must be a non-empty string",
                manifest_display.display()
            ));
        };
        Some(name.to_owned())
    } else {
        None
    };
    let scope_org = parsed
        .pointer("/scope/orgId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let scope_env = parsed
        .pointer("/scope/environmentId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);

    let mut profiles = BTreeMap::new();
    if let Some(raw_targets) = parsed.get("targets") {
        let map = raw_targets.as_object().ok_or_else(|| {
            format!(
                "{}: `targets` must be an object mapping target names to profiles",
                manifest_display.display()
            )
        })?;
        for (name, value) in map {
            if name.trim().is_empty() {
                return Err(format!(
                    "{}: target profile name must not be empty",
                    manifest_display.display()
                ));
            }
            let profile = parse_single_profile(name, value, manifest_display)?;
            profiles.insert(name.clone(), profile);
        }
    }

    if let Some(default_name) = default_target.as_deref()
        && !profiles.contains_key(default_name)
    {
        return Err(format!(
            "{}: `defaultTarget` `{default_name}` was not found in `targets`",
            manifest_display.display()
        ));
    }

    Ok(ManifestTargets {
        default_target,
        scope_org,
        scope_env,
        profiles,
    })
}

fn parse_single_profile(
    name: &str,
    value: &Value,
    manifest_display: &Path,
) -> Result<ManifestTargetProfile, String> {
    let obj = value.as_object().ok_or_else(|| {
        format!(
            "{}: target `{name}` must be a JSON object",
            manifest_display.display()
        )
    })?;
    let mut profile = ManifestTargetProfile::default();
    for (key, field_val) in obj {
        match key.as_str() {
            "url" => {
                profile.url = Some(non_empty_string_field(
                    name,
                    key,
                    field_val,
                    manifest_display,
                )?);
            }
            "org" => {
                profile.scope.org = Some(non_empty_string_field(
                    name,
                    key,
                    field_val,
                    manifest_display,
                )?);
            }
            "env" => {
                profile.scope.env = Some(non_empty_string_field(
                    name,
                    key,
                    field_val,
                    manifest_display,
                )?);
            }
            "tokenEnv" => {
                profile.token_env = Some(non_empty_string_field(
                    name,
                    key,
                    field_val,
                    manifest_display,
                )?);
            }
            "token" | "password" => {
                return Err(format!(
                    "{}: target `{name}` must not store raw secret `{key}` (use `tokenEnv` instead)",
                    manifest_display.display()
                ));
            }
            other => {
                return Err(format!(
                    "{}: target `{name}` has unsupported field `{other}`{}. Valid fields: {}. {TARGET_EXAMPLE}",
                    manifest_display.display(),
                    crate::local::suggest::did_you_mean(other, TARGET_FIELDS),
                    TARGET_FIELDS.join(", ")
                ));
            }
        }
    }
    Ok(profile)
}

fn non_empty_string_field(
    target_name: &str,
    field: &str,
    value: &Value,
    manifest_display: &Path,
) -> Result<String, String> {
    let Some(text) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(format!(
            "{}: target `{target_name}.{field}` must be a non-empty string",
            manifest_display.display()
        ));
    };
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use crate::test_support::TempWorkspace;
    use norn_testkit::hegel::generators as gs;

    use serde_json::json;

    use super::resolve_target;
    use crate::cell::Target;

    #[test]
    fn resolves_manifest_targets_and_refuses_missing_fields_and_raw_secrets() {
        crate::test_support::assert_hegel(12, |tc| {
            let org = tc.draw(gs::from_regex("org_[a-z]{4,8}").fullmatch(true));
            let env = tc.draw(gs::from_regex("e[a-z]{3,8}").fullmatch(true));
            let override_env = tc.draw(gs::from_regex("p[a-z]{3,8}").fullmatch(true));
            let token_env = tc.draw(gs::from_regex("NORN_[A-Z]{3,8}").fullmatch(true));
            let missing = tc.draw(gs::from_regex("m[a-z]{3,8}").fullmatch(true));
            let port = tc.draw(gs::integers::<u16>().min_value(1024));
            let secret = tc.draw(gs::from_regex("sk_[0-9a-z]{8,32}").fullmatch(true));
            let url = format!("http://127.0.0.1:{port}");
            let scratch = TempWorkspace::new("targets")?;
            let manifest = json!({"format": "norn-project/1", "name": "demo-app", "sources": ["src"], "scope": {"orgId": "org_fallback", "environmentId": "dev_fallback"}, "defaultTarget": "dev", "targets": {"dev": {"url": url, "org": org, "env": env, "tokenEnv": token_env}, "staging": {"url": "https://staging.example.com", "org": "org_stage", "env": "staging"}}});
            scratch.write("norn.json", &manifest.to_string())?;
            std::fs::create_dir_all(scratch.path().join("src"))?;
            let mut req = Target::default();
            req.source_input.source = Some(scratch.path().to_path_buf());
            let dev = resolve_target(&req)?;
            assert_eq!((&dev.url, &dev.org, &dev.env), (&url, &org, &env));
            assert_eq!(dev.token_env.as_deref(), Some(token_env.as_str()));
            req.profile = Some("staging".to_owned());
            req.destination.env = Some(override_env.clone());
            let staging = resolve_target(&req)?;
            assert_eq!(
                (staging.url.as_str(), staging.org.as_str(), &staging.env),
                ("https://staging.example.com", "org_stage", &override_env)
            );
            assert_eq!(staging.token_env, None);
            req.profile = Some(missing.clone());
            let err = resolve_target(&req).err().ok_or("missing must fail")?;
            assert!(err.contains(&missing), "{err}");
            let bad = TempWorkspace::new("bad-targets")?;
            let bad_doc = json!({"format": "norn-project/1", "name": "bad", "sources": ["src"], "defaultTarget": "dev", "targets": {"dev": {"url": "https://cells.example.com", "token": secret}}});
            bad.write("norn.json", &bad_doc.to_string())?;
            let lonely = TempWorkspace::new("no-manifest")?;
            for (source, needles) in [
                (bad.path(), &["tokenEnv"][..]),
                (lonely.path(), &["--url", "Example norn.json"][..]),
            ] {
                let mut req = Target::default();
                req.source_input.source = Some(source.to_path_buf());
                let err = resolve_target(&req).err().ok_or("must refuse")?;
                assert!(needles.iter().all(|n| err.contains(n)), "{err}");
            }
            Ok(())
        });
    }

    #[test]
    fn remote_shadow_refusal_removes_only_the_named_synthesized_stub()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::remove_remote_shadowed_source_stubs;

        let mut stub = json!({
            "artifactId": "source.Synced.entity",
            "kind": "entity",
            "payload": {
                "interface": {"name": "source.Synced"},
                "extensions": {}
            }
        });
        stub["payload"]["extensions"][norn_authoring::v2::EXTENSION_KEY] =
            json!({"synthesizedStub": true});
        let tenant = json!({"artifactId": "code.Repository.entity", "kind": "entity"});
        let artifacts = vec![
            serde_json::value::to_raw_value(&stub)?,
            serde_json::value::to_raw_value(&tenant)?,
        ];
        let refusal = json!({
            "code": "defs.refused",
            "diagnostics": [{
                "code": "interface.validation.shadows_base",
                "severity": "error",
                "span": {"pointer": "/artifacts/0/payload/interface/name"}
            }, {
                "code": "v2.mc.deadlock",
                "severity": "warning",
                "span": {"pointer": "/artifacts/1/payload/extensions/norn.v2~11.0.0/object"}
            }]
        });
        let filtered = remove_remote_shadowed_source_stubs(&artifacts, &refusal)
            .ok_or("the server identifies the synthesized interface stub")?;
        assert_eq!(filtered.len(), 1);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(filtered[0].get())?["artifactId"],
            "code.Repository.entity"
        );

        let real = vec![serde_json::value::to_raw_value(&json!({
            "artifactId": "source.Synced.entity",
            "kind": "entity",
            "payload": {"interface": {"name": "source.Synced"}}
        }))?];
        assert!(remove_remote_shadowed_source_stubs(&real, &refusal).is_none());

        let mixed = json!({
            "code": "defs.refused",
            "diagnostics": [
                refusal["diagnostics"][0].clone(),
                {"code": "object_type.validation.invalid", "severity": "error"}
            ]
        });
        assert!(
            remove_remote_shadowed_source_stubs(&[serde_json::value::to_raw_value(&stub)?], &mixed)
                .is_none()
        );
        Ok(())
    }
}
