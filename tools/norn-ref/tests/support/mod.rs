use serde_json::{Value, json};

pub fn int() -> Value {
    json!({"kind":"int","lo":i64::MIN,"hi":i64::MAX})
}

pub fn dec(scale: u8) -> Value {
    json!({"kind":"decimal","scale":scale,"lo":"-1000000000000","hi":"1000000000000"})
}

pub fn bind(id: u32, ty: &Value, op: Value) -> Value {
    json!({"id":id,"ty":ty,"op":op})
}

pub fn constant(id: u32, ty: &Value, kind: &str, value: Value) -> Value {
    bind(
        id,
        ty,
        json!({"kind":"const","value":{"kind":kind,"value":value}}),
    )
        id,
        ty,
        json!({"kind":"const","value":{"kind":kind,"value":value}}),
    )
}

pub fn program(lets: &[Value], result: u32) -> Value {
    json!({"params":[],"body":{"lets":lets,"result":result}})
}
