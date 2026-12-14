//! NB1–NB6: the pre-default bounds of the adapter's loads. A Parquet
//! batch is bounded by the file's real pages, not its footer's averages; a
//! declared field of an unreadable type refuses before anything decodes; a
//! file's field count is bounded alike for CSV and Parquet; staged parts
//! are written without dictionaries; and no chunk or held-set batch can
//! overflow a `Utf8` array's offsets.

use std::sync::Arc;

use datafusion::arrow::array::{ArrayRef, BinaryArray, StringArray, UInt64Array};
use datafusion::arrow::record_batch::RecordBatch;
use parquet::file::properties::WriterProperties;

use super::EXHAUSTED;
use super::columnar::{MAX_BATCH_BYTES, Sink};
use super::files::{Caps, MAX_FIELDS, Meter, read_source};
use super::laws::HeldRow;
use super::staging::held_slices;
use super::tests::{engine, source};
use norn_cell::analytics::FileFormat;

const ENCODING: &str = "bulk.unsupported_encoding";

pub(super) fn array_ref(array: impl datafusion::arrow::array::Array + 'static) -> ArrayRef {
    Arc::new(array)
}
pub(super) fn parquet(batch: &RecordBatch, properties: WriterProperties) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut w = parquet::arrow::ArrowWriter::try_new(&mut bytes, batch.schema(), Some(properties))
        .expect("writer");
    w.write(batch).expect("write");
    w.close().expect("close");
    bytes
}
pub(super) fn text_batch(values: &[String]) -> RecordBatch {
    let text = array_ref(StringArray::from_iter_values(values));
    RecordBatch::try_from_iter_with_nullable([("text", text, true)]).expect("text batch")
}

fn check_skewed_pages(offset: usize) {
    let (_dir, engine) = engine("32MB");
    let mut values: Vec<String> = (0..4_000_u32).map(|i| format!("t{i:08}")).collect();
    let large = (0..4).map(|at| format!("{at}{}", "g".repeat(3 << 20)));
    values.splice(offset..offset, large);
    let props = WriterProperties::builder()
        .set_dictionary_enabled(false)
        .set_write_batch_size(1)
        .set_data_page_row_count_limit(1)
        .build();
    let bytes = parquet(&text_batch(&values), props);
    let (path, request) = source(&engine, &bytes, FileFormat::Parquet);
    let loaded = engine.load(&request, &path).expect("a skewed load");
    assert_eq!((loaded.rows, loaded.rejected), (4_004, 0));
}

fn check_dictionary_bound(copies: usize) {
    let (_dir, engine) = engine("32MB");
    let values: Vec<String> = (0..4_u8)
        .flat_map(|at| std::iter::repeat_n(format!("{at}{}", "d".repeat(2 << 20)), copies))
        .collect();
    let props = WriterProperties::builder()
        .set_dictionary_enabled(true)
        .set_dictionary_page_size_limit(64 << 20)
        .build();
    let bytes = parquet(&text_batch(&values), props);
    let (path, request) = source(&engine, &bytes, FileFormat::Parquet);
    let refused = engine.load(&request, &path).expect_err("8 MiB dictionary");
    assert_eq!(refused.code, EXHAUSTED);
    assert!(refused.detail.contains("page"), "{refused:?}");
}

/// NB5: field bound matches for CSV and Parquet.
fn check_field_bound(fields: usize) {
    let (_dir, engine) = engine("64MB");
    let names: Vec<String> = std::iter::once("text".into())
        .chain((1..fields).map(|at| format!("f{at}")))
        .collect();
    let csv = format!("{}\n{}\n", names.join(","), vec!["v"; fields].join(",")).into_bytes();
    let columns = names
        .iter()
        .map(|name| (name, array_ref(StringArray::from_iter_values(["v"])), true));
    let batch = RecordBatch::try_from_iter_with_nullable(columns).expect("wide");
    let bytes = parquet(&batch, WriterProperties::builder().build());
    for (file, format) in [(csv, FileFormat::Csv), (bytes, FileFormat::Parquet)] {
        let (path, request) = source(&engine, &file, format);
        let answer = engine.load(&request, &path);
        if fields <= MAX_FIELDS {
            assert_eq!(answer.expect("at the bound").rows, 1, "{format:?}");
        } else {
            let refused = answer.expect_err("past the bound");
            assert_eq!(
                (refused.code.as_str(), refused.detail.as_str()),
                (ENCODING, "the file declares too much structure"),
                "{format:?}"
            );
        }
    }
}

fn check_missing_row_number(first: u64) {
    let dir = tempfile::tempdir().expect("dir");
    let rows = array_ref(UInt64Array::from(vec![Some(first), None]));
    let batch = RecordBatch::try_from_iter_with_nullable([(":row", rows, true)]).expect("batch");
    let schema = batch.schema();
    let typed = dir.path().join("typed.parquet");
    let mut part = Sink::staged(&typed, &schema).expect("part");
    part.write(&batch).expect("write");
    part.finish().expect("finish");
    let mut sink = Sink::create(&dir.path().join("data.parquet"), &schema).expect("sink");
    let meter = Meter::new(Caps::of(1 << 20));
    let refused = super::merge::trusted(&typed, &[], &meter, &mut |batch| sink.write_named(batch))
        .expect_err("a row without its number");
    assert_eq!(refused.detail, "a typed row without its number");
}

