//! End-to-end multimodal `WhatsApp` intake, Cloudflare AI Gateway fallback,
//! and strict membership-bounded Cedar scope tests.

use std::collections::BTreeSet;
use std::io::{Cursor, Write as _};

use norn_authz::ScopeKey;
use norn_intake_gateway::{
    AiGatewayClient, AttendanceDeltaRow, AttendanceSheetExtraction, BankTransferExtraction,
    CachePolicy, CallerPrincipal, CasualMessageExtraction, ClairicModel, ClassProbability,
    ClassificationResult, ClefModel, DateOrder, DiscountApprovalExtraction, EMBEDDING_DIM,
    EMBEDDING_GEMMA_2_MODEL, EmployeeScheduleExtraction, ExtractedPayload, GatewayAuth,
    GatewayConfig, GatewayError, GatewayHttpRequest, GatewayHttpResponse, GatewayProvider,
    GovernedPromotionRecord, GroupScope, HandwritingPresence, IntakeItemKind, IntakePipelineConfig,
    InvoiceLineItem, LoggingPolicy, ManagementDiscussionExtraction, MemberId, MultimodalEmbedding,
    MultimodalInput, PaperInvoiceExtraction, PriceQuoteExtraction, ProductPhotoExtraction,
    PromotionMode, ProviderRoute, ReplayGatewayTransport, ReviewReason, ScaleWeightExtraction,
    ScheduleShiftRow, ScopeDecision, ScopeDenyReason, ScopeError, ScopedIntakeVault,
    SignatureStatus, SystemEvent, ThreadPairingKind, VerificationVerdict, WeightUnit,
    WhatsAppParseError, ingest_whatsapp_zip, parse_zip_export, sha256_hex, verify_disclosure_scope,
};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SCALE_BYTES: &[u8] = b"synthetic-jpeg-scale-42.8kg";
const INVOICE_BYTES: &[u8] = b"synthetic-jpeg-hand-signed-invoice";
const TRANSFER_BYTES: &[u8] = b"synthetic-png-bank-transfer-1250usd";
const SCHEDULE_BYTES: &[u8] = b"%PDF-1.7 weekly-schedule";
const ATTENDANCE_BYTES: &[u8] = b"synthetic-jpeg-attendance-sheet";
const PRODUCT_BYTES: &[u8] = b"synthetic-jpeg-brass-valve-2in";

fn synthetic_embedding(topic_bucket: usize) -> Vec<f32> {
    let mut values = vec![0.01_f32; EMBEDDING_DIM];
    let base = topic_bucket.saturating_mul(16) % EMBEDDING_DIM;
    for offset in 0..8 {
        if let Some(slot) = values.get_mut(base.saturating_add(offset) % EMBEDDING_DIM) {
            *slot = 1.0_f32;
        }
    }
    values
}

fn build_zip_bundle(transcript: &str, media: &[(&str, &[u8])]) -> TestResult<Vec<u8>> {
    let mut cursor = Cursor::new(Vec::new());
    let mut writer = ZipWriter::new(&mut cursor);
    let options = SimpleFileOptions::default();
    writer.start_file("_chat.txt", options)?;
    writer.write_all(transcript.as_bytes())?;
    for &(name, bytes) in media {
        writer.start_file(name, options)?;
        writer.write_all(bytes)?;
    }
    writer.finish()?;
    Ok(cursor.into_inner())
}

fn tenant_scope(env: &str) -> ScopeKey {
    ScopeKey {
        org: "org-ops".to_owned(),
        tenant: Some("tenant-north".to_owned()),
        workspace: None,
        environment: Some(env.to_owned()),
        business_unit: None,
    }
}

