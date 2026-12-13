use std::fmt::Write as _;

use norn_ir::Decimal;

use super::tests::{engine, source};
use exact_fixture::governed::GovernedCommit as _;
use norn_cell::analytics::{
    ColumnarFormat, EvaluateRequest, FileFormat, Source, bucket_value, lower, table_schema,
};

#[path = "../../../norn-cell/tests/query_support/mod.rs"]
#[allow(
    clippy::duplicate_mod,
    reason = "reuse the exact Cell fixture from the integration suites"
)]
mod exact_fixture;

#[test]
fn analytics_vortex_and_parquet_match_exact_cell_question_on_any_subset() {
    norn_testkit::assert_hegel(4, |tc| {
        use norn_testkit::hegel::generators as gs;
        let (mut cell, question, mut context) = exact_fixture::fixture();
        let mut batch = exact_fixture::load_batch();
        let kept = batch.writes.len();
        let mask = tc.draw(gs::vecs(gs::booleans()).min_size(kept).max_size(kept));
        let first = tc.draw(gs::integers::<usize>().max_value(kept.saturating_sub(1)));
        let mut keep = mask.iter().enumerate().map(|(at, &m)| m || at == first);
        batch.writes.retain(|_| keep.next().unwrap_or(true));
        batch.world = norn_cell::MAIN_WORLD.to_owned();
        context.world = norn_cell::MAIN_WORLD.to_owned();
        cell.commit(&batch).expect("commit");
        let exact = cell
            .evaluate_question(&question, context, |_| Ok(true))
            .expect("exact Cell");
        assert_eq!(exact.engine, norn_cell::compute::Engine::Cell);
        let columns = ["input", "recovered", "loss", "occurred_at", "metal"];
        let mut csv = format!("{}\n", columns.join(","));
        for write in &batch.writes {
            let norn_cell::FactWriteRow::Put { values, .. } = write else {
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
            let actual = engine.evaluate(&question).expect("analytics answer");
            let rows: Vec<_> = exact
                .rows
                .values()
                .filter(|r| !r.members.is_empty())
                .collect();
            let buckets: Vec<_> = actual.buckets.iter().filter(|b| b.count > 0).collect();
            assert_eq!(buckets.len(), rows.len());
            for bucket in buckets {
                let group = bucket_value(&bucket.group).expect("bucket key");
                let row = rows.iter().find(|r| r.bucket == group).expect("row");
                let totals: Vec<_> = bucket
                    .totals
                    .iter()
                    .map(|t| Decimal::parse(&format!("{t}e-6")).expect("coef"))
                    .collect();
                assert_eq!(totals, row.totals);
                assert_eq!(usize::try_from(bucket.count).expect("n"), row.members.len());
            }
            assert_eq!(engine.evaluate(&question).expect("warm answer"), actual);
        }
    });
}
