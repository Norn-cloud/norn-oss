//! Ring-1 Cloudflare AI Gateway multimodal `WhatsApp` group intake crate.
//!
//! Provides:
//! - [`gateway`]: Typed Cloudflare AI Gateway client with `Clef`, `Clairic`,
//!   and `EmbeddingGemma 2` model interfaces over live HTTPS or deterministic replay.
//! - [`whatsapp`]: `WhatsApp` group export parser (`_chat.txt` + media / `.zip`),
//!   exact SHA-256 `core.Evidence` digests, and multimodal conversational thread pairing.
//! - [`scope`]: Strict membership-bounded visibility (`scope <= group_members`),
//!   compiled Cedar policy enforcement via `norn-authz`, and pre-filtered vector search.
//! - [`pipeline`]: End-to-end governed intake orchestration into [`ScopedIntakeVault`].

pub mod gateway;
pub mod models;
pub mod pipeline;
pub mod scope;
pub mod whatsapp;

pub use gateway::{
    AiGatewayClient, AttendanceDeltaRow, AttendanceSheetExtraction, BankTransferExtraction,
    CachePolicy, CasualMessageExtraction, ClairicModel, ClassProbability, ClassificationResult,
    ClefModel, DEFAULT_GATEWAY_BASE_URL, DiscountApprovalExtraction, EMBEDDING_DIM,
    EMBEDDING_GEMMA_2_MODEL, EmployeeScheduleExtraction, ExtractedPayload, GatewayAuth,
    GatewayConfig, GatewayError, GatewayHttpRequest, GatewayHttpResponse, GatewayProvider,
    GatewayTransport, HandwritingPresence, HttpGatewayTransport, IntakeItemKind, InvoiceLineItem,
    LoggingPolicy, ManagementDiscussionExtraction, MultimodalEmbedding, MultimodalInput,
    MultimodalMedia, PaperInvoiceExtraction, PriceQuoteExtraction, ProductPhotoExtraction,
    ProviderRoute, RecordedGatewayCall, ReplayGatewayTransport, ReviewReason,
    ScaleWeightExtraction, ScheduleShiftRow, SignatureStatus, VerificationPolicy,
    VerificationVerdict, WeightUnit, sha256_hex,
};
pub use pipeline::{
    GovernedObservation, InboxReviewItem, IntakePipelineConfig, LinkedPricingObservation,
    PipelineError, ScopedIntakeVault, ScopedMessageRecord, ingest_parsed_export,
    ingest_whatsapp_zip,
};
pub use scope::{
    BoundedEmbeddingEntry, BoundedSearchHit, CallerPrincipal, CedarScopeEnforcer,
    GovernedPromotionRecord, GroupScope, MemberId, MembershipBoundedIndex, PromotionMode,
    ScopeDecision, ScopeDenyReason, ScopeError, verify_disclosure_scope,
};
pub use whatsapp::{
    ConversationalPair, DateOrder, EvidenceHandle, MAX_EXPORT_ZIP_BYTES, PairingCandidate,
    PairingConfig, ParsedAttachment, ParsedMessage, ParsedSystemMessage, ParsedWhatsAppExport,
    SystemEvent, ThreadPairingKind, WhatsAppParseError, normalize_arabic_indic_digits,
    pair_conversational_threads, parse_chat_export, parse_zip_export,
};
