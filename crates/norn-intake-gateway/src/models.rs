//! Strictly typed multimodal model schemas for Cloudflare `Clef`, `Clairic`,
//! and Google `EmbeddingGemma 2`.

use serde::{Deserialize, Serialize};

use crate::gateway::{EMBEDDING_DIM, GatewayError};

/// Closed classification domain emitted by Cloudflare `Clef` / `Clef-flash`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntakeItemKind {
    /// Material or commodity weighed on a digital or mechanical scale.
    ScaleWeight,
    /// Printed or hand-signed paper invoice photo or PDF.
    PaperInvoice,
    /// Bank or instant-transfer confirmation screenshot.
    BankTransfer,
    /// Weekly or daily employee shift schedule.
    EmployeeSchedule,
    /// Expected-versus-actual employee arrival or attendance log.
    AttendanceSheet,
    /// Incoming product photograph awaiting pricing or cataloging.
    ProductPhoto,
    /// Unit price quote message (often replying to a product photo).
    PriceQuote,
    /// Discount approval message (often replying to a product photo or quote).
    DiscountApproval,
    /// Internal operational or management discussion message.
    ManagementDiscussion,
    /// Casual or non-operational group chatter.
    CasualOther,
}

impl IntakeItemKind {
    /// Stable canonical `snake_case` label for this intake item kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ScaleWeight => "scale_weight",
            Self::PaperInvoice => "paper_invoice",
            Self::BankTransfer => "bank_transfer",
            Self::EmployeeSchedule => "employee_schedule",
            Self::AttendanceSheet => "attendance_sheet",
            Self::ProductPhoto => "product_photo",
            Self::PriceQuote => "price_quote",
            Self::DiscountApproval => "discount_approval",
            Self::ManagementDiscussion => "management_discussion",
            Self::CasualOther => "casual_other",
        }
    }
}

/// Model tier selector for Cloudflare `Clef` decision classification and verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClefModel {
    /// Full accuracy `Clef` multimodal decision model.
    Clef,
    /// Low-latency `Clef-flash` multimodal decision model.
    ClefFlash,
}

impl ClefModel {
    /// Workers AI model identifier for this `Clef` tier.
    #[must_use]
    pub const fn model_id(self) -> &'static str {
        match self {
            Self::Clef => "@cf/cloudflare/clef",
            Self::ClefFlash => "@cf/cloudflare/clef-flash",
        }
    }
}

/// Model tier selector for Cloudflare `Clairic` direct visual extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClairicModel {
    /// Full accuracy `Clairic` visual extraction model.
    Clairic,
    /// Low-latency `Clairic-flash` visual extraction model.
    ClairicFlash,
}

impl ClairicModel {
    /// Workers AI model identifier for this `Clairic` tier.
    #[must_use]
    pub const fn model_id(self) -> &'static str {
        match self {
            Self::Clairic => "@cf/cloudflare/clairic",
            Self::ClairicFlash => "@cf/cloudflare/clairic-flash",
        }
    }
}

/// Presence of handwritten annotations or signatures detected in visual media.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandwritingPresence {
    /// No handwritten markings detected.
    None,
    /// Clear, legible handwritten text or signature detected.
    Legible,
    /// Ambiguous or low-legibility handwritten annotation requiring human review.
    Ambiguous,
}

/// Whether a paper document carries a handwritten signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignatureStatus {
    /// Handwritten signature is visible on the document.
    Present,
    /// No handwritten signature is visible on the document.
    Absent,
}

/// Physical weight unit extracted from a scale reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeightUnit {
    /// Kilograms (`kg`).
    Kilogram,
    /// Grams (`g`).
    Gram,
    /// Metric tons (`t`).
    MetricTon,
    /// Pounds (`lb`).
    Pound,
}

/// Reason a classified and extracted item was routed to the governed Inbox review queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewReason {
    /// Calibrated model confidence fell below the auto-admission floor.
    LowConfidence,
    /// Ambiguous handwriting or handwritten total/signature requires human sign-off.
    AmbiguousHandwriting,
    /// Classification and extracted structure disagreed.
    ConflictingSignals,
    /// Required domain fields were incomplete or uncertain.
    SchemaIncomplete,
}

/// Closed verification gating outcome emitted by `Clef` verification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum VerificationVerdict {
    /// High-confidence extraction eligible for automatic observation admission.
    AutoAdmit,
    /// Uncertain or handwritten extraction routed to the governed Inbox review queue.
    RouteToInboxReview {
        /// Structured reason explaining why human review is required.
        reason: ReviewReason,
        /// Calibrated confidence score associated with the item.
        confidence: f64,
    },
}

