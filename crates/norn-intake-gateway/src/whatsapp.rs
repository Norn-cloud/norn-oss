//! `WhatsApp` group export parser (`_chat.txt` + media / `.zip` bundles) and
//! multimodal conversational thread pairing.
//!
//! Handles iOS and Android timestamp formats, Arabic and English message bodies,
//! Arabic-Indic numerals, RTL/LTR directional marks, system membership notices,
//! media attachment markers, and exact SHA-256 `core.Evidence` provenance digests.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read as _};

use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;
use norn_ir::{SourceRecordRef, UtcTimestamp};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zip::ZipArchive;

use crate::gateway::{IntakeItemKind, MultimodalEmbedding, sha256_hex};

/// Maximum uncompressed bytes accepted from a `WhatsApp` `.zip` export bundle (64 MiB).
pub const MAX_EXPORT_ZIP_BYTES: u64 = 64 * 1024 * 1024;

/// Errors raised while parsing `WhatsApp` exports or `.zip` archives.
#[derive(Debug, Error)]
pub enum WhatsAppParseError {
    /// Export bundle contained no `_chat.txt` transcript.
    #[error("WhatsApp export bundle does not contain a chat transcript file")]
    MissingTranscript,
    /// Export bundle exceeded the bounded uncompressed size budget.
    #[error(
        "WhatsApp export bundle exceeds maximum uncompressed size ({MAX_EXPORT_ZIP_BYTES} bytes)"
    )]
    BundleTooLarge,
    /// Archive entry path attempted directory traversal or invalid filename syntax.
    #[error("unsafe archive entry path `{0}`")]
    UnsafeEntryPath(String),
    /// ZIP archive decoding or I/O error.
    #[error("failed to read WhatsApp export archive: {0}")]
    Archive(String),
    /// Chat transcript contained no parseable entries.
    #[error("WhatsApp chat transcript contains no parseable messages")]
    EmptyTranscript,
}

/// Date ordering convention used for ambiguous `AA/BB/YYYY` `WhatsApp` exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateOrder {
    /// Day first (`DD/MM/YYYY`), common in MENA, Europe, and Android exports.
    DayFirst,
    /// Month first (`MM/DD/YYYY`), common in US iOS exports.
    MonthFirst,
}

/// Exact SHA-256 `core.Evidence` provenance handle for an attached media artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EvidenceHandle {
    /// Stable `core.Evidence` identifier derived from the content digest.
    pub evidence_id: String,
    /// Original attachment filename within the export.
    pub filename: String,
    /// Inferred MIME type (for example `image/jpeg` or `application/pdf`).
    pub media_type: String,
    /// Exact byte length of the raw media payload.
    pub byte_len: u64,
    /// Lowercase hex SHA-256 digest of the raw media bytes.
    pub sha256: String,
    /// Source provenance reference linking back to the `WhatsApp` export record.
    pub source_ref: SourceRecordRef,
}

/// Parsed media attachment paired with its raw bytes and [`EvidenceHandle`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAttachment {
    /// Immutable SHA-256 `core.Evidence` handle.
    pub evidence: EvidenceHandle,
    /// Raw attachment bytes loaded from the export bundle.
    pub bytes: Vec<u8>,
}

/// Membership or metadata notice emitted by `WhatsApp` inside a group chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SystemEvent {
    /// A group member was added by an admin.
    MemberAdded {
        /// Subject added to the group.
        member: String,
    },
    /// A member joined via invite link.
    MemberJoined {
        /// Subject who joined.
        member: String,
    },
    /// A member voluntarily left the group.
    MemberLeft {
        /// Subject who left.
        member: String,
    },
    /// A member was removed from the group.
    MemberRemoved {
        /// Subject removed from the group.
        member: String,
    },
    /// Group creation notice.
    GroupCreated {
        /// Raw notice text.
        detail: String,
    },
    /// Group subject or icon update.
    SubjectChanged {
        /// Raw notice text.
        detail: String,
    },
    /// Other `WhatsApp` system notice (for example encryption banner).
    Other {
        /// Raw notice text.
        detail: String,
    },
}

