use serde_json::Value;
use sha2::{Digest as _, Sha256};

pub(super) fn image(original: &str) -> Result<Value, String> {
    let digest = |text: &str| format!("{:x}", Sha256::digest(text.as_bytes()));
    let data: Value = serde_json::from_str(include_str!("../fixtures/engine-control.json"))
        .map_err(|e| e.to_string())?;
    let pin = data
        .get("pins")
        .and_then(|pins| pins.get(digest(original)))
        .and_then(Value::as_str)
        .ok_or("unknown storage capture")?;
    let mut typed = original.to_owned();
    for (old, new) in data
        .get("edits")
        .and_then(Value::as_object)
        .ok_or("missing storage edits")?
    {
        typed = typed.replace(old.as_str(), new.as_str().ok_or("invalid storage edit")?);
    }
    if digest(&typed) != pin {
        return Err("wrong storage control digest".into());
    }
    serde_json::from_str(&typed).map_err(|e| e.to_string())
}
