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

fn array_ref(array: impl datafusion::arrow::array::Array + 'static) -> ArrayRef {
    Arc::new(array)
}
fn binary_column() -> ArrayRef {
    array_ref(BinaryArray::from_iter_values([b"ab".as_slice()]))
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

/// NB1: skewed row group loads in page-sized batches.
fn a_skewed_row_group_loads_in_batches_its_pages_allow() {
    let (_dir, engine) = engine("32MB");
    let mut values: Vec<String> = (0..4_000_u32).map(|i| format!("t{i:08}")).collect();
    for at in 0..4_usize {
        values.insert(
            2_000_usize.saturating_add(at),
            format!("{at}{}", "g".repeat(3 << 20)),
        );
    }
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

/// NB1: huge dictionary page refuses before decoding.
fn a_huge_dictionary_page_refuses_before_it_decodes() {
    let (_dir, engine) = engine("32MB");
    let values: Vec<String> = (0..4_u8)
        .flat_map(|at| std::iter::repeat_n(format!("{at}{}", "d".repeat(2 << 20)), 8))
        .collect();
    let props = WriterProperties::builder()
        .set_dictionary_enabled(true)
        .set_dictionary_page_size_limit(64 << 20)
        .build();
    let bytes = parquet(&text_batch(&values), props);
    let (path, request) = source(&engine, &bytes, FileFormat::Parquet);
    let refused = engine
        .load(&request, &path)
        .expect_err("an 8 MiB dictionary");
    assert!(
        refused.code == EXHAUSTED && refused.detail.contains("page"),
        "{refused:?}"
    );
}

/// NB4: unreadable field types refuse before decoding.
#[test]
fn an_unreadable_field_type_refuses_before_any_batch_decodes() {
    use datafusion::arrow::array::ListArray;
    use datafusion::arrow::datatypes::Int32Type;
    let (_dir, engine) = engine("32MB");
    let properties = || {
        WriterProperties::builder()
            .set_column_encoding(
                "text".into(),
                parquet::basic::Encoding::DELTA_LENGTH_BYTE_ARRAY,
            )
            .set_dictionary_enabled(false)
            .build()
    };
    let values = ListArray::from_iter_primitive::<Int32Type, _, _>([Some(vec![Some(1)])]);
    for column in [binary_column(), array_ref(values)] {
        let batch = RecordBatch::try_from_iter_with_nullable([("text", column, true)])
            .expect("unreadable column");
        let bytes = parquet(&batch, properties());
        let (path, request) = source(&engine, &bytes, FileFormat::Parquet);
        let refused = engine
            .load(&request, &path)
            .expect_err("an unreadable type");
        assert_eq!(
            (refused.code.as_str(), refused.detail.as_str()),
            (ENCODING, "text is of a type this load does not read")
        );
    }
}

/// NB5: field bound matches for CSV and Parquet.
#[test]
fn the_field_bound_is_the_same_for_csv_and_parquet() {
    let (_dir, engine) = engine("64MB");
    for fields in [MAX_FIELDS, MAX_FIELDS.saturating_add(1)] {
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
            if fields == MAX_FIELDS {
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
}

/// NB6: a typed row without `:row` refuses the trusted pass.
fn a_typed_row_without_its_number_refuses_the_trusted_pass() {
    let dir = tempfile::tempdir().expect("dir");
    let rows = array_ref(UInt64Array::from(vec![Some(1), None]));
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

/// NB2: staged parts omit dictionaries; final files keep them.
#[test]
fn staged_parts_are_written_without_dictionaries() {
    let dir = tempfile::tempdir().expect("dir");
    let batch = text_batch(&vec!["r".repeat(4096); 256]);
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
        let reader = parquet::file::serialized_reader::SerializedFileReader::new(file).expect("r");
        let group = parquet::file::reader::FileReader::metadata(&reader).row_group(0);
        uses_dictionary.push(group.column(0).dictionary_page_offset().is_some());
        if staged {
            let avg = group
                .total_byte_size()
                .checked_div(group.num_rows())
                .unwrap_or(0);
            assert!(avg >= 4096, "{avg}");
        }
    }
    assert_eq!(uses_dictionary, vec![false, true]);
}

fn held(row: u64, bytes: usize) -> HeldRow {
    let values = vec![Some("v".repeat(bytes))];
    HeldRow {
        row,
        reason: String::new(),
        rule: Some("r".into()),
        holds: true,
        values,
    }
}

/// NB3: held slices and flush cap stay within batch bound.
fn held_rows_and_chunks_stay_within_the_batch_bound() {
    let rows = [held(1, 40), held(2, 40), held(3, 40), held(4, 99)];
    assert_eq!(
        held_slices(&rows, 100).expect("slices"),
        vec![0..2, 2..3, 3..4]
    );
    assert_eq!(held_slices(&[], 100).expect("none").len(), 0);
    assert_eq!(
        held_slices(&[held(1, 100)], 100).expect_err("past").code,
        EXHAUSTED
    );
    assert_eq!(
        (Caps::of(64 << 30).flush, Caps::of(1 << 20).flush),
        (MAX_BATCH_BYTES, 128 << 10)
    );
}

/// NB3: chunks flush before passing the flush bound.
fn a_chunk_is_handed_on_before_it_passes_its_flush_bound() {
    let (_dir, engine) = engine("32MB");
    let mut csv = b"text\n".to_vec();
    for at in 0..64_u32 {
        csv.extend(format!("{at:02}{}\n", "c".repeat(98)).into_bytes());
    }
    let (path, request) = source(&engine, &csv, FileFormat::Csv);
    let caps = Caps {
        flush: 250,
        ..Caps::of(1 << 20)
    };
    let mut chunks = Vec::new();
    read_source(&request, &path, caps, &mut |chunk| {
        let bytes = chunk
            .iter()
            .flat_map(|r| r.texts.iter().flatten())
            .fold(0_usize, |a, t| a.saturating_add(t.len()));
        chunks.push((chunk.len(), bytes));
        Ok(())
    })
    .expect("read");
    assert!(chunks.iter().all(|(_, bytes)| *bytes <= 250), "{chunks:?}");
    assert_eq!(
        chunks.iter().map(|(rows, _)| rows).sum::<usize>(),
        64,
        "every row is handed on"
    );
}

#[test]
fn datafusion_bounds_cases() {
    let cases: [fn(); 5] = [
        a_skewed_row_group_loads_in_batches_its_pages_allow,
        a_huge_dictionary_page_refuses_before_it_decodes,
        a_typed_row_without_its_number_refuses_the_trusted_pass,
        held_rows_and_chunks_stay_within_the_batch_bound,
        a_chunk_is_handed_on_before_it_passes_its_flush_bound,
    ];
    let mut ran = 0_usize;
    for case in cases {
        case();
        ran += 1;
    }
    assert_eq!(ran, cases.len());
}
