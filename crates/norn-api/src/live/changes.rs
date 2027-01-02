use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::Keyed as _;
use serde_json::value::RawValue;

const MAX_COMPARED_ROWS: usize = 2_000;
const MAX_DEPTH: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Document {
    Object(Vec<(String, Self)>),
    List(Vec<Self>),
    Scalar(String),
}

struct Scan<'a> {
    rest: &'a str,
    depth: usize,
}

impl<'a> Scan<'a> {
    fn take(&mut self, length: usize) -> Option<&'a str> {
        let (taken, rest) = self.rest.split_at_checked(length)?;
        self.rest = rest;
        Some(taken)
    }

    fn peek(&mut self) -> Option<u8> {
        self.rest = self.rest.trim_ascii_start();
        self.rest.as_bytes().first().copied()
    }

    fn eat(&mut self, wanted: u8) -> Option<bool> {
        let found = self.peek()? == wanted;
        if found {
            self.take(1)?;
        }
        Some(found)
    }

    fn string(&mut self) -> Option<&'a str> {
        let mut escaped = false;
        let end = self.rest.bytes().skip(1).position(|byte| {
            let ends = byte == b'"' && !escaped;
            escaped = byte == b'\\' && !escaped;
            ends
        })?;
        self.take(end.checked_add(2)?)
    }

    fn name(&mut self) -> Option<String> {
        self.peek()?;
        let text = self.string()?;
        let plain = text.get(1..text.len().checked_sub(1)?)?;
        if plain.contains('\\') {
            serde_json::from_str(text).ok()
        } else {
            Some(plain.to_owned())
        }
    }

    fn members(&mut self) -> Option<Document> {
        let mut members = Vec::new();
        self.take(1)?;
        while !self.eat(b'}')? {
            self.eat(b',')?;
            let name = self.name()?;
            self.eat(b':')?;
            members.push((name, self.value()?));
        }
        Some(Document::Object(members))
    }

    fn items(&mut self) -> Option<Document> {
        let mut items = Vec::new();
        self.take(1)?;
        while !self.eat(b']')? {
            self.eat(b',')?;
            items.push(self.value()?);
        }
        Some(Document::List(items))
    }

    fn deeper(&mut self, read: impl FnOnce(&mut Self) -> Option<Document>) -> Option<Document> {
        self.depth = self
            .depth
            .checked_add(1)
            .filter(|depth| *depth <= MAX_DEPTH)?;
        let document = read(self)?;
        self.depth = self.depth.saturating_sub(1);
        Some(document)
    }

    fn value(&mut self) -> Option<Document> {
        let text = match self.peek()? {
            b'{' => return self.deeper(Self::members),
            b'[' => return self.deeper(Self::items),
            b'"' => self.string()?,
            _ => {
                let ends = b",]} \t\r\n";
                let end = self.rest.bytes().position(|byte| ends.contains(&byte));
                self.take(end.unwrap_or(self.rest.len()))?
            }
        };
        Some(Document::Scalar(text.to_owned()))
    }
}

