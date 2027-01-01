use norn_ir::{DefaultValue, Lifecycle, PropertyId, PropertyType, PropertyTypeName};

#[derive(Debug, Clone, PartialEq)]
pub struct EffectiveLifecycle {
    pub states: Vec<String>,
    pub lifecycle: Lifecycle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported {
    pub feature: String,
    pub path: &'static str,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EffectiveKind {
    Base(PropertyType),
    Registry(PropertyTypeName),
    Unresolved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteAuthority {
    RulesOnly,
    CallersAndRules,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostCreateMutability {
    Mutable,
    Immutable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComputedInputs {
    Named(Vec<PropertyId>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum PropertyKind {
    Stored { default: Option<DefaultValue> },
    Computed { inputs: ComputedInputs },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkPresence {
    None,
    Declared,
}

impl LinkPresence {
    #[must_use]
    pub const fn from_present(present: bool) -> Self {
        if present { Self::Declared } else { Self::None }
    }

    #[must_use]
    pub const fn is_declared(self) -> bool {
        matches!(self, Self::Declared)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvariantPresence {
    None,
    Declared,
}

impl InvariantPresence {
    #[must_use]
    pub const fn from_present(present: bool) -> Self {
        if present { Self::Declared } else { Self::None }
    }

    #[must_use]
    pub const fn is_declared(self) -> bool {
        matches!(self, Self::Declared)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstanceError {
    Unsupported(String),
    TypeMismatch(&'static str),
    ConstraintViolation(String),
}

impl super::EffectiveProperty {
    #[must_use]
    pub(super) fn explicit_max_length(&self) -> Option<u64> {
        self.constraints
            .iter()
            .filter_map(|constraints| constraints.max_length.map(|max| max.0))
            .min()
    }

    pub fn check_value_bounds(
        &self,
        value: &norn_ir::RuntimeValue,
        limits: &norn_ir::ValueLimits,
    ) -> Result<(), norn_ir::ValueBoundViolation> {
        self.check_bounds(value, limits, &Self::explicit_max_length)
    }

    pub fn check_general_bounds(
        &self,
        value: &norn_ir::RuntimeValue,
        limits: &norn_ir::ValueLimits,
    ) -> Result<(), norn_ir::ValueBoundViolation> {
        let longest = u64::from(limits.hard_string_max_chars);
        self.check_bounds(value, limits, &|_| Some(longest))
    }

    pub fn check_text_patterns(&self, value: &norn_ir::RuntimeValue) -> Result<(), String> {
        if value.is_null() {
            return Ok(());
        }
        match &self.kind {
            EffectiveKind::Base(norn_ir::PropertyType::Text { .. }) => {
                if let Some(text) = value.as_str() {
                    for (pattern, regex) in &self.patterns {
                        if !regex.as_ref().is_some_and(|regex| regex.is_match(text)) {
                            return Err(format!("does not match pattern {pattern:?}"));
                        }
                    }
                }
                Ok(())
            }
            EffectiveKind::Base(norn_ir::PropertyType::Record { .. }) => {
                if let norn_ir::RuntimeValue::Object(values) = value {
                    for member in &self.record_members {
                        if let Some(member_value) = values.get(member.id.as_str()) {
                            member.check_text_patterns(member_value)?;
                        }
                    }
                }
                Ok(())
            }
            EffectiveKind::Base(
                norn_ir::PropertyType::Integer { .. }
                | norn_ir::PropertyType::Decimal { .. }
                | norn_ir::PropertyType::DecimalBinding { .. }
                | norn_ir::PropertyType::Boolean {}
                | norn_ir::PropertyType::Timestamp { .. }
                | norn_ir::PropertyType::Date {}
                | norn_ir::PropertyType::Duration {}
                | norn_ir::PropertyType::Enum { .. }
                | norn_ir::PropertyType::Ref { .. }
                | norn_ir::PropertyType::JsonExt { .. },
            )
            | EffectiveKind::Registry(_)
            | EffectiveKind::Unresolved => Ok(()),
        }
    }

    fn check_bounds(
        &self,
        value: &norn_ir::RuntimeValue,
        limits: &norn_ir::ValueLimits,
        max_length: &impl Fn(&Self) -> Option<u64>,
    ) -> Result<(), norn_ir::ValueBoundViolation> {
        if value.is_null() {
            return Ok(());
        }
        match &self.kind {
            EffectiveKind::Base(norn_ir::PropertyType::Text { .. }) => {
                if let Some(text) = value.as_str() {
                    limits.check_text(text, max_length(self))?;
                }
                Ok(())
            }
            EffectiveKind::Base(norn_ir::PropertyType::Record { .. }) => {
                if let norn_ir::RuntimeValue::Object(values) = value {
                    for member in &self.record_members {
                        if let Some(member_value) = values.get(member.id.as_str()) {
                            member.check_bounds(member_value, limits, max_length)?;
                        }
                    }
                }
                Ok(())
            }
            EffectiveKind::Base(norn_ir::PropertyType::JsonExt { .. }) => {
                limits.check_runtime_value(value)
            }
            EffectiveKind::Base(
                norn_ir::PropertyType::Integer { .. }
                | norn_ir::PropertyType::Decimal { .. }
                | norn_ir::PropertyType::DecimalBinding { .. }
                | norn_ir::PropertyType::Boolean {}
                | norn_ir::PropertyType::Timestamp { .. }
                | norn_ir::PropertyType::Date {}
                | norn_ir::PropertyType::Duration {}
                | norn_ir::PropertyType::Enum { .. }
                | norn_ir::PropertyType::Ref { .. },
            )
            | EffectiveKind::Registry(_)
            | EffectiveKind::Unresolved => Ok(()),
        }
    }
}

pub(super) fn check_json_value_bounds(
    value: &serde_json::Value,
    limits: &norn_ir::ValueLimits,
) -> Result<(), InstanceError> {
    let runtime = norn_ir::RuntimeValue::from_json(value.clone())
        .map_err(|error| InstanceError::ConstraintViolation(error.to_string()))?;
    limits
        .check_runtime_value(&runtime)
        .map_err(|error| InstanceError::ConstraintViolation(error.to_string()))
}
