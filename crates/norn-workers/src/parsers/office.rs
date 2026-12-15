use std::collections::BTreeMap;

use quick_xml::{
    Reader, XmlVersion,
    events::{BytesStart, Event},
};
use serde::{Deserialize, Serialize};

use super::Attachment;
use crate::{
    EvidenceProvenance, Loss, LossKind, Parsed, Result, ResultExt as _, WorkerError, invalid,
    limit_input, loss, media::archive,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OfficeFormat {
    Docx,
    Pptx,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Block {
    Paragraph(String),
    Table(Vec<Vec<String>>),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum SectionKind {
    Document,
    Header,
    Footer,
    Slide,
    SpeakerNotes,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub part: String,
    pub kind: SectionKind,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OfficeDocument {
    pub sections: Vec<Section>,
    pub attachments: Vec<Attachment>,
}

/// Parse OOXML packages in document or presentation order. Embedded bytes are
/// hashed without following external relationships.
pub fn parse(bytes: &[u8], format: OfficeFormat) -> Result<Parsed<OfficeDocument>> {
    limit_input(bytes)?;
    let contents = archive::unpack(bytes, archive::ArchiveFormat::Zip)?;
    let entries: BTreeMap<_, _> = contents
        .value
        .iter()
        .map(|entry| (entry.name.as_str(), entry.bytes.as_slice()))
        .collect();
    let mut losses = vec![loss(
        LossKind::Layout,
        "OOXML",
        "styles, positioning, and visual media are not rendered",
    )];
    let section_parts = match format {
        OfficeFormat::Docx => word_parts(&entries)?,
        OfficeFormat::Pptx => presentation_parts(&entries)?,
    };
    let mut sections = Vec::new();
    for (part, kind) in section_parts {
        let xml = entries
            .get(part.as_str())
            .ok_or_else(|| invalid("OOXML", format!("missing {part}")))?;
        let blocks = blocks(xml, &part, &mut losses)?;
        sections.push(Section { part, kind, blocks });
    }
    let attachments = entries
        .iter()
        .filter(|(name, _)| {
            name.starts_with("word/media/")
                || name.starts_with("word/embeddings/")
                || name.starts_with("ppt/media/")
                || name.starts_with("ppt/embeddings/")
        })
        .map(|(name, data)| Attachment {
            name: (*name).to_owned(),
            media_type: content_type(name).to_owned(),
            evidence: EvidenceProvenance::of(data),
        })
        .collect();
    Ok(Parsed {
        value: OfficeDocument {
            sections,
            attachments,
        },
        source: contents.source,
        losses,
    })
}

fn word_parts(entries: &BTreeMap<&str, &[u8]>) -> Result<Vec<(String, SectionKind)>> {
    if !entries.contains_key("word/document.xml") {
        return Err(invalid("DOCX", "missing word/document.xml"));
    }
    let mut parts = vec![("word/document.xml".into(), SectionKind::Document)];
    for &path in entries.keys().filter(|path| {
        std::path::Path::new(path)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("xml"))
    }) {
        if path.starts_with("word/header") {
            parts.push((path.to_owned(), SectionKind::Header));
        } else if path.starts_with("word/footer") {
            parts.push((path.to_owned(), SectionKind::Footer));
        }
    }
    Ok(parts)
}

fn presentation_parts(entries: &BTreeMap<&str, &[u8]>) -> Result<Vec<(String, SectionKind)>> {
    let xml = entries
        .get("ppt/presentation.xml")
        .ok_or_else(|| invalid("PPTX", "missing presentation part"))?;
    let ids = elements(xml, "sldId", Some("sldIdLst"), |tag| {
        let id = tag
            .attributes()
            .filter_map(std::result::Result::ok)
            .find(|attribute| attribute.key.as_ref().ends_with(":id"))
            .ok_or_else(|| invalid("PPTX", "missing slide relationship ID"))?;
        id.normalized_value(XmlVersion::Implicit1_0)
            .map(std::borrow::Cow::into_owned)
            .or_invalid("PPTX")
    })?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let xml = entries
        .get("ppt/_rels/presentation.xml.rels")
        .ok_or_else(|| invalid("PPTX", "missing slide relationships"))?;
    let relationships = relationships(xml)?;
    let slide_targets: BTreeMap<&str, &str> = relationships
        .iter()
        .filter(|(_, _, kind)| kind.ends_with("/slide"))
        .map(|(rel_id, target, _)| (rel_id.as_str(), target.as_str()))
        .collect();
    let mut parts = Vec::new();
    for id in ids {
        let target = slide_targets
            .get(id.as_str())
            .copied()
            .ok_or_else(|| invalid("PPTX", "missing internal slide target"))?;
        let path = resolve_part("ppt", target)?;
        let file = path.rsplit('/').next().unwrap_or(&path);
        let directory = path.rsplit_once('/').map_or("", |(directory, _)| directory);
        let rels = format!("{directory}/_rels/{file}.rels");
        let notes = entries
            .get(rels.as_str())
            .map(|xml| self::relationships(xml))
            .transpose()?;
        parts.push((path.clone(), SectionKind::Slide));
        if let Some(notes) = notes {
            for (_, target, _) in notes
                .iter()
                .filter(|(_, _, kind)| kind.ends_with("/notesSlide"))
            {
                parts.push((resolve_part(directory, target)?, SectionKind::SpeakerNotes));
            }
        }
    }
    Ok(parts)
}

fn relationships(xml: &[u8]) -> Result<Vec<(String, String, String)>> {
    let candidates = elements(xml, "Relationship", None, |tag| {
        if tag
            .try_get_attribute("TargetMode")
            .or_invalid("OOXML")?
            .is_some_and(|attr| attr.value.as_ref() == "External")
        {
            return Ok(None);
        }
        let attribute = |name| {
            tag.try_get_attribute(name)
                .or_invalid("OOXML")?
                .ok_or_else(|| invalid("OOXML", format!("missing relationship attribute {name}")))?
                .normalized_value(XmlVersion::Implicit1_0)
                .map(std::borrow::Cow::into_owned)
                .or_invalid("OOXML")
        };
        Ok(Some((
            attribute("Id")?,
            attribute("Target")?,
            attribute("Type")?,
        )))
    })?;
    Ok(candidates.into_iter().flatten().collect())
}

fn elements<T>(
    xml: &[u8],
    name: &str,
    parent: Option<&str>,
    mut parse: impl FnMut(&BytesStart<'_>) -> Result<T>,
) -> Result<Vec<T>> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut items = Vec::new();
    let mut ancestors = Vec::new();
    loop {
        match reader.read_event().or_invalid("OOXML")? {
            Event::Start(tag) => {
                let local_name = tag.local_name();
                let local_name: &str = local_name.as_ref();
                if local_name == name
                    && (parent.is_none() || ancestors.len() == 2 && ancestors.last() == Some(&true))
                {
                    items.push(parse(&tag)?);
                }
                ancestors.push(parent == Some(local_name));
            }
            Event::End(_) => {
                ancestors.pop();
            }
            Event::DocType(_) => return Err(invalid("OOXML", "DTD declarations are unsupported")),
            Event::Eof => return Ok(items),
            Event::Empty(_)
            | Event::Text(_)
            | Event::CData(_)
            | Event::Comment(_)
            | Event::Decl(_)
            | Event::PI(_)
            | Event::GeneralRef(_) => {}
        }
    }
}

fn resolve_part(base: &str, target: &str) -> Result<String> {
    if target.contains([':', '\\', '?', '#']) {
        return Err(invalid("OOXML", "invalid relationship target"));
    }
    let mut segments: Vec<_> = if target.starts_with('/') {
        Vec::new()
    } else {
        base.split('/').collect()
    };
    for part in target.trim_start_matches('/').split('/') {
        match part {
            "." | "" => {}
            ".." => {
                segments
                    .pop()
                    .ok_or_else(|| invalid("OOXML", "relationship escapes the package"))?;
            }
            _ => segments.push(part),
        }
    }
    Ok(segments.join("/"))
}

#[derive(Default)]
struct Extract {
    blocks: Vec<Block>,
    text: String,
    cell: Vec<String>,
    row: Vec<String>,
    table: Vec<Vec<String>>,
    table_depth: usize,
}

fn blocks(xml: &[u8], part: &str, losses: &mut Vec<Loss>) -> Result<Vec<Block>> {
    std::str::from_utf8(xml).or_invalid("OOXML UTF-8")?;
    let mut reader = Reader::from_reader(xml);
    let mut state = Extract::default();
    let mut in_text_stack = Vec::with_capacity(16);
    loop {
        match reader.read_event().or_invalid("OOXML")? {
            Event::Start(tag) => {
                let name = tag.local_name();
                if in_text_stack.len() >= 128 {
                    return Err(WorkerError::Limit("OOXML XML nesting"));
                }
                let local = name.as_ref();
                in_text_stack.push(local == "t");
                if local == "tbl" {
                    state.table_depth = state.table_depth.saturating_add(1);
                    if state.table_depth == 2 {
                        losses.push(loss(
                            LossKind::Layout,
                            part,
                            "nested table structure omitted",
                        ));
                    }
                }
            }
            Event::End(tag) => {
                in_text_stack
                    .pop()
                    .ok_or_else(|| invalid("OOXML", "unexpected closing element"))?;
                state.end(tag.local_name().as_ref());
            }
            Event::Empty(tag) if state.table_depth <= 1 => match tag.local_name().as_ref() {
                "ta" => state.text.push('\t'),
                "br" => state.text.push('\n'),
                _ => {}
            },
            Event::Text(text) if state.table_depth <= 1 && in_text_stack.last() == Some(&true) => {
                state
                    .text
                    .push_str(&text.xml_content(XmlVersion::Implicit1_0));
            }
            Event::CData(text) if state.table_depth <= 1 && in_text_stack.last() == Some(&true) => {
                state
                    .text
                    .push_str(&text.xml_content(XmlVersion::Implicit1_0));
            }
            Event::GeneralRef(reference)
                if state.table_depth <= 1 && in_text_stack.last() == Some(&true) =>
            {
                let entity: &str = &reference;
                match entity {
                    "amp" => state.text.push('&'),
                    "lt" => state.text.push('<'),
                    "gt" => state.text.push('>'),
                    "quot" => state.text.push('"'),
                    "apos" => state.text.push('\''),
                    _ => {
                        let escaped = format!("&{entity};");
                        state
                            .text
                            .push_str(&quick_xml::escape::unescape(&escaped).or_invalid("OOXML")?);
                    }
                }
            }
            Event::DocType(_) => return Err(invalid("OOXML", "DTD declarations are unsupported")),
            Event::Eof if in_text_stack.is_empty() => return Ok(state.blocks),
            Event::Eof => return Err(invalid("OOXML", "unclosed XML element")),
            Event::Empty(_)
            | Event::Text(_)
            | Event::CData(_)
            | Event::Comment(_)
            | Event::Decl(_)
            | Event::PI(_)
            | Event::GeneralRef(_) => {}
        }
    }
}

impl Extract {
    fn end(&mut self, tag: &str) {
        if self.table_depth <= 1 {
            match tag {
                "p" => {
                    let text = std::mem::take(&mut self.text);
                    if self.table_depth == 1 {
                        self.cell.push(text);
                    } else if !text.trim().is_empty() {
                        self.blocks.push(Block::Paragraph(text));
                    }
                }
                "tc" if self.table_depth == 1 => {
                    self.row.push(self.cell.join("\n"));
                    self.cell.clear();
                }
                "tr" if self.table_depth == 1 => self.table.push(std::mem::take(&mut self.row)),
                "tbl" if self.table_depth == 1 => self
                    .blocks
                    .push(Block::Table(std::mem::take(&mut self.table))),
                _ => {}
            }
        }
        if tag == "tbl" {
            self.table_depth = self.table_depth.saturating_sub(1);
        }
    }
}

fn content_type(name: &str) -> &'static str {
    match name.rsplit('.').next() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    }
}