/// One parsed user message from a `WhatsApp` group transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMessage {
    /// Stable deterministic identifier (`msg-0001`, ...).
    pub message_id: String,
    /// Zero-based index in transcript order.
    pub sequence_index: usize,
    /// Canonical UTC RFC 3339 timestamp string.
    pub timestamp: UtcTimestamp,
    /// Unix timestamp in seconds for deterministic reply-window math.
    pub epoch_seconds: i64,
    /// Display name or canonical identity of the sender.
    pub sender: String,
    /// UTF-8 message body or attachment caption (Arabic and English preserved).
    pub body: String,
    /// Exact SHA-256 hex digest of the canonical message record.
    pub message_sha256: String,
    /// Source provenance pointer (`whatsapp:{group_id}/{message_id}`).
    pub source_ref: SourceRecordRef,
    /// Optional resolved media attachment with SHA-256 `core.Evidence` handle.
    pub attachment: Option<ParsedAttachment>,
}

/// One system message parsed from a `WhatsApp` group transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedSystemMessage {
    /// Canonical UTC RFC 3339 timestamp.
    pub timestamp: UtcTimestamp,
    /// Unix timestamp in seconds.
    pub epoch_seconds: i64,
    /// Structured system event classification.
    pub event: SystemEvent,
    /// Exact SHA-256 hex digest of the system notice.
    pub notice_sha256: String,
}

/// Complete parsed output of a `WhatsApp` group export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedWhatsAppExport {
    /// Logical group identifier supplied for this export.
    pub group_id: String,
    /// Exact SHA-256 hex digest of the `_chat.txt` transcript bytes.
    pub transcript_sha256: String,
    /// Ordered user messages with resolved media attachments.
    pub messages: Vec<ParsedMessage>,
    /// Ordered system membership/lifecycle notices.
    pub system_messages: Vec<ParsedSystemMessage>,
    /// Distinct sender names observed in user messages.
    pub observed_senders: BTreeSet<String>,
    /// Attachment filenames referenced in `_chat.txt` that were absent from media bytes.
    pub missing_attachments: Vec<String>,
}

/// Parse a `WhatsApp` `.zip` export bundle containing `_chat.txt` and attached media files.
pub fn parse_zip_export(
    zip_bytes: &[u8],
    group_id: &str,
    date_order: DateOrder,
) -> Result<ParsedWhatsAppExport, WhatsAppParseError> {
    let cursor = Cursor::new(zip_bytes);
    let mut archive =
        ZipArchive::new(cursor).map_err(|err| WhatsAppParseError::Archive(err.to_string()))?;
    let mut transcript_text: Option<String> = None;
    let mut media_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut total_uncompressed: u64 = 0;

    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|err| WhatsAppParseError::Archive(err.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        let raw_name = entry
            .name()
            .map_err(|err| WhatsAppParseError::Archive(err.to_string()))?
            .into_owned();
        let file_name = sanitize_archive_basename(&raw_name)?;
        total_uncompressed = total_uncompressed.saturating_add(entry.size());
        if total_uncompressed > MAX_EXPORT_ZIP_BYTES {
            return Err(WhatsAppParseError::BundleTooLarge);
        }
        let mut content = Vec::new();
        entry
            .take(MAX_EXPORT_ZIP_BYTES.saturating_add(1))
            .read_to_end(&mut content)
            .map_err(|err| WhatsAppParseError::Archive(err.to_string()))?;
        let actual_len = u64::try_from(content.len()).unwrap_or(u64::MAX);
        if actual_len > MAX_EXPORT_ZIP_BYTES {
            return Err(WhatsAppParseError::BundleTooLarge);
        }
        if is_transcript_filename(&file_name) && transcript_text.is_none() {
            let decoded = String::from_utf8(content)
                .map_err(|err| WhatsAppParseError::Archive(format!("UTF-8 transcript: {err}")))?;
            transcript_text = Some(decoded);
        } else {
            media_files.insert(file_name, content);
        }
    }

    let transcript = transcript_text.ok_or(WhatsAppParseError::MissingTranscript)?;
    parse_chat_export(group_id, &transcript, &media_files, date_order)
}

