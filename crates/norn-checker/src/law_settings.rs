//! Law effective-dated setting binding validation and ZEN environment binding.

use std::collections::{BTreeMap, BTreeSet};

use norn_expr::{FieldSource, Type, ZenTypeEnv};
use norn_ir::{ArtifactEnvelope, LawEffectiveAt, LawIR, LawSettingBinding, SettingValueType};

use crate::Diagnostic;
use crate::verification::{codes, finding};

pub(crate) fn check_settings_local(
    law: &LawIR,
    artifact: &ArtifactEnvelope,
    out: &mut Vec<Diagnostic>,
) {
    let mut aliases = BTreeSet::new();
    for (index, binding) in law.settings.iter().enumerate() {
        let base = format!("/payload/settings/{index}");
        if binding.alias.trim().is_empty() || !aliases.insert(binding.alias.as_str()) {
            out.push(finding(
                codes::INVALID_DOCUMENT,
                artifact,
                &format!("{base}/alias"),
                format!(
                    "setting binding alias {:?} must be nonblank and unique within the law",
                    binding.alias
                ),
            ));
        }
        if binding.setting_key.trim().is_empty() {
            out.push(finding(
                codes::INVALID_DOCUMENT,
                artifact,
                &format!("{base}/settingKey"),
                "setting binding settingKey must be nonblank",
            ));
        }
        if binding.precedence.is_empty() {
            out.push(finding(
                codes::INVALID_DOCUMENT,
                artifact,
                &format!("{base}/precedence"),
                "setting binding precedence must be non-empty",
            ));
        } else {
            let mut seen = BTreeSet::new();
            for (rank, scope) in binding.precedence.iter().enumerate() {
                if !seen.insert((
                    scope.org_id.as_deref(),
                    scope.tenant_id.as_deref(),
                    scope.workspace_id.as_deref(),
                    scope.environment_id.as_deref(),
                    scope.business_unit_id.as_deref(),
                )) {
                    out.push(finding(
                        codes::INVALID_DOCUMENT,
                        artifact,
                        &format!("{base}/precedence/{rank}"),
                        "setting binding precedence must not repeat a scope",
                    ));
                }
            }
        }
    }
}

pub(crate) fn bind_law_settings_env(
    env: ZenTypeEnv,
    settings: &[LawSettingBinding],
) -> Result<ZenTypeEnv, norn_expr::EnvError> {
    if settings.is_empty() {
        return Ok(env);
    }
    let mut fields = BTreeMap::new();
    for binding in settings {
        let ty = match binding.value_type {
            SettingValueType::Number => Type::Number,
            SettingValueType::Text => Type::Text { format: None },
            SettingValueType::Boolean => Type::Bool,
            SettingValueType::Json => Type::Json,
        };
        fields.insert(binding.alias.clone(), ty);
    }
    env.bind_record_operand("settings", "law_settings", fields)
}

pub(crate) fn check_law_settings_effective_at(
    env: &ZenTypeEnv,
    record_name: &str,
    settings: &[LawSettingBinding],
    artifact: &ArtifactEnvelope,
    out: &mut Vec<Diagnostic>,
) {
    for (index, binding) in settings.iter().enumerate() {
        let LawEffectiveAt::Property { property } = &binding.effective_at;
        let valid = env
            .record(record_name)
            .and_then(|r| r.fields.get(property))
            .is_some_and(|f| {
                matches!(f.ty, Type::Date | Type::Timestamp { .. })
                    && matches!(f.source, FieldSource::Property { read_only: false })
            });
        if !valid {
            out.push(finding(
                codes::UNKNOWN_BINDING,
                artifact,
                &format!("/payload/settings/{index}/effectiveAt/property"),
                format!(
                    "setting {:?} effectiveAt must bind a required stored Date or Timestamp property on {record_name:?}; computed or nullable fields are unsupported",
                    binding.alias
                ),
            ));
        }
    }
}
