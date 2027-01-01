use std::collections::BTreeMap;
use std::fmt;

use norn_ir::v2::core::ReadPath;

use crate::check::AdmittedCore;
use crate::settings::Settings;
use crate::value::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractError {
    ParamCount { expected: usize, actual: usize },
    ParamValue(usize),
    MissingRead(ReadPath),
    ReadValue(ReadPath),
    UnexpectedRead(ReadPath),
    ProgramMismatch,
    SettingValue(String),
    SettingOverlap(String),
    ElisionCertificate,
    Internal(&'static str),
}

impl fmt::Display for ContractError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for ContractError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedInputs {
    pub(crate) core_digest: [u8; 32],
    pub(crate) params: Vec<Value>,
    pub(crate) dense_reads: Vec<Option<Value>>,
    pub(crate) settings: Option<Settings>,
}

impl ValidatedInputs {
    pub fn new(
        core: &AdmittedCore,
        params: Vec<Value>,
        reads: BTreeMap<ReadPath, Value>,
    ) -> Result<Self, ContractError> {
        Self::from_ordered_reads(core, params, reads)
    }

    pub fn from_ordered_reads<P: std::borrow::Borrow<ReadPath>>(
        core: &AdmittedCore,
        params: Vec<Value>,
        reads: impl IntoIterator<Item = (P, Value)>,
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
        let mut next = 0_usize;
        let mut prior = None::<P>;
        for (key, value) in reads {
            let path = key.borrow();
            if prior.as_ref().is_some_and(|prev| prev.borrow() >= path) {
                return Err(ContractError::UnexpectedRead(path.clone()));
            }
            while read_paths
                .get(next)
                .is_some_and(|candidate| candidate < path)
            {
                next = next.saturating_add(1);
            }
            if read_paths.get(next) != Some(path) {
                if !core.footprints().prefetch.covers_exists(path) {
                    return Err(ContractError::UnexpectedRead(path.clone()));
                }
                prior = Some(key);
                continue;
            }
            let index = next;
            next = next.saturating_add(1);
            let Some((expected_abs, _)) = read_abs.get(index) else {
                return Err(ContractError::Internal("read type"));
            };
            if let Some(abs) = expected_abs
                && !abs.contains(&value)
            {
                return Err(ContractError::ReadValue(path.clone()));
            }
            let slot = dense_reads
                .get_mut(index)
                .ok_or(ContractError::Internal("read slot"))?;
            *slot = Some(value);
            prior = Some(key);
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
