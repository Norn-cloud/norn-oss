#![forbid(unsafe_code)]

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ArtifactPin {
    pub artifact_id: Option<String>,
    pub version: Option<String>,
    pub digest: Option<String>,
}

#[must_use]
pub fn parks(payload: &norn_ir::RuntimeValue) -> bool {
    let text = |name: &str| payload.get(name).and_then(norn_ir::RuntimeValue::as_str);
    text("kind") == Some("perform")
        && matches!(
            text("function"),
            Some("norn.decision" | "norn.action" | "norn.question")
        )
        && text("functionVersion") == Some("1")
}
