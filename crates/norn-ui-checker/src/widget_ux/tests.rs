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

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(64))]
        #[test]
        fn decimal_mapping_matches_the_shared_decoder(coefficient in 0_u32..1_000_000, fraction in 0_u8..100) {
            let text = format!("{coefficient}.{fraction:02}");
            proptest::prop_assert!(accepts(&InferredType::Const(text.clone())).is_ok());
            proptest::prop_assert!(accepts(&InferredType::Enum(vec![text.clone()])).is_ok());
            let invalid = format!("{text}1");
            proptest::prop_assert!(accepts(&InferredType::Const(invalid)).is_err());
        }
    }
}
