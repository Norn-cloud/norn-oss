const BYTE_ORDER_MARK: &[u8] = "\u{feff}".as_bytes();

#[derive(Debug)]
struct Tokens<'a> {
    sql: &'a str,
    at: usize,
}

const fn tokens(sql: &str) -> Tokens<'_> {
    Tokens { sql, at: 0 }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let bytes = self.sql.as_bytes();
        loop {
            let start = self.at;
            let byte = *bytes.get(start)?;
            let next = bytes.get(start.saturating_add(1)).copied();
            let end = match byte {
                b'\'' | b'"' | b'`' => past(bytes, start.saturating_add(1), byte),
                b'[' => past(bytes, start.saturating_add(1), b']'),
                b'-' if next == Some(b'-') => {
                    self.at = past(bytes, start, b'\n');
                    continue;
                }
                b'/' if next == Some(b'*') => {
                    self.at = past_comment(self.sql, start.saturating_add(2));
                    continue;
                }
                0xef if bytes.get(start..start.saturating_add(3)) == Some(BYTE_ORDER_MARK) => {
                    self.at = start.saturating_add(3);
                    continue;
                }
                _ if byte.is_ascii_whitespace() => {
                    self.at = start.saturating_add(1);
                    continue;
                }
                _ if in_word(byte) => bytes
                    .iter()
                    .skip(start)
                    .position(|byte| !in_word(*byte))
                    .map_or(bytes.len(), |length| start.saturating_add(length)),
                _ => start.saturating_add(1),
            };
            self.at = end;
            return self.sql.get(start..end);
        }
    }
}

const fn in_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') || !byte.is_ascii()
}

fn past(bytes: &[u8], from: usize, end: u8) -> usize {
    bytes
        .iter()
        .skip(from)
        .position(|byte| *byte == end)
        .map_or(bytes.len(), |length| {
            from.saturating_add(length).saturating_add(1)
        })
}

fn past_comment(sql: &str, from: usize) -> usize {
    sql.get(from..)
        .and_then(|rest| rest.find("*/"))
        .map_or(sql.len(), |length| {
            from.saturating_add(length).saturating_add(2)
        })
}

fn is(token: &str, words: &[&str]) -> bool {
    words.iter().any(|word| token.eq_ignore_ascii_case(word))
}

fn is_named_parameter(token: &str) -> bool {
    token.starts_with(['$', '@', '#', ':'])
}

pub(super) fn may_read(sql: &str) -> bool {
    tokens(sql)
        .next()
        .is_some_and(|first| is(first, &["SELECT", "WITH", "VALUES"]))
}

pub(super) fn only_reads(sql: &str) -> bool {
    if !may_read(sql) {
        return false;
    }
    let mut rest = tokens(sql).peekable();
    while let Some(token) = rest.next() {
        if token == ";" {
            return rest.next().is_none();
        }
        if is_named_parameter(token)
            || is(token, &["INSERT", "UPDATE", "DELETE"])
            || is(token, &["REPLACE"]) && rest.peek() != Some(&"(")
        {
            return false;
        }
    }
    true
}

#[must_use]
pub fn controls_transaction(sql: &str) -> bool {
    let mut begins = true;
    tokens(sql).any(|token| {
        let first = std::mem::replace(&mut begins, token == ";");
        is_named_parameter(token)
            || is(token, &["ROLLBACK"])
            || first && is(token, &["BEGIN", "COMMIT", "END", "SAVEPOINT", "RELEASE"])
    })
}
