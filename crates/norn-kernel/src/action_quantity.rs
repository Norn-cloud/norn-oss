//! Lower a trusted, closed `ActionIR` quantity effect to the existing v2 contract.
use crate::{ActionCall, ActionRefusal, QuantityFenceMode};
use norn_ir::quantity_ledger::{
    LedgerParameterValue, QUANTITY_CELL_VERSION, QuantityOperation, QuantityRequest,
    QuantityResolution,
};
use norn_ir::{ActionQuantityOperation, RuntimeObject, RuntimeValue};

pub(crate) fn prepare_quantity_action<X>(
    call: &ActionCall<'_>,
    input: &RuntimeObject,
) -> Result<Option<(QuantityRequest, String, QuantityFenceMode)>, ActionRefusal<X>> {
    let Some(effect) = &call.action.quantity_effect else {
        return Ok(None);
    };
    let invalid = |field: &str| ActionRefusal::InvalidInput {
        field: field.to_owned(),
    };
    let text = |field: &str| -> Result<String, ActionRefusal<X>> {
        input
            .get(field)
            .and_then(RuntimeValue::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .ok_or_else(|| invalid(field))
    };
    let (balance_versions, fence_mode) = match effect.balance_versions_field.as_deref() {
        Some(field) => {
            let versions = input.get(field).ok_or_else(|| invalid(field))?;
            let decoded =
                norn_ir::runtime::decode(versions).map_err(|_decoding_error| invalid(field))?;
            (decoded, QuantityFenceMode::Explicit)
        }
        None => (Vec::new(), QuantityFenceMode::AutoResolve),
    };
    let bind =
        |parameters: &std::collections::BTreeMap<String, norn_ir::ActionQuantityParameter>| {
            parameters
                .iter()
                .map(|(id, binding)| {
                    Ok(LedgerParameterValue {
                        parameter_id: id.clone(),
                        scale: u8::try_from(binding.scale.0)
                            .map_err(|_range_error| invalid(&binding.field))?,
                        unscaled: text(&binding.field)?,
                    })
                })
                .collect::<Result<_, ActionRefusal<X>>>()
        };
    let operation = match &effect.operation {
        ActionQuantityOperation::Reserve {
            reservation_id_field,
            template_id,
            parameters,
            ttl_ms,
        } => QuantityOperation::Reserve {
            reservation_id: text(reservation_id_field)?,
            template_id: template_id.clone(),
            parameters: bind(parameters)?,
            expires_at: call
                .turn
                .now
                .as_millis()
                .checked_add(ttl_ms.0)
                .filter(|_| ttl_ms.0 > 0)
                .ok_or_else(|| invalid("quantityEffect.operation.ttlMs"))?,
        },
        ActionQuantityOperation::Post {
            posting_id_field,
            template_id,
            parameters,
        } => QuantityOperation::Post {
            posting_id: text(posting_id_field)?,
            template_id: template_id.clone(),
            parameters: bind(parameters)?,
        },
        ActionQuantityOperation::PostReservation {
            reservation_id_field,
            posting_id_field,
        } => QuantityOperation::PostReservation {
            reservation_id: text(reservation_id_field)?,
            posting_id: text(posting_id_field)?,
            resolution: QuantityResolution::All,
        },
    };
    let identity = norn_ir::canonical::canonical_json_of(&(
        "action.quantity/1",
        &call.action.action_id,
        &call.idempotency_key,
    ))
    .map_err(|_encoding_error| invalid("idempotencyKey"))?;
    let key = norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&identity);
    Ok(Some((
        QuantityRequest {
            version: QUANTITY_CELL_VERSION.into(),
            ledger_id: effect.ledger_id.clone(),
            balance_versions,
            operation,
        },
        key,
        fence_mode,
    )))
}
