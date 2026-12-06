//! End-to-end multimodal `WhatsApp` group intake pipeline producing a
//! Cedar-enforced, membership-bounded [`ScopedIntakeVault`].

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::AccessIr;
use norn_ir::{MarkingId, MarkingIr, SourceRecordRef, UtcTimestamp};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::gateway::{
    AiGatewayClient, ClairicModel, ClefModel, DiscountApprovalExtraction, ExtractedPayload,
    GatewayError, GatewayTransport, IntakeItemKind, MultimodalEmbedding, MultimodalInput,
    MultimodalMedia, PriceQuoteExtraction, ProductPhotoExtraction, ReviewReason,
    VerificationPolicy, VerificationVerdict,
};
use crate::scope::{
    BoundedEmbeddingEntry, BoundedSearchHit, CallerPrincipal, CedarScopeEnforcer,
    GovernedPromotionRecord, GroupScope, MemberId, MembershipBoundedIndex, ScopeDecision,
    ScopeError, verify_disclosure_scope,
};
use crate::whatsapp::{
    ConversationalPair, DateOrder, EvidenceHandle, PairingCandidate, PairingConfig,
    ParsedSystemMessage, ParsedWhatsAppExport, WhatsAppParseError, pair_conversational_threads,
    parse_zip_export,
};

/// Errors returned while running the `WhatsApp` intake pipeline.
#[derive(Debug, Error)]
pub enum PipelineError {
    /// Failed to parse the `WhatsApp` export bundle or transcript.
    #[error(transparent)]
    Parse(#[from] WhatsAppParseError),
    /// Failed to construct or compile the membership-bounded Cedar scope.
    #[error(transparent)]
    Scope(#[from] ScopeError),
    /// Failed while invoking `Clef`, `Clairic`, or `EmbeddingGemma 2`.
    #[error(transparent)]
    Gateway(#[from] GatewayError),
}

/// Runtime model and threshold configuration for the multimodal intake pipeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IntakePipelineConfig {
    /// `Clef` model tier used for classification and verification gating.
    pub clef_model: ClefModel,
    /// `Clairic` model tier used for direct visual extraction.
    pub clairic_model: ClairicModel,
    /// Calibration thresholds for automatic admission versus Inbox review routing.
    pub verification_policy: VerificationPolicy,
    /// Temporal window and semantic cosine similarity thresholds for thread pairing.
    pub pairing_config: PairingConfig,
}

impl Default for IntakePipelineConfig {
    fn default() -> Self {
        Self {
            clef_model: ClefModel::Clef,
            clairic_model: ClairicModel::Clairic,
            verification_policy: VerificationPolicy::default(),
            pairing_config: PairingConfig::default(),
        }
    }
}

/// Scope-tagged `WhatsApp` message retained with immutable provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopedMessageRecord {
    /// Stable message identifier (`msg-0001`, ...).
    pub message_id: String,
    /// Canonical UTC RFC 3339 timestamp.
    pub timestamp: UtcTimestamp,
    /// Message sender display name.
    pub sender: String,
    /// Preserved UTF-8 message text or media caption.
    pub body: String,
    /// Exact SHA-256 hex digest of the canonical message record.
    pub message_sha256: String,
    /// Source provenance pointer.
    pub source_ref: SourceRecordRef,
    /// Optional SHA-256 `core.Evidence` handle for an attached photo or PDF.
    pub media_evidence: Option<EvidenceHandle>,
    /// Canonical visibility scope URN (`whatsapp_group:<canonical_group_id>`).
    pub group_scope_urn: String,
    /// Data marking identifier restricting disclosure to verified group members.
    pub marking_id: MarkingId,
}

/// Automatically admitted, provenance-linked operational observation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GovernedObservation {
    /// Stable observation identifier.
    pub observation_id: String,
    /// Originating `WhatsApp` message identifier.
    pub message_id: String,
    /// Message timestamp.
    pub timestamp: UtcTimestamp,
    /// Message sender.
    pub sender: String,
    /// Closed intake item kind from `Clef`.
    pub kind: IntakeItemKind,
    /// Calibrated confidence score from `Clef`.
    pub calibrated_confidence: f64,
    /// Strictly typed extracted payload from `Clairic`.
    pub payload: ExtractedPayload,
    /// Source provenance reference.
    pub source_ref: SourceRecordRef,
    /// Exact SHA-256 digest of the originating message.
    pub message_sha256: String,
    /// Optional SHA-256 `core.Evidence` handle for attached visual media.
    pub media_evidence: Option<EvidenceHandle>,
    /// Canonical visibility scope URN (`whatsapp_group:<canonical_group_id>`).
    pub group_scope_urn: String,
    /// Data marking identifier enforcing `scope <= group_members`.
    pub marking_id: MarkingId,
}