pub(super) fn quoted(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

impl Document {
    pub(super) fn parse(text: &str) -> Option<Self> {
        let whole: &RawValue = serde_json::from_str(text).ok()?;
        Scan {
            rest: whole.get(),
            depth: 0,
        }
        .value()
    }

    pub(super) fn write(&self, out: &mut String) {
        match self {
            Self::Object(members) => {
                out.push('{');
                for (index, (name, value)) in members.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(&quoted(name));
                    out.push(':');
                    value.write(out);
                }
                out.push('}');
            }
            Self::List(items) => write_list(items, out),
            Self::Scalar(text) => out.push_str(text),
        }
    }

    fn identity(&self) -> Option<&str> {
        let Self::Object(members) = self else {
            return None;
        };
        members.iter().find_map(|(name, value)| {
            if name == "id"
                && let Self::Scalar(text) = value
                && text.starts_with('"')
            {
                Some(text.as_str())
            } else {
                None
            }
        })
    }

    pub(super) fn keep_fields(&mut self, fields: &BTreeSet<String>) {
        let quoted_fields = fields.iter().map(|field| quoted(field)).collect();
        self.keep_record_fields(fields, &quoted_fields);
        let Self::Object(members) = self else {
            return;
        };
        for (_, value) in members {
            if let Self::List(rows) = value {
                for row in rows {
                    row.keep_record_fields(fields, &quoted_fields);
                }
            }
        }
    }

    pub(super) fn holds_restricted_values(&self) -> bool {
        match self {
            Self::Object(members) => members.iter().any(|(name, value)| match name.as_str() {
                "masked" | "withheldProperties" => !value.is_empty(),
                "withheld" => *value != Self::Scalar("false".to_owned()),
                "values" => false,
                _ => value.holds_restricted_values(),
            }),
            Self::List(items) => items.iter().any(Self::holds_restricted_values),
            Self::Scalar(_) => false,
        }
    }

    const fn is_empty(&self) -> bool {
        match self {
            Self::Object(members) => members.is_empty(),
            Self::List(items) => items.is_empty(),
            Self::Scalar(_) => false,
        }
    }

    fn keep_record_fields(&mut self, fields: &BTreeSet<String>, quoted_fields: &BTreeSet<String>) {
        let Self::Object(members) = self else {
            return;
        };
        for (name, value) in members {
            if matches!(name.as_str(), "values" | "masked")
                && let Self::Object(held) = value
            {
                held.retain(|(field, _)| fields.contains(field));
            } else if name == "withheldProperties"
                && let Self::List(held) = value
            {
                held.retain(|field| match field {
                    Self::Scalar(text) => quoted_fields.contains(text),
                    Self::Object(_) | Self::List(_) => false,
                });
            }
        }
    }
}

fn write_list(items: &[Document], out: &mut String) {
    out.push('[');
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        item.write(out);
    }
    out.push(']');
}

fn identities(rows: &[Document]) -> Option<Vec<&str>> {
    let names = rows
        .iter()
        .map(Document::identity)
        .collect::<Option<Vec<_>>>()?;
    let distinct = names.iter().collect::<BTreeSet<_>>().len();
    (distinct == names.len()).then_some(names)
}

fn longest_rising(places: &[usize]) -> BTreeSet<usize> {
    if places.is_sorted() {
        return places.iter().copied().collect();
    }
    let mut runs: Vec<(usize, Option<usize>)> = Vec::with_capacity(places.len());
    for place in places {
        let best = places
            .iter()
            .zip(&runs)
            .enumerate()
            .filter(|(_, (earlier, _))| *earlier < place)
            .max_by_key(|(_, (_, (length, _)))| *length)
            .map(|(index, (_, (length, _)))| (index, *length));
        runs.push(best.map_or((1, None), |(index, length)| {
            (length.saturating_add(1), Some(index))
        }));
    }
    let mut cursor = runs
        .iter()
        .enumerate()
        .max_by_key(|(_, (length, _))| *length)
        .map(|(index, _)| index);
    let mut kept = BTreeSet::new();
    while let Some(index) = cursor {
        kept.extend(places.get(index));
        cursor = runs.get(index).and_then(|(_, previous)| *previous);
    }
    kept
}

#[derive(Default)]
struct Changes {
    at: Vec<String>,
    out: Vec<String>,
}

