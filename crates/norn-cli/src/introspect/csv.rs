use super::snake;
use std::collections::BTreeSet;

type DelimitedRows = (Vec<String>, Vec<Vec<String>>, bool);

pub(super) fn delimited_rows(
    text: &str,
    delimiter: char,
    limit: usize,
) -> Result<DelimitedRows, String> {
    let mut records = Records {
        chars: text.trim_start_matches('\u{feff}').chars().peekable(),
        delimiter,
    };
    let headers = records
        .next()
        .transpose()?
        .ok_or("missing delimited header")?;
    check_headers(&headers)?;
    let rows = records
        .by_ref()
        .take(limit)
        .collect::<Result<Vec<_>, _>>()?;
    if rows.iter().any(|row| row.len() != headers.len()) {
        return Err("delimited record width differs from the header".into());
    }
    let truncated = records.next().is_some();
    Ok((headers, rows, truncated))
}

fn check_headers(headers: &[String]) -> Result<(), String> {
    let unique: BTreeSet<_> = headers.iter().map(|name| snake(name)).collect();
    if unique.len() != headers.len() || unique.contains("") {
        return Err("delimited headers must have distinct, nonempty normalized names".into());
    }
    Ok(())
}

struct Records<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
    delimiter: char,
}

impl Records<'_> {
    fn quoted(&mut self, field: &mut String) -> Result<(), String> {
        while let Some(ch) = self.chars.next() {
            if ch == '"' && self.chars.next_if_eq(&'"').is_none() {
                return Ok(());
            }
            field.push(ch);
        }
        Err("unterminated quoted field".into())
    }

    fn record(&mut self) -> Result<Vec<String>, String> {
        let mut row = Vec::new();
        loop {
            let mut field = String::new();
            if self.chars.next_if_eq(&'"').is_some() {
                self.quoted(&mut field)?;
            } else {
                while let Some(ch) = self
                    .chars
                    .next_if(|ch| !matches!(ch, '\n' | '\r') && *ch != self.delimiter)
                {
                    if ch == '"' {
                        return Err("unexpected quote inside an unquoted field".into());
                    }
                    field.push(ch);
                }
            }
            row.push(field);
            match self.chars.next() {
                Some(ch) if ch == self.delimiter => {}
                Some('\r') => {
                    self.chars.next_if_eq(&'\n');
                    return Ok(row);
                }
                Some('\n') | None => return Ok(row),
                Some(_) => return Err("unexpected character after quoted field".into()),
            }
        }
    }
}

impl Iterator for Records<'_> {
    type Item = Result<Vec<String>, String>;

    fn next(&mut self) -> Option<Self::Item> {
        self.chars.peek()?;
        Some(self.record())
    }
}
