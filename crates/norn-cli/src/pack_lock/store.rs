use super::fsx::Root;
use norn_pack_lock::Project as _;
use serde_json::Value;
use std::path::Path;

pub(super) fn project_root(project: &Path) -> Result<Root, String> {
    let root = Root::open(project)?;
    if root.read("norn.json")?.is_none() {
        return Err(format!(
            "{} holds no norn.json; run pack commands from a Norn project or use norn add <pack> --init <name> --org <org> --env <env> in an empty directory",
            root.path().display()
        ));
    }
    Ok(root)
}

pub(super) fn render_lock(document: &Value) -> String {
    let mut text = serde_json::to_string_pretty(document).unwrap_or_default();
    text.push('\n');
    text
}
