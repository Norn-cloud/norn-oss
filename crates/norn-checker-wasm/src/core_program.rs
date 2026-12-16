#![doc = " The typed Core checker ABI. Source-expression strings are not accepted."]

use std::collections::BTreeMap;

use norn_core::{AdmittedCore, CoreEnv, EvalExit, ValidatedInputs, Value, admit_core, eval};
use norn_ir::v2::core::{CoreProgram, ReadPath, ReadSource};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ResourceLimitProfile, RuntimeValue};
use serde_json::{Value as Json, json};

use crate::AbiError;

fn invalid(argument: &'static str, detail: impl Into<String>) -> AbiError {
    AbiError::InvalidInput {
        argument,
        detail: detail.into(),
    }
}

#[doc = " Format of static Core admission reports."]
pub const CORE_PROGRAM_FORMAT: &str = "norn-checker-abi/core-program@1";
#[doc = " Format of Core evaluation reports."]
pub const CORE_EVALUATION_FORMAT: &str = "norn-checker-abi/core-evaluation@1";

#[doc = " Admit one typed Core program and return its static result and cost facts."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns an error when the supplied program exceeds limits or fails admission."]
pub fn check_core_program_json(program_json: &str) -> Result<String, AbiError> {
    let admitted = admit(program_json)?;
    Ok(crate::abi_json(json!({
        "format": CORE_PROGRAM_FORMAT,
        "ok": true,
        "total": matches!(admitted.totality(), norn_core::Totality::Total),
        "costBound": admitted.report().cost_bound,
        "traps": admitted.report().traps,
    })))
}

#[doc = " Evaluate a typed Core program on explicitly typed positional parameters and reads."]
#[doc = " `inputsJson` is `{ \"params\": [...], \"reads\": [{\"path\": ReadPath, \"value\": ...}] }`."]
#[doc = " A supplied `exists`-only path uses its value only as a presence marker; omit it for absence."]
#[doc = " A missing optional read is omitted. Present reads supply the inner value."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns an error for invalid programs, inputs or evaluation contracts."]
pub fn evaluate_core_program_json(
    program_json: &str,
    inputs_json: &str,
) -> Result<String, AbiError> {
    let admitted = admit(program_json)?;
    let inputs = decode_inputs(&admitted, inputs_json)?;
    let report =
        eval(&admitted, &inputs).map_err(|error| invalid("inputsJson", error.to_string()))?;
    Ok(render_report(report))
}

fn admit(program_json: &str) -> Result<AdmittedCore, AbiError> {
    let limits = ResourceLimitProfile::norn_limits_v1();
    check_size(
        "programJson",
        program_json,
        limits.slice.max_canonical_bytes,
    )?;
    let program = serde_json::from_str::<CoreProgram>(program_json)
        .map_err(|error| invalid("programJson", error.to_string()))?;
    let env = core_env(&program);
    admit_core(program, &env).map_err(|error| invalid("programJson", error.to_string()))
}

