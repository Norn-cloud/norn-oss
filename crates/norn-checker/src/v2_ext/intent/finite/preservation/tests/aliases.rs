use super::super::{Writer, aliases::Targets};
use serde_json::json;

fn groups(modes: &[(&str, &str)], optional: Option<&str>) -> Result<Vec<Vec<String>>, String> {
    let bindings: Vec<_> = modes
        .iter()
        .map(|(name, mode)| json!({"name":name,"objectType":"demo.Entry","mode":mode}))
        .collect();
    let slice: Vec<_> = modes.iter().map(|(name,_)|json!({"name":name,"objectType":"demo.Entry","key":"triggerObject","optional":Some(*name)==optional})).collect();
    let writes: Vec<_> = modes
        .iter()
        .map(|(name, _)| json!({"binding":name,"objectType":"demo.Entry","property":name}))
        .collect();
    let extension =
        json!({"action":{"contract":{"bindings":bindings},"slice":slice,"writes":writes}});
    let writer = Writer {
        artifact: "demo.edit",
        extension: &extension,
        creates: false,
        updates: true,
    };
    Ok(Targets::load(
        "demo.Entry",
        &writer,
        extension.get("action").ok_or("missing action")?,
    )?
    .groups
    .into_iter()
    .map(|group| group.into_iter().map(|binding| binding.name).collect())
    .collect())
}

#[test]
fn only_live_pins_coalesce_around_consumed_rows() -> Result<(), String> {
    let modes = [
        ("a", "consume"),
        ("b", "pin"),
        ("c", "consume"),
        ("d", "pin"),
    ];
    let actual = groups(&modes, None)?;
    assert_eq!(
        actual,
        [vec!["a"], vec!["b"], vec!["c"], vec!["d"], vec!["b", "d"]]
    );
    assert!(groups(&modes, Some("c")).is_err());
    let mut reversed = modes;
    reversed.reverse();
    assert_eq!(
        groups(&reversed, None)?,
        [vec!["d"], vec!["c"], vec!["b"], vec!["d", "b"], vec!["a"]]
    );
    Ok(())
}
