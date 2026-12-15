//! Validated inputs and contract errors for [`crate::eval`].

use std::collections::BTreeMap;
use std::fmt;

use norn_ir::v2::core::ReadPath;

use crate::check::AdmittedCore;
use crate::settings::Settings;
use crate::value::Value;

/// Inputs that do not satisfy the admitted program's contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractError {
    ParamCount {
        expected: usize,
        actual: usize,
    },
    /// The parameter at this position is outside its declared type.
    ParamValue(usize),
    /// A non-optional read path with no snapshot value.
    MissingRead(ReadPath),
    /// A snapshot value outside the type its read declares.
    ReadValue(ReadPath),
    /// A snapshot path the program never reads.
    UnexpectedRead(ReadPath),
    /// The inputs were validated for another admitted program.
    ProgramMismatch,
    /// A version of this setting holds a value outside its read's type.
    SettingValue(String),
    /// Two versions of this setting are active on one date, or one is
    /// active on none.
    SettingOverlap(String),
    /// An elision certificate not sealed for the admitted program, or one
    /// naming a site admission did not prove; nothing is evaluated.
    ElisionCertificate,
    /// An invariant admission established did not hold.
    Internal(&'static str),
}

impl fmt::Display for ContractError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for ContractError {}

/// Parameters and a read snapshot checked against one admitted program, and
/// bound to that program's digest: [`crate::eval`] refuses them for any other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedInputs {
    pub(super) core_digest: [u8; 32],
    pub(super) params: Vec<Value>,
    pub(super) reads: BTreeMap<ReadPath, Value>,
    pub(super) settings: Option<Settings>,
}

impl ValidatedInputs {
    /// Check `params` (in parameter order) and the `reads` snapshot against
    /// `core`. A snapshot holds each present property's value; a path a
    /// program only tests with `Exists` may hold any value.
    ///
    /// # Errors
    ///
    /// The first [`ContractError`].
    pub fn new(
        core: &AdmittedCore,
        params: Vec<Value>,
        reads: BTreeMap<ReadPath, Value>,
    ) -> Result<Self, ContractError> {
        if params.len() != core.params().len() {
            return Err(ContractError::ParamCount {
                expected: core.params().len(),
                actual: params.len(),
            });
        }
        if let Some(index) = params
            .iter()
            .zip(core.params())
            .position(|(value, abs)| !abs.contains(value))
        {
            return Err(ContractError::ParamValue(index));
        }
        if !reads.is_empty() {
            for (path, value) in &reads {
                check_read(core, path, value)?;
            }
        }
        if core.has_required_reads() {
            for (path, _, optional) in core.read_abs() {
                if !optional && !reads.contains_key(path) {
                    return Err(ContractError::MissingRead(path.clone()));
                }
            }
        }
        Ok(Self {
            core_digest: *core.digest(),
            params,
            reads,
            settings: None,
        })
    }

    /// Bind the reviewed settings `core` reads, keeping only its keys. Every
    /// version must hold a value of its read's type, and no two versions of
    /// one key may be active on the same date.
    ///
    /// # Errors
    ///
    /// [`ContractError::ProgramMismatch`] for inputs of another program, or
    /// the first [`ContractError::SettingValue`] or
    /// [`ContractError::SettingOverlap`].
    pub fn with_settings(
        mut self,
        core: &AdmittedCore,
        mut settings: Settings,
    ) -> Result<Self, ContractError> {
        if self.core_digest != *core.digest() {
            return Err(ContractError::ProgramMismatch);
        }
        settings
            .versions
            .retain(|key, _| core.setting_abs().contains_key(key));
        if let Some(key) = settings.ambiguous() {
            return Err(ContractError::SettingOverlap(key.to_owned()));
        }
        let outside = settings.versions.iter().find(|(key, versions)| {
            let abs = core.setting_abs().get(*key);
            abs.is_none_or(|abs| versions.iter().any(|version| !abs.contains(&version.value)))
        });
        if let Some((key, _)) = outside {
            return Err(ContractError::SettingValue(key.clone()));
        }
        self.settings = Some(settings);
        Ok(self)
    }
}

/// A snapshot value must have its read's type, or belong to a path the
/// program only tests for presence.
fn check_read(core: &AdmittedCore, path: &ReadPath, value: &Value) -> Result<(), ContractError> {
    let read_abs = core.read_abs();
    let Ok(index) = read_abs.binary_search_by(|(entry, _, _)| entry.cmp(path)) else {
        return if core.footprints().prefetch.covers_exists(path) {
            Ok(())
        } else {
            Err(ContractError::UnexpectedRead(path.clone()))
        };
    };
    let Some((_, abs, _)) = read_abs.get(index) else {
        return Err(ContractError::Internal("read type"));
    };
    if abs.contains(value) {
        Ok(())
    } else {
        Err(ContractError::ReadValue(path.clone()))
    }
}
