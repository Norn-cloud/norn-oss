use std::collections::BTreeMap;

use norn_core::{AdmittedCore, EvalExit, ValidatedInputs, Value, eval};
use norn_ir::PropertyId;
use norn_ir::v2::claims::ClaimRef;
use norn_ir::v2::core::ReadPath;

use crate::compact::CompactLayout;
use crate::compact_core::{Domain, Span, read_bits};
use crate::model::FieldValue;
use crate::trace::Property;

const MAX_MEMO_ENTRIES: usize = 65_536;
const UNSET: u16 = u16::MAX;
const FAULT_BASE: u16 = 0x8000;
const MAX_CACHED_CODE: u64 = 0x7fff;

#[derive(Debug, Clone)]
pub(crate) enum MemoTarget {
    Guard {
        action_name: String,
    },
    Law,
    Write {
        object: ClaimRef,
        property: PropertyId,
        domain: Domain,
    },
}

#[derive(Debug, Clone)]
struct MemoRead<'m> {
    path: &'m ReadPath,
    claim_span: Span,
    slot_span: Span,
    domain: Domain,
    stride: usize,
}

#[derive(Debug, Clone)]
struct FallbackRead<'m> {
    path: &'m ReadPath,
    target: Option<(Span, Span, Domain)>,
    unbound_alias: Option<&'m str>,
}

#[derive(Debug)]
enum MemoPlan<'m> {
    Table {
        reads: Vec<MemoRead<'m>>,
        size: usize,
    },
    Direct {
        reads: Vec<FallbackRead<'m>>,
    },
}

#[derive(Debug)]
pub(crate) struct MemoProgram<'m> {
    core: &'m AdmittedCore,
    target: MemoTarget,
    plan: MemoPlan<'m>,
}

#[derive(Debug, Default)]
pub(crate) struct MemoPool<'m> {
    programs: Vec<MemoProgram<'m>>,
}

#[derive(Debug, Default)]
struct ProgramCache {
    entries: Vec<u16>,
    faults: Vec<Property>,
}

#[derive(Debug, Default)]
pub(crate) struct MemoState {
    caches: Vec<ProgramCache>,
}

impl MemoState {
    pub(crate) fn for_pool(pool: &MemoPool<'_>) -> Self {
        let caches = pool
            .programs
            .iter()
            .map(|_| ProgramCache::default())
            .collect();
        Self { caches }
    }
}

pub(crate) fn domain_cardinality(domain: &Domain) -> Option<usize> {
    match domain {
        Domain::Bool => Some(2),
        Domain::Int { lo, hi } => {
            let span = i128::from(*hi).checked_sub(i128::from(*lo))?;
            let count = span.checked_add(1)?;
            usize::try_from(count).ok()
        }
        Domain::Enum { values } => Some(values.len()),
    }
}

pub(crate) fn encode_domain_value(domain: &Domain, value: &FieldValue) -> Option<u64> {
    match (domain, value) {
        (Domain::Bool, FieldValue::Bool(flag)) => Some(u64::from(*flag)),
        (Domain::Int { lo, hi }, FieldValue::Int(number)) if number >= lo && number <= hi => {
            let delta = i128::from(*number).checked_sub(i128::from(*lo))?;
            u64::try_from(delta).ok()
        }
        (Domain::Enum { values }, FieldValue::Enum(text)) => values
            .iter()
            .position(|candidate| candidate == text)
            .and_then(|idx| u64::try_from(idx).ok()),
        (Domain::Bool | Domain::Int { .. } | Domain::Enum { .. }, _) => None,
    }
}

pub(crate) fn decode_core_value(domain: &Domain, code: u64) -> Option<Value> {
    match domain {
        Domain::Bool => match code {
            0 => Some(Value::Bool(false)),
            1 => Some(Value::Bool(true)),
            _ => None,
        },
        Domain::Int { lo, hi } => {
            let number = i128::from(*lo).checked_add(i128::from(code))?;
            if number <= i128::from(*hi) {
                i64::try_from(number).ok().map(Value::Int)
            } else {
                None
            }
        }
        Domain::Enum { values } => {
            let idx = usize::try_from(code).ok()?;
            values.get(idx).cloned().map(Value::Text)
        }
    }
}