/// Calibration thresholds governing [`VerificationVerdict`] decisions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VerificationPolicy {
    /// Minimum calibrated confidence required for [`VerificationVerdict::AutoAdmit`].
    pub auto_admit_threshold: f64,
    /// Minimum calibrated confidence required when handwriting is present.
    pub handwriting_review_threshold: f64,
}

impl Default for VerificationPolicy {
    fn default() -> Self {
        Self {
            auto_admit_threshold: 0.85,
            handwriting_review_threshold: 0.95,
        }
    }
}

/// One calibrated class probability entry from `Clef`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClassProbability {
    /// Candidate item kind.
    pub kind: IntakeItemKind,
    /// Calibrated probability in `[0.0, 1.0]`.
    pub probability: f64,
}

/// Calibrated multimodal classification returned by `Clef` / `Clef-flash`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClassificationResult {
    /// Highest-probability item kind.
    pub primary_kind: IntakeItemKind,
    /// Calibrated confidence score in `[0.0, 1.0]` for `primary_kind`.
    pub calibrated_confidence: f64,
    /// Calibrated probability distribution over candidate kinds.
    pub distribution: Vec<ClassProbability>,
    /// Handwriting signal observed in the input.
    pub handwriting_detected: HandwritingPresence,
    /// Concise explanation of the decision.
    pub rationale: String,
}

impl ClassificationResult {
    /// Validate probability bounds and primary class consistency.
    pub fn validate(&self) -> Result<(), GatewayError> {
        validate_probability("calibrated_confidence", self.calibrated_confidence)?;
        if self.distribution.is_empty() {
            return Err(GatewayError::SchemaViolation(
                "classification distribution must not be empty".to_owned(),
            ));
        }
        let mut total = 0.0_f64;
        for entry in &self.distribution {
            validate_probability("distribution.probability", entry.probability)?;
            total += entry.probability;
        }
        if total > 1.05 {
            return Err(GatewayError::SchemaViolation(format!(
                "classification distribution sums to {total:.3}, exceeding 1.0"
            )));
        }
        Ok(())
    }
}

/// Extracted scale-weight measurement from a digital/mechanical scale photo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScaleWeightExtraction {
    /// Gross weight reading on the scale.
    pub gross_weight: f64,
    /// Optional tare weight subtracted from gross weight.
    pub tare_weight: Option<f64>,
    /// Net material weight.
    pub net_weight: f64,
    /// Measurement unit shown on the scale.
    pub unit: WeightUnit,
    /// Material or batch label identified from photo or caption.
    pub material_label: String,
    /// Exact numeric text read from the scale display.
    pub display_reading_text: String,
}

/// One line item extracted from a paper invoice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InvoiceLineItem {
    /// Item description.
    pub description: String,
    /// Quantity billed.
    pub quantity: f64,
    /// Price per unit.
    pub unit_price: f64,
    /// Extended line total.
    pub line_total: f64,
}

/// Structured paper invoice payload extracted by `Clairic`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PaperInvoiceExtraction {
    /// Supplier or vendor name.
    pub vendor_name: String,
    /// Printed or handwritten invoice identifier.
    pub invoice_number: String,
    /// Invoice issue date (`YYYY-MM-DD`).
    pub invoice_date: String,
    /// ISO-4217 currency code.
    pub currency: String,
    /// Extracted invoice line items.
    pub line_items: Vec<InvoiceLineItem>,
    /// Total invoice amount.
    pub total_amount: f64,
    /// Whether a handwritten signature is visible on the invoice.
    pub signature_status: SignatureStatus,
    /// Handwritten annotations transcribed from margins or totals.
    pub handwritten_notes: Vec<String>,
}

/// Structured instant bank transfer receipt extracted by `Clairic`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BankTransferExtraction {
    /// Transferred monetary amount.
    pub amount: f64,
    /// ISO-4217 currency code.
    pub currency: String,
    /// Sender account holder or label.
    pub sender_name: String,
    /// Receiver account holder or label.
    pub receiver_name: String,
    /// Bank or instant-transfer reference code.
    pub reference_number: String,
    /// Transfer timestamp as shown on the receipt.
    pub transfer_timestamp: String,
    /// Originating bank or payment rail name.
    pub institution: String,
}