/// Parse a `WhatsApp` `_chat.txt` transcript paired with an in-memory media map.
pub fn parse_chat_export(
    group_id: &str,
    transcript: &str,
    media_files: &BTreeMap<String, Vec<u8>>,
    date_order: DateOrder,
) -> Result<ParsedWhatsAppExport, WhatsAppParseError> {
    let transcript_sha256 = sha256_hex(transcript.as_bytes());
    let mut raw_entries: Vec<RawEntry> = Vec::new();

    for raw_line in transcript.lines() {
        let cleaned_line = strip_leading_directional_marks(raw_line).trim_end_matches('\r');
        if let Some(header) = try_parse_line_header(cleaned_line, date_order) {
            raw_entries.push(header);
        } else if let Some(last) = raw_entries.last_mut() {
            if !last.body.is_empty() {
                last.body.push('\n');
            }
            last.body.push_str(cleaned_line);
        }
    }

    if raw_entries.is_empty() {
        return Err(WhatsAppParseError::EmptyTranscript);
    }

    let mut messages = Vec::new();
    let mut system_messages = Vec::new();
    let mut observed_senders = BTreeSet::new();
    let mut missing_attachments = Vec::new();

    for entry in raw_entries {
        if let Some(sender) = entry.sender {
            let seq = messages.len();
            let message_id = format!("msg-{:04}", seq.saturating_add(1));
            let (attachment_name, caption) = extract_attachment_marker(&entry.body);
            let attachment = match attachment_name {
                Some(filename) => {
                    if let Some(bytes) = media_files.get(&filename) {
                        let media_sha = sha256_hex(bytes);
                        let evidence_id =
                            format!("ev-{}", media_sha.get(..16).unwrap_or(media_sha.as_str()));
                        let handle = EvidenceHandle {
                            evidence_id,
                            filename: filename.clone(),
                            media_type: infer_media_type(&filename).to_owned(),
                            byte_len: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                            sha256: media_sha,
                            source_ref: SourceRecordRef::new(
                                "whatsapp",
                                format!("{group_id}/{message_id}/{filename}"),
                            ),
                        };
                        Some(ParsedAttachment {
                            evidence: handle,
                            bytes: bytes.clone(),
                        })
                    } else {
                        missing_attachments.push(filename);
                        None
                    }
                }
                None => None,
            };
            let attachment_digest = attachment
                .as_ref()
                .map_or("", |att| att.evidence.sha256.as_str());
            let canonical_msg = format!(
                "{}|{}|{}|{}|{}",
                group_id,
                entry.timestamp.as_str(),
                sender,
                caption,
                attachment_digest
            );
            let message_sha256 = sha256_hex(canonical_msg.as_bytes());
            observed_senders.insert(sender.clone());
            messages.push(ParsedMessage {
                message_id: message_id.clone(),
                sequence_index: seq,
                timestamp: entry.timestamp,
                epoch_seconds: entry.epoch_seconds,
                sender,
                body: caption,
                message_sha256,
                source_ref: SourceRecordRef::new("whatsapp", format!("{group_id}/{message_id}")),
                attachment,
            });
        } else {
            let event = classify_system_event(&entry.body);
            let notice_sha256 = sha256_hex(
                format!("{}|{}|{}", group_id, entry.timestamp.as_str(), entry.body).as_bytes(),
            );
            system_messages.push(ParsedSystemMessage {
                timestamp: entry.timestamp,
                epoch_seconds: entry.epoch_seconds,
                event,
                notice_sha256,
            });
        }
    }

    Ok(ParsedWhatsAppExport {
        group_id: group_id.to_owned(),
        transcript_sha256,
        messages,
        system_messages,
        observed_senders,
        missing_attachments,
    })
}

/// Configuration controlling conversational thread pairing over turns and embeddings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PairingConfig {
    /// Maximum elapsed seconds between anchor message and follow-up reply.
    pub max_window_seconds: i64,
    /// Minimum `EmbeddingGemma 2` cosine similarity required to pair two turns.
    pub min_cosine_similarity: f64,
    /// Combined proximity + semantic score threshold required to emit a link.
    pub combined_score_threshold: f64,
}

