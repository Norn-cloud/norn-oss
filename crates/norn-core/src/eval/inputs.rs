#![doc = " Validated inputs and contract errors for [`crate::eval`]."]

use std::collections::BTreeMap;
use std::fmt;

use norn_ir::v2::core::ReadPath;

use crate::check::AdmittedCore;
use crate::settings::Settings;
use crate::value::Value;

#[doc = " Inputs that do not satisfy the admitted program's contract."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractError {
    ParamCount {
        expected: usize,
        actual: usize,
    },
    #[doc = " The parameter at this position is outside its declared type."]
    ParamValue(usize),
    #[doc = " A non-optional read path with no snapshot value."]
    MissingRead(ReadPath),
    #[doc = " A snapshot value outside the type its read declares."]
    ReadValue(ReadPath),
    #[doc = " A snapshot path the program never reads."]
    UnexpectedRead(ReadPath),
    #[doc = " The inputs were validated for another admitted program."]
    ProgramMismatch,
    #[doc = " A version of this setting holds a value outside its read's type."]
    SettingValue(String),
    #[doc = " Two versions of this setting are active on one date, or one is"]
    #[doc = " active on none."]
    SettingOverlap(String),
    #[doc = " An elision certificate not sealed for the admitted program, or one"]
    #[doc = " naming a site admission did not prove; nothing is evaluated."]
    ElisionCertificate,
    #[doc = " An invariant admission established did not hold."]
    Internal(&'static str),
}

impl fmt::Display for ContractError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for ContractError {}

#[doc = " Parameters and a read snapshot checked against one admitted program, and"]
#[doc = " bound to that program's digest: [`crate::eval`] refuses them for any other."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedInputs {
    pub(crate) core_digest: [u8; 32],
    pub(crate) params: Vec<Value>,
    #[doc = " Dense read snapshot indexed 1-to-1 with `CompiledProgram::read_paths`"]
    #[doc = " for O(1) slice reads during evaluation without `BTreeMap` lookups."]
    pub(crate) dense_reads: Vec<Option<Value>>,
    pub(crate) settings: Option<Settings>,
}

impl ValidatedInputs {
    #[doc = " Check `params` (in parameter order) and the `reads` snapshot against"]
    #[doc = " `core`. A snapshot holds each present property's value; a path a"]
    #[doc = " program only tests with `Exists` may hold any value."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " The first [`ContractError`]."]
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
        let read_paths = &core.compiled().read_paths;
        let read_abs = core.read_abs();
        let mut dense_reads: Vec<Option<Value>> = if read_paths.is_empty() {
            Vec::new()
        } else {
            vec![None; read_paths.len()]
        };
        if !reads.is_empty() {
            for (path, value) in reads {
                if let Ok(index) = read_paths.binary_search(&path) {
                    let Some((expected_abs, _)) = read_abs.get(index) else {
                        return Err(ContractError::Internal("read type"));
                    };
                    if let Some(abs) = expected_abs
                        && !abs.contains(&value)
                    {
                        return Err(ContractError::ReadValue(path));
                    }
                    if let Some(slot) = dense_reads.get_mut(index) {
                        *slot = Some(value);
                    }
                } else if !core.footprints().prefetch.covers_exists(&path) {
                    return Err(ContractError::UnexpectedRead(path));
                }
            }
        }
        if core.has_required_reads() {
            for (index, (expected_abs, optional)) in read_abs.iter().enumerate() {
                if expected_abs.is_some()
                    && !*optional
                    && dense_reads.get(index).is_none_or(Option::is_none)
                {
                    let Some(path) = read_paths.get(index) else {
                        return Err(ContractError::Internal("read path"));
                    };
                    return Err(ContractError::MissingRead(path.clone()));
                }
            }
        }
        Ok(Self {
            core_digest: *core.digest(),
            params,
            dense_reads,
            settings: None,
        })
    }

    #[doc = " Bind the reviewed settings `core` reads, keeping only its keys. Every"]
    #[doc = " version must hold a value of its read's type, and no two versions of"]
    #[doc = " one key may be active on the same date."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`ContractError::ProgramMismatch`] for inputs of another program, or"]
    #[doc = " the first [`ContractError::SettingValue`] or"]
    #[doc = " [`ContractError::SettingOverlap`]."]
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