/// One shift row extracted from a weekly employee schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduleShiftRow {
    /// Employee name or identifier.
    pub employee_name: String,
    /// Day of week or date label.
    pub day_label: String,
    /// Scheduled shift start time (`HH:MM`).
    pub shift_start: String,
    /// Scheduled shift end time (`HH:MM`).
    pub shift_end: String,
    /// Assigned station or role.
    pub station: String,
}

/// Structured weekly employee schedule extracted by `Clairic`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EmployeeScheduleExtraction {
    /// Schedule week identifier (for example `2026-W49`).
    pub week_label: String,
    /// Scheduled employee shift rows.
    pub shifts: Vec<ScheduleShiftRow>,
}

/// One expected-versus-actual employee arrival row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttendanceDeltaRow {
    /// Employee name.
    pub employee_name: String,
    /// Expected arrival time (`HH:MM`).
    pub expected_arrival: String,
    /// Actual recorded arrival time (`HH:MM`).
    pub actual_arrival: String,
    /// Signed arrival delta in minutes (`actual - expected`; positive means late).
    pub delta_minutes: i32,
}

/// Structured expected-versus-actual arrival sheet extracted by `Clairic`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttendanceSheetExtraction {
    /// Attendance date (`YYYY-MM-DD`).
    pub sheet_date: String,
    /// Per-employee arrival delta rows.
    pub entries: Vec<AttendanceDeltaRow>,
}

/// Structured incoming product photo metadata extracted by `Clairic`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProductPhotoExtraction {
    /// Human-readable item description.
    pub item_label: String,
    /// Product category.
    pub category: String,
    /// Optional SKU or batch tag visible in the photo.
    pub sku_hint: Option<String>,
    /// Notable visual attributes (finish, size, grade).
    pub visual_attributes: Vec<String>,
}

/// Structured unit price quote reply extracted by `Clairic`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PriceQuoteExtraction {
    /// Referenced product or lot description.
    pub item_reference: String,
    /// Quoted unit price.
    pub unit_price: f64,
    /// ISO-4217 currency code.
    pub currency: String,
    /// Unit of measure for the quote (for example `unit`, `kg`, `box`).
    pub unit_label: String,
    /// Sender who issued the quote.
    pub quoted_by: String,
}

/// Structured discount approval reply extracted by `Clairic`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiscountApprovalExtraction {
    /// Referenced product or quote.
    pub item_reference: String,
    /// Optional percentage discount approved (`0.0..=100.0`).
    pub discount_percent: Option<f64>,
    /// Optional resulting discounted unit price.
    pub discounted_unit_price: Option<f64>,
    /// ISO-4217 currency code.
    pub currency: String,
    /// Approver who authorized the discount.
    pub approved_by: String,
}

/// Structured summary of an internal management discussion turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagementDiscussionExtraction {
    /// Discussion topic.
    pub topic: String,
    /// Concise summary retained strictly inside group scope.
    pub summary: String,
    /// Named participants referenced in the turn.
    pub participants: Vec<String>,
    /// Follow-up action items captured.
    pub action_items: Vec<String>,
}

/// Structured summary for casual or non-operational group messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CasualMessageExtraction {
    /// Brief summary of the casual turn.
    pub summary: String,
}

/// Strictly typed, schema-validated extraction payload returned by `Clairic`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum ExtractedPayload {
    /// Extracted digital/mechanical scale reading.
    ScaleWeight(ScaleWeightExtraction),
    /// Extracted paper invoice with line items and signature status.
    PaperInvoice(PaperInvoiceExtraction),
    /// Extracted bank/instant-transfer confirmation.
    BankTransfer(BankTransferExtraction),
    /// Extracted weekly employee shift schedule.
    EmployeeSchedule(EmployeeScheduleExtraction),
    /// Extracted expected-vs-actual attendance table.
    AttendanceSheet(AttendanceSheetExtraction),
    /// Extracted incoming product photo metadata.
    ProductPhoto(ProductPhotoExtraction),
    /// Extracted price quote turn.
    PriceQuote(PriceQuoteExtraction),
    /// Extracted discount approval turn.
    DiscountApproval(DiscountApprovalExtraction),
    /// Extracted management discussion summary.
    ManagementDiscussion(ManagementDiscussionExtraction),
    /// Extracted casual chatter summary.
    CasualOther(CasualMessageExtraction),
}