fn classify_fixture(message_id: &str) -> ClassificationResult {
    let (kind, confidence, handwriting, rationale) = match message_id {
        "msg-0001" => (
            IntakeItemKind::ScaleWeight,
            0.96,
            HandwritingPresence::None,
            "digital scale readout visible",
        ),
        "msg-0002" => (
            IntakeItemKind::PaperInvoice,
            0.78,
            HandwritingPresence::Ambiguous,
            "printed invoice with handwritten margin total",
        ),
        "msg-0003" => (
            IntakeItemKind::BankTransfer,
            0.97,
            HandwritingPresence::None,
            "instant transfer receipt screenshot",
        ),
        "msg-0004" => (
            IntakeItemKind::EmployeeSchedule,
            0.94,
            HandwritingPresence::None,
            "weekly shift grid PDF",
        ),
        "msg-0005" => (
            IntakeItemKind::AttendanceSheet,
            0.93,
            HandwritingPresence::None,
            "expected vs actual arrival table",
        ),
        "msg-0006" => (
            IntakeItemKind::ProductPhoto,
            0.95,
            HandwritingPresence::None,
            "incoming stock item photo",
        ),
        "msg-0007" => (
            IntakeItemKind::PriceQuote,
            0.94,
            HandwritingPresence::None,
            "unit price quoted by manager",
        ),
        "msg-0008" => (
            IntakeItemKind::DiscountApproval,
            0.95,
            HandwritingPresence::None,
            "approved discount reply",
        ),
        _ => (
            IntakeItemKind::ManagementDiscussion,
            0.92,
            HandwritingPresence::None,
            "internal shift discussion",
        ),
    };
    ClassificationResult {
        primary_kind: kind,
        calibrated_confidence: confidence,
        distribution: vec![ClassProbability {
            kind,
            probability: confidence,
        }],
        handwriting_detected: handwriting,
        rationale: rationale.to_owned(),
    }
}

fn extract_fixture(message_id: &str) -> ExtractedPayload {
    match message_id {
        "msg-0001" => ExtractedPayload::ScaleWeight(ScaleWeightExtraction {
            gross_weight: 44.3,
            tare_weight: Some(1.5),
            net_weight: 42.8,
            unit: WeightUnit::Kilogram,
            material_label: "Copper scrap bin A".to_owned(),
            display_reading_text: "42.80 kg".to_owned(),
        }),
        "msg-0002" => ExtractedPayload::PaperInvoice(PaperInvoiceExtraction {
            vendor_name: "Delta Industrial Supply".to_owned(),
            invoice_number: "INV-2026-441".to_owned(),
            invoice_date: "2026-12-06".to_owned(),
            currency: "USD".to_owned(),
            line_items: vec![InvoiceLineItem {
                description: "Bearing kit".to_owned(),
                quantity: 4.0,
                unit_price: 35.0,
                line_total: 140.0,
            }],
            total_amount: 140.0,
            signature_status: SignatureStatus::Present,
            handwritten_notes: vec!["Check adjusted freight +12?".to_owned()],
        }),
        "msg-0003" => ExtractedPayload::BankTransfer(BankTransferExtraction {
            amount: 1_250.0,
            currency: "USD".to_owned(),
            sender_name: "North Yard Ops".to_owned(),
            receiver_name: "Delta Industrial Supply".to_owned(),
            reference_number: "INST-8841209".to_owned(),
            transfer_timestamp: "2026-12-06T09:20:00Z".to_owned(),
            institution: "InstantPay".to_owned(),
        }),
        "msg-0004" => ExtractedPayload::EmployeeSchedule(EmployeeScheduleExtraction {
            week_label: "2026-W49".to_owned(),
            shifts: vec![ScheduleShiftRow {
                employee_name: "Alex".to_owned(),
                day_label: "Sun".to_owned(),
                shift_start: "08:00".to_owned(),
                shift_end: "16:00".to_owned(),
                station: "Receiving".to_owned(),
            }],
        }),
        "msg-0005" => ExtractedPayload::AttendanceSheet(AttendanceSheetExtraction {
            sheet_date: "2026-12-06".to_owned(),
            entries: vec![AttendanceDeltaRow {
                employee_name: "Sam".to_owned(),
                expected_arrival: "08:00".to_owned(),
                actual_arrival: "08:14".to_owned(),
                delta_minutes: 14,
            }],
        }),
        "msg-0006" => ExtractedPayload::ProductPhoto(ProductPhotoExtraction {
            item_label: "Brushed Brass Valve 2in".to_owned(),
            category: "Plumbing".to_owned(),
            sku_hint: Some("BBV-200".to_owned()),
            visual_attributes: vec!["brass".to_owned(), "2-inch".to_owned()],
        }),
        "msg-0007" => ExtractedPayload::PriceQuote(PriceQuoteExtraction {
            item_reference: "Brushed Brass Valve 2in".to_owned(),
            unit_price: 48.0,
            currency: "USD".to_owned(),
            unit_label: "unit".to_owned(),
            quoted_by: "Sam".to_owned(),
        }),
        "msg-0008" => ExtractedPayload::DiscountApproval(DiscountApprovalExtraction {
            item_reference: "Brushed Brass Valve 2in".to_owned(),
            discount_percent: Some(10.0),
            discounted_unit_price: Some(43.2),
            currency: "USD".to_owned(),
            approved_by: "Maya".to_owned(),
        }),
        _ => ExtractedPayload::ManagementDiscussion(ManagementDiscussionExtraction {
            topic: "Afternoon dock staffing".to_owned(),
            summary: "Shift one packer to Bay 2 after 14:00".to_owned(),
            participants: vec!["Alex".to_owned(), "Maya".to_owned()],
            action_items: vec!["Reassign Bay 2 intake".to_owned()],
        }),
    }
}

