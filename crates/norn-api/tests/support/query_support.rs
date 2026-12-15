#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    dead_code,
    missing_docs,
    reason = "shared synthetic query fixture"
)]
use std::collections::BTreeMap;

use norn_cell::{FactWriteRow, HostStore, Model};
use norn_ir::{Decimal, ObjectTypeDef, RuntimeValue as V};
use serde_json::json;

#[path = "../../../norn-cell/tests/support/governed.rs"]
pub(crate) mod governed;

pub(crate) const TYPE: &str = "demo.Conversion";
pub(crate) const WORLD: &str = "synthetic-k1";
pub(crate) const CLOCK: u64 = 1_792_972_800_000;

pub(crate) fn object_type() -> ObjectTypeDef {
    serde_json::from_value(json!({"name":TYPE,"properties":[
        {"id":"input","type":{"kind":"decimal","additivity":{"kind":"additive"},"scale":3,"unit":{"system":"ucum","code":"g"}}},
        {"id":"recovered","type":{"kind":"decimal","additivity":{"kind":"additive"},"scale":3,"unit":{"system":"ucum","code":"g"}}},
        {"id":"loss","type":{"kind":"decimal","additivity":{"kind":"additive"},"scale":3,"unit":{"system":"ucum","code":"g"}}},
        {"id":"occurred_at","type":{"kind":"timestamp","timezone":"utc"}},
        {"id":"metal","type":{"kind":"text"}}
    ]}))
    .expect("typed model")
}

pub(crate) fn fixture() -> (HostStore, (), ()) {
    let model = Model::from_definitions(&[object_type()], &[]).expect("model");
    (HostStore::open_in_memory(model).expect("cell"), (), ())
}

fn conversion_values(
    input: i64,
    recovered: i64,
    loss: i64,
    at: &str,
    metal: &str,
) -> Result<BTreeMap<String, V>, Box<dyn std::error::Error>> {
    let mass = |grams: i64| Decimal::parse(&format!("{grams}e-3")).map(V::from);
    Ok(BTreeMap::from([
        ("input".into(), mass(input)?),
        ("recovered".into(), mass(recovered)?),
        ("loss".into(), mass(loss)?),
        ("occurred_at".into(), V::from(at)),
        ("metal".into(), V::from(metal)),
    ]))
}

pub(crate) fn put(key: &str, input: i64, recovered: i64, at: &str, metal: &str) -> FactWriteRow {
    let loss = input.checked_sub(recovered).expect("bounded loss");
    FactWriteRow::Put {
        object_type: TYPE.into(),
        key: key.into(),
        values: conversion_values(input, recovered, loss, at, metal).expect("exact mass"),
    }
}

pub(crate) fn fixture_writes() -> Vec<FactWriteRow> {
    include_str!("../../../../fixtures/demo/scrap-yield-k1.csv")
        .lines()
        .skip(1)
        .map(|line| {
            let fields: Vec<_> = line.split(',').collect();
            put(
                fields[2],
                fields[4].parse().expect("input"),
                fields[5].parse().expect("recovered"),
                fields[8],
                fields[3],
            )
        })
        .collect()
}
