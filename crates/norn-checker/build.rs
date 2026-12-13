//! Compile typed Rust diagnostic declarations and mandatory guidance into one
//! diagnostic registry, and take the inheritance cycle rule ID from the fixed
//! `norn-datalog` program.

use std::{collections::BTreeMap, fmt::Write as _, fs, path::Path};

#[path = "src/codes/tier.rs"]
mod tier;
pub use tier::Tier;

#[path = "conformance/diagnostics/mod.rs"]
mod declarations;

/// Validate every declared entry and render the sorted static registry.
///
/// # Errors
/// Refuses empty registries, malformed entries, duplicate identities, invalid metadata,
/// and mismatched guidance.
pub(crate) fn generate(
    groups: &[&[declarations::CodeDecl]],
    guidance_path: &Path,
) -> Result<String, String> {
    let mut guidance = read_guidance(guidance_path)?;
    let mut entries = BTreeMap::new();
    for group in groups {
        for entry in *group {
            let valid_code = entry.code.split('.').count() == 3
                && entry.code.split('.').all(|part| {
                    !part.is_empty()
                        && part
                            .bytes()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
                });
            if !valid_code {
                return Err(format!(
                    "diagnostic identity must be a stable three-segment dotted code: {}",
                    entry.code
                ));
            }
            if entry.message.trim().is_empty() || entry.since.trim().is_empty() {
                return Err(format!(
                    "invalid message or since version for {}",
                    entry.code
                ));
            }
            if entries.insert(entry.code, entry).is_some() {
                return Err(format!("duplicate diagnostic identity: {}", entry.code));
            }
        }
    }
    if entries.is_empty() {
        return Err("diagnostic registry is empty".to_owned());
    }
    let mut result = String::from(
        "/// Every registered diagnostic, sorted by code.\npub static REGISTRY: &[CodeEntry] = &[\n",
    );
    for (code, entry) in entries {
        let (fix, no_fix) = guidance
            .remove(code)
            .ok_or_else(|| format!("{code} requires a fix or no_fix reason"))?;
        let tier = entry.tier.as_str();
        let severity = entry.severity.as_variant();
        let message = entry.message;
        let since = entry.since;
        writeln!(
            result,
            "CodeEntry {{ code: {code:?}, tier: Tier::{tier}, severity: DiagnosticSeverity::{severity}, message: {message:?}, since: {since:?}, fix: {fix}, no_fix: {no_fix} }},",
        )
        .map_err(|e| e.to_string())?;
    }
    if !guidance.is_empty() {
        return Err("guidance names an unregistered diagnostic".to_owned());
    }
    result.push_str("];\n");
    Ok(result)
}

fn read_guidance(path: &Path) -> Result<BTreeMap<String, (String, String)>, String> {
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let entries: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let entries = entries.as_array().ok_or("guidance must be an array")?;
    let strings = regex_lite::Regex::new(r#""(?:\\.|[^"\\])*""#).map_err(|e| e.to_string())?;
    if strings.find_iter(&text).count() != entries.len().saturating_mul(4) {
        return Err("guidance fields must be unique strings".to_owned());
    }
    let mut result = BTreeMap::new();
    for entry in entries {
        let fields = entry.as_object().ok_or("guidance must be an object")?;
        if fields.len() != 2 {
            return Err("guidance requires code and exactly one fix or no_fix".to_owned());
        }
        let code = fields
            .get("code")
            .and_then(serde_json::Value::as_str)
            .ok_or("guidance requires code")?;
        let (key, value) = match (fields.get("fix"), fields.get("no_fix")) {
            (Some(value), None) => ("fix", value),
            (None, Some(value)) => ("no_fix", value),
            _ => return Err("guidance requires exactly one fix or no_fix".to_owned()),
        };
        let value = value
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .ok_or("guidance must not be blank")?;
        let literal = format!("Some({value:?})");
        let pair = if key == "fix" {
            (literal, "None".to_owned())
        } else {
            ("None".to_owned(), literal)
        };
        if result.insert(code.to_owned(), pair).is_some() {
            return Err("duplicate guidance identity".to_owned());
        }
    }
    Ok(result)
}

#[cfg(not(test))]
fn emit_cycle_rule_id(output: &Path) -> Result<(), String> {
    let program = norn_datalog::overlap::registered_inheritance_step_v1();
    let mut rules = program.rules.iter().filter(|rule| {
        rule.head.predicate == "inheritance_cycle" && rule.mode == norn_datalog::Mode::Validation
    });
    let (Some(rule), None) = (rules.next(), rules.next()) else {
        return Err("fixed inheritance program needs exactly one cycle validation rule".to_owned());
    };
    fs::write(
        output.join("inheritance_rule.rs"),
        format!("pub(crate) const CYCLE_RULE_ID: &str = {:?};\n", rule.id),
    )
    .map_err(|e| e.to_string())
}

#[cfg(not(test))]
fn main() -> Result<(), String> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/codes/tier.rs");
    println!("cargo:rerun-if-changed=conformance/diagnostics");
    println!("cargo:rerun-if-changed=conformance/diagnostic-guidance.json");
    let generated = generate(
        declarations::GROUPS,
        Path::new("conformance/diagnostic-guidance.json"),
    )?;
    let output = std::env::var("OUT_DIR").map_err(|e| e.to_string())?;
    emit_cycle_rule_id(Path::new(&output))?;
    fs::write(Path::new(&output).join("diagnostic_registry.rs"), generated)
        .map_err(|e| e.to_string())
}
