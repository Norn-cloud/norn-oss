use serde_json::{Value, json};
proptest::proptest! {

    #[test]
    fn marked_treasury_writes_require_clearance(
        roles in proptest::collection::vec("[a-z]{1,10}",0..5),
        grant in proptest::bool::ANY,
    ) {
        let mut doc: Value = serde_json::from_str(include_str!("fixtures/v2/treasury.json"))
            .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        let mut roles = roles;
        if grant {
            roles.push("supervisor".into());
        }
        let cleared = roles.iter().any(|r| r == "supervisor");
        *doc.pointer_mut("/6/payload/rules/5/allOf/0/role/anyOf")
            .ok_or_else(|| proptest::test_runner::TestCaseError::fail("reveal roles"))? = json!(roles);
        let artifacts: Vec<norn_ir::ArtifactEnvelope> = serde_json::from_value(doc)
            .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        let diagnostics = norn_checker::v2_ext::check(&artifacts, &[]);
        assert_eq!(
            diagnostics.iter().any(|d| d.code.as_str() == "v2.ifc.flow"),
            !cleared
        );
    }
}
