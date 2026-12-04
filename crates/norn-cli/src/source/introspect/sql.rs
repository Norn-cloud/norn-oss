use super::{Column, Reference, Scalar, Table};

#[derive(PartialEq)]
enum Token {
    Word(String),
    Ident(String),
    Text(String),
    Symbol(char),
}

impl Token {
    fn keyword(&self, keyword: &str) -> bool {
        matches!(self, Self::Word(word) if word.eq_ignore_ascii_case(keyword))
    }

    fn name(&self) -> Option<&str> {
        match self {
            Self::Word(value) | Self::Ident(value) => Some(value),
            Self::Text(_) | Self::Symbol(_) => None,
        }
    }
}

fn lex(text: &str) -> Result<Vec<Token>, String> {
    let mut chars = text.chars().peekable();
    let mut tokens = Vec::new();
    while let Some(ch) = chars.next() {
        let token = match ch {
            ch if ch.is_whitespace() => continue,
            '-' if chars.next_if_eq(&'-').is_some() => {
                while chars.next_if(|ch| *ch != '\n').is_some() {}
                continue;
            }
            '/' if chars.next_if_eq(&'*').is_some() => {
                loop {
                    match chars.next() {
                        Some('*') if chars.next_if_eq(&'/').is_some() => break,
                        None => return Err("unterminated SQL comment".into()),
                        Some(_) => {}
                    }
                }
                continue;
            }
            '\'' | '"' | '`' | '[' => {
                let end = if ch == '[' { ']' } else { ch };
                let mut value = String::new();
                loop {
                    let next = chars.next().ok_or("unterminated SQL quote")?;
                    if next == end && (ch == '[' || chars.next_if_eq(&end).is_none()) {
                        break;
                    }
                    value.push(next);
                }
                if ch == '\'' {
                    Token::Text(value)
                } else {
                    Token::Ident(value)
                }
            }
            ch if ch.is_alphanumeric() || ch == '_' => {
                let mut word = String::from(ch);
                while let Some(next) =
                    chars.next_if(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '$'))
                {
                    word.push(next);
                }
                Token::Word(word)
            }
            ch => Token::Symbol(ch),
        };
        tokens.push(token);
    }
    Ok(tokens)
}

fn starts(tokens: &[Token], keywords: &[&str]) -> bool {
    tokens.len() >= keywords.len()
        && tokens
            .iter()
            .zip(keywords)
            .all(|(token, word)| token.keyword(word))
}

fn name(tokens: &[Token]) -> Result<(String, &[Token]), String> {
    let (first, rest) = tokens.split_first().ok_or("expected SQL identifier")?;
    let first = first.name().ok_or("expected SQL identifier")?;
    if let [Token::Symbol('.'), second, tail @ ..] = rest {
        let second = second.name().ok_or("expected qualified SQL identifier")?;
        Ok((format!("{first}.{second}"), tail))
    } else {
        Ok((first.to_owned(), rest))
    }
}

fn group(tokens: &[Token]) -> Result<(&[Token], &[Token]), String> {
    let [Token::Symbol('('), rest @ ..] = tokens else {
        return Err("expected SQL parenthesized expression".into());
    };
    let mut depth = 1_u32;
    for (index, token) in rest.iter().enumerate() {
        match token {
            Token::Symbol('(') => depth = depth.saturating_add(1),
            Token::Symbol(')') => depth = depth.saturating_sub(1),
            Token::Word(_) | Token::Ident(_) | Token::Text(_) | Token::Symbol(_) => {}
        }
        if depth == 0 {
            return Ok((
                rest.get(..index).ok_or("missing SQL group")?,
                rest.get(index.saturating_add(1)..)
                    .ok_or("missing SQL group end")?,
            ));
        }
    }
    Err("unclosed SQL parenthesized expression".into())
}

fn parts(tokens: &[Token]) -> Vec<&[Token]> {
    let mut depth = 0_u32;
    tokens
        .split(|token| match token {
            Token::Symbol('(') => {
                depth = depth.saturating_add(1);
                false
            }
            Token::Symbol(')') => {
                depth = depth.saturating_sub(1);
                false
            }
            Token::Symbol(',') => depth == 0,
            Token::Word(_) | Token::Ident(_) | Token::Text(_) | Token::Symbol(_) => false,
        })
        .collect()
}

fn keys(tokens: &[Token]) -> Result<Vec<String>, String> {
    let (list, _) = group(tokens)?;
    parts(list)
        .into_iter()
        .map(|part| name(part).map(|(name, _)| name))
        .collect()
}

fn reference(tokens: &[Token], columns: Vec<String>) -> Result<Option<Reference>, String> {
    let Some(index) = tokens.iter().position(|token| token.keyword("REFERENCES")) else {
        return Ok(None);
    };
    let (target, rest) = name(
        tokens
            .get(index.saturating_add(1)..)
            .ok_or("missing reference target")?,
    )?;
    let target_columns = if rest.first() == Some(&Token::Symbol('(')) {
        keys(rest)?
    } else {
        Vec::new()
    };
    Ok(Some(Reference {
        columns,
        target,
        target_columns,
        declared: true,
    }))
}

fn checks(tokens: &[Token]) -> Vec<(String, Vec<String>)> {
    tokens
        .iter()
        .enumerate()
        .filter_map(|(idx, token)| {
            if !token.keyword("CHECK") {
                return None;
            }
            let (expr, _) = group(tokens.get(idx.saturating_add(1)..)?).ok()?;
            let (column, rest) = name(expr).ok()?;
            let [operator, rest @ ..] = rest else {
                return None;
            };
            if !operator.keyword("IN") {
                return None;
            }
            let (list, []) = group(rest).ok()? else {
                return None;
            };
            let values = parts(list)
                .into_iter()
                .map(|part| match part {
                    [Token::Text(value)] if !value.is_empty() => Some(value.clone()),
                    _ => None,
                })
                .collect::<Option<std::collections::BTreeSet<_>>>()?;
            Some((column, values.into_iter().collect()))
        })
        .collect()
}

