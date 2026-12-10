use super::{Column, Scalar, Table, singular, snake};
use std::collections::BTreeSet;

const ROW_LIMIT: usize = 500;

/// Read a header and up to 500 delimited records, supporting quoted cells.
///
/// # Errors
/// Returns an error for malformed records, duplicate headers or a missing header.
pub(in crate::source) fn read_delimited(
    name: &str,
    text: &str,
    delimiter: char,
) -> Result<Table, String> {
    let (headers, rows, _) = delimited_rows(text, delimiter, ROW_LIMIT)?;
    table_from_rows(name, headers, &rows)
}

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

pub(in crate::source) fn table_from_rows(
    name: &str,
    headers: Vec<String>,
    rows: &[Vec<String>],
) -> Result<Table, String> {
    check_headers(&headers)?;
    let rows = rows.get(..ROW_LIMIT).unwrap_or(rows);
    let mut table = Table::new(name.to_owned());
    let native = snake(&table.name);
    let key_candidate = format!("{}_id", singular(&native));
    for (index, name) in headers.into_iter().enumerate() {
        let values = rows
            .iter()
            .filter_map(|row| row.get(index))
            .map(|value| value.trim());
        let present: Vec<_> = values.filter(|value| !is_null(value)).collect();
        let distinct: BTreeSet<_> = present.iter().copied().collect();
        let property = snake(&name);
        let id_like = property == "id" || property.ends_with("_id");
        let nullable = rows.is_empty() || present.len() != rows.len();
        if (property == "id" || property == key_candidate)
            && !nullable
            && distinct.len() == rows.len()
        {
            if property == "id" {
                table.primary_key.clear();
            }
            if table.primary_key.is_empty() {
                table.primary_key.push(name.clone());
            }
        }
        let scalar = infer(&present, id_like);
        let literals = if scalar == Scalar::String
            && !id_like
            && present.len() >= 5
            && (2..=12).contains(&distinct.len())
            && distinct.len() < present.len()
        {
            distinct.into_iter().map(str::to_owned).collect()
        } else {
            Vec::new()
        };
        table.columns.push(Column {
            name,
            native_type: String::new(),
            scalar,
            decimal_scale: None,
            nullable,
            sample_nulls: u32::try_from(rows.len().saturating_sub(present.len())).ok(),
            literals,
        });
    }
    table.sample_rows = u32::try_from(rows.len()).ok();
    table.sampled_schema = true;
    table.notes.push(
        "Types, unique key candidates and enums are sampled from at most 500 records.".into(),
    );
    Ok(table)
}

fn is_null(value: &str) -> bool {
    value.is_empty() || value.eq_ignore_ascii_case("null")
}

fn infer(values: &[&str], id_like: bool) -> Scalar {
    if values.is_empty() || id_like {
        Scalar::String
    } else if values
        .iter()
        .all(|value| value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("false"))
    {
        Scalar::Boolean
    } else if values.iter().all(|value| value.parse::<i64>().is_ok()) {
        Scalar::Int
    } else if values
        .iter()
        .all(|value| value.parse::<f64>().is_ok_and(f64::is_finite))
    {
        Scalar::Number
    } else {
        Scalar::String
    }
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