fn from_core_value(value: Value) -> Result<FieldValue, Property> {
    match value {
        Value::Bool(flag) => Ok(FieldValue::Bool(flag)),
        Value::Int(number) => Ok(FieldValue::Int(number)),
        Value::Text(text) => Ok(FieldValue::Enum(text)),
        Value::Dec(_)
        | Value::Date(_)
        | Value::Instant(_)
        | Value::Duration(_)
        | Value::None
        | Value::Some(_)
        | Value::List(_)
        | Value::Record(_)
        | Value::Json(_) => Err(Property::Eval {
            detail: "result outside the field domains".into(),
        }),
    }
}

fn convert_result(
    target: &MemoTarget,
    result: Result<FieldValue, Property>,
) -> Result<u64, Property> {
    match target {
        MemoTarget::Guard { action_name } => match result? {
            FieldValue::Bool(flag) => Ok(u64::from(flag)),
            FieldValue::Int(_) | FieldValue::Enum(_) => Err(Property::Eval {
                detail: format!("guard of {action_name} is not boolean"),
            }),
        },
        MemoTarget::Law => match result {
            Ok(FieldValue::Bool(true)) => Ok(1),
            Ok(FieldValue::Bool(false) | FieldValue::Int(_) | FieldValue::Enum(_)) => Ok(0),
            Err(fault) => Err(fault),
        },
        MemoTarget::Write {
            object,
            property,
            domain,
        } => {
            let value = result?;
            encode_domain_value(domain, &value).ok_or_else(|| Property::Domain {
                object: object.clone(),
                property: property.clone(),
            })
        }
    }
}

fn run_core(core: &AdmittedCore, reads: BTreeMap<ReadPath, Value>) -> Result<FieldValue, Property> {
    let fault = |detail: String| Property::Eval { detail };
    let inputs =
        ValidatedInputs::new(core, Vec::new(), reads).map_err(|error| fault(error.to_string()))?;
    let report = eval(core, &inputs).map_err(|error| fault(error.to_string()))?;
    match report.exit {
        EvalExit::Value(value) => from_core_value(value),
        EvalExit::Trap(site) => Err(fault(format!("{:?} trap", site.kind))),
        EvalExit::OutOfFuel => Err(fault("out of fuel".into())),
    }
}

