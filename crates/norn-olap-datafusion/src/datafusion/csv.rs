//! BULK-LOAD-1 on the adapter: CSV records as `DuckDB`'s strict reader splits
//! them, by one incremental state machine over the reader's buffer. Every
//! byte is looked at once (a quoted field spanning thousands of lines is
//! still linear), nothing is read past the bound a record or cell may reach,
//! and the deadline is checked at every buffer the reader fills.
//!
//! Fields split at commas; a field that starts with a quote is quoted (a
//! doubled quote is one quote, newlines are part of it, and anything but a
//! comma or the line's end after its closing quote refuses); a quote inside
//! an unquoted field is a literal character; a blank line is skipped; `\r\n`
//! ends a line as `\n` does.

use std::io::BufRead;

use super::files::Meter;
use super::{EXHAUSTED, Outcome, engine_error, refusal};
use norn_cell::analytics::EngineRefusal;

/// One record: its fields' bytes.
pub(super) struct Record {
    pub fields: Vec<Vec<u8>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// At a field's first byte.
    Start,
    /// Inside an unquoted field.
    Unquoted,
    /// Inside a quoted field.
    Quoted,
    /// Just after a quote inside a quoted field.
    Quote,
    /// After a closing quote and a `\r`.
    Closed,
}

/// The record being read.
struct Parse<'m> {
    meter: &'m Meter,
    fields: Vec<Vec<u8>>,
    field: Vec<u8>,
    state: State,
    width: usize,
    content: bool,
    /// The most fields the record may have (B1): past it the record refuses
    /// (with `over`) before another field is allocated.
    max_fields: usize,
    over: &'m dyn Fn() -> EngineRefusal,
}

impl Parse<'_> {
    fn push(&mut self, byte: u8) -> Outcome<()> {
        if self.field.len() >= self.meter.caps.cell {
            return Err(refusal(EXHAUSTED, "a value is wider than the load's bound"));
        }
        self.field.push(byte);
        Ok(())
    }

    fn end_field(&mut self) -> Outcome<()> {
        if self.fields.len() >= self.max_fields {
            return Err((self.over)());
        }
        self.fields.push(std::mem::take(&mut self.field));
        self.state = State::Start;
        Ok(())
    }

    /// Take one byte; `true` when it ends the record's line.
    fn byte(&mut self, byte: u8) -> Outcome<bool> {
        self.width = self.width.saturating_add(1);
        if self.width > self.meter.caps.chunk {
            return Err(refusal(
                EXHAUSTED,
                "a CSV record is wider than the load's bound",
            ));
        }
        match (self.state, byte) {
            (State::Quoted, b'"') => self.state = State::Quote,
            (State::Quoted, other) => self.push(other)?,
            (State::Quote, b'"') => {
                self.push(b'"')?;
                self.state = State::Quoted;
            }
            (State::Quote, b',') => self.end_field()?,
            (State::Quote | State::Closed, b'\n') => return Ok(true),
            (State::Quote | State::Closed, b'\r') => self.state = State::Closed,
            (State::Quote | State::Closed, _) => {
                return Err(engine_error("the CSV has text after a closing quote"));
            }
            (State::Start, b'"') => {
                self.content = true;
                self.state = State::Quoted;
            }
            (State::Start | State::Unquoted, b',') => {
                self.content = true;
                self.end_field()?;
            }
            (State::Start | State::Unquoted, b'\n') => {
                if self.field.last() == Some(&b'\r') {
                    self.field.pop();
                }
                return Ok(true);
            }
            (State::Start | State::Unquoted, other) => {
                self.content |= other != b'\r';
                self.push(other)?;
                self.state = State::Unquoted;
            }
        }
        Ok(false)
    }

    fn finish(mut self) -> Outcome<Record> {
        self.end_field()?;
        Ok(Record {
            fields: self.fields,
        })
    }
}

/// The next record of at most `max_fields` fields, or `None` at the end of
/// the file.
pub(super) fn next_record(
    reader: &mut impl BufRead,
    meter: &Meter,
    max_fields: usize,
) -> Outcome<Option<Record>> {
    next_bounded(reader, meter, max_fields, &|| {
        engine_error("a CSV row has more fields than its header")
    })
}

/// NB5: the header record has at most `max_fields` fields. A wider header
/// is refused, as is a Parquet file that declares more fields than allowed.
pub(super) fn next_header(
    reader: &mut impl BufRead,
    meter: &Meter,
    max_fields: usize,
) -> Outcome<Option<Record>> {
    next_bounded(reader, meter, max_fields, &|| {
        refusal("bulk.unsupported_encoding", super::files::STRUCTURE)
    })
}

