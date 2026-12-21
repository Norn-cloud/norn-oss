use norn_core::{Date, Value as Cell};
use norn_ir::DecimalLiteral;
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};

use super::{Analysis, MAX_SAMPLES, Row, Shape, sample_shape};

fn opt(inner: CoreType) -> CoreType {
    CoreType::Option {
        inner: Box::new(inner),
    }
}

fn text(max_bytes: u32) -> CoreType {
    CoreType::Text { max_bytes }
}

fn int_range(lo: i64, hi: i64) -> CoreType {
    CoreType::Int(IntRange { lo, hi })
}

fn dec(scale: u8, lo: &str, hi: &str) -> CoreType {
    CoreType::Decimal(Box::new(DecimalTy {
        scale,
        lo: DecimalLiteral(lo.to_owned()),
        hi: DecimalLiteral(hi.to_owned()),
        rounding: None,
    }))
}

fn enum_ty(values: &[&str]) -> CoreType {
    CoreType::Enum {
        values: values.iter().map(|&value| value.to_owned()).collect(),
    }
}

fn all_unique(rows: &[Row]) -> bool {
    rows.iter().enumerate().all(|(idx, row)| {
        rows.iter()
            .skip(idx.saturating_add(1))
            .all(|other| other != row)
    })
}

fn diff_count(base: &Row, row: &Row) -> usize {
    base.iter()
        .filter(|(key, val)| row.get(*key) != Some(*val))
        .count()
}

fn has_one_field_variation(rows: &[Row], base: &Row, field: &str) -> bool {
    rows.iter().any(|row| {
        row.get(field) != base.get(field)
            && base
                .iter()
                .filter(|(key, _)| key.as_str() != field)
                .all(|(key, val)| row.get(key) == Some(val))
    })
}

fn is_some_cell(cell: Option<&Cell>) -> bool {
    matches!(cell, Some(Cell::Some(_)))
}

fn is_none_cell(cell: Option<&Cell>) -> bool {
    matches!(cell, Some(Cell::None))
}

#[test]
fn mutually_exclusive_options_with_currency_and_extra_fields() -> Analysis<()> {
    let hint_date = Date::new(2025, 6, 15).ok_or("invalid date")?;
    let shape = Shape::from([
        ("amount".to_owned(), dec(2, "0.00", "1000.00")),
        ("currency".to_owned(), opt(CoreType::Currency)),
        ("effective_date".to_owned(), CoreType::Date),
        ("flag".to_owned(), CoreType::Bool),
        ("label".to_owned(), text(32)),
        ("qty".to_owned(), int_range(0, 100)),
        ("unit".to_owned(), opt(text(16))),
    ]);
    let hints = vec![Cell::Text("USD".to_owned()), Cell::Date(hint_date)];
    let rows = sample_shape(&shape, &hints)?;
    let again = sample_shape(&shape, &hints)?;
    assert_eq!(rows, again);
    assert!(rows.len() <= MAX_SAMPLES);
    assert!(all_unique(&rows));

    let base = rows.first().ok_or("missing base row")?;
    for key in shape.keys() {
        assert!(has_one_field_variation(&rows, base, key));
    }
    assert!(rows.iter().filter(|row| diff_count(base, row) > 1).count() >= 3);
    assert!(
        rows.iter()
            .any(|row| is_some_cell(row.get("unit")) && is_none_cell(row.get("currency")))
    );
    assert!(
        rows.iter()
            .any(|row| is_none_cell(row.get("unit")) && is_some_cell(row.get("currency")))
    );
    assert!(rows.iter().any(|row| {
        is_some_cell(row.get("unit"))
            && is_none_cell(row.get("currency"))
            && row.get("qty") != Some(&Cell::Int(0))
    }));
    assert!(rows.iter().any(|row| {
        is_none_cell(row.get("unit"))
            && is_some_cell(row.get("currency"))
            && row.get("qty") != Some(&Cell::Int(0))
    }));
    assert!(
        rows.iter()
            .any(|row| row.get("effective_date") == Some(&Cell::Date(hint_date)))
    );
    assert!(rows.iter().any(
        |row| row.get("currency") == Some(&Cell::Some(Box::new(Cell::Text("USD".to_owned()))))
    ));
    Ok(())
}

