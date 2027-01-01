use super::types::SearchError;

fn invalid(what: &str) -> SearchError {
    SearchError::InvalidSegment(format!("segment bytes: {what}"))
}

pub(super) fn put_number(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let low = value.to_le_bytes()[0] & 0x7f;
        value >>= 7;
        if value == 0 {
            out.push(low);
            return;
        }
        out.push(low | 0x80);
    }
}

pub(super) fn put_size(size: usize, out: &mut Vec<u8>) -> Result<(), SearchError> {
    put_number(
        u64::try_from(size).map_err(|_err| invalid("number too large"))?,
        out,
    );
    Ok(())
}

pub(super) fn put_shared(
    before: &[u8],
    after: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), SearchError> {
    let shared = before
        .iter()
        .zip(after)
        .take_while(|(before, after)| before == after)
        .count();
    let suffix = after.get(shared..).unwrap_or_default();
    put_size(shared, out)?;
    put_size(suffix.len(), out)?;
    out.extend_from_slice(suffix);
    Ok(())
}

pub(super) fn put_column(values: &[u64], out: &mut Vec<u8>) -> Result<(), SearchError> {
    let base = values.iter().copied().min().unwrap_or(0);
    let largest = values.iter().copied().max().unwrap_or(0);
    let width = byte_width(largest.saturating_sub(base));
    put_number(base, out);
    put_size(width, out)?;
    for value in values {
        let bytes = value.saturating_sub(base).to_le_bytes();
        out.extend(bytes.iter().take(width));
    }
    Ok(())
}

fn byte_width(largest: u64) -> usize {
    largest
        .to_le_bytes()
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(0, |last| last.saturating_add(1))
}

pub(super) struct Reader<'a>(pub(super) &'a [u8]);

impl<'a> Reader<'a> {
    pub(super) fn number(&mut self) -> Result<u64, SearchError> {
        let mut value = 0_u64;
        for shift in (0..u64::BITS).step_by(7) {
            let (byte, rest) = self.0.split_first().ok_or_else(|| invalid("cut short"))?;
            self.0 = rest;
            let low = u64::from(byte & 0x7f);
            let placed = low.wrapping_shl(shift);
            if placed.wrapping_shr(shift) != low || (shift > 0 && *byte == 0) {
                return Err(invalid("malformed number"));
            }
            value |= placed;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(invalid("malformed number"))
    }

    pub(super) fn size(&mut self) -> Result<usize, SearchError> {
        usize::try_from(self.number()?).map_err(|_err| invalid("number too large"))
    }

    pub(super) fn narrow(&mut self) -> Result<u32, SearchError> {
        u32::try_from(self.number()?).map_err(|_err| invalid("number too large"))
    }

    pub(super) fn bytes(&mut self, len: usize) -> Result<&'a [u8], SearchError> {
        let (taken, rest) = self
            .0
            .split_at_checked(len)
            .ok_or_else(|| invalid("cut short"))?;
        self.0 = rest;
        Ok(taken)
    }

    pub(super) fn text(&mut self) -> Result<&'a str, SearchError> {
        let len = self.size()?;
        str::from_utf8(self.bytes(len)?).map_err(|_err| invalid("not text"))
    }

    pub(super) fn column(&mut self, count: usize) -> Result<Vec<u64>, SearchError> {
        let base = self.number()?;
        let width = self.size()?;
        if width > size_of::<u64>() {
            return Err(invalid("column too wide"));
        }
        if count == 0 && base != 0 {
            return Err(invalid("empty column has a base"));
        }
        if width == 0 {
            return Ok(vec![base; count]);
        }
        let len = count
            .checked_mul(width)
            .ok_or_else(|| invalid("column too long"))?;
        let (mut smallest, mut largest) = (u64::MAX, 0);
        let values = self
            .bytes(len)?
            .chunks_exact(width)
            .map(|chunk| {
                let mut bytes = [0; size_of::<u64>()];
                for (to, from) in bytes.iter_mut().zip(chunk) {
                    *to = *from;
                }
                let above = u64::from_le_bytes(bytes);
                smallest = smallest.min(above);
                largest = largest.max(above);
                base.checked_add(above)
            })
            .collect::<Option<Vec<u64>>>()
            .ok_or_else(|| invalid("column value too large"))?;
        if smallest != 0 || byte_width(largest) != width {
            return Err(invalid("column is not the smallest"));
        }
        Ok(values)
    }

    pub(super) fn narrow_column(&mut self, count: usize) -> Result<Vec<u32>, SearchError> {
        self.column(count)?
            .into_iter()
            .map(|value| u32::try_from(value).map_err(|_err| invalid("number too large")))
            .collect()
    }

    pub(super) const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
