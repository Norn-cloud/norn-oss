use hegel::generators as gs;
use std::io::{self, Cursor};

use super::{Format, normalize, spool};
use crate::uploads::{ColumnKind, MAX_OBJECT_BYTES, sha256_hex};

#[allow(clippy::indexing_slicing, reason = "the fixture has two columns")]
#[hegel::test(crate::hegel_cases(3))]
fn normalizes_large_csv_and_non_csv_with_nulls(tc: hegel::TestCase) {
    let generated = tc.draw(crate::ints::<usize>(2700, 2999));
    let mut large = b" id ,units\n\" A \",\"  \"\n".to_vec();
    let row = format!("{},12\n", "x".repeat(8192));
    large.extend_from_slice(row.repeat(generated).as_bytes());
    let jsonl = br#"{"id":"A","units":" "}
        {"id":"B","units":12}"#;
    let mut parquet = Vec::new();
    for (format, bytes) in [
        (Format::Csv, large.as_slice()),
        (Format::Jsonl, jsonl),
        (Format::Xlsx, include_bytes!("rows.xlsx")),
        (Format::Parquet, &[]),
    ] {
        let bytes = if format == Format::Parquet {
            parquet.as_slice()
        } else {
            bytes
        };
        let (mut raw, sha256, size) =
            spool(Cursor::new(bytes), u64::try_from(bytes.len()).ok()).unwrap();
        assert_eq!(sha256, sha256_hex(bytes));
        let (mut data, profile) = normalize(&mut raw, format).unwrap();
        let (columns, rows) = profile.finish();
        let units = &columns[1];
        assert_eq!(
            (units.null_count, units.nullable, units.inferred),
            (1, true, ColumnKind::Integer)
        );
        let large = format == Format::Csv;
        assert_eq!(size > MAX_OBJECT_BYTES, large);
        assert_eq!(
            rows,
            if large {
                u64::try_from(generated.saturating_add(1)).unwrap()
            } else {
                2
            }
        );
        if format == Format::Jsonl {
            io::copy(&mut data, &mut parquet).unwrap();
        }
    }
}