/// Low-confidence or ambiguously handwritten extraction routed to the governed Inbox review queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxReviewItem {
    /// Stable Inbox review queue item identifier.
    pub review_id: String,
    /// Originating `WhatsApp` message identifier.
    pub message_id: String,
    /// Message timestamp.
    pub timestamp: UtcTimestamp,
    /// Message sender.
    pub sender: String,
    /// Classified intake item kind.
    pub kind: IntakeItemKind,
    /// Structured verification reason explaining why review is required.
    pub reason: ReviewReason,
    /// Calibrated confidence score from `Clef`.
    pub confidence: f64,
    /// Draft typed payload extracted by `Clairic` awaiting human verification.
    pub draft_payload: ExtractedPayload,
    /// Source provenance reference.
    pub source_ref: SourceRecordRef,
    /// Original photo or document SHA-256 `core.Evidence` handle for side-by-side review.
    pub media_evidence: Option<EvidenceHandle>,
    /// Canonical visibility scope URN (`whatsapp_group:<canonical_group_id>`).
    pub group_scope_urn: String,
    /// Data marking identifier enforcing `scope <= group_members`.
    pub marking_id: MarkingId,
}

/// Paired product-photo, price-quote, and discount-approval observation linked across turns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedPricingObservation {
    /// Stable linked pricing observation identifier.
    pub link_id: String,
    /// Anchor product-photo message identifier.
    pub product_message_id: String,
    /// Extracted incoming product details.
    pub product: ProductPhotoExtraction,
    /// SHA-256 `core.Evidence` handle of the incoming product photo.
    pub product_evidence: Option<EvidenceHandle>,
    /// Optional paired unit price quote reply.
    pub price_quote: Option<PriceQuoteExtraction>,
    /// Optional paired manager discount approval reply.
    pub discount_approval: Option<DiscountApprovalExtraction>,
    /// Conversational pairs proving temporal and `EmbeddingGemma 2` similarity linkage.
    pub pairs: Vec<ConversationalPair>,
    /// Canonical visibility scope URN (`whatsapp_group:<canonical_group_id>`).
    pub group_scope_urn: String,
    /// Data marking identifier enforcing `scope <= group_members`.
    pub marking_id: MarkingId,
}

/// Membership-bounded vault holding every imported artifact behind a compiled Cedar PDP.
#[derive(Debug, Clone)]
pub struct ScopedIntakeVault {
    enforcer: CedarScopeEnforcer,
    marking: MarkingIr,
    access_ir: AccessIr,
    cedar_policy: String,
    transcript_sha256: String,
    system_messages: Vec<ParsedSystemMessage>,
    messages: Vec<ScopedMessageRecord>,
    admitted_observations: Vec<GovernedObservation>,
    inbox_review_queue: Vec<InboxReviewItem>,
    linked_pricing: Vec<LinkedPricingObservation>,
    evidence_handles: Vec<EvidenceHandle>,
    thread_pairs: Vec<ConversationalPair>,
    embedding_index: MembershipBoundedIndex,
}

impl ScopedIntakeVault {
    /// Borrow the group's canonical [`GroupScope`].
    #[must_use]
    pub const fn group_scope(&self) -> &GroupScope {
        self.enforcer.group_scope()
    }

    /// Borrow the Norn [`MarkingIr`] tagging every artifact in this vault.
    #[must_use]
    pub const fn disclosure_marking(&self) -> &MarkingIr {
        &self.marking
    }

    /// Borrow the typed [`AccessIr`] policy compiled into Cedar.
    #[must_use]
    pub const fn access_ir(&self) -> &AccessIr {
        &self.access_ir
    }

    /// Borrow the rendered Cedar policy text enforcing `scope <= group_members`.
    #[must_use]
    pub fn cedar_policy_source(&self) -> &str {
        &self.cedar_policy
    }

    /// SHA-256 digest of the imported `_chat.txt` transcript.
    #[must_use]
    pub fn transcript_sha256(&self) -> &str {
        &self.transcript_sha256
    }

    /// Evaluate the compiled Cedar PDP decision for `caller`.
    #[must_use]
    pub fn authorize(&self, caller: &CallerPrincipal) -> ScopeDecision {
        self.enforcer.authorize_read(caller)
    }