fn build_deterministic_replay_transport() -> ReplayGatewayTransport {
    ReplayGatewayTransport::new().with_handler(|req: &GatewayHttpRequest| {
        let parsed: serde_json::Value = serde_json::from_str(&req.body).ok()?;
        let task = parsed.get("task").and_then(serde_json::Value::as_str);
        let message_id = parsed
            .get("messageId")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");

        if req.route_key.contains(EMBEDDING_GEMMA_2_MODEL) {
            let bucket = match message_id {
                "msg-0001" => 1,
                "msg-0002" => 2,
                "msg-0003" => 3,
                "msg-0004" => 4,
                "msg-0005" => 5,
                "msg-0006" | "msg-0007" | "msg-0008" => 6,
                _ => 7,
            };
            let body = serde_json::json!({ "result": { "values": synthetic_embedding(bucket) } })
                .to_string();
            return Some(GatewayHttpResponse { status: 200, body });
        }

        match task {
            Some("verify") => Some(GatewayHttpResponse {
                status: 200,
                body: serde_json::json!({ "result": VerificationVerdict::AutoAdmit }).to_string(),
            }),
            Some("classify") => Some(GatewayHttpResponse {
                status: 200,
                body: serde_json::json!({ "result": classify_fixture(message_id) }).to_string(),
            }),
            Some("extract") => Some(GatewayHttpResponse {
                status: 200,
                body: serde_json::json!({ "result": extract_fixture(message_id) }).to_string(),
            }),
            _ => None,
        }
    })
}

