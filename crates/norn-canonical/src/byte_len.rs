use serde::Serialize;

use crate::direct;
use crate::{CanonicalJsonError, canonical_json_of_text, parse, write_value};

pub trait CanonicalSink {
    fn push_char(&mut self, ch: char);
    fn push_str(&mut self, text: &str);
    fn push_unicode_escape(&mut self, ch: char);
}

impl CanonicalSink for String {
    #[inline]
    fn push_char(&mut self, ch: char) {
        self.push(ch);
    }

    #[inline]
    fn push_str(&mut self, text: &str) {
        self.push_str(text);
    }

    fn push_unicode_escape(&mut self, ch: char) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "fmt::Write for String is infallible; its trait signature still returns Result"
        )]
        let _ = std::fmt::Write::write_fmt(self, format_args!("\\u{:04x}", u32::from(ch)));
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ByteCounter {
    count: usize,
    overflowed: bool,
}

impl ByteCounter {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            count: 0,
            overflowed: false,
        }
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        if self.overflowed {
            usize::MAX
        } else {
            self.count
        }
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        !self.overflowed && self.count == 0
    }

    #[inline]
    fn add(&mut self, bytes: usize) {
        if let Some(next) = self.count.checked_add(bytes) {
            self.count = next;
        } else {
            self.overflowed = true;
        }
    }

    pub fn finish(self) -> Result<usize, CanonicalJsonError> {
        if self.overflowed {
            return Err(CanonicalJsonError::Serialize {
                message: "canonical JSON byte length overflow".to_owned(),
            });
        }
        Ok(self.count)
    }
}

impl CanonicalSink for ByteCounter {
    #[inline]
    fn push_char(&mut self, ch: char) {
        self.add(ch.len_utf8());
    }

    #[inline]
    fn push_str(&mut self, text: &str) {
        self.add(text.len());
    }

    #[inline]
    fn push_unicode_escape(&mut self, _ch: char) {
        self.add(6);
    }
}

pub fn canonical_json_byte_len<T: Serialize + ?Sized>(
    value: &T,
) -> Result<usize, CanonicalJsonError> {
    let mut counter = ByteCounter::new();
    if direct::stream_into(value, &mut counter)
        && let Ok(len) = counter.finish()
    {
        #[cfg(debug_assertions)]
        assert_eq!(
            canonical_json_of_text(value).map(|bytes| bytes.len()),
            Ok(len),
            "the direct Norn1 byte length differs from the text path"
        );
        return Ok(len);
    }
    canonical_json_byte_len_text(value)
}

pub fn byte_len_of<T: Serialize + ?Sized>(value: &T) -> Result<usize, CanonicalJsonError> {
    canonical_json_byte_len(value)
}

fn canonical_json_byte_len_text<T: Serialize + ?Sized>(
    value: &T,
) -> Result<usize, CanonicalJsonError> {
    let bytes = serde_json::to_vec(value).map_err(|error| CanonicalJsonError::Serialize {
        message: error.to_string(),
    })?;
    let tree = parse(&bytes)?;
    let mut counter = ByteCounter::new();
    let mut number_bytes = 0;
    write_value(&tree, &mut counter, 0, false, &mut number_bytes)?;
    counter.finish()
}