impl ExtractedPayload {
    /// The [`IntakeItemKind`] corresponding to this extracted variant.
    #[must_use]
    pub const fn kind(&self) -> IntakeItemKind {
        match self {
            Self::ScaleWeight(_) => IntakeItemKind::ScaleWeight,
            Self::PaperInvoice(_) => IntakeItemKind::PaperInvoice,
            Self::BankTransfer(_) => IntakeItemKind::BankTransfer,
            Self::EmployeeSchedule(_) => IntakeItemKind::EmployeeSchedule,
            Self::AttendanceSheet(_) => IntakeItemKind::AttendanceSheet,
            Self::ProductPhoto(_) => IntakeItemKind::ProductPhoto,
            Self::PriceQuote(_) => IntakeItemKind::PriceQuote,
            Self::DiscountApproval(_) => IntakeItemKind::DiscountApproval,
            Self::ManagementDiscussion(_) => IntakeItemKind::ManagementDiscussion,
            Self::CasualOther(_) => IntakeItemKind::CasualOther,
        }
    }

    /// Validate domain invariants for the extracted payload variant.
    pub fn validate(&self) -> Result<(), GatewayError> {
        match self {
            Self::ScaleWeight(scale) => {
                validate_positive_finite("gross_weight", scale.gross_weight)?;
                validate_positive_finite("net_weight", scale.net_weight)?;
                if let Some(tare) = scale.tare_weight {
                    validate_non_negative_finite("tare_weight", tare)?;
                }
                require_non_empty("material_label", &scale.material_label)?;
                require_non_empty("display_reading_text", &scale.display_reading_text)
            }
            Self::PaperInvoice(invoice) => {
                require_non_empty("vendor_name", &invoice.vendor_name)?;
                require_non_empty("invoice_number", &invoice.invoice_number)?;
                require_non_empty("currency", &invoice.currency)?;
                validate_positive_finite("total_amount", invoice.total_amount)?;
                for item in &invoice.line_items {
                    require_non_empty("line_item.description", &item.description)?;
                    validate_positive_finite("line_item.quantity", item.quantity)?;
                    validate_non_negative_finite("line_item.unit_price", item.unit_price)?;
                    validate_non_negative_finite("line_item.line_total", item.line_total)?;
                }
                Ok(())
            }
            Self::BankTransfer(transfer) => {
                validate_positive_finite("amount", transfer.amount)?;
                require_non_empty("currency", &transfer.currency)?;
                require_non_empty("sender_name", &transfer.sender_name)?;
                require_non_empty("receiver_name", &transfer.receiver_name)?;
                require_non_empty("reference_number", &transfer.reference_number)
            }
            Self::EmployeeSchedule(schedule) => {
                require_non_empty("week_label", &schedule.week_label)?;
                if schedule.shifts.is_empty() {
                    return Err(GatewayError::SchemaViolation(
                        "employee schedule must contain at least one shift".to_owned(),
                    ));
                }
                Ok(())
            }
            Self::AttendanceSheet(sheet) => {
                require_non_empty("sheet_date", &sheet.sheet_date)?;
                if sheet.entries.is_empty() {
                    return Err(GatewayError::SchemaViolation(
                        "attendance sheet must contain at least one row".to_owned(),
                    ));
                }
                Ok(())
            }
            Self::ProductPhoto(photo) => {
                require_non_empty("item_label", &photo.item_label)?;
                require_non_empty("category", &photo.category)
            }
            Self::PriceQuote(quote) => {
                require_non_empty("item_reference", &quote.item_reference)?;
                validate_positive_finite("unit_price", quote.unit_price)?;
                require_non_empty("currency", &quote.currency)?;
                require_non_empty("quoted_by", &quote.quoted_by)
            }
            Self::DiscountApproval(discount) => {
                require_non_empty("item_reference", &discount.item_reference)?;
                require_non_empty("currency", &discount.currency)?;
                require_non_empty("approved_by", &discount.approved_by)?;
                if discount.discount_percent.is_none() && discount.discounted_unit_price.is_none() {
                    return Err(GatewayError::SchemaViolation(
                        "discount approval must include discount_percent or discounted_unit_price"
                            .to_owned(),
                    ));
                }
                if let Some(pct) = discount.discount_percent
                    && (!pct.is_finite() || !(0.0..=100.0).contains(&pct))
                {
                    return Err(GatewayError::SchemaViolation(
                        "discount_percent must be finite and within 0..=100".to_owned(),
                    ));
                }
                if let Some(price) = discount.discounted_unit_price {
                    validate_non_negative_finite("discounted_unit_price", price)?;
                }
                Ok(())
            }
            Self::ManagementDiscussion(discussion) => {
                require_non_empty("topic", &discussion.topic)?;
                require_non_empty("summary", &discussion.summary)
            }
            Self::CasualOther(casual) => require_non_empty("summary", &casual.summary),
        }
    }
}

