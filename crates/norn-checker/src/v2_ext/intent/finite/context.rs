use norn_core::{Date, Value as Cell};
use norn_ir::v2::ingress::{ACTOR_ID, ACTOR_ID_TYPE, TODAY};
use norn_ir::v2::ty::CoreType;
use serde_json::Value;

use super::{Result, Shape};

fn sample_day(action: &Value) -> Result<Date> {
    let zone = match action.get("timezone") {
        None | Some(Value::Null) => "UTC",
        Some(Value::String(zone)) => zone,
        Some(_) => return Err("unsupported action timezone".into()),
    };
    let noon = norn_ir::calendar::days_from_civil(2026, 1, 1)
        .and_then(|d| d.checked_mul(86_400_000))
        .and_then(|ms| ms.checked_add(43_200_000))
        .ok_or("invalid sample turn")?;
    let date =
        norn_core::temporal::naming_series_date_at(noon, zone).map_err(|why| why.to_string())?;
    Date::new(date.year, date.month, date.day).ok_or_else(|| "invalid sample date".to_owned())
}

pub(super) fn bind(action: &Value, inputs: &mut Shape) -> Result<Option<Date>> {
    let sampled = sample_day(action)?;
    let Some(raw) = action.get("systemParams") else {
        return Ok(None);
    };
    let system: Shape = serde_json::from_value(raw.clone()).map_err(|why| why.to_string())?;
    let mut day = None;
    for (name, ty) in system {
        match name.as_str() {
            ACTOR_ID if ty == ACTOR_ID_TYPE => {}
            TODAY if ty == CoreType::Date => day = Some(sampled),
            _ => return Err(format!("unsupported system parameter {name}")),
        }
        if inputs.contains_key(&name) {
            return Err(format!("repeated system parameter {name}"));
        }
        inputs.insert(name, ty);
    }
    Ok(day)
}

pub(super) fn sample_allowed(key: &str, cell: &Cell) -> bool {
    key != ACTOR_ID
        || matches!(cell,Cell::Text(name) if !name.is_empty() && name.bytes().all(|c|c.is_ascii_alphanumeric() || matches!(c,b'-'|b'_')))
}

#[cfg(test)]
mod tests {
    use super::{
        ACTOR_ID, ACTOR_ID_TYPE, Cell, CoreType, Date, Result, Shape, TODAY, bind, sample_allowed,
    };
    use norn_ir::v2::ingress::NOW;
    use serde_json::json;

    #[test]
    fn only_host_bound_values_can_witness_a_writer() -> Result<()> {
        let mut inputs = Shape::new();
        let action = json!({"systemParams":{ACTOR_ID:ACTOR_ID_TYPE,TODAY:CoreType::Date}});
        assert_eq!(bind(&action, &mut inputs)?, Date::new(2026, 1, 1));
        assert_eq!(inputs.get(ACTOR_ID), Some(&ACTOR_ID_TYPE));
        assert_eq!(inputs.get(TODAY), Some(&CoreType::Date));
        assert!(bind(&action, &mut inputs).is_err());
        assert!(!sample_allowed(ACTOR_ID, &Cell::Text(String::new())));
        assert!(sample_allowed(ACTOR_ID, &Cell::Text("clerk-1".into())));
        assert!(sample_allowed("title", &Cell::Text(String::new())));
        Ok(())
    }

    #[test]
    fn timezone_follows_the_common_turn_and_invalid_context_stays_open() -> Result<()> {
        let east = json!({"timezone":"Pacific/Kiritimati","systemParams":{TODAY:CoreType::Date}});
        assert_eq!(bind(&east, &mut Shape::new())?, Date::new(2026, 1, 2));
        for action in [
            json!({"timezone":"Bad/Timezone","systemParams":{TODAY:CoreType::Date}}),
            json!({"timezone":"Bad/Timezone","systemParams":{ACTOR_ID:ACTOR_ID_TYPE}}),
            json!({"timezone":"Bad/Timezone"}),
            json!({"timezone":true}),
            json!({"systemParams":{ACTOR_ID:CoreType::Text{max_bytes:1}}}),
            json!({"systemParams":{TODAY:CoreType::Bool}}),
            json!({"systemParams":{NOW:CoreType::Instant}}),
            json!({"systemParams":{"__norn_unused":CoreType::Bool}}),
            json!({"systemParams":{"title":ACTOR_ID_TYPE}}),
            json!({"inputSchema":{ACTOR_ID:ACTOR_ID_TYPE}}),
        ] {
            let result = super::super::input_shape(&action)
                .and_then(|mut inputs| bind(&action, &mut inputs));
            assert!(result.is_err(), "{action}");
        }
        Ok(())
    }
}