impl Changes {
    fn record(&mut self, op: &str, rest: &str) {
        let at = self.at.join(",");
        self.out
            .push(format!(r#"{{"op":"{op}","at":[{at}]{rest}}}"#));
    }

    fn within(&mut self, step: String, visit: impl FnOnce(&mut Self)) {
        self.at.push(step);
        visit(self);
        self.at.pop();
    }

    fn set(&mut self, value: &Document) {
        let mut text = String::from(r#","value":"#);
        value.write(&mut text);
        self.record("set", &text);
    }

    fn compare(&mut self, before: &Document, after: &Document) {
        if before == after {
            return;
        }
        match (before, after) {
            (Document::Object(before), Document::Object(after)) => self.members(before, after),
            (Document::List(old), Document::List(new))
                if old.len().max(new.len()) <= MAX_COMPARED_ROWS =>
            {
                if let (Some(old_names), Some(new_names)) = (identities(old), identities(new)) {
                    let old = old_names.into_iter().zip(old).collect::<Vec<_>>();
                    let new = new_names.into_iter().zip(new).collect::<Vec<_>>();
                    self.records(&old, &new);
                } else {
                    self.rows(old, new);
                }
            }
            _ => self.set(after),
        }
    }

    fn members(&mut self, before: &[(String, Document)], after: &[(String, Document)]) {
        let old = before
            .iter()
            .map(|(name, value)| (name.as_str(), value))
            .collect::<BTreeMap<_, _>>();
        for (name, _) in before {
            if !after.iter().any(|(kept, _)| kept == name) {
                self.within(quoted(name), |changes| changes.record("remove", ""));
            }
        }
        for (name, value) in after {
            self.within(quoted(name), |changes| {
                if let Some(held) = old.get(name.as_str()) {
                    changes.compare(held, value);
                } else {
                    changes.set(value);
                }
            });
        }
    }

    fn records(&mut self, old: &[(&str, &Document)], new: &[(&str, &Document)]) {
        let places = old
            .iter()
            .enumerate()
            .map(|(place, (name, _))| (*name, place))
            .keyed();
        let wanted = new.iter().map(|(name, _)| *name).collect::<BTreeSet<_>>();
        for (name, _) in old {
            if !wanted.contains(name) {
                self.within((*name).to_owned(), |changes| changes.record("remove", ""));
            }
        }
        let kept = new
            .iter()
            .filter_map(|(name, _)| places.get(name).copied())
            .collect::<Vec<_>>();
        let settled = longest_rising(&kept);
        let mut previous = "null";
        for (name, record) in new {
            match places.get(name) {
                None => {
                    let mut text = format!(r#","after":{previous},"value":"#);
                    record.write(&mut text);
                    self.record("insert", &text);
                }
                Some(place) if !settled.contains(place) => {
                    let text = format!(r#","after":{previous}"#);
                    self.within((*name).to_owned(), |changes| changes.record("move", &text));
                }
                Some(_) => {}
            }
            previous = name;
        }
        for (name, record) in new {
            if let Some((_, held)) = places.get(name).and_then(|place| old.get(*place)) {
                self.within((*name).to_owned(), |changes| changes.compare(held, record));
            }
        }
    }

    fn rows(&mut self, old: &[Document], new: &[Document]) {
        let mut unused: BTreeMap<&Document, VecDeque<usize>> = BTreeMap::new();
        for (place, row) in old.iter().enumerate() {
            unused.entry(row).or_default().push_back(place);
        }
        let matched = new
            .iter()
            .map(|row| unused.get_mut(row).and_then(VecDeque::pop_front))
            .collect::<Vec<_>>();
        let kept = longest_rising(&matched.iter().flatten().copied().collect::<Vec<_>>());
        let mut start = 0_usize;
        let mut consumed = 0_usize;
        let mut added = Vec::new();
        for (index, (row, place)) in new.iter().zip(matched).enumerate() {
            let Some(place) = place.filter(|place| kept.contains(place)) else {
                added.push(row.clone());
                continue;
            };
            self.splice(start, place.saturating_sub(consumed), &added);
            added.clear();
            start = index.saturating_add(1);
            consumed = place.saturating_add(1);
        }
        self.splice(start, old.len().saturating_sub(consumed), &added);
    }

    fn splice(&mut self, start: usize, removed: usize, added: &[Document]) {
        if removed == 0 && added.is_empty() {
            return;
        }
        let mut text = format!(r#","start":{start},"remove":{removed},"insert":"#);
        write_list(added, &mut text);
        self.record("splice", &text);
    }
}

pub(super) fn between(before: &str, after: &str) -> Option<String> {
    let before = Document::parse(before)?;
    let latest = Document::parse(after)?;
    let mut changes = Changes::default();
    changes.compare(&before, &latest);
    let text = format!("[{}]", changes.out.join(","));
    (text.len() < after.len()).then_some(text)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod parse_laws {
    use norn_testkit::hegel::TestCase;
    use norn_testkit::hegel::generators as gs;

    use super::{Document, MAX_DEPTH, quoted};

    const SCALARS: [&str; 9] = [
        "null",
        "true",
        "-0",
        "1.50",
        "12e-3",
        "123456789012345678901234567890",
        r#""""#,
        r#""\\\"\u00e9,]}""#,
        r#""\\""#,
    ];
    const SPACES: [&str; 4] = ["", " ", "\n\t", "\r\n  "];

    fn at_most(tc: &TestCase, most: usize) -> usize {
        tc.draw(gs::integers::<usize>().max_value(most))
    }

    fn space(tc: &TestCase, spaced: &mut String) {
        spaced.push_str(SPACES.get(at_most(tc, 3)).copied().unwrap_or_default());
    }

    fn put(text: &str, compact: &mut String, spaced: &mut String) {
        compact.push_str(text);
        spaced.push_str(text);
    }

    fn spelled(tc: &TestCase, name: &str) -> String {
        let mut text = String::from("\"");
        for unit in name.encode_utf16() {
            let written = char::from_u32(unit.into())
                .filter(|letter| letter.is_alphanumeric() && tc.draw(gs::booleans()));
            match written {
                Some(letter) => text.push(letter),
                None => text.extend(["\\u", &format!("{unit:04x}")]),
            }
        }
        text.push('"');
        text
    }

    fn grow(tc: &TestCase, depth: usize, compact: &mut String, spaced: &mut String) {
        space(tc, spaced);
        let kind = if depth == 0 { 0 } else { at_most(tc, 3) };
        let (open, close) = match kind {
            2 => ("{", "}"),
            3 => ("[", "]"),
            1 => {
                let text = tc.draw(gs::text().max_size(6));
                put(&quoted(&text), compact, spaced);
                space(tc, spaced);
                return;
            }
            _ => {
                let scalar = SCALARS.get(at_most(tc, 8)).copied().unwrap_or("null");
                put(scalar, compact, spaced);
                space(tc, spaced);
                return;
            }
        };
        put(open, compact, spaced);
        for index in 0..at_most(tc, 3) {
            if index > 0 {
                put(",", compact, spaced);
            }
            if kind == 2 {
                space(tc, spaced);
                let name = tc.draw(gs::text().max_size(4));
                compact.push_str(&quoted(&name));
                spaced.push_str(&spelled(tc, &name));
                space(tc, spaced);
                put(":", compact, spaced);
            }
            grow(tc, depth.saturating_sub(1), compact, spaced);
        }
        space(tc, spaced);
        put(close, compact, spaced);
        space(tc, spaced);
    }

    #[hegel::test(crate::hegel_cases(300))]
    fn a_document_keeps_every_member_and_every_scalar_as_it_was_written(tc: TestCase) {
        let (mut compact, mut spaced) = (String::new(), String::new());
        grow(&tc, 3, &mut compact, &mut spaced);
        for text in [&compact, &spaced] {
            let mut written = String::new();
            if let Some(document) = Document::parse(text) {
                document.write(&mut written);
            }
            assert_eq!(written, compact);
        }
        let deep = at_most(&tc, MAX_DEPTH.saturating_mul(2));
        let nested = format!("{}{}", "[".repeat(deep), "]".repeat(deep));
        assert_eq!(
            Document::parse(&nested).is_some(),
            (1..=MAX_DEPTH).contains(&deep)
        );
        let cut = at_most(&tc, compact.chars().count());
        let part: String = compact.chars().take(cut).collect();
        assert_eq!(
            Document::parse(&part).is_some(),
            serde_json::from_str::<&serde_json::value::RawValue>(&part).is_ok()
        );
    }
}