fn assert_member_artifacts(vault: &ScopedIntakeVault, member: &CallerPrincipal) -> TestResult {
    assert_eq!(vault.authorize(member), ScopeDecision::Allow);
    assert_eq!(vault.messages_for(member).len(), 9);
    let system_msgs = vault.system_messages_for(member);
    assert_eq!(system_msgs.len(), 2);
    let second_system = system_msgs.get(1).ok_or("missing second system message")?;
    assert!(matches!(
        second_system.event,
        SystemEvent::MemberAdded { ref member } if member == "Maya"
    ));

    let observations = vault.observations_for(member);
    assert_eq!(observations.len(), 8);
    assert!(
        observations
            .iter()
            .all(|obs| obs.group_scope_urn == "whatsapp_group:ops-floor-group")
    );
    assert!(observations.iter().any(|obs| matches!(
        &obs.payload,
        ExtractedPayload::ScaleWeight(w) if (w.net_weight - 42.8).abs() < f64::EPSILON
    )));
    assert!(observations.iter().any(|obs| matches!(
        &obs.payload,
        ExtractedPayload::BankTransfer(t) if t.reference_number == "INST-8841209"
    )));
    assert!(observations.iter().any(|obs| matches!(
        &obs.payload,
        ExtractedPayload::EmployeeSchedule(s) if s.week_label == "2026-W49"
    )));
    assert!(observations.iter().any(|obs| matches!(
        &obs.payload,
        ExtractedPayload::AttendanceSheet(a)
            if a.entries.first().is_some_and(|row| row.delta_minutes == 14)
    )));
    assert!(observations.iter().any(|obs| matches!(
        &obs.payload,
        ExtractedPayload::ManagementDiscussion(d) if d.topic == "Afternoon dock staffing"
    )));

    let reviews = vault.inbox_reviews_for(member);
    assert_eq!(reviews.len(), 1);
    let review = reviews.first().ok_or("missing review item")?;
    assert_eq!(review.kind, IntakeItemKind::PaperInvoice);
    assert_eq!(review.reason, ReviewReason::AmbiguousHandwriting);
    assert_eq!(
        review
            .media_evidence
            .as_ref()
            .ok_or("missing invoice provenance")?
            .sha256,
        sha256_hex(INVOICE_BYTES)
    );
    assert!(matches!(
        &review.draft_payload,
        ExtractedPayload::PaperInvoice(inv) if inv.signature_status == SignatureStatus::Present
    ));
    Ok(())
}

fn assert_linked_pricing_and_search(
    vault: &ScopedIntakeVault,
    member: &CallerPrincipal,
    product_query: &MultimodalEmbedding,
) -> TestResult {
    let linked = vault.linked_pricing_for(member);
    assert_eq!(linked.len(), 1);
    let pricing = linked.first().ok_or("missing linked pricing")?;
    assert_eq!(pricing.product_message_id, "msg-0006");
    assert_eq!(
        pricing
            .product_evidence
            .as_ref()
            .ok_or("missing product evidence")?
            .sha256,
        sha256_hex(PRODUCT_BYTES)
    );
    assert!(
        (pricing
            .price_quote
            .as_ref()
            .ok_or("missing quote")?
            .unit_price
            - 48.0)
            .abs()
            < f64::EPSILON
    );
    assert_eq!(
        pricing
            .discount_approval
            .as_ref()
            .ok_or("missing discount")?
            .discount_percent,
        Some(10.0)
    );
    assert_eq!(pricing.pairs.len(), 2);
    assert!(pricing.pairs.iter().any(|pair| {
        pair.pairing_kind == ThreadPairingKind::ProductPriceThread
            && pair.embedding_cosine_similarity > 0.99
    }));
    assert!(pricing.pairs.iter().any(|pair| {
        pair.pairing_kind == ThreadPairingKind::ProductDiscountThread
            && pair.embedding_cosine_similarity > 0.99
    }));

    let evidence = vault.evidence_handles_for(member);
    assert_eq!(evidence.len(), 6);
    for bytes in [
        SCALE_BYTES,
        TRANSFER_BYTES,
        SCHEDULE_BYTES,
        ATTENDANCE_BYTES,
        INVOICE_BYTES,
        PRODUCT_BYTES,
    ] {
        assert!(evidence.iter().any(|ev| ev.sha256 == sha256_hex(bytes)));
    }

    let member_hits = vault.search_embeddings(member, product_query, 3);
    assert_eq!(member_hits.len(), 3);
    assert!(member_hits.iter().all(|hit| hit.cosine_similarity > 0.99));
    assert!(
        vault
            .cedar_policy_source()
            .contains("whatsapp_group:ops-floor-group:member")
    );
    assert!(vault.cedar_policy_source().contains("forbid ("));
    Ok(())
}

