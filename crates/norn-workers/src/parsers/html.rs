use std::fmt::Write as _;

use html5ever::{ParseOpts, parse_document, tendril::TendrilSink};
use markup5ever_rcdom::{Handle, NodeData, RcDom};

use super::text::{self, TextEncoding};
use crate::{Loss, LossKind, Parsed, Result, loss};

/// Extract visible HTML into Markdown without fetching resources or emitting raw HTML.
pub fn parse(bytes: &[u8], encoding: TextEncoding) -> Result<Parsed<String>> {
    let (content, _, losses) = text::decode_borrowing(bytes, encoding)?;
    let (value, losses) = extract(&content, losses)?;
    Ok(Parsed::new(bytes, value, losses))
}

pub(crate) fn extract(html: &str, losses: Vec<Loss>) -> Result<(String, Vec<Loss>)> {
    let dom = parse_document(RcDom::default(), ParseOpts::default()).one(html);
    let mut markdown = Markdown {
        output: String::new(),
        losses,
        table_limit_exceeded: false,
    };
    markdown.node(&dom.document, 0);
    if markdown.table_limit_exceeded {
        return Err(crate::WorkerError::Limit("Markdown table bytes"));
    }
    markdown.output.truncate(markdown.output.trim_end().len());
    Ok((markdown.output, markdown.losses))
}

struct Markdown {
    output: String,
    losses: Vec<Loss>,
    table_limit_exceeded: bool,
}

impl Markdown {
    fn node(&mut self, node: &Handle, depth: usize) {
        if self.table_limit_exceeded || depth > 128 {
            self.note(
                LossKind::UnsupportedContent,
                "HTML nesting exceeded the extraction limit",
            );
            return;
        }
        match &node.data {
            NodeData::Text { contents } => {
                let text = contents.borrow();
                self.text(&text);
            }
            NodeData::Element { name, attrs, .. } => {
                let tag: &str = name.local.as_ref();
                let attrs = attrs.borrow();
                if matches!(
                    tag,
                    "head"
                        | "script"
                        | "style"
                        | "template"
                        | "noscript"
                        | "iframe"
                        | "object"
                        | "embed"
                        | "svg"
                ) || attrs.iter().any(|attr| &*attr.name.local == "hidden")
                {
                    if tag != "head" {
                        self.note(LossKind::UnsupportedContent, format!("omitted <{tag}>"));
                    }
                    return;
                }
                let attr = |name| {
                    attrs
                        .iter()
                        .find(|attr| &*attr.name.local == name)
                        .map(|attr| attr.value.as_ref())
                };
                match tag {
                    "br" => self.output.push_str("  \n"),
                    "img" => {
                        if let Some(alt) = attr("alt") {
                            self.text(alt);
                        }
                        self.note(
                            LossKind::UnsupportedContent,
                            "image represented by alternative text",
                        );
                    }
                    "a" => self.link(node, depth, attr("href")),
                    "pre" => {
                        self.break_lines(2);
                        code_text(node, &mut self.output, depth);
                        self.break_lines(2);
                    }
                    "li" => {
                        self.break_lines(1);
                        self.output.push_str("- ");
                        self.children(node, depth);
                        self.break_lines(1);
                    }
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        self.break_lines(2);
                        let level = tag.bytes().last().unwrap_or(b'1').saturating_sub(b'0');
                        self.output
                            .extend(std::iter::repeat_n('#', usize::from(level)));
                        self.output.push(' ');
                        self.children(node, depth);
                        self.break_lines(2);
                    }
                    "strong" | "b" => self.wrap(node, depth, "**"),
                    "em" | "i" => self.wrap(node, depth, "*"),
                    "table" => self.table(node, depth),
                    "p" | "div" | "article" | "main" | "section" | "ul" | "ol" | "blockquote" => {
                        self.break_lines(2);
                        self.children(node, depth);
                        self.break_lines(2);
                    }
                    _ => self.children(node, depth),
                }
            }
            NodeData::Document => self.children(node, depth),
            NodeData::Doctype { .. }
            | NodeData::Comment { .. }
            | NodeData::ProcessingInstruction { .. } => {}
        }
    }

    fn table(&mut self, node: &Handle, depth: usize) {
        let mut rows = Vec::new();
        table_rows(node, &mut rows, 0);
        let mut rendered = Vec::new();
        let mut header_row = false;
        for row in rows {
            let mut cells = Vec::new();
            for cell in row.children.borrow().iter() {
                let NodeData::Element { name, attrs, .. } = &cell.data else {
                    continue;
                };
                let tag: &str = name.local.as_ref();
                if !matches!(tag, "th" | "td") {
                    continue;
                }
                header_row |= rendered.is_empty() && tag == "th";
                if has_span_attr(&attrs.borrow()) {
                    self.note(LossKind::Layout, "table spans omitted");
                }
                let mut value = Self {
                    output: String::new(),
                    losses: Vec::new(),
                    table_limit_exceeded: false,
                };
                value.children(cell, depth.saturating_add(1));
                if value.table_limit_exceeded {
                    self.table_limit_exceeded = true;
                    return;
                }
                self.losses.extend(value.losses);
                let mut cell_text = String::with_capacity(value.output.len());
                for word in value.output.split_whitespace() {
                    if !cell_text.is_empty() {
                        cell_text.push(' ');
                    }
                    cell_text.push_str(word);
                }
                cells.push(cell_text);
            }
            if !cells.is_empty() {
                rendered.push(cells);
            }
        }
        let width = rendered.iter().map(Vec::len).max().unwrap_or_default();
        if width == 0 {
            return;
        }
        let row_count = rendered
            .len()
            .saturating_add(1)
            .saturating_add(usize::from(!header_row));
        let text_bytes = rendered.iter().flatten().map(String::len).sum::<usize>();
        let padded_bytes = row_count
            .saturating_mul(width.saturating_mul(3).saturating_add(2))
            .saturating_add(width.saturating_mul(3))
            .saturating_add(text_bytes)
            .saturating_add(self.output.len());
        if padded_bytes > crate::MAX_EXPANDED_BYTES {
            self.table_limit_exceeded = true;
            return;
        }
        self.break_lines(2);
        let mut rows = rendered.into_iter();
        let header = if header_row {
            rows.next().unwrap_or_default()
        } else {
            Vec::new()
        };
        self.table_line(&header, width);
        self.output.push('|');
        for _ in 0..width {
            self.output.push_str(" --- |");
        }
        self.output.push('\n');
        for row in rows {
            self.table_line(&row, width);
        }
        self.break_lines(2);
    }

    fn table_line(&mut self, cells: &[String], width: usize) {
        self.output.push('|');
        for index in 0..width {
            self.output.push(' ');
            if let Some(cell) = cells.get(index) {
                self.output.push_str(cell);
            }
            self.output.push_str(" |");
        }
        self.output.push('\n');
    }

    fn children(&mut self, node: &Handle, depth: usize) {
        for child in node.children.borrow().iter() {
            self.node(child, depth.saturating_add(1));
        }
    }

    fn text(&mut self, text: &str) {
        for ch in text.chars() {
            if ch.is_whitespace() {
                if self.output.ends_with(|ch: char| !ch.is_whitespace()) {
                    self.output.push(' ');
                }
                continue;
            }
            if is_markdown_escape(ch) {
                self.output.push('\\');
            }
            self.output.push(ch);
        }
    }

    fn break_lines(&mut self, count: usize) {
        self.output
            .truncate(self.output.trim_end_matches(' ').len());
        if !self.output.is_empty() {
            let existing = self
                .output
                .bytes()
                .rev()
                .take_while(|byte| *byte == b'\n')
                .count();
            self.output
                .extend(std::iter::repeat_n('\n', count.saturating_sub(existing)));
        }
    }

    fn link(&mut self, node: &Handle, depth: usize, href: Option<&str>) {
        if let Some(href) = href.filter(|href| is_safe_href(href)) {
            self.output.push('[');
            self.children(node, depth);
            let _written = write!(self.output, "](<{href}>)");
        } else {
            self.children(node, depth);
            if href.is_some() {
                self.note(
                    LossKind::UnsupportedContent,
                    "omitted relative or unsupported link destination",
                );
            }
        }
    }

    fn wrap(&mut self, node: &Handle, depth: usize, marker: &str) {
        self.output.push_str(marker);
        self.children(node, depth);
        self.output.push_str(marker);
    }

    fn note(&mut self, kind: LossKind, detail: impl Into<String>) {
        if self.losses.len() < 128 {
            self.losses.push(loss(kind, "HTML", detail));
        }
    }
}

