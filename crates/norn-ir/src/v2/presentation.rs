use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::ty::CoreType;
use super::view::is_view_scalar;
use crate::entity_v2::property::is_false;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Presentation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_property: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_columns: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, FieldPresentation>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FieldPresentation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub technical: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, ValuePresentation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ValuePresentation {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Neutral,
    Info,
    Positive,
    Warning,
    Critical,
}

fn text(field: &str, value: &str, limit: usize) -> Result<(), String> {
    if value.trim().is_empty()
        || value.chars().count() > limit
        || value.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return Err(format!(
            "{field} needs plain text of 1 to {limit} characters"
        ));
    }
    Ok(())
}

impl FieldPresentation {
    fn validate(&self, name: &str, ty: &CoreType) -> Result<(), String> {
        if self == &Self::default() {
            return Err(format!("{name} has no presentation settings"));
        }
        if let Some(label) = &self.label {
            text("label", label, 160)?;
        }
        if !self.values.is_empty() {
            let base = if let CoreType::Option { inner } = ty {
                inner.as_ref()
            } else {
                ty
            };
            let CoreType::Enum { values } = base else {
                return Err(format!(
                    "{name} needs an enum to describe individual values"
                ));
            };
            for (key, entry) in &self.values {
                if !values.contains(key) {
                    return Err(format!("unknown enum value {key} for {name}"));
                }
                text("value label", &entry.label, 160)?;
            }
        }
        Ok(())
    }
}

impl Presentation {
    pub fn validate<'a>(
        &self,
        columns: impl IntoIterator<Item = (&'a str, &'a CoreType)>,
    ) -> Result<(), String> {
        if self == &Self::default() {
            return Err("empty presentation".to_owned());
        }
        if let Some(title) = &self.title {
            text("title", title, 160)?;
        }
        if let Some(description) = &self.description {
            text("description", description, 1024)?;
        }
        let types: BTreeMap<_, _> = columns.into_iter().collect();
        for (name, field) in &self.fields {
            let ty = types
                .get(name.as_str())
                .ok_or_else(|| format!("unknown display field {name}"))?;
            field.validate(name, ty)?;
        }
        let visible = |name: &str| {
            if !types.get(name).is_some_and(|ty| is_view_scalar(ty))
                || self
                    .fields
                    .get(name)
                    .is_some_and(|f| f.hidden || f.technical)
            {
                return Err(format!("{name} must be a visible scalar column"));
            }
            Ok(())
        };
        if let Some(name) = &self.title_property {
            visible(name)?;
        }
        if let Some(names) = &self.summary_columns {
            let mut seen = BTreeSet::new();
            if names.is_empty() || !names.iter().all(|name| seen.insert(name)) {
                return Err("summaryColumns needs nonempty, distinct columns".to_owned());
            }
            for name in names {
                visible(name)?;
            }
        }
        Ok(())
    }
}