    /// Read imported `WhatsApp` messages strictly within `caller`'s authorized group scope.
    #[must_use]
    pub fn messages_for(&self, caller: &CallerPrincipal) -> Vec<&ScopedMessageRecord> {
        if !self.enforcer.authorize_read(caller).is_allow() {
            return Vec::new();
        }
        self.messages.iter().collect()
    }

    /// Read system membership notices strictly within `caller`'s authorized group scope.
    #[must_use]
    pub fn system_messages_for(&self, caller: &CallerPrincipal) -> Vec<&ParsedSystemMessage> {
        if !self.enforcer.authorize_read(caller).is_allow() {
            return Vec::new();
        }
        self.system_messages.iter().collect()
    }

    /// Read auto-admitted observations strictly within `caller`'s authorized group scope.
    #[must_use]
    pub fn observations_for(&self, caller: &CallerPrincipal) -> Vec<&GovernedObservation> {
        if !self.enforcer.authorize_read(caller).is_allow() {
            return Vec::new();
        }
        self.admitted_observations.iter().collect()
    }

    /// Read Inbox review queue items strictly within `caller`'s authorized group scope.
    #[must_use]
    pub fn inbox_reviews_for(&self, caller: &CallerPrincipal) -> Vec<&InboxReviewItem> {
        if !self.enforcer.authorize_read(caller).is_allow() {
            return Vec::new();
        }
        self.inbox_review_queue.iter().collect()
    }

    /// Read linked product-pricing observations strictly within `caller`'s authorized group scope.
    #[must_use]
    pub fn linked_pricing_for(&self, caller: &CallerPrincipal) -> Vec<&LinkedPricingObservation> {
        if !self.enforcer.authorize_read(caller).is_allow() {
            return Vec::new();
        }
        self.linked_pricing.iter().collect()
    }

    /// Read SHA-256 `core.Evidence` media handles strictly within `caller`'s authorized group scope.
    #[must_use]
    pub fn evidence_handles_for(&self, caller: &CallerPrincipal) -> Vec<&EvidenceHandle> {
        if !self.enforcer.authorize_read(caller).is_allow() {
            return Vec::new();
        }
        self.evidence_handles.iter().collect()
    }

    /// Read conversational thread pairs strictly within `caller`'s authorized group scope.
    #[must_use]
    pub fn thread_pairs_for(&self, caller: &CallerPrincipal) -> Vec<&ConversationalPair> {
        if !self.enforcer.authorize_read(caller).is_allow() {
            return Vec::new();
        }
        self.thread_pairs.iter().collect()
    }

    /// Search the `EmbeddingGemma 2` multimodal index under both Cedar PDP and pre-scoring filters.
    #[must_use]
    pub fn search_embeddings(
        &self,
        caller: &CallerPrincipal,
        query: &MultimodalEmbedding,
        top_k: usize,
    ) -> Vec<BoundedSearchHit> {
        if !self.enforcer.authorize_read(caller).is_allow() {
            return Vec::new();
        }
        self.embedding_index.search(&caller.member_id, query, top_k)
    }

    /// Borrow the underlying serializable [`MembershipBoundedIndex`].
    #[must_use]
    pub const fn embedding_index(&self) -> &MembershipBoundedIndex {
        &self.embedding_index
    }

    /// Export admitted observations to `requested_audience`, failing closed on unauthorized widening.
    pub fn export_observations_to_audience(
        &self,
        requested_audience: &BTreeSet<MemberId>,
        promotion: Option<&GovernedPromotionRecord>,
    ) -> Result<Vec<&GovernedObservation>, ScopeError> {
        verify_disclosure_scope(self.enforcer.group_scope(), requested_audience, promotion)?;
        Ok(self.admitted_observations.iter().collect())
    }
}

/// Ingest a raw `WhatsApp` `.zip` group export bundle end-to-end through Cloudflare AI Gateway.
pub fn ingest_whatsapp_zip<T: GatewayTransport>(
    client: &AiGatewayClient<T>,
    group_scope: &GroupScope,
    zip_bytes: &[u8],
    date_order: DateOrder,
    config: &IntakePipelineConfig,
) -> Result<ScopedIntakeVault, PipelineError> {
    let parsed = parse_zip_export(zip_bytes, &group_scope.canonical_group_id, date_order)?;
    ingest_parsed_export(client, group_scope, &parsed, config)
}

struct MessageIngestionOutcome {
    record: ScopedMessageRecord,
    evidence: Option<EvidenceHandle>,
    kind: IntakeItemKind,
    epoch_seconds: i64,
    embedding: MultimodalEmbedding,
    embedding_entry: BoundedEmbeddingEntry,
    extracted: ExtractedPayload,
    routed: RoutedObservation,
}