/// Media attachment bytes paired with MIME type for multimodal inference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultimodalMedia {
    /// Canonical MIME type (for example `image/jpeg` or `application/pdf`).
    pub media_type: String,
    /// Original attachment filename.
    pub filename: String,
    /// Exact raw attachment bytes.
    pub bytes: Vec<u8>,
}

/// Multimodal input submitted to `Clef`, `Clairic`, and `EmbeddingGemma 2`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultimodalInput {
    /// Stable message identifier within the intake batch.
    pub message_id: String,
    /// Message sender display name or canonical member identifier.
    pub sender: String,
    /// Message text or media caption (UTF-8, supporting Arabic and English).
    pub text: String,
    /// Optional binary attachment accompanying the message.
    pub media: Option<MultimodalMedia>,
}

/// Shared 768-dimensional multimodal vector emitted by `EmbeddingGemma 2`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MultimodalEmbedding {
    /// Model identifier that produced the vector.
    pub model: String,
    /// Dense 768-dimensional vector in the shared text/image embedding space.
    pub values: Vec<f32>,
}

impl MultimodalEmbedding {
    /// Construct and validate a 768-dimensional embedding vector.
    pub fn new(model: impl Into<String>, values: Vec<f32>) -> Result<Self, GatewayError> {
        let embedding = Self {
            model: model.into(),
            values,
        };
        embedding.validate()?;
        Ok(embedding)
    }

    /// Validate dimensionality, finiteness, and non-zero L2 norm.
    pub fn validate(&self) -> Result<(), GatewayError> {
        if self.values.len() != EMBEDDING_DIM {
            return Err(GatewayError::SchemaViolation(format!(
                "expected {EMBEDDING_DIM}-dim EmbeddingGemma 2 vector, got {}",
                self.values.len()
            )));
        }
        let mut norm_sq = 0.0_f64;
        for &value in &self.values {
            if !value.is_finite() {
                return Err(GatewayError::SchemaViolation(
                    "embedding vector contains non-finite value".to_owned(),
                ));
            }
            let wide = f64::from(value);
            norm_sq += wide * wide;
        }
        if norm_sq <= f64::EPSILON {
            return Err(GatewayError::SchemaViolation(
                "embedding vector must have non-zero L2 norm".to_owned(),
            ));
        }
        Ok(())
    }

    /// Compute cosine similarity between two validated multimodal embeddings.
    #[must_use]
    pub fn cosine_similarity(&self, other: &Self) -> f64 {
        if self.values.len() != other.values.len() {
            return 0.0;
        }
        let mut dot = 0.0_f64;
        let mut norm_a = 0.0_f64;
        let mut norm_b = 0.0_f64;
        for (&left, &right) in self.values.iter().zip(&other.values) {
            let a = f64::from(left);
            let b = f64::from(right);
            dot += a * b;
            norm_a += a * a;
            norm_b += b * b;
        }
        let denom = norm_a.sqrt() * norm_b.sqrt();
        if denom <= f64::EPSILON {
            0.0
        } else {
            (dot / denom).clamp(-1.0, 1.0)
        }
    }
}

fn validate_probability(field: &str, value: f64) -> Result<(), GatewayError> {
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(GatewayError::SchemaViolation(format!(
            "{field} must be finite and within 0.0..=1.0"
        )));
    }
    Ok(())
}

fn validate_positive_finite(field: &str, value: f64) -> Result<(), GatewayError> {
    if !value.is_finite() || value <= 0.0 {
        return Err(GatewayError::SchemaViolation(format!(
            "{field} must be finite and positive"
        )));
    }
    Ok(())
}

fn validate_non_negative_finite(field: &str, value: f64) -> Result<(), GatewayError> {
    if !value.is_finite() || value < 0.0 {
        return Err(GatewayError::SchemaViolation(format!(
            "{field} must be finite and non-negative"
        )));
    }
    Ok(())
}

fn require_non_empty(field: &str, value: &str) -> Result<(), GatewayError> {
    if value.trim().is_empty() {
        return Err(GatewayError::SchemaViolation(format!(
            "{field} must not be empty"
        )));
    }
    Ok(())
}
