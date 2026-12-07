use std::fmt::Write as _;
use std::time::Instant;

use norn_ir::Decimal;

use super::super::{
    ColumnarFormat, EvaluateRequest, FileFormat, Source, bucket_value, lower, table_schema,
};
use super::tests::{engine, source};
use crate::test_door::TestCommit as _;

#[path = "../../../tests/query_support/mod.rs"]
#[allow(
    clippy::duplicate_mod,
    reason = "reuse the exact Cell fixture from the integration suites"
)]
mod exact_fixture;

#[test]
#[allow(clippy::print_stdout, reason = "report the benchmark with --nocapture")]
fn analytics_vortex_and_parquet_match_exact_cell_question() {
    let (mut cell, question, context) = exact_fixture::fixture();
    let batch = exact_fixture::load_batch();
    cell.commit(&batch).expect("commit");
    let exact = cell
        .evaluate_question(&question, context, |_| Ok(true))
        .expect("exact Cell");
    assert_eq!(exact.engine, crate::compute::Engine::Cell);
    assert!(!exact.rows.is_empty());

    let columns = ["input", "recovered", "loss", "occurred_at", "metal"];
    let mut csv = format!("{}\n", columns.join(","));
    for write in &batch.writes {
        let crate::FactWriteRow::Put { values, .. } = write else {
            unreachable!("fixture puts")
        };
        let row = columns.map(|name| {
            let value = &values[name];
            value.as_str().map_or_else(
                || value.as_decimal().expect("decimal field").canonical(),
                str::to_owned,
            )
        });
        writeln!(csv, "{}", row.join(",")).expect("CSV");
    }
    let (_dir, engine) = engine("128MB");
    let (file, mut request) = source(&engine, csv.as_bytes(), FileFormat::Csv);
    request.table = table_schema(exact_fixture::TYPE, question.properties()).expect("table");
    let question = EvaluateRequest {
        tenant: request.tenant.clone(),
        source: Source::Dataset {
            table: request.table.name.clone(),
            load: request.load.clone(),
        },
        query: lower(&question).expect("lowered question"),
        inline_members: 0,
        model_pin: String::new(),
    };
    for format in [ColumnarFormat::Parquet, ColumnarFormat::Vortex] {
        engine
            .load_with_format(&request, &file, format)
            .expect("load");
        let read = || engine.evaluate(&question).expect("analytics answer");
        let start = Instant::now();
        let actual = read();
        let first = start.elapsed();
        assert_eq!(actual.buckets.len(), exact.rows.len());
        for bucket in &actual.buckets {
            let group = bucket_value(&bucket.group).expect("bucket key");
            let row = exact
                .rows
                .values()
                .find(|row| row.bucket == group)
                .expect("exact bucket");
            let totals = bucket
                .totals
                .iter()
                .map(|term| Decimal::parse(&format!("{term}e-6")).expect("exact coefficient"))
                .collect::<Vec<_>>();
            assert_eq!(totals, row.totals);
            assert_eq!(
                usize::try_from(bucket.count).expect("count"),
                row.members.len()
            );
        }
        let start = Instant::now();
        assert_eq!(read(), actual);
        let warm = start.elapsed();
        let bytes = engine
            .with(&request.tenant, |tenant| {
                let (_, files) =
                    super::dataset::open_files(tenant, &request.table.name, &request.load)?;
                Ok(super::file_digest(&files.data).expect("stored data file").1)
            })
            .expect("data file");
        println!(
            "{format}: {bytes} B / {} input B, first {first:?}, warm {warm:?}",
            csv.len()
        );
    }
}
