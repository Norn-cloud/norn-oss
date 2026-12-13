//! Unit tests for typed Widget UX checking.

#[cfg(test)]
mod decimal_wire_tests {
    use std::collections::BTreeSet;

    use norn_expr::schema::Schema;
    use norn_ir::v2::core::Literal;
    use norn_ir::v2::ty::CoreType;

    use crate::ui_core::core_type_matches_schema;

    fn accepts(actual: &CoreType, literal: Option<&Literal>) -> Result<(), String> {
        let schema = Schema::parse_action(
            &serde_json::from_str(r#"{"type":"number","nornType":{"kind":"decimal","scale":2}}"#)
                .map_err(|e| format!("{e:?}"))?,
            "amount",
        )
        .map_err(|e| format!("{e:?}"))?;
        core_type_matches_schema(actual, literal, &schema, "amount")
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(64))]
        #[test]
        fn decimal_mapping_matches_the_shared_decoder(coefficient in 0_u32..1_000_000, fraction in 0_u8..100) {
            let (tx, text) = (CoreType::Text { max_bytes: 64 }, format!("{coefficient}.{fraction:02}"));
            let en = CoreType::Enum { values: BTreeSet::from([text.clone()]) };
            proptest::prop_assert!(accepts(&tx, Some(&Literal::Text(text.clone()))).is_ok() && accepts(&en, None).is_ok());
            let extra = format!("{text}1");
            proptest::prop_assert!(accepts(&tx, Some(&Literal::Text(extra))).is_err());
        }
    }
}