fn has_span_attr(attrs: &[html5ever::Attribute]) -> bool {
    attrs
        .iter()
        .any(|attr| matches!(&*attr.name.local, "rowspan" | "colspan"))
}

fn is_markdown_escape(ch: char) -> bool {
    u8::try_from(ch).is_ok_and(|byte| b"\\`*_[]{}<>()#+-.!|".contains(&byte))
}

fn is_safe_href(href: &str) -> bool {
    (href.starts_with("https://") || href.starts_with("http://") || href.starts_with('#'))
        && href.chars().all(|ch| {
            !ch.is_control() && !ch.is_whitespace() && !matches!(ch, '<' | '>' | '\\' | '"')
        })
}

fn table_rows(node: &Handle, rows: &mut Vec<Handle>, depth: usize) {
    if depth > 3 {
        return;
    }
    for child in node.children.borrow().iter() {
        let NodeData::Element { name, .. } = &child.data else {
            continue;
        };
        match &*name.local {
            "tr" => rows.push(std::rc::Rc::clone(child)),
            "thead" | "tbody" | "tfoot" => table_rows(child, rows, depth.saturating_add(1)),
            _ => {}
        }
    }
}

fn code_text(node: &Handle, output: &mut String, depth: usize) {
    if depth > 128 {
        return;
    }
    for child in node.children.borrow().iter() {
        match &child.data {
            NodeData::Text { contents } => {
                for line in contents.borrow().lines() {
                    let _written = writeln!(output, "    {line}");
                }
            }
            NodeData::Element { name, .. } if &*name.local == "code" => {
                code_text(child, output, depth.saturating_add(1));
            }
            NodeData::Document
            | NodeData::Doctype { .. }
            | NodeData::Comment { .. }
            | NodeData::Element { .. }
            | NodeData::ProcessingInstruction { .. } => {}
        }
    }
}
