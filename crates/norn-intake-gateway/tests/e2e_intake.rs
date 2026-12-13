//! Oracle tests for Cloudflare AI Gateway routing, WhatsApp zip guards, and membership scope.

use std::collections::BTreeSet;
use std::io::{Cursor, Write as _};

use norn_authz::ScopeKey;
use norn_intake_gateway::{
    AiGatewayClient, CachePolicy, CallerPrincipal, CasualMessageExtraction, ClairicModel,
    ClassProbability, ClassificationResult, ClefModel, DateOrder, EMBEDDING_DIM,
    EMBEDDING_GEMMA_2_MODEL, ExtractedPayload, GatewayAuth, GatewayConfig, GatewayError,
    GatewayHttpResponse, GatewayProvider, GovernedPromotionRecord, GroupScope, HandwritingPresence,
    IntakeItemKind, LoggingPolicy, MemberId, MultimodalEmbedding, MultimodalInput, PromotionMode,
    ProviderRoute, ReplayGatewayTransport, WhatsAppParseError, parse_zip_export,
    verify_disclosure_scope,
};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn assert_oracle<T: PartialEq + std::fmt::Debug>(actual: T, reference_model: T) {
    assert_eq!(actual, reference_model);
}

fn tenant_scope(org: &str, env: &str) -> ScopeKey {
    ScopeKey {
        org: org.to_owned(),
        tenant: Some("tenant-north".to_owned()),
        workspace: None,
        environment: Some(env.to_owned()),
        business_unit: None,
    }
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

fn reference_read_allowed(in_group: bool, same_org: bool, same_env: bool, has_role: bool) -> bool {
    in_group && same_org && same_env && has_role
}

fn reference_disclosure_allowed(
    includes_outsider: bool,
    has_promotion: bool,
    approver_in_group: bool,
) -> bool {
    !includes_outsider || (has_promotion && approver_in_group)
}

fn reference_fallback_outcome(status: u16) -> (bool, usize) {
    let retried = matches!(status, 429 | 500 | 502..=504);
    (retried, 1_usize.saturating_add(usize::from(retried)))
}

fn reference_embedding_valid(dim: usize) -> bool {
    dim == EMBEDDING_DIM
}

fn reference_zip_safe(depth: usize) -> bool {
    depth == 0
}

#[test]
fn membership_scope_and_disclosure_match_reference_model() -> TestResult {
    let alex = MemberId::new("alex")?;
    let sam = MemberId::new("sam")?;
    let outsider = MemberId::new("outsider-zara")?;
    let scope = GroupScope::new(
        "Ops Floor Group",
        tenant_scope("org-ops", "prod"),
        BTreeSet::from([alex.clone(), sam.clone()]),
    )?;
    let enforcer = scope.compile_enforcer()?;

    for in_group in [false, true] {
        for same_org in [false, true] {
            for same_env in [false, true] {
                for has_role in [false, true] {
                    let caller = CallerPrincipal {
                        member_id: if in_group {
                            alex.clone()
                        } else {
                            outsider.clone()
                        },
                        tenant_scope: tenant_scope(
                            if same_org { "org-ops" } else { "org-other" },
                            if same_env { "prod" } else { "staging" },
                        ),
                        roles: if has_role {
                            vec![scope.member_role.clone()]
                        } else {
                            vec!["tenant_viewer".to_owned()]
                        },
                    };
                    let actual = enforcer.authorize_read(&caller).is_allow();
                    let reference_expected =
                        reference_read_allowed(in_group, same_org, same_env, has_role);
                    assert_oracle(actual, reference_expected);
                }
            }
        }
    }

    for includes_outsider in [false, true] {
        for has_promotion in [false, true] {
            for approver_in_group in [false, true] {
                let mut audience = BTreeSet::from([alex.clone()]);
                if includes_outsider {
                    audience.insert(outsider.clone());
                }
                let promotion = has_promotion.then(|| GovernedPromotionRecord {
                    promotion_id: "promo-1".to_owned(),
                    approved_by: if approver_in_group {
                        sam.clone()
                    } else {
                        outsider.clone()
                    },
                    target_scope_urn: "org:org-ops".to_owned(),
                    mode: PromotionMode::RedactedSummaryOnly,
                    evidence_sha256: "abc123".to_owned(),
                });
                let actual = verify_disclosure_scope(&scope, &audience, promotion.as_ref()).is_ok();
                let reference_expected = reference_disclosure_allowed(
                    includes_outsider,
                    has_promotion,
                    approver_in_group,
                );
                assert_oracle(actual, reference_expected);
            }
        }
    }
    Ok(())
}

#[test]
fn cloudflare_ai_gateway_headers_and_fallback_routing() -> TestResult {
    let fixture = ClassificationResult {
        primary_kind: IntakeItemKind::ScaleWeight,
        calibrated_confidence: 0.96,
        distribution: vec![ClassProbability {
            kind: IntakeItemKind::ScaleWeight,
            probability: 0.96,
        }],
        handwriting_detected: HandwritingPresence::None,
        rationale: "scale readout".to_owned(),
    };
    let ok_body = serde_json::json!({ "result": fixture }).to_string();

    for status in 400_u16..=599 {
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
                body: ok_body.clone(),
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
        let calls = client.transport().recorded_calls()?;
        let actual = (result.is_ok(), calls.len());
        let reference_expected = reference_fallback_outcome(status);
        assert_oracle(actual, reference_expected);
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
    for dim in 0..=EMBEDDING_DIM.saturating_add(1) {
        let result = MultimodalEmbedding::new(EMBEDDING_GEMMA_2_MODEL, vec![1.0_f32; dim]);
        let actual = result.is_ok();
        let reference_expected = reference_embedding_valid(dim);
        assert_oracle(actual, reference_expected);
        if !reference_expected {
            assert!(matches!(result, Err(GatewayError::SchemaViolation(_))));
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

    for depth in 0..=8 {
        let path = format!("{}media.jpg", "../".repeat(depth));
        let bundle = build_zip_bundle("[06/12/2026, 09:00:00] Alex: hi", &[(&path, b"x")])?;
        let parsed = parse_zip_export(&bundle, "ops-floor-group", DateOrder::DayFirst);
        let actual = parsed.is_ok();
        let reference_expected = reference_zip_safe(depth);
        assert_oracle(actual, reference_expected);
        if !reference_expected {
            assert!(matches!(
                parsed,
                Err(WhatsAppParseError::UnsafeEntryPath(_))
            ));
        }
    }
    Ok(())
}