#[test]
fn load_bounds_survive_skew() {
    norn_testkit::assert_hegel(6, |tc| {
        use norn_testkit::hegel::generators as gs;
        check_skewed_pages(tc.draw(gs::integers::<usize>().min_value(1).max_value(3_999)));
        check_dictionary_bound(tc.draw(gs::integers::<usize>().min_value(8).max_value(11)));
        check_missing_row_number(tc.draw(gs::integers::<u64>().min_value(1).max_value(999)));
        check_held_slices(tc.draw(gs::integers::<usize>().min_value(34).max_value(48)));
        check_chunk_bound(tc.draw(gs::integers::<usize>().min_value(210).max_value(499)));
        check_field_bound(
            tc.draw(
                gs::integers::<usize>()
                    .min_value(MAX_FIELDS.saturating_sub(2))
                    .max_value(MAX_FIELDS.saturating_add(2)),
            ),
        );
        let pool = [
            Some(9_007_199_254_740_993_i128),
            Some(9_007_199_254_740_992),
            Some(-1),
            None,
        ];
        let values = std::array::from_fn(|_| tc.draw(gs::sampled_from(&pool[..])));
        let stamps = std::array::from_fn(|_| {
            tc.draw(gs::optional(gs::integers().min_value(-2).max_value(1)))
        });
        let mut ids = [4_u64, 3, 2, 1, 5];
        ids.rotate_left(tc.draw(gs::integers::<usize>().max_value(4)));
        check_scan_order(values, stamps, ids);
    });
}

#[test]
fn an_unreadable_field_type_refuses_before_any_batch_decodes() {
    norn_testkit::assert_hegel(6, |tc| {
        use datafusion::arrow::array::ListArray;
        use datafusion::arrow::datatypes::Int32Type;
        use norn_testkit::hegel::generators as gs;
        let generated = tc.draw(gs::integers::<i32>());
        let (_dir, engine) = engine("32MB");
        let encoding = parquet::basic::Encoding::DELTA_LENGTH_BYTE_ARRAY;
        let values =
            ListArray::from_iter_primitive::<Int32Type, _, _>([Some(vec![Some(generated)])]);
        let binary = BinaryArray::from_iter_values([b"ab".as_slice()]);
        for column in [array_ref(binary), array_ref(values)] {
            let batch = RecordBatch::try_from_iter_with_nullable([("text", column, true)])
                .expect("unreadable column");
            let properties = WriterProperties::builder()
                .set_column_encoding("text".into(), encoding)
                .set_dictionary_enabled(false)
                .build();
            let bytes = parquet(&batch, properties);
            let (path, request) = source(&engine, &bytes, FileFormat::Parquet);
            let refused = engine.load(&request, &path).expect_err("unreadable");
            assert_eq!(refused.code, ENCODING);
            assert_eq!(refused.detail, "text is of a type this load does not read");
        }
    });
}

#[test]
fn staged_parts_are_written_without_dictionaries() {
    norn_testkit::assert_hegel(6, |tc| {
        use norn_testkit::hegel::generators as gs;
        let generated = tc.draw(gs::integers::<usize>().min_value(4_096).max_value(8_191));
        let dir = tempfile::tempdir().expect("dir");
        let batch = text_batch(&vec!["r".repeat(generated); 256]);
        let schema = batch.schema();
        let mut uses_dictionary = Vec::new();
        for (name, staged) in [("staged.parquet", true), ("final.parquet", false)] {
            let path = dir.path().join(name);
            let mut sink = if staged {
                Sink::staged(&path, &schema)
            } else {
                Sink::create(&path, &schema)
            }
            .expect("sink");
            sink.write(&batch).expect("write");
            sink.finish().expect("finish");
            let file = std::fs::File::open(&path).expect("open");
            let reader =
                parquet::file::serialized_reader::SerializedFileReader::new(file).expect("r");
            let group = parquet::file::reader::FileReader::metadata(&reader).row_group(0);
            uses_dictionary.push(group.column(0).dictionary_page_offset().is_some());
            if staged {
                let bytes = group.total_byte_size();
                let avg = bytes.checked_div(group.num_rows()).unwrap_or(0);
                assert!(
                    avg >= i64::try_from(generated).expect("bounded width"),
                    "{avg}"
                );
            }
        }
        assert_eq!(uses_dictionary, vec![false, true]);
    });
}

fn held(row: u64, bytes: usize) -> HeldRow {
    HeldRow {
        row,
        reason: String::new(),
        rule: Some("r".into()),
        holds: true,
        values: vec![Some("v".repeat(bytes))],
    }
}