fn native_type(tokens: &[Token]) -> String {
    let Some((first, tail)) = tokens.split_first() else {
        return String::new();
    };
    let Some(base) = first.name() else {
        return String::new();
    };
    if let Ok((args, _)) = group(tail) {
        let params: Vec<String> = parts(args)
            .into_iter()
            .map(|part| {
                part.iter()
                    .filter_map(|token| match token {
                        Token::Word(value) | Token::Ident(value) | Token::Text(value) => {
                            Some(value.as_str())
                        }
                        Token::Symbol('-') => Some("-"),
                        Token::Symbol(_) => None,
                    })
                    .collect::<String>()
            })
            .collect();
        if !params.is_empty() && params.iter().all(|param| !param.is_empty()) {
            return format!("{base}({})", params.join(", "));
        }
    }
    base.to_owned()
}

fn unique_keys(part: &[Token]) -> Option<Vec<String>> {
    let rest = if starts(part, &["UNIQUE", "NULLS", "NOT", "DISTINCT"]) {
        part.get(4..)?
    } else if starts(part, &["UNIQUE", "NULLS", "DISTINCT"]) {
        part.get(3..)?
    } else if starts(part, &["UNIQUE"]) {
        part.get(1..)?
    } else {
        return None;
    };
    if rest.first() != Some(&Token::Symbol('(')) {
        return None;
    }
    keys(rest).ok()
}

fn table(table_name: String, body: &[Token]) -> Result<Table, String> {
    let mut table = Table::new(table_name);
    let mut enums = Vec::new();
    let mut unique_candidates = Vec::new();
    for part in parts(body) {
        if part.is_empty() {
            continue;
        }
        let part = if starts(part, &["CONSTRAINT"]) {
            part.get(2..).ok_or("missing named SQL constraint")?
        } else {
            part
        };
        enums.extend(checks(part));
        if starts(part, &["PRIMARY", "KEY"]) {
            table.primary_key = keys(part.get(2..).ok_or("missing primary key columns")?)?;
        } else if starts(part, &["FOREIGN", "KEY"]) {
            let columns = keys(part.get(2..).ok_or("missing foreign key columns")?)?;
            table.references.extend(reference(part, columns)?);
        } else if starts(part, &["UNIQUE"]) {
            if let Some(columns) = unique_keys(part) {
                unique_candidates.push(columns);
            }
        } else if !["CHECK", "EXCLUDE"]
            .iter()
            .any(|keyword| starts(part, &[*keyword]))
        {
            let (column, rest) = name(part)?;
            let native = native_type(rest);
            let primary = rest
                .windows(2)
                .any(|window| starts(window, &["PRIMARY", "KEY"]));
            let nullable = !primary
                && !rest
                    .windows(2)
                    .any(|window| starts(window, &["NOT", "NULL"]));
            table
                .references
                .extend(reference(rest, vec![column.clone()])?);
            if primary {
                table.primary_key.push(column.clone());
            } else if rest.iter().any(|token| token.keyword("UNIQUE")) {
                unique_candidates.push(vec![column.clone()]);
            }
            table
                .columns
                .push(Column::declared(column, native, nullable));
        }
    }
    for column in &mut table.columns {
        if table
            .primary_key
            .iter()
            .any(|key| key.eq_ignore_ascii_case(&column.name))
        {
            column.nullable = false;
        }
        if column.scalar == Scalar::String
            && let Some((_, values)) = enums
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(&column.name))
        {
            column.literals.clone_from(values);
        }
    }
    if table.primary_key.is_empty()
        && let Some(candidate) = unique_candidates.into_iter().find(|candidate| {
            !candidate.is_empty()
                && candidate.iter().all(|key| {
                    table
                        .columns
                        .iter()
                        .any(|col| col.name.eq_ignore_ascii_case(key) && !col.nullable)
                })
        })
    {
        table.primary_key = candidate;
    }
    Ok(table)
}

/// Read standard CREATE TABLE declarations. Other SQL statements are skipped.
///
/// # Errors
/// Returns an error when a recognized declaration cannot be parsed or no table is found.
pub(in crate::source) fn read_sql(text: &str) -> Result<Vec<Table>, String> {
    let tokens = lex(text)?;
    let mut tables = Vec::new();
    for statement in tokens.split(|token| *token == Token::Symbol(';')) {
        let [create, command, rest @ ..] = statement else {
            continue;
        };
        if !create.keyword("CREATE") {
            continue;
        }
        let (command, rest) = if command.keyword("TEMP") || command.keyword("TEMPORARY") {
            let Some((command, rest)) = rest.split_first() else {
                continue;
            };
            (command, rest)
        } else {
            (command, rest)
        };
        if !command.keyword("TABLE") {
            continue;
        }
        let rest = if starts(rest, &["IF", "NOT", "EXISTS"]) {
            rest.get(3..).ok_or("missing table name")?
        } else {
            rest
        };
        let (table_name, rest) = name(rest)?;
        let (body, _) = group(rest)?;
        tables.push(table(table_name, body)?);
    }
    if tables.is_empty() {
        return Err("no CREATE TABLE declarations found".into());
    }
    Ok(tables)
}
