use norn_ir::v2::presentation::Presentation;
use norn_ir::v2::ty::CoreType;
use serde_json::Value;

use super::{SLOT, Site, codes};

fn validate(ext: &Value, raw: &Value) -> Result<(), String> {
    let display: Presentation = serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
    let properties = ext
        .pointer("/object/properties")
        .and_then(Value::as_object)
        .ok_or("presentation requires an object with declared properties")?;
    let columns = properties
        .iter()
        .map(|(name, property)| {
            let raw_type = property
                .get("type")
                .ok_or_else(|| format!("{name} has no type"))?;
            let ty: CoreType =
                serde_json::from_value(raw_type.clone()).map_err(|e| e.to_string())?;
            Ok((name.as_str(), ty))
        })
        .collect::<Result<Vec<_>, String>>()?;
    display.validate(columns.iter().map(|(name, ty)| (*name, ty)))
}

pub(super) fn check(site: &mut Site<'_>, ext: &Value) {
    if let Some(raw) = ext.pointer("/object/presentation")
        && let Err(error) = validate(ext, raw)
    {
        site.push(
            codes::CORE_ADMIT,
            &format!("{SLOT}/object/presentation"),
            error,
        );
    }
}