fn decode_inputs(admitted: &AdmittedCore, inputs_json: &str) -> Result<ValidatedInputs, AbiError> {
    check_size(
        "inputsJson",
        inputs_json,
        ResourceLimitProfile::norn_limits_v1()
            .slice
            .max_canonical_bytes,
    )?;
    let RuntimeValue::Object(mut envelope) = RuntimeValue::from_json_text(inputs_json)
        .map_err(|error| invalid("inputsJson", error.to_string()))?
    else {
        return Err(invalid("inputsJson", "expected an object"));
    };
    let params = match envelope.remove("params") {
        Some(RuntimeValue::Array(values)) => values,
        None => Vec::new(),
        _ => return Err(invalid("inputsJson", "params must be an array")),
    };
    let raw_reads = match envelope.remove("reads") {
        Some(RuntimeValue::Array(values)) => values,
        None => Vec::new(),
        _ => return Err(invalid("inputsJson", "reads must be an array")),
    };
    if !envelope.is_empty() {
        return Err(invalid("inputsJson", "unknown member"));
    }

    let param_types = admitted.program().params.iter().map(|param| &param.ty);
    let expected_param_count = admitted.program().params.len();
    if params.len() != expected_param_count {
        return Err(invalid(
            "inputsJson",
            "parameter count does not match program",
        ));
    }

    let params = params
        .iter()
        .zip(param_types)
        .map(|(value, ty)| {
            norn_core::persisted::core(ty, value)
                .ok_or_else(|| invalid("inputsJson", "parameter value has the wrong Core type"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut reads = BTreeMap::new();
    let mut remaining = admitted.program().read_paths();
    for raw in raw_reads {
        let RuntimeValue::Object(mut entry) = raw else {
            return Err(invalid("inputsJson", "each read must be an object"));
        };
        let path = entry
            .remove("path")
            .ok_or_else(|| invalid("inputsJson", "read is missing path"))?;
        let value = entry
            .remove("value")
            .ok_or_else(|| invalid("inputsJson", "read is missing value"))?;
        if !entry.is_empty() {
            return Err(invalid("inputsJson", "read has an unknown member"));
        }
        let path_json = path
            .canonical_json()
            .map_err(|error| invalid("inputsJson", error.to_string()))?;
        let path = serde_json::from_slice::<ReadPath>(&path_json)
            .map_err(|error| invalid("inputsJson", error.to_string()))?;
        if !remaining.remove(&path) {
            return Err(invalid("inputsJson", "unknown or duplicate read path"));
        }
        let value = match admitted.read_types().get(&path) {
            Some(ty) => norn_core::persisted::core(
                if let CoreType::Option { inner } = ty {
                    inner.as_ref()
                } else {
                    ty
                },
                &value,
            )
            .ok_or_else(|| invalid("inputsJson", "read value has the wrong Core type"))?,
            None => Value::Bool(true),
        };
        reads.insert(path, value);
    }
    ValidatedInputs::new(admitted, params, reads)
        .map_err(|error| invalid("inputsJson", error.to_string()))
}

fn render_report(report: norn_core::EvalReport) -> String {
    let (exit, value, trap) = match report.exit {
        EvalExit::Value(value) => ("value", Some(core_value_json(value)), None),
        EvalExit::Trap(site) => (
            "trap",
            None,
            Some(json!({"at": site.at, "kind": site.kind})),
        ),
        EvalExit::OutOfFuel => ("out_of_fuel", None, None),
    };
    crate::abi_json(json!({
        "format": CORE_EVALUATION_FORMAT,
        "ok": true,
        "exit": exit,
        "value": value,
        "trap": trap,
        "fuelUsed": report.fuel_used,
        "executedReads": report.executed_reads,
    }))
}

fn core_env(program: &CoreProgram) -> CoreEnv {
    CoreEnv {
        aliases: program
            .read_paths()
            .into_iter()
            .map(|path| (path.alias, ReadSource::Input))
            .collect(),
        budget: ResourceLimitProfile::norn_limits_v1().decide.fuel_units,
    }
}

fn check_size(argument: &'static str, text: &str, max: u64) -> Result<(), AbiError> {
    if u64::try_from(text.len()).unwrap_or(u64::MAX) > max {
        return Err(invalid(argument, format!("more than {max} bytes")));
    }
    Ok(())
}

fn core_value_json(value: Value) -> Json {
    match value {
        Value::Bool(value) => json!({"kind":"bool", "value":value}),
        Value::Int(value) => json!(norn_ir::v2::core::Literal::Int(value)),
        Value::Dec(value) => json!({"kind":"decimal", "value":value.to_string()}),
        Value::Text(value) => json!({"kind":"text", "value":value}),
        Value::Date(value) => json!({"kind":"date", "value":value.to_string()}),
        Value::Instant(value) => json!({"kind":"instant", "nanoseconds":value.to_string()}),
        Value::Duration(value) => json!({"kind":"duration", "nanoseconds":value.to_string()}),
        Value::None => json!({"kind":"none"}),
        Value::Some(value) => json!({"kind":"some", "value":core_value_json(*value)}),
        Value::List(values) => {
            json!({"kind":"list", "value":values.into_iter().map(core_value_json).collect::<Vec<_>>()})
        }
        Value::Record(values) => {
            json!({"kind":"record", "value":values.into_iter().map(|(key,value)| (key,core_value_json(value))).collect::<BTreeMap<_,_>>()})
        }
        Value::Json(value) => json!({"kind":"json", "value":value}),
    }
}