impl<'m> MemoPool<'m> {
    pub(crate) fn add(
        &mut self,
        layout: &CompactLayout,
        core: &'m AdmittedCore,
        reads: &[(&'m ReadPath, Result<&'m ClaimRef, &'m str>)],
        target: MemoTarget,
    ) -> usize {
        let target_cacheable = match &target {
            MemoTarget::Guard { .. } | MemoTarget::Law => true,
            MemoTarget::Write { domain, .. } => domain_cardinality(domain)
                .is_some_and(|n| u64::try_from(n).is_ok_and(|c| c <= MAX_CACHED_CODE)),
        };
        let plan = if target_cacheable {
            build_table_plan(layout, reads).unwrap_or_else(|| build_direct_plan(layout, reads))
        } else {
            build_direct_plan(layout, reads)
        };
        let id = self.programs.len();
        self.programs.push(MemoProgram { core, target, plan });
        id
    }

    pub(crate) fn eval(
        &self,
        id: usize,
        words: &[u64],
        state: &mut MemoState,
    ) -> Result<u64, Property> {
        let Some(program) = self.programs.get(id) else {
            return Err(Property::Eval {
                detail: "missing memo program".into(),
            });
        };
        match &program.plan {
            MemoPlan::Table { reads, size } => {
                let mut idx = 0_usize;
                for read in reads {
                    let code = if read_bits(words, read.claim_span) == 0 {
                        0_usize
                    } else {
                        usize::try_from(read_bits(words, read.slot_span))
                            .unwrap_or(0)
                            .saturating_add(1)
                    };
                    idx = idx.saturating_add(code.saturating_mul(read.stride));
                }
                if let Some(cache) = state.caches.get_mut(id) {
                    if let Some(&entry) = cache.entries.get(idx)
                        && entry != UNSET
                    {
                        if entry < FAULT_BASE {
                            return Ok(u64::from(entry));
                        }
                        let fault_idx = usize::from(entry.saturating_sub(FAULT_BASE));
                        if let Some(fault) = cache.faults.get(fault_idx) {
                            return Err(fault.clone());
                        }
                    }
                    let mut map = BTreeMap::new();
                    for read in reads {
                        if read_bits(words, read.claim_span) != 0 {
                            let raw = read_bits(words, read.slot_span);
                            if let Some(val) = decode_core_value(&read.domain, raw) {
                                map.insert(read.path.clone(), val);
                            }
                        }
                    }
                    let outcome = convert_result(&program.target, run_core(program.core, map));
                    if cache.entries.is_empty() {
                        cache.entries.resize(*size, UNSET);
                    }
                    if let Some(slot) = cache.entries.get_mut(idx) {
                        match &outcome {
                            Ok(code) => {
                                if let Ok(packed) = u16::try_from(*code)
                                    && packed < FAULT_BASE
                                {
                                    *slot = packed;
                                }
                            }
                            Err(fault) => {
                                let next_fault = cache.faults.len();
                                if let Ok(offset) = u16::try_from(next_fault)
                                    && let Some(tagged) = FAULT_BASE.checked_add(offset)
                                    && tagged < UNSET
                                {
                                    cache.faults.push(fault.clone());
                                    *slot = tagged;
                                }
                            }
                        }
                    }
                    return outcome;
                }
                Err(Property::Eval {
                    detail: "missing memo cache".into(),
                })
            }
            MemoPlan::Direct { reads } => {
                let mut map = BTreeMap::new();
                for read in reads {
                    if let Some(alias) = read.unbound_alias {
                        return Err(Property::Eval {
                            detail: format!("unbound alias {alias}"),
                        });
                    }
                    if let Some((claim_span, slot_span, domain)) = &read.target
                        && read_bits(words, *claim_span) != 0
                    {
                        let raw = read_bits(words, *slot_span);
                        if let Some(val) = decode_core_value(domain, raw) {
                            map.insert(read.path.clone(), val);
                        }
                    }
                }
                convert_result(&program.target, run_core(program.core, map))
            }
        }
    }
}

fn build_table_plan<'m>(
    layout: &CompactLayout,
    reads: &[(&'m ReadPath, Result<&'m ClaimRef, &'m str>)],
) -> Option<MemoPlan<'m>> {
    let mut compiled = Vec::with_capacity(reads.len());
    let mut total = 1_usize;
    for &(path, target) in reads {
        let claim = target.ok()?;
        let (claim_span, slot) = layout.slot(claim, &path.property)?;
        let card = domain_cardinality(&slot.domain)?.checked_add(1)?;
        let stride = total;
        total = total.checked_mul(card)?;
        if total > MAX_MEMO_ENTRIES {
            return None;
        }
        compiled.push(MemoRead {
            path,
            claim_span,
            slot_span: slot.span,
            domain: slot.domain.clone(),
            stride,
        });
    }
    Some(MemoPlan::Table {
        reads: compiled,
        size: total,
    })
}

fn build_direct_plan<'m>(
    layout: &CompactLayout,
    reads: &[(&'m ReadPath, Result<&'m ClaimRef, &'m str>)],
) -> MemoPlan<'m> {
    let compiled = reads
        .iter()
        .map(|&(path, target)| match target {
            Ok(claim) => {
                let resolved = layout
                    .slot(claim, &path.property)
                    .map(|(claim_span, slot)| (claim_span, slot.span, slot.domain.clone()));
                FallbackRead {
                    path,
                    target: resolved,
                    unbound_alias: None,
                }
            }
            Err(alias) => FallbackRead {
                path,
                target: None,
                unbound_alias: Some(alias),
            },
        })
        .collect();
    MemoPlan::Direct { reads: compiled }
}