fn assert_non_member_and_widening_controls(
    vault: &ScopedIntakeVault,
    scope: &GroupScope,
    alex: MemberId,
    sam: MemberId,
    outsider: MemberId,
    product_query: &MultimodalEmbedding,
) -> TestResult {
    for id in [&alex, &sam, &outsider] {
        for env in ["prod", "staging"] {
            for granted in [false, true] {
                let caller = CallerPrincipal {
                    member_id: id.clone(),
                    tenant_scope: tenant_scope(env),
                    roles: if granted {
                        vec![scope.member_role.clone()]
                    } else {
                        vec!["unrelated_role".into()]
                    },
                };
                let decision = vault.authorize(&caller);
                if id == &outsider {
                    assert_eq!(
                        decision,
                        ScopeDecision::Deny(ScopeDenyReason::NotGroupMember)
                    );
                } else if env != "prod" {
                    assert_eq!(
                        decision,
                        ScopeDecision::Deny(ScopeDenyReason::TenantScopeMismatch)
                    );
                } else if !granted {
                    assert!(matches!(
                        decision,
                        ScopeDecision::Deny(ScopeDenyReason::CedarPolicyDenied(_))
                    ));
                } else {
                    assert_eq!(decision, ScopeDecision::Allow);
                    continue;
                }
                assert!(vault.messages_for(&caller).is_empty());
                assert!(vault.system_messages_for(&caller).is_empty());
                assert!(vault.observations_for(&caller).is_empty());
                assert!(vault.inbox_reviews_for(&caller).is_empty());
                assert!(vault.linked_pricing_for(&caller).is_empty());
                assert!(vault.evidence_handles_for(&caller).is_empty());
                assert!(vault.thread_pairs_for(&caller).is_empty());
                assert!(
                    vault
                        .search_embeddings(&caller, product_query, 10)
                        .is_empty()
                );
            }
        }
    }
    assert_eq!(vault.embedding_index().visible_len_for(&outsider), 0);
    assert!(
        vault
            .embedding_index()
            .search(&outsider, product_query, 10)
            .is_empty()
    );

    let widened_audience = BTreeSet::from([alex.clone(), outsider.clone()]);
    assert!(matches!(
        vault.export_observations_to_audience(&widened_audience, None),
        Err(ScopeError::ScopeWideningRefused {
            ref unauthorized_principals,
            ..
        }) if unauthorized_principals == &vec!["outsider-zara".to_owned()]
    ));

    let unauthorized_promotion = GovernedPromotionRecord {
        promotion_id: "promo-bad".to_owned(),
        approved_by: outsider,
        target_scope_urn: "org:finance".to_owned(),
        mode: PromotionMode::RedactedSummaryOnly,
        evidence_sha256: sha256_hex(SCALE_BYTES),
    };
    assert!(matches!(
        verify_disclosure_scope(scope, &widened_audience, Some(&unauthorized_promotion)),
        Err(ScopeError::ScopeWideningRefused { .. })
    ));

    let governed_promotion = GovernedPromotionRecord {
        promotion_id: "promo-2026-001".to_owned(),
        approved_by: alex,
        target_scope_urn: "org:finance".to_owned(),
        mode: PromotionMode::RedactedSummaryOnly,
        evidence_sha256: sha256_hex(SCALE_BYTES),
    };
    let promoted =
        vault.export_observations_to_audience(&widened_audience, Some(&governed_promotion))?;
    assert_eq!(promoted.len(), 8);
    Ok(())
}