impl Default for PairingConfig {
    fn default() -> Self {
        Self {
            max_window_seconds: 1_800,
            min_cosine_similarity: 0.65,
            combined_score_threshold: 0.60,
        }
    }
}

/// Semantic category of a paired conversational thread link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadPairingKind {
    /// Incoming product photo linked to a follow-up unit price quote.
    ProductPriceThread,
    /// Incoming product photo linked to a follow-up discount approval.
    ProductDiscountThread,
    /// Scale photo linked to a follow-up confirmation or caption reply.
    ScaleConfirmationThread,
    /// General multi-turn conversational link within the reply window.
    RelatedReply,
}

/// Input turn descriptor supplied to [`pair_conversational_threads`].
#[derive(Debug, Clone)]
pub struct PairingCandidate<'a> {
    /// Stable message identifier.
    pub message_id: &'a str,
    /// Unix timestamp in seconds.
    pub epoch_seconds: i64,
    /// Classified [`IntakeItemKind`] for this turn.
    pub kind: IntakeItemKind,
    /// Shared 768-dim `EmbeddingGemma 2` vector for this turn.
    pub embedding: &'a MultimodalEmbedding,
}

/// One linked anchor-to-reply pair produced by conversational thread pairing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationalPair {
    /// Earlier anchor message identifier (for example the product photo turn).
    pub anchor_message_id: String,
    /// Follow-up reply message identifier (for example manager price/discount turn).
    pub reply_message_id: String,
    /// Elapsed seconds between anchor and reply.
    pub temporal_delta_seconds: i64,
    /// `EmbeddingGemma 2` multimodal cosine similarity between anchor and reply.
    pub embedding_cosine_similarity: f64,
    /// Combined temporal proximity and semantic similarity score in `[0.0, 1.0]`.
    pub combined_score: f64,
    /// Category of the paired conversational thread.
    pub pairing_kind: ThreadPairingKind,
}

/// Pair sequential and reply turns using temporal proximity AND `EmbeddingGemma 2` similarity.
#[must_use]
pub fn pair_conversational_threads(
    candidates: &[PairingCandidate<'_>],
    config: &PairingConfig,
) -> Vec<ConversationalPair> {
    let mut pairs = Vec::new();
    let window = f64::from(u32::try_from(config.max_window_seconds.max(1)).unwrap_or(u32::MAX));

    for (reply_idx, reply) in candidates.iter().enumerate() {
        let Some(target_anchor_kinds) = expected_anchor_kinds(reply.kind) else {
            continue;
        };
        let mut best: Option<ConversationalPair> = None;
        for anchor in candidates.get(..reply_idx).unwrap_or_default() {
            if !target_anchor_kinds.contains(&anchor.kind) {
                continue;
            }
            let delta = reply.epoch_seconds.saturating_sub(anchor.epoch_seconds);
            if delta < 0 || delta > config.max_window_seconds {
                continue;
            }
            let similarity = anchor.embedding.cosine_similarity(reply.embedding);
            if similarity < config.min_cosine_similarity {
                continue;
            }
            let delta_f = f64::from(u32::try_from(delta).unwrap_or(u32::MAX));
            let temporal_score = (1.0 - (delta_f / window)).clamp(0.0, 1.0);
            let combined = (0.75 * similarity) + (0.25 * temporal_score);
            if combined < config.combined_score_threshold {
                continue;
            }
            let pairing_kind = classify_pair_kind(anchor.kind, reply.kind);
            let candidate_pair = ConversationalPair {
                anchor_message_id: anchor.message_id.to_owned(),
                reply_message_id: reply.message_id.to_owned(),
                temporal_delta_seconds: delta,
                embedding_cosine_similarity: similarity,
                combined_score: combined,
                pairing_kind,
            };
            let is_better = best
                .as_ref()
                .is_none_or(|current| candidate_pair.combined_score > current.combined_score);
            if is_better {
                best = Some(candidate_pair);
            }
        }
        if let Some(found) = best {
            pairs.push(found);
        }
    }
    pairs
}

const fn expected_anchor_kinds(reply_kind: IntakeItemKind) -> Option<&'static [IntakeItemKind]> {
    match reply_kind {
        IntakeItemKind::PriceQuote | IntakeItemKind::DiscountApproval => {
            Some(&[IntakeItemKind::ProductPhoto])
        }
        IntakeItemKind::ScaleWeight => Some(&[IntakeItemKind::ScaleWeight]),
        IntakeItemKind::PaperInvoice
        | IntakeItemKind::BankTransfer
        | IntakeItemKind::EmployeeSchedule
        | IntakeItemKind::AttendanceSheet
        | IntakeItemKind::ProductPhoto
        | IntakeItemKind::ManagementDiscussion
        | IntakeItemKind::CasualOther => None,
    }
}

