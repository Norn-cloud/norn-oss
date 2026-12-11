//! Value types and closed property-kind enums for effective entity contracts.

use norn_ir::{DefaultValue, Lifecycle, PropertyId, PropertyType, PropertyTypeName};

/// One effective lifecycle of an object type: the machine the checker
/// enforces and the diagram renders ("this one list").
#[derive(Debug, Clone, PartialEq)]
pub struct EffectiveLifecycle {
    /// The lifecycle property's effective enum values (the states), in
    /// presentation order.
    pub states: Vec<String>,
    /// The effective machine as a lifecycle: inherited guards first, states
    /// in presentation order.
    pub lifecycle: Lifecycle,
}

/// A feature of an object type whose instance semantics are not implemented,
/// so writes of the type fail closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported {
    /// What the type uses, for a message (`links`, `property kind 'decimal'
    /// on 'price'`).
    pub feature: String,
    /// Dotted path of the member in the artifact.
    pub path: &'static str,
}

/// What a property's type resolves to.
#[derive(Debug, Clone, PartialEq)]
pub enum EffectiveKind {
    /// A local, non-`ref` type.
    Base(PropertyType),
    /// A registry value type, whose definition is not available.
    Registry(PropertyTypeName),
    /// A `ref` that does not resolve.
    Unresolved,
}

/// Who may write a property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteAuthority {
    /// FA-PROTECT-1: only rule outputs or the ACTOR-STAMP-1 create stamp write it.
    RulesOnly,
    /// Callers and rules may write it.
    CallersAndRules,
}

/// Whether a property may be mutated after object creation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostCreateMutability {
    /// Updates after creation are permitted.
    Mutable,
    /// ORIGIN-DATAFLOW-1: writes after creation are forbidden.
    Immutable,
}

/// Effective-property dependencies read by a computed property's expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComputedInputs {
    /// The expression reads or passes through the whole object root, so
    /// runtime metadata must union every property input.
    AllObjectProperties,
    /// Direct effective-property dependencies read by the computed expression.
    Named(Vec<PropertyId>),
}

/// Closed storage/derivation kind of an [`super::EffectiveProperty`].
///
/// Eliminates impossible states such as a computed property carrying a stored
/// default or a stored property carrying computed input dependencies.
#[derive(Debug, Clone, PartialEq)]
pub enum PropertyKind {
    /// Stored property persisted in cell facts.
    Stored {
        /// The effective literal default (IR encoding), if declared.
        default: Option<DefaultValue>,
    },
    /// Derived, read-only property evaluated from a declarative expression.
    Computed {
        /// Effective-property dependencies read by the computed expression.
        inputs: ComputedInputs,
    },
}

/// Whether an effective object type declares or inherits any links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkPresence {
    /// No link is declared on the type, its supertypes, or extensions.
    None,
    /// At least one link is declared on the type, a supertype, or an extension.
    Declared,
}

impl LinkPresence {
    /// Classify link presence from a boolean predicate.
    #[must_use]
    pub const fn from_present(present: bool) -> Self {
        if present { Self::Declared } else { Self::None }
    }

    /// Whether at least one link is declared.
    #[must_use]
    pub const fn is_declared(self) -> bool {
        matches!(self, Self::Declared)
    }
}

/// Whether an effective object type declares or inherits any invariants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvariantPresence {
    /// No invariant is declared on the type, supertypes, or implemented interfaces.
    None,
    /// At least one invariant applies to the type.
    Declared,
}

impl InvariantPresence {
    /// Classify invariant presence from a boolean predicate.
    #[must_use]
    pub const fn from_present(present: bool) -> Self {
        if present { Self::Declared } else { Self::None }
    }

    /// Whether at least one invariant applies.
    #[must_use]
    pub const fn is_declared(self) -> bool {
        matches!(self, Self::Declared)
    }
}

/// Why an instance value is rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstanceError {
    /// The property uses a feature whose instance semantics are not
    /// implemented (see [`super::EffectiveObjectType::unsupported`]).
    Unsupported(String),
    /// The value is not of the property's type; holds the type's label.
    TypeMismatch(&'static str),
    /// The value is of the type but violates a constraint; holds why.
    ConstraintViolation(String),
}

impl super::EffectiveProperty {
    /// Tightest explicitly declared `maxLength` across this property's
    /// effective constraint chain, if any.
    #[must_use]
    pub(super) fn explicit_max_length(&self) -> Option<u64> {
        self.constraints
            .iter()
            .filter_map(|constraints| constraints.max_length.map(|max| max.0))
            .min()
    }

    /// Enforce versioned [`norn_ir::ValueLimits`] string and collection bounds
    /// (`min(explicit, hard_ceiling)` when annotated, else `profile_default`)
    /// without silent truncation.
    ///
    /// # Errors
    /// Returns [`norn_ir::ValueBoundViolation`] when a string or
    /// collection/JSON value exceeds its effective character, UTF-8 byte, item
    /// count, or canonical byte limit.
    pub fn check_value_bounds(
        &self,
        value: &norn_ir::RuntimeValue,
        limits: &norn_ir::ValueLimits,
    ) -> Result<(), norn_ir::ValueBoundViolation> {
        if value.is_null() {
            return Ok(());
        }
        match &self.kind {
            EffectiveKind::Base(norn_ir::PropertyType::Text { .. }) => {
                if let Some(text) = value.as_str() {
                    limits.check_text(text, self.explicit_max_length())?;
                }
                Ok(())
            }
            EffectiveKind::Base(norn_ir::PropertyType::Record { .. }) => {
                if let norn_ir::RuntimeValue::Object(values) = value {
                    for member in &self.record_members {
                        if let Some(member_value) = values.get(member.id.as_str()) {
                            member.check_value_bounds(member_value, limits)?;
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