#[test]
fn end_to_end_whatsapp_zip_intake_and_strict_membership_scope() -> TestResult {
    let transcript = concat!(
        "\u{200E}[06/12/2026, 09:00:00] Alex created group \"ops-floor-group\"\n",
        "\u{200E}[06/12/2026, 09:01:00] Alex added Maya\n",
        "\u{200E}[06/12/2026, 09:10:00] Alex: <attached: IMG-scale-001.jpg> وزن الخردة ٤٢.٨ كجم\n",
        "06/12/2026, 09:14 - Alex: IMG-invoice-002.jpg (file attached)\nفاتورة موقعة بخط اليد\n",
        "\u{200E}[٠٦/١٢/٢٠٢٦، ٠٩:٢٠:٠٠] Sam: <attached: IMG-transfer-003.png> Instant bank transfer sent\n",
        "06/12/2026, 09:25 - Maya: <attached: DOC-schedule-004.pdf> Weekly employee schedule\n",
        "06/12/2026, 09:30 - Maya: <attached: IMG-attendance-005.jpg> Morning expected vs actual arrivals\n",
        "[06/12/2026, 10:00:00] Alex: <attached: IMG-product-006.jpg> New incoming brass valve lot\n",
        "[06/12/2026, 10:02:00] Sam: Price for the 2in brass valve is 48 USD per unit\n",
        "[06/12/2026, 10:04:00] Maya: Approved 10% discount -> 43.20 USD/unit for wholesale lot\n",
        "[06/12/2026, 10:15:00] Alex: مناقشة داخلية: نقل موظف إلى بوابة ٢ بعد الظهر\n",
    );
    let zip_bytes = build_zip_bundle(
        transcript,
        &[
            ("IMG-scale-001.jpg", SCALE_BYTES),
            ("IMG-invoice-002.jpg", INVOICE_BYTES),
            ("IMG-transfer-003.png", TRANSFER_BYTES),
            ("DOC-schedule-004.pdf", SCHEDULE_BYTES),
            ("IMG-attendance-005.jpg", ATTENDANCE_BYTES),
            ("IMG-product-006.jpg", PRODUCT_BYTES),
        ],
    )?;

    let alex = MemberId::new("alex")?;
    let sam = MemberId::new("sam")?;
    let maya = MemberId::new("maya")?;
    let outsider = MemberId::new("outsider-zara")?;

    let members = BTreeSet::from([alex.clone(), sam.clone(), maya]);
    let scope = GroupScope::new("Ops Floor Group", tenant_scope("prod"), members)?;
    assert_eq!(scope.scope_urn, "whatsapp_group:ops-floor-group");
    assert_eq!(scope.marking_id.as_str(), "whatsapp_group.ops_floor_group");

    let gateway_cfg = GatewayConfig::new("acct-demo", "gw-intake")?;
    let client = AiGatewayClient::new(gateway_cfg, build_deterministic_replay_transport())?;
    let vault = ingest_whatsapp_zip(
        &client,
        &scope,
        &zip_bytes,
        DateOrder::DayFirst,
        &IntakePipelineConfig::default(),
    )?;

    let alex_caller = CallerPrincipal::group_member(alex.clone(), vault.group_scope());
    let product_query = MultimodalEmbedding::new(EMBEDDING_GEMMA_2_MODEL, synthetic_embedding(6))?;

    assert_member_artifacts(&vault, &alex_caller)?;
    assert_linked_pricing_and_search(&vault, &alex_caller, &product_query)?;
    assert_non_member_and_widening_controls(&vault, &scope, alex, sam, outsider, &product_query)?;
    Ok(())
}