enum RoutedObservation {
    Admitted(GovernedObservation),
    Review(InboxReviewItem),
}

fn ingest_single_message<T: GatewayTransport>(
    client: &AiGatewayClient<T>,
    group_scope: &GroupScope,
    msg: &crate::whatsapp::ParsedMessage,
    config: &IntakePipelineConfig,
) -> Result<MessageIngestionOutcome, PipelineError> {
    let media_evidence = msg.attachment.as_ref().map(|att| att.evidence.clone());
    let record = ScopedMessageRecord {
        message_id: msg.message_id.clone(),
        timestamp: msg.timestamp.clone(),
        sender: msg.sender.clone(),
        body: msg.body.clone(),
        message_sha256: msg.message_sha256.clone(),
        source_ref: msg.source_ref.clone(),
        media_evidence: media_evidence.clone(),
        group_scope_urn: group_scope.scope_urn.clone(),
        marking_id: group_scope.marking_id.clone(),
    };
    let input = MultimodalInput {
        message_id: msg.message_id.clone(),
        sender: msg.sender.clone(),
        text: msg.body.clone(),
        media: msg.attachment.as_ref().map(|att| MultimodalMedia {
            media_type: att.evidence.media_type.clone(),
            filename: att.evidence.filename.clone(),
            bytes: att.bytes.clone(),
        }),
    };

    let classification = client.classify_with_clef(config.clef_model, &input)?;
    let extracted =
        client.extract_with_clairic(config.clairic_model, classification.primary_kind, &input)?;
    let verdict = client.verify_with_clef(
        config.clef_model,
        &classification,
        &extracted,
        &config.verification_policy,
    )?;
    let embedding = client.embed_multimodal(&input)?;

    let primary_digest = media_evidence
        .as_ref()
        .map_or_else(|| msg.message_sha256.clone(), |ev| ev.sha256.clone());
    let embedding_entry = BoundedEmbeddingEntry {
        entry_id: format!("emb-{}", msg.message_id),
        message_id: msg.message_id.clone(),
        group_scope_urn: group_scope.scope_urn.clone(),
        marking_id: group_scope.marking_id.clone(),
        allowed_members: group_scope.members.clone(),
        kind: classification.primary_kind,
        evidence_sha256: primary_digest,
        embedding: embedding.clone(),
    };
    let routed = match verdict {
        VerificationVerdict::AutoAdmit => RoutedObservation::Admitted(GovernedObservation {
            observation_id: format!("obs-{}", msg.message_id),
            message_id: msg.message_id.clone(),
            timestamp: msg.timestamp.clone(),
            sender: msg.sender.clone(),
            kind: classification.primary_kind,
            calibrated_confidence: classification.calibrated_confidence,
            payload: extracted.clone(),
            source_ref: msg.source_ref.clone(),
            message_sha256: msg.message_sha256.clone(),
            media_evidence: media_evidence.clone(),
            group_scope_urn: group_scope.scope_urn.clone(),
            marking_id: group_scope.marking_id.clone(),
        }),
        VerificationVerdict::RouteToInboxReview { reason, confidence } => {
            RoutedObservation::Review(InboxReviewItem {
                review_id: format!("rev-{}", msg.message_id),
                message_id: msg.message_id.clone(),
                timestamp: msg.timestamp.clone(),
                sender: msg.sender.clone(),
                kind: classification.primary_kind,
                reason,
                confidence,
                draft_payload: extracted.clone(),
                source_ref: msg.source_ref.clone(),
                media_evidence: media_evidence.clone(),
                group_scope_urn: group_scope.scope_urn.clone(),
                marking_id: group_scope.marking_id.clone(),
            })
        }
    };

    Ok(MessageIngestionOutcome {
        record,
        evidence: media_evidence,
        kind: classification.primary_kind,
        epoch_seconds: msg.epoch_seconds,
        embedding,
        embedding_entry,
        extracted,
        routed,
    })
}