fn next_bounded(
    reader: &mut impl BufRead,
    meter: &Meter,
    max_fields: usize,
    over: &dyn Fn() -> EngineRefusal,
) -> Outcome<Option<Record>> {
    let mut parse = Parse {
        meter,
        max_fields,
        over,
        fields: Vec::new(),
        field: Vec::new(),
        state: State::Start,
        width: 0,
        content: false,
    };
    loop {
        meter.deadline()?;
        let buffer = reader
            .fill_buf()
            .map_err(|error| engine_error(error.to_string()))?;
        if buffer.is_empty() {
            return match parse.state {
                State::Quoted => Err(engine_error("the CSV ends inside a quoted field")),
                State::Start | State::Unquoted | State::Quote | State::Closed
                    if parse.content || !parse.field.is_empty() || !parse.fields.is_empty() =>
                {
                    parse.finish().map(Some)
                }
                State::Start | State::Unquoted | State::Quote | State::Closed => Ok(None),
            };
        }
        let mut used = 0_usize;
        let mut ended = false;
        for byte in buffer {
            used = used.saturating_add(1);
            if parse.byte(*byte)? {
                ended = true;
                break;
            }
        }
        reader.consume(used);
        if ended {
            if parse.content {
                return parse.finish().map(Some);
            }
            parse.fields.clear();
            parse.field.clear();
            parse.width = 0;
            parse.state = State::Start;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read};
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use super::{EXHAUSTED, next_record};
    use crate::datafusion::files::{Caps, Meter};

    fn meter(bytes: usize, deadline: Duration) -> Meter {
        let (cell, chunk, flush, total, footer) = (bytes, bytes, bytes, u64::MAX, 1 << 20);
        Meter::new(Caps {
            cell,
            chunk,
            flush,
            total,
            footer,
            deadline,
        })
    }

    /// A reader that counts the bytes it hands out.
    struct Counting<R> {
        inner: R,
        read: Rc<AtomicU64>,
    }

    impl<R: Read> Read for Counting<R> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let read = self.inner.read(buffer)?;
            let read_u64 = u64::try_from(read).unwrap_or(0);
            self.read.fetch_add(read_u64, Ordering::SeqCst);
            Ok(read)
        }
    }

    fn refusal(reader: &mut impl BufRead, meter: &Meter) -> String {
        next_record(reader, meter, 4096)
            .map(|_| ())
            .expect_err("a refusal")
            .code
    }

    #[test]
    fn quoted_rows_round_trip_across_buffer_boundaries() {
        norn_testkit::assert_hegel(12, |tc| {
            use norn_testkit::hegel::generators as gs;
            let fields = tc.draw(
                gs::vecs(gs::from_regex("[a-z,\"\n ]{0,30}"))
                    .min_size(2)
                    .max_size(9),
            );
            let capacity = tc.draw(gs::integers::<usize>().min_value(1).max_value(31));

            let open = meter(1 << 20, Duration::from_secs(60));
            let text = fields
                .iter()
                .map(|s| format!("\"{}\"", s.replace('"', "\"\"")))
                .collect::<Vec<_>>()
                .join(",")
                + "\r\n";
            let mut reader = BufReader::with_capacity(capacity, text.as_bytes());
            let row = next_record(&mut reader, &open, 4096)
                .expect("record")
                .expect("present");
            assert_eq!(
                row.fields,
                fields
                    .into_iter()
                    .map(String::into_bytes)
                    .collect::<Vec<_>>()
            );
            let after = next_record(&mut BufReader::new(&b"\"a\"b\n"[..]), &open, 4096);
            assert!(after.is_err(), "text after a closing quote");
            let bounds = [
                (b'w', 1 << 20, EXHAUSTED, 1 << 20),
                (b',', 1 << 30, "analytics.engine", 4096),
            ];
            for (byte, bytes, code, bound) in bounds {
                let read = Rc::new(AtomicU64::new(0));
                let inner = std::io::repeat(byte);
                let mut reader = BufReader::with_capacity(
                    8192,
                    Counting {
                        inner,
                        read: Rc::clone(&read),
                    },
                );
                assert_eq!(
                    refusal(&mut reader, &meter(bytes, Duration::from_secs(60))),
                    code
                );
                assert!(read.load(Ordering::SeqCst) <= u64::saturating_add(bound, 8192));
            }
            let mut quoted = vec![b'"'];
            quoted.extend(std::iter::repeat_n(b'\n', 200_000));
            let started = std::time::Instant::now();
            let open_quote = next_record(&mut BufReader::new(quoted.as_slice()), &open, 4096);
            assert!(open_quote.is_err(), "ends inside a quote");
            assert!(started.elapsed() < Duration::from_secs(5));
            let mut endless = BufReader::new(Read::chain(&b"\""[..], std::io::repeat(b'\n')));
            assert_eq!(refusal(&mut endless, &open), EXHAUSTED);
            let late = meter(1 << 20, Duration::ZERO);
            assert_eq!(refusal(&mut BufReader::new(&b"a\n"[..]), &late), EXHAUSTED);
        });
    }
}
