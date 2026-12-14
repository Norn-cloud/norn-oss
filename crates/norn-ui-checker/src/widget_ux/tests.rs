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
                .map_err(|error| format!("{error:?}"))?,
            "amount",
        )
        .map_err(|error| format!("{error:?}"))?;
        core_type_matches_schema(actual, literal, &schema, "amount")
    }

    #[test]
    fn decimal_mapping_matches_the_shared_decoder() {
        norn_testkit::assert_hegel(64, |tc| {
            use norn_testkit::hegel::generators as gs;
            let coefficient = tc.draw(gs::integers::<u32>().min_value(0).max_value(999_999));
            let fraction = tc.draw(gs::integers::<u8>().min_value(0).max_value(99));
            let text = format!("{coefficient}.{fraction:02}");
            let tx = CoreType::Text { max_bytes: 64 };
            let en = CoreType::Enum {
                values: BTreeSet::from([text.clone()]),
            };
            assert!(accepts(&tx, Some(&Literal::Text(text.clone()))).is_ok());
            assert!(accepts(&en, None).is_ok());
            let invalid = format!("{text}1");
            assert!(accepts(&tx, Some(&Literal::Text(invalid))).is_err());
        });
    }
}