fn check_held_slices(width: usize) {
    let rows = [held(1, width), held(2, width), held(3, width), held(4, 99)];
    let slices = |input: &[HeldRow]| held_slices(input, 100);
    assert_eq!(slices(&rows).expect("slices"), [0..2, 2..3, 3..4]);
    assert_eq!(slices(&[]).expect("none"), [0..0; 0]);
    assert_eq!(slices(&[held(1, 100)]).expect_err("past").code, EXHAUSTED);
    assert_eq!(Caps::of(64 << 30).flush, MAX_BATCH_BYTES);
    assert_eq!(Caps::of(1 << 20).flush, 128 << 10);
}

fn check_chunk_bound(flush: usize) {
    let (_dir, engine) = engine("32MB");
    let mut csv = b"text\n".to_vec();
    for at in 0..64_u32 {
        csv.extend(format!("{at:02}{}\n", "c".repeat(98)).into_bytes());
    }
    let (path, request) = source(&engine, &csv, FileFormat::Csv);
    let caps = Caps {
        flush,
        ..Caps::of(1 << 20)
    };
    let mut rows = 0_usize;
    read_source(&request, &path, caps, &mut |chunk| {
        let texts = chunk.iter().flat_map(|r| r.texts.iter().flatten());
        assert!(texts.map(String::len).sum::<usize>() <= flush);
        rows = rows.saturating_add(chunk.len());
        Ok(())
    })
    .expect("read");
    assert_eq!(rows, 64, "every row is handed on");
}

/// Compare engine pins against explicit row order, including tied sort keys,
/// nullable decimals beyond binary64 precision and both sides of the epoch.
fn check_scan_order(values: [Option<i128>; 5], stamps: [Option<i64>; 5], ids: [u64; 5]) {
    use super::scan::col;
    use datafusion::arrow::array::{Decimal128Array, TimestampMicrosecondArray, UInt32Array};
    use datafusion::arrow::compute::{concat_batches, take_record_batch};
    use datafusion::common::ScalarValue;
    use datafusion::logical_expr::lit;
    let (_dir, engine) = engine("32MB");
    let adjacent = Some(9_007_199_254_740_992_i128);
    let amounts = Decimal128Array::from(values.to_vec());
    let amount = amounts.with_precision_and_scale(20, 4).expect("decimal");
    let time = TimestampMicrosecondArray::from(stamps.to_vec());
    let keys = UInt64Array::from(ids.to_vec());
    let batch = RecordBatch::try_from_iter_with_nullable([
        ("amount", array_ref(amount), true),
        ("stamp", array_ref(time), true),
        ("key", array_ref(keys), true),
    ])
    .expect("typed rows");
    let tenant = norn_cell::analytics::TenantId::of_scope("parity");
    engine
        .with(&tenant, |t| {
            let path = t.objects().join("parity.parquet");
            let writer = WriterProperties::builder().set_max_row_group_row_count(Some(2));
            std::fs::write(&path, parquet(&batch, writer.build())).expect("write rows");
            let threshold = lit(ScalarValue::Decimal128(adjacent, 20, 4));
            for (column, first, mode) in ["amount", "stamp"].into_iter().flat_map(|column| {
                [true, false]
                    .into_iter()
                    .flat_map(move |first| (0..4).map(move |mode| (column, first, mode)))
            }) {
                let filter = match mode {
                    0 => None,
                    1 => Some(col("amount").gt(threshold.clone())),
                    2 => Some(col("amount").eq(threshold.clone())),
                    _ => Some(col("amount").is_null()),
                };
                let mut model = values
                    .iter()
                    .zip(stamps)
                    .zip(ids)
                    .enumerate()
                    .filter(|(_, ((v, _), _))| match mode {
                        0 => true,
                        1 => **v > adjacent,
                        2 => **v == adjacent,
                        _ => v.is_none(),
                    })
                    .map(|(i, ((v, s), key))| {
                        let value = if column == "amount" {
                            *v
                        } else {
                            s.map(i128::from)
                        };
                        (
                            value.is_none() != first,
                            value,
                            key,
                            u32::try_from(i).expect("index"),
                        )
                    })
                    .collect::<Vec<_>>();
                model.sort();
                let indices = model.into_iter().map(|(_, _, _, i)| i).collect::<Vec<_>>();
                let plan = super::scan::Plan::Scan {
                    files: vec![path.clone()],
                    filter,
                    columns: None,
                    order: vec![(column.into(), first), ("key".into(), false)],
                };
                let batches = engine.collect(t, plan)?;
                for b in &batches {
                    assert_eq!(b.schema(), batch.schema());
                }
                let actual = concat_batches(&batch.schema(), &batches).expect("join batches");
                let expected =
                    take_record_batch(&batch, &UInt32Array::from(indices)).expect("expected order");
                assert_eq!(actual, expected);
            }
            Ok(())
        })
        .expect("scan");
    assert_eq!(engine.pool.reserved(), 0);
}
