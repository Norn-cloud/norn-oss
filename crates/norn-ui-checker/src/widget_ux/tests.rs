//! Unit tests for typed Widget UX checking.

#[cfg(test)]
mod decimal_wire_tests {
    use norn_expr::InferredType;
    use norn_expr::schema::Schema;

    use super::super::types::inferred_matches_schema;

    fn accepts(inferred: &InferredType) -> Result<(), String> {
        let schema = Schema::parse_action(
            &serde_json::from_str(r#"{"type":"number","nornType":{"kind":"decimal","scale":2}}"#)
                .map_err(|error| format!("{error:?}"))?,
            "amount",
        )
        .map_err(|error| format!("{error:?}"))?;
        inferred_matches_schema(inferred, &schema, None, &mut |_, _| false, "amount")
    }

    #[test]
    fn decimal_mapping_matches_the_shared_decoder() {
        norn_testkit::assert_hegel(64, |tc| {
            use norn_testkit::hegel::generators as gs;
            let coefficient = tc.draw(gs::integers::<u32>().min_value(0).max_value(999_999));
            let fraction = tc.draw(gs::integers::<u8>().min_value(0).max_value(99));

            let text = format!("{coefficient}.{fraction:02}");
            assert!(accepts(&InferredType::Const(text.clone())).is_ok());
            assert!(accepts(&InferredType::Enum(vec![text.clone()])).is_ok());
            let invalid = format!("{text}1");
            assert!(accepts(&InferredType::Const(invalid)).is_err());
        });
    }
}
