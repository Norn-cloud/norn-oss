use super::{Column, Reference, Table};

enum Node<'a> {
    Scalar(&'a str),
    Map(Vec<(&'a str, Self)>),
    List(Vec<Self>),
}

impl<'a> Node<'a> {
    fn get(&self, aliases: &[&str]) -> Option<&Self> {
        let Self::Map(fields) = self else { return None };
        fields
            .iter()
            .find(|(key, _)| aliases.contains(&unquote(key)))
            .map(|(_, node)| node)
    }

    fn scalar(&self) -> Option<&'a str> {
        let Self::Scalar(value) = self else {
            return None;
        };
        Some(unquote(value))
    }

    fn text(&self, aliases: &[&str]) -> Option<&'a str> {
        self.get(aliases).and_then(Self::scalar)
    }

    fn entries(&self) -> Result<Vec<(&'a str, &Self)>, String> {
        match self {
            Self::Map(entries) => Ok(entries
                .iter()
                .map(|(name, node)| (unquote(name), node))
                .collect()),
            Self::List(entries) => entries
                .iter()
                .map(|node| {
                    let name = node
                        .text(&["name", "id"])
                        .ok_or("Ossie list entry lacks a name")?;
                    Ok((name, node))
                })
                .collect(),
            Self::Scalar("") => Ok(Vec::new()),
            Self::Scalar(_) => Err("expected an Ossie mapping or list".into()),
        }
    }
}

fn unquote(text: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(value) = text
            .strip_prefix(quote)
            .and_then(|value| value.strip_suffix(quote))
        {
            return value;
        }
    }
    text
}

#[derive(Clone, Copy)]
struct Line<'a> {
    indent: usize,
    text: &'a str,
}

fn uncomment(line: &str) -> &str {
    let mut quote = None;
    for (index, ch) in line.char_indices() {
        match quote {
            Some(current) if current == ch => quote = None,
            None if matches!(ch, '\'' | '"') => quote = Some(ch),
            None if ch == '#' => return line.get(..index).unwrap_or(line),
            Some(_) | None => {}
        }
    }
    line
}

fn lines(text: &str) -> Result<Vec<Line<'_>>, String> {
    let mut lines = Vec::new();
    for raw in text.trim_start_matches('\u{feff}').lines() {
        let trimmed = uncomment(raw).trim_end();
        let body = trimmed.trim_start_matches(' ');
        if body.is_empty() || matches!(body, "---" | "...") {
            continue;
        }
        let indent = trimmed.len().saturating_sub(body.len());
        if body.starts_with('\t') {
            return Err("Ossie indentation must use spaces".into());
        }
        if let Some(item) = body.strip_prefix("- ") {
            lines.push(Line { indent, text: "-" });
            lines.push(Line {
                indent: indent.saturating_add(2),
                text: item.trim_start(),
            });
        } else {
            lines.push(Line { indent, text: body });
        }
    }
    Ok(lines)
}

fn parse<'a>(lines: &mut &[Line<'a>], depth: usize) -> Result<Node<'a>, String> {
    if depth > 16 {
        return Err("Ossie indentation exceeds the nesting limit".into());
    }
    let indent = lines.first().ok_or("empty Ossie block")?.indent;
    if lines.first().is_some_and(|line| line.text == "-") {
        let mut entries = Vec::new();
        while let [first, rest @ ..] = *lines {
            if first.indent != indent || first.text != "-" {
                break;
            }
            *lines = rest;
            if rest.first().is_none_or(|line| line.indent <= indent) {
                return Err("empty Ossie sequence entry".into());
            }
            entries.push(parse(lines, depth.saturating_add(1))?);
        }
        return Ok(Node::List(entries));
    }
    let mut fields = Vec::new();
    while let [first, rest @ ..] = *lines {
        if first.indent != indent || first.text == "-" {
            break;
        }
        let (key, value) = first
            .text
            .split_once(':')
            .ok_or("expected an Ossie key: value pair")?;
        *lines = rest;
        let value = value.trim();
        let node = if value.is_empty()
            && rest.first().is_some_and(|line| {
                line.indent > indent || (line.indent == indent && line.text == "-")
            }) {
            parse(lines, depth.saturating_add(1))?
        } else {
            Node::Scalar(value)
        };
        fields.push((key.trim(), node));
    }
    Ok(Node::Map(fields))
}

fn list(value: &str) -> Vec<String> {
    let value = value
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(value);
    value
        .split(',')
        .map(|item| unquote(item.trim()))
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

fn references(node: &Node<'_>) -> Result<Vec<Reference>, String> {
    node.get(&["relationships", "joins"])
        .map(Node::entries)
        .transpose()?
        .unwrap_or_default()
        .into_iter()
        .map(|(name, entry)| {
            let target = entry
                .text(&["target", "model", "entity", "to"])
                .or_else(|| entry.scalar())
                .ok_or("Ossie relationship lacks a target")?;
            Ok(Reference {
                columns: entry
                    .text(&["column", "field", "from", "foreign_key"])
                    .map_or_else(|| vec![name.to_owned()], list),
                target: target.to_owned(),
                target_columns: entry
                    .text(&["target_column", "target_field"])
                    .map_or_else(Vec::new, list),
                declared: true,
            })
        })
        .collect()
}

/// Read the indentation-based Ossie subset for named entities, columns and joins.
///
/// # Errors
/// Returns an error for unsupported document shapes or malformed indentation.
pub(in crate::source) fn read_ossie(text: &str) -> Result<Vec<Table>, String> {
    let lines = lines(text)?;
    let mut cursor = lines.as_slice();
    let document = parse(&mut cursor, 0)?;
    if !cursor.is_empty() {
        return Err("unexpected Ossie indentation".into());
    }
    let entries = document
        .get(&["entities", "models", "terms"])
        .ok_or("Ossie YAML has no entities, models or terms")?;
    let mut tables = Vec::new();
    for (name, node) in entries.entries()? {
        let mut table = Table::new(name.to_owned());
        if let Some(key) = node.text(&["primary_key", "primaryKey"]) {
            table.primary_key = list(key);
        }
        if let Some(columns) = node.get(&["attributes", "columns"]) {
            for (name, entry) in columns.entries()? {
                if entry.text(&["primary_key", "primaryKey"]) == Some("true")
                    && !table.primary_key.iter().any(|key| key == name)
                {
                    table.primary_key.push(name.to_owned());
                }
                let native = entry
                    .text(&["type", "data_type", "dataType"])
                    .or_else(|| entry.scalar())
                    .unwrap_or("string");
                let nullable = entry.text(&["nullable"]) != Some("false")
                    && entry.text(&["required"]) != Some("true");
                table.columns.push(Column::declared(
                    name.to_owned(),
                    native.to_owned(),
                    nullable,
                ));
            }
        }
        for column in &mut table.columns {
            if table.primary_key.contains(&column.name) {
                column.nullable = false;
            }
        }
        table.references = references(node)?;
        tables.push(table);
    }
    Ok(tables)
}
