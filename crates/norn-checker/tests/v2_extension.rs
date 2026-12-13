use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};

#[test]
fn marked_treasury_writes_require_a_reveal_grant() {
    crate::checker_fixture::hegel(256, |tc| {
        let roles = tc.draw(gs::vecs(gs::from_regex("[a-z]{1,10}")).max_size(4));

        let mut doc: Value = serde_json::from_str(include_str!("fixtures/v2/treasury.json"))
            .expect("property fixture");
        let cleared = !roles.is_empty();
        *doc.pointer_mut("/6/payload/rules/5/allOf/0/role/anyOf")
            .expect("reveal roles") = json!(roles);
        let artifacts: Vec<norn_ir::ArtifactEnvelope> =
            serde_json::from_value(doc).expect("property fixture");
        let diagnostics = norn_checker::v2_ext::check(&artifacts, &[]);
        assert_eq!(
            diagnostics.iter().any(|d| d.code.as_str() == "v2.ifc.flow"),
            !cleared
        );
    });
}