#[test]
fn wide_shapes_preserve_one_field_variations_and_diagonals() -> Analysis<()> {
    let mut medium = Shape::from([
        ("f00".to_owned(), CoreType::Bool),
        ("f01".to_owned(), int_range(0, 10)),
        ("f02".to_owned(), text(16)),
        ("f03".to_owned(), CoreType::Date),
        ("f04".to_owned(), enum_ty(&["alpha", "beta", "gamma"])),
        ("f05".to_owned(), CoreType::Currency),
        ("f06".to_owned(), dec(2, "0.00", "50.00")),
        ("f07".to_owned(), CoreType::Bool),
        ("f08".to_owned(), int_range(-5, 5)),
        ("f09".to_owned(), text(8)),
        ("f10".to_owned(), enum_ty(&["left", "right"])),
        ("f11".to_owned(), CoreType::Date),
        ("opt_a".to_owned(), opt(text(16))),
        ("opt_b".to_owned(), opt(CoreType::Currency)),
        ("opt_c".to_owned(), opt(int_range(0, 10))),
        ("opt_d".to_owned(), opt(CoreType::Bool)),
    ]);
    let rows = sample_shape(&medium, &[])?;
    assert_eq!(rows, sample_shape(&medium, &[])?);
    assert!(rows.len() <= MAX_SAMPLES);
    assert!(all_unique(&rows));
    let base = rows.first().ok_or("missing base row")?;
    for key in medium.keys() {
        assert!(has_one_field_variation(&rows, base, key));
    }
    assert!(rows.iter().filter(|row| diff_count(base, row) > 1).count() >= 3);
    assert!(rows.iter().any(|row| {
        is_some_cell(row.get("opt_a"))
            && is_none_cell(row.get("opt_b"))
            && is_none_cell(row.get("opt_c"))
            && is_none_cell(row.get("opt_d"))
    }));
    assert!(rows.iter().any(|row| {
        is_none_cell(row.get("opt_a"))
            && is_some_cell(row.get("opt_b"))
            && is_none_cell(row.get("opt_c"))
            && is_none_cell(row.get("opt_d"))
    }));

    medium.clear();
    for idx in 0_u8..26 {
        let ty = if idx == 0 {
            CoreType::Currency
        } else {
            match idx.checked_rem(3) {
                Some(0) => int_range(0, 10),
                Some(1) => CoreType::Bool,
                Some(_) | None => text(8),
            }
        };
        medium.insert(format!("f{idx:02}"), ty);
    }
    medium.insert("z_opt_a".to_owned(), opt(text(16)));
    medium.insert("z_opt_b".to_owned(), opt(CoreType::Currency));
    let wide = sample_shape(&medium, &[])?;
    assert_eq!(wide, sample_shape(&medium, &[])?);
    assert!(wide.len() <= MAX_SAMPLES);
    assert!(all_unique(&wide));
    let wide_base = wide.first().ok_or("missing wide base row")?;
    for key in medium.keys() {
        assert!(has_one_field_variation(&wide, wide_base, key));
    }
    assert!(
        wide.iter()
            .filter(|row| diff_count(wide_base, row) > 1)
            .count()
            >= 3
    );
    assert!(
        wide.iter()
            .any(|row| is_some_cell(row.get("z_opt_a")) && is_none_cell(row.get("z_opt_b")))
    );
    assert!(
        wide.iter()
            .any(|row| is_none_cell(row.get("z_opt_a")) && is_some_cell(row.get("z_opt_b")))
    );
    Ok(())
}

#[test]
fn small_and_single_field_shapes_preserve_coverage() -> Analysis<()> {
    assert_eq!(sample_shape(&Shape::new(), &[])?, vec![Row::new()]);

    let single_currency = Shape::from([("currency".to_owned(), CoreType::Currency)]);
    let currency_rows = sample_shape(&single_currency, &[])?;
    assert_eq!(currency_rows.len(), MAX_SAMPLES);
    assert!(all_unique(&currency_rows));

    let single_bool = Shape::from([("flag".to_owned(), CoreType::Bool)]);
    let bool_rows = sample_shape(&single_bool, &[])?;
    assert_eq!(bool_rows.len(), 2);
    assert!(all_unique(&bool_rows));

    let two_fields = Shape::from([
        ("flag".to_owned(), CoreType::Bool),
        ("label".to_owned(), text(8)),
    ]);
    let two_rows = sample_shape(&two_fields, &[])?;
    assert_eq!(two_rows.len(), 6);
    assert!(all_unique(&two_rows));

    let three_fields = Shape::from([
        ("a".to_owned(), CoreType::Bool),
        ("b".to_owned(), CoreType::Bool),
        ("c".to_owned(), opt(CoreType::Bool)),
    ]);
    let three_rows = sample_shape(&three_fields, &[])?;
    assert_eq!(three_rows.len(), 12);
    assert!(all_unique(&three_rows));

    let const_and_var = Shape::from([
        ("fixed".to_owned(), enum_ty(&["only"])),
        ("step".to_owned(), int_range(0, 2)),
    ]);
    let const_rows = sample_shape(&const_and_var, &[])?;
    assert_eq!(const_rows.len(), 3);
    assert!(all_unique(&const_rows));
    Ok(())
}

#[test]
fn blank_sentinels_remain_available_without_crowding_out_usable_keys() -> Analysis<()> {
    let shape = Shape::from([("key".to_owned(), text(16))]);
    let empty = Cell::Text(String::new());
    let space = Cell::Text(" ".to_owned());
    let usable = Cell::Text("typed".to_owned());
    let rows = sample_shape(&shape, &[empty.clone(), space.clone(), usable.clone()])?;
    assert_eq!(rows.first().and_then(|row| row.get("key")), Some(&usable));
    for expected in [empty, space] {
        assert!(rows.iter().any(|row| row.get("key") == Some(&expected)));
    }
    Ok(())
}

#[test]
fn prior_literals_including_dates_and_determinism() -> Analysis<()> {
    let hint_date = Date::new(2025, 3, 10).ok_or("invalid date")?;
    let shape = Shape::from([
        ("currency".to_owned(), opt(CoreType::Currency)),
        ("due".to_owned(), CoreType::Date),
        ("kind".to_owned(), enum_ty(&["alpha", "beta", "gamma"])),
        ("note".to_owned(), text(16)),
    ]);
    let hints = vec![
        Cell::Date(hint_date),
        Cell::Text("gamma".to_owned()),
        Cell::Text("EUR".to_owned()),
    ];
    let rows = sample_shape(&shape, &hints)?;
    assert_eq!(rows, sample_shape(&shape, &hints)?);
    assert!(rows.len() <= MAX_SAMPLES);
    assert!(all_unique(&rows));
    let base = rows.first().ok_or("missing base row")?;
    assert_eq!(base.get("due"), Some(&Cell::Date(hint_date)));
    assert_eq!(base.get("kind"), Some(&Cell::Text("gamma".to_owned())));
    assert_eq!(base.get("currency"), Some(&Cell::None));
    assert!(rows.iter().any(|row| {
        row.get("currency") == Some(&Cell::Some(Box::new(Cell::Text("EUR".to_owned()))))
    }));
    Ok(())
}