/// Ingest an already parsed [`ParsedWhatsAppExport`] end-to-end through Cloudflare AI Gateway.
pub fn ingest_parsed_export<T: GatewayTransport>(
    client: &AiGatewayClient<T>,
    group_scope: &GroupScope,
    parsed: &ParsedWhatsAppExport,
    config: &IntakePipelineConfig,
) -> Result<ScopedIntakeVault, PipelineError> {
    let enforcer = group_scope.compile_enforcer()?;
    let marking = group_scope.disclosure_marking();
    let access_ir = group_scope.access_ir_policy();
    let cedar_policy = group_scope.render_cedar_policy();

    let mut messages = Vec::with_capacity(parsed.messages.len());
    let mut admitted_observations = Vec::new();
    let mut inbox_review_queue = Vec::new();
    let mut evidence_handles = Vec::new();
    let mut embedding_index = MembershipBoundedIndex::new();
    let mut stored_embeddings = Vec::with_capacity(parsed.messages.len());
    let mut extracted_by_message = BTreeMap::new();

    for msg in &parsed.messages {
        let outcome = ingest_single_message(client, group_scope, msg, config)?;
        if let Some(handle) = &outcome.evidence {
            evidence_handles.push(handle.clone());
        }
        embedding_index.insert(outcome.embedding_entry)?;
        stored_embeddings.push((
            outcome.record.message_id.clone(),
            outcome.epoch_seconds,
            outcome.kind,
            outcome.embedding,
        ));
        extracted_by_message.insert(
            outcome.record.message_id.clone(),
            (outcome.extracted, outcome.evidence),
        );
        messages.push(outcome.record);
        match outcome.routed {
            RoutedObservation::Admitted(obs) => admitted_observations.push(obs),
            RoutedObservation::Review(item) => inbox_review_queue.push(item),
        }
    }

    let candidates: Vec<PairingCandidate<'_>> = stored_embeddings
        .iter()
        .map(
            |(message_id, epoch_seconds, kind, embedding)| PairingCandidate {
                message_id: message_id.as_str(),
                epoch_seconds: *epoch_seconds,
                kind: *kind,
                embedding,
            },
        )
        .collect();
    let thread_pairs = pair_conversational_threads(&candidates, &config.pairing_config);
    let linked_pricing =
        build_linked_pricing_observations(group_scope, &thread_pairs, &extracted_by_message);

    Ok(ScopedIntakeVault {
        enforcer,
        marking,
        access_ir,
        cedar_policy,
        transcript_sha256: parsed.transcript_sha256.clone(),
        system_messages: parsed.system_messages.clone(),
        messages,
        admitted_observations,
        inbox_review_queue,
        linked_pricing,
        evidence_handles,
        thread_pairs,
        embedding_index,
    })
}

fn build_linked_pricing_observations(
    group_scope: &GroupScope,
    pairs: &[ConversationalPair],
    extracted_by_message: &BTreeMap<String, (ExtractedPayload, Option<EvidenceHandle>)>,
) -> Vec<LinkedPricingObservation> {
    let mut grouped: BTreeMap<String, Vec<ConversationalPair>> = BTreeMap::new();
    for pair in pairs {
        grouped
            .entry(pair.anchor_message_id.clone())
            .or_default()
            .push(pair.clone());
    }

    let mut linked = Vec::new();
    for (anchor_id, anchor_pairs) in grouped {
        let Some((ExtractedPayload::ProductPhoto(product), product_evidence)) =
            extracted_by_message.get(&anchor_id)
        else {
            continue;
        };
        let mut price_quote: Option<PriceQuoteExtraction> = None;
        let mut discount_approval: Option<DiscountApprovalExtraction> = None;
        for pair in &anchor_pairs {
            if let Some((payload, _)) = extracted_by_message.get(&pair.reply_message_id) {
                match payload {
                    ExtractedPayload::PriceQuote(quote) => {
                        price_quote = Some(quote.clone());
                    }
                    ExtractedPayload::DiscountApproval(discount) => {
                        discount_approval = Some(discount.clone());
                    }
                    ExtractedPayload::ScaleWeight(_)
                    | ExtractedPayload::PaperInvoice(_)
                    | ExtractedPayload::BankTransfer(_)
                    | ExtractedPayload::EmployeeSchedule(_)
                    | ExtractedPayload::AttendanceSheet(_)
                    | ExtractedPayload::ProductPhoto(_)
                    | ExtractedPayload::ManagementDiscussion(_)
                    | ExtractedPayload::CasualOther(_) => {}
                }
            }
        }
        if price_quote.is_some() || discount_approval.is_some() {
            linked.push(LinkedPricingObservation {
                link_id: format!("pricing-{anchor_id}"),
                product_message_id: anchor_id,
                product: product.clone(),
                product_evidence: product_evidence.clone(),
                price_quote,
                discount_approval,
                pairs: anchor_pairs,
                group_scope_urn: group_scope.scope_urn.clone(),
                marking_id: group_scope.marking_id.clone(),
            });
        }
    }
    linked
}
