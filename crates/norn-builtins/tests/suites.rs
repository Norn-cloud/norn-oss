use norn_ir::RuntimeValue;

#[test]
fn parks_detects_built_in_perform_commands() {
    let valid = RuntimeValue::from_json_text(
        r#"{"kind":"perform","function":"norn.action","functionVersion":"1"}"#,
    )
    .expect("valid json");
    assert!(norn_builtins::parks(&valid));
    assert!(!norn_builtins::parks(&RuntimeValue::Null));
}