const fn classify_pair_kind(
    anchor_kind: IntakeItemKind,
    reply_kind: IntakeItemKind,
) -> ThreadPairingKind {
    if matches!(anchor_kind, IntakeItemKind::ProductPhoto)
        && matches!(reply_kind, IntakeItemKind::PriceQuote)
    {
        ThreadPairingKind::ProductPriceThread
    } else if matches!(anchor_kind, IntakeItemKind::ProductPhoto)
        && matches!(reply_kind, IntakeItemKind::DiscountApproval)
    {
        ThreadPairingKind::ProductDiscountThread
    } else if matches!(anchor_kind, IntakeItemKind::ScaleWeight)
        && matches!(reply_kind, IntakeItemKind::ScaleWeight)
    {
        ThreadPairingKind::ScaleConfirmationThread
    } else {
        ThreadPairingKind::RelatedReply
    }
}

struct RawEntry {
    timestamp: UtcTimestamp,
    epoch_seconds: i64,
    sender: Option<String>,
    body: String,
}

fn sanitize_archive_basename(raw_name: &str) -> Result<String, WhatsAppParseError> {
    if raw_name.starts_with('/') || raw_name.starts_with('\\') {
        return Err(WhatsAppParseError::UnsafeEntryPath(raw_name.to_owned()));
    }
    for segment in raw_name.split(['/', '\\']) {
        if segment == ".." {
            return Err(WhatsAppParseError::UnsafeEntryPath(raw_name.to_owned()));
        }
    }
    let basename = raw_name.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if basename.is_empty() {
        return Err(WhatsAppParseError::UnsafeEntryPath(raw_name.to_owned()));
    }
    Ok(basename.to_owned())
}

fn is_transcript_filename(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower == "_chat.txt"
        || (lower.starts_with("whatsapp chat")
            && std::path::Path::new(file_name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("txt")))
}