#[test]
fn cloudflare_ai_gateway_headers_and_fallback_routing() -> TestResult {
    for status in 400..=599 {
        let mut cfg = GatewayConfig::new("acct-123", "intake-gw")?;
        cfg.auth = GatewayAuth::AuthenticatedGateway {
            api_token: "cf-api-token".to_owned(),
            gateway_token: "cf-gw-token".to_owned(),
        };
        cfg.cache_policy = CachePolicy::TtlSeconds(300);
        cfg.logging = LoggingPolicy::Enabled;
        cfg.fallback_routes = vec![ProviderRoute {
            provider: GatewayProvider::WorkersAi,
            model_id: ClefModel::ClefFlash.model_id().to_owned(),
        }];

        let transport = ReplayGatewayTransport::new();
        transport.push_response(
            "workers-ai/@cf/cloudflare/clef",
            GatewayHttpResponse {
                status,
                body: "transient capacity error".to_owned(),
            },
        )?;
        transport.push_response(
            "workers-ai/@cf/cloudflare/clef-flash",
            GatewayHttpResponse {
                status: 200,
                body: serde_json::json!({ "result": classify_fixture("msg-0001") }).to_string(),
            },
        )?;

        let client = AiGatewayClient::new(cfg, transport)?;
        let input = MultimodalInput {
            message_id: "msg-fallback".to_owned(),
            sender: "Alex".to_owned(),
            text: "42.8 kg".to_owned(),
            media: None,
        };
        let result = client.classify_with_clef(ClefModel::Clef, &input);
        let fallback = matches!(status, 429 | 500 | 502..=504);
        let calls = client.transport().recorded_calls()?;
        assert_eq!(calls.len(), 1usize.saturating_add(usize::from(fallback)));
        if fallback {
            assert_eq!(result?.primary_kind, IntakeItemKind::ScaleWeight);
        } else {
            assert!(result.is_err());
        }
        for (i, call) in calls.iter().enumerate() {
            let model = if i == 0 { "clef" } else { "clef-flash" };
            assert_eq!(
                call.url,
                format!(
                    "https://gateway.ai.cloudflare.com/v1/acct-123/intake-gw/workers-ai/@cf/cloudflare/{model}"
                )
            );
            let header = |k: &str| call.headers.get(k).map(String::as_str);
            assert_eq!(header("authorization"), Some("Bearer cf-api-token"));
            assert_eq!(header("cf-aig-authorization"), Some("Bearer cf-gw-token"));
            assert_eq!(header("cf-aig-cache-ttl"), Some("300"));
            assert_eq!(header("cf-aig-collect-log"), Some("true"));
        }
    }
    Ok(())
}

#[test]
fn gateway_schema_and_zip_traversal_guards_fail_closed() -> TestResult {
    for dim in [
        0,
        128,
        EMBEDDING_DIM.saturating_sub(1),
        EMBEDDING_DIM,
        EMBEDDING_DIM.saturating_add(1),
    ] {
        let bad_vec = MultimodalEmbedding::new(EMBEDDING_GEMMA_2_MODEL, vec![1.0_f32; dim]);
        if dim == EMBEDDING_DIM {
            assert!(bad_vec.is_ok());
        } else {
            assert!(matches!(bad_vec, Err(GatewayError::SchemaViolation(_))));
        }
    }

    let bad_transport = ReplayGatewayTransport::new();
    bad_transport.push_response(
        "workers-ai/@cf/cloudflare/clairic-flash",
        GatewayHttpResponse {
            status: 200,
            body: serde_json::json!({
                "result": ExtractedPayload::CasualOther(CasualMessageExtraction {
                    summary: "wrong variant".to_owned(),
                })
            })
            .to_string(),
        },
    )?;
    let bad_client =
        AiGatewayClient::new(GatewayConfig::new("acct-123", "intake-gw")?, bad_transport)?;
    let input = MultimodalInput {
        message_id: "msg-mismatch".to_owned(),
        sender: "Alex".to_owned(),
        text: "transfer".to_owned(),
        media: None,
    };
    let mismatch = bad_client.extract_with_clairic(
        ClairicModel::ClairicFlash,
        IntakeItemKind::BankTransfer,
        &input,
    );
    assert!(matches!(mismatch, Err(GatewayError::SchemaViolation(_))));

    for depth in 1..=8 {
        let path = format!("{}escape.jpg", "../".repeat(depth));
        let bad_zip = build_zip_bundle("[06/12/2026, 09:00:00] Alex: hi", &[(&path, b"x")])?;
        assert!(matches!(
            parse_zip_export(&bad_zip, "ops-floor-group", DateOrder::DayFirst),
            Err(WhatsAppParseError::UnsafeEntryPath(_))
        ));
    }
    Ok(())
}