fn strip_leading_directional_marks(input: &str) -> &str {
    input.trim_start_matches(|ch: char| {
        matches!(
            ch,
            '\u{FEFF}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
    })
}

fn strip_all_directional_marks(input: &str) -> String {
    input
        .chars()
        .filter(|ch| {
            !matches!(
                ch,
                '\u{FEFF}'
                    | '\u{200E}'
                    | '\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2066}'..='\u{2069}'
            )
        })
        .collect()
}

/// Normalize Arabic-Indic (`٠..٩`) and Eastern Arabic-Indic (`۰..۹`) digits to ASCII.
#[must_use]
pub fn normalize_arabic_indic_digits(input: &str) -> String {
    input
        .chars()
        .map(|ch| match ch {
            '\u{0660}' | '\u{06F0}' => '0',
            '\u{0661}' | '\u{06F1}' => '1',
            '\u{0662}' | '\u{06F2}' => '2',
            '\u{0663}' | '\u{06F3}' => '3',
            '\u{0664}' | '\u{06F4}' => '4',
            '\u{0665}' | '\u{06F5}' => '5',
            '\u{0666}' | '\u{06F6}' => '6',
            '\u{0667}' | '\u{06F7}' => '7',
            '\u{0668}' | '\u{06F8}' => '8',
            '\u{0669}' | '\u{06F9}' => '9',
            '\u{060C}' => ',',
            other => other,
        })
        .collect()
}

fn try_parse_line_header(line: &str, date_order: DateOrder) -> Option<RawEntry> {
    let (stamp_raw, rest) = if let Some(after_open) = line.strip_prefix('[') {
        let (stamp, after_close) = after_open.split_once("] ")?;
        (stamp, after_close)
    } else if let Some((stamp, after_dash)) = line.split_once(" - ") {
        (stamp, after_dash)
    } else {
        return None;
    };

    let (timestamp, epoch_seconds) = parse_whatsapp_timestamp(stamp_raw, date_order)?;
    let clean_rest = strip_leading_directional_marks(rest);
    let (sender, body) = if let Some((raw_sender, raw_body)) = clean_rest.split_once(": ") {
        let candidate_sender = strip_all_directional_marks(raw_sender).trim().to_owned();
        if candidate_sender.is_empty() || candidate_sender.contains('\n') {
            (None, clean_rest.to_owned())
        } else {
            (
                Some(candidate_sender),
                strip_leading_directional_marks(raw_body).to_owned(),
            )
        }
    } else {
        (None, clean_rest.to_owned())
    };
    Some(RawEntry {
        timestamp,
        epoch_seconds,
        sender,
        body,
    })
}

fn parse_whatsapp_timestamp(raw: &str, date_order: DateOrder) -> Option<(UtcTimestamp, i64)> {
    let normalized = normalize_arabic_indic_digits(&strip_all_directional_marks(raw));
    let (date_part, time_part) = normalized.split_once(',')?;
    let date = parse_date(date_part.trim(), date_order)?;
    let time = parse_time(time_part.trim())?;
    let dt = DateTime::from_parts(date, time);
    let zoned = dt.to_zoned(TimeZone::UTC).ok()?;
    let ts = zoned.timestamp();
    Some((UtcTimestamp(ts.to_string()), ts.as_second()))
}

fn parse_date(input: &str, date_order: DateOrder) -> Option<Date> {
    if let Some((y_str, rest)) = input.split_once('-') {
        let (m_str, d_str) = rest.split_once('-')?;
        let year = y_str.parse::<i16>().ok()?;
        let month = m_str.parse::<i8>().ok()?;
        let day = d_str.parse::<i8>().ok()?;
        return Date::new(year, month, day).ok();
    }
    let sep = if input.contains('/') { '/' } else { '.' };
    let mut parts = input.split(sep);
    let first = parts.next()?.trim().parse::<i16>().ok()?;
    let second = parts.next()?.trim().parse::<i16>().ok()?;
    let third = parts.next()?.trim().parse::<i16>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let year = if third < 100 {
        third.saturating_add(2000)
    } else {
        third
    };
    let (day, month) = match date_order {
        DateOrder::DayFirst => (first, second),
        DateOrder::MonthFirst => (second, first),
    };
    let month_i8 = i8::try_from(month).ok()?;
    let day_i8 = i8::try_from(day).ok()?;
    Date::new(year, month_i8, day_i8).ok()
}

fn parse_time(input: &str) -> Option<Time> {
    let trimmed = input.trim();
    let lower = trimmed.to_ascii_lowercase();
    let (meridiem, core) = if let Some(prefix) = lower.strip_suffix(" am") {
        (Some(Meridiem::Am), prefix.trim())
    } else if let Some(prefix) = lower.strip_suffix(" pm") {
        (Some(Meridiem::Pm), prefix.trim())
    } else if let Some(prefix) = trimmed.strip_suffix(" ص") {
        (Some(Meridiem::Am), prefix.trim())
    } else if let Some(prefix) = trimmed.strip_suffix(" م") {
        (Some(Meridiem::Pm), prefix.trim())
    } else {
        (None, trimmed)
    };
    let mut parts = core.split(':');
    let mut hour = parts.next()?.trim().parse::<i8>().ok()?;
    let minute = parts.next()?.trim().parse::<i8>().ok()?;
    let second = match parts.next() {
        Some(sec) => sec.trim().parse::<i8>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    match meridiem {
        Some(Meridiem::Am) if hour == 12 => {
            hour = 0;
        }
        Some(Meridiem::Pm) if hour < 12 => {
            hour = hour.saturating_add(12);
        }
        Some(Meridiem::Am | Meridiem::Pm) | None => {}
    }
    Time::new(hour, minute, second, 0).ok()
}

#[derive(Clone, Copy)]
enum Meridiem {
    Am,
    Pm,
}

fn extract_attachment_marker(body: &str) -> (Option<String>, String) {
    let cleaned = strip_all_directional_marks(body);
    if let Some(start_idx) = cleaned.find("<attached:")
        && let Some(after_tag) = cleaned.get(start_idx.saturating_add("<attached:".len())..)
        && let Some(end_rel) = after_tag.find('>')
    {
        let filename = after_tag.get(..end_rel).unwrap_or("").trim().to_owned();
        let before = cleaned.get(..start_idx).unwrap_or("").trim();
        let after = after_tag
            .get(end_rel.saturating_add(1)..)
            .unwrap_or("")
            .trim();
        let caption = join_caption(before, after);
        if !filename.is_empty() {
            return (Some(filename), caption);
        }
    }

    let mut attachment_name: Option<String> = None;
    let mut caption_lines = Vec::new();
    for line in cleaned.lines() {
        let trimmed = line.trim();
        if attachment_name.is_none()
            && let Some(prefix) = trimmed.strip_suffix(" (file attached)")
        {
            let name = prefix.trim();
            if !name.is_empty() {
                attachment_name = Some(name.to_owned());
                continue;
            }
        }
        caption_lines.push(trimmed);
    }
    if attachment_name.is_some() {
        let caption = caption_lines
            .into_iter()
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        return (attachment_name, caption);
    }
    (None, cleaned.trim().to_owned())
}

fn join_caption(before: &str, after: &str) -> String {
    match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (false, true) => before.to_owned(),
        (true, false) => after.to_owned(),
        (false, false) => format!("{before}\n{after}"),
    }
}

fn classify_system_event(raw: &str) -> SystemEvent {
    let text = strip_all_directional_marks(raw).trim().to_owned();
    let lower = text.to_ascii_lowercase();
    if let Some((_, added)) = text.split_once(" added ") {
        return SystemEvent::MemberAdded {
            member: added.trim_end_matches('.').trim().to_owned(),
        };
    }
    if let Some((_, added)) = text.split_once(" أضاف ") {
        return SystemEvent::MemberAdded {
            member: added.trim_end_matches('.').trim().to_owned(),
        };
    }
    if let Some((who, _)) = text.split_once(" joined") {
        return SystemEvent::MemberJoined {
            member: who.trim().to_owned(),
        };
    }
    if let Some((who, _)) = text.split_once(" انضم") {
        return SystemEvent::MemberJoined {
            member: who.trim().to_owned(),
        };
    }
    if let Some((who, _)) = text.split_once(" left") {
        return SystemEvent::MemberLeft {
            member: who.trim().to_owned(),
        };
    }
    if let Some((who, _)) = text.split_once(" غادر") {
        return SystemEvent::MemberLeft {
            member: who.trim().to_owned(),
        };
    }
    if let Some((_, removed)) = text.split_once(" removed ") {
        return SystemEvent::MemberRemoved {
            member: removed.trim_end_matches('.').trim().to_owned(),
        };
    }
    if lower.contains("created group") || text.contains("أنشأ المجموعة") {
        return SystemEvent::GroupCreated { detail: text };
    }
    if lower.contains("changed the subject") || lower.contains("changed the group") {
        return SystemEvent::SubjectChanged { detail: text };
    }
    SystemEvent::Other { detail: text }
}

fn infer_media_type(filename: &str) -> &'static str {
    let Some(ext) = std::path::Path::new(filename)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
    else {
        return "application/octet-stream";
    };
    if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") {
        "image/jpeg"
    } else if ext.eq_ignore_ascii_case("png") {
        "image/png"
    } else if ext.eq_ignore_ascii_case("webp") {
        "image/webp"
    } else if ext.eq_ignore_ascii_case("pdf") {
        "application/pdf"
    } else if ext.eq_ignore_ascii_case("opus") || ext.eq_ignore_ascii_case("ogg") {
        "audio/ogg"
    } else if ext.eq_ignore_ascii_case("mp4") {
        "video/mp4"
    } else {
        "application/octet-stream"
    }
}
