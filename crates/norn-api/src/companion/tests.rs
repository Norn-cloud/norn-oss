use std::collections::BTreeSet;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer as _, SigningKey as Ed25519SigningKey};
use hegel::generators as gs;
use p256::ecdsa::{
    DerSignature as P256DerSignature, Signature as P256Signature, SigningKey as P256SigningKey,
};
use serde_json::json;
use sha2::{Digest as _, Sha256};

use super::push::{
    ActorPushStatus, MAX_WAKE_FRAME_BYTES, MAX_WAKE_TTL_MS, PushRefusal, PushRelayPolicy,
    PushSubscriptionKeys, PushSubscriptionRegistration, PushSubscriptionStore, WAKE_SCHEMA_VERSION,
    WakeEventKind, ZeroPayloadWakeup, assert_zero_payload_wire_frame, validate_push_endpoint,
};
use super::webauthn::{
    CHALLENGE_NONCE_BYTES, ChallengeStore, DEFAULT_CHALLENGE_TTL_MS, FLAG_UP, FLAG_UV,
    MAX_CHALLENGE_TTL_MS, PasskeyPublicKey, PasskeyStatus, RegisteredPasskey,
    StepUpChallengeRequest, StepUpRefusal, WEBAUTHN_GET_TYPE, WebAuthnAssertion,
};
use crate::refusal::{Refusal, RefusalCategory};

const RP_ID: &str = "cell.example.test";
const ORIGIN: &str = "https://cell.example.test";
const ACTOR_A: &str = "user:approver_a";
const ACTOR_B: &str = "user:approver_b";
const ACTION_ID: &str = "approval.confirm";
const NOW_MS: u64 = 1_767_225_600_000;

#[derive(Clone, Copy)]
enum SigningMode {
    Es256Der,
    Es256Raw,
    Ed25519,
}

struct TestSigner {
    mode: SigningMode,
    p256: P256SigningKey,
    ed25519: Ed25519SigningKey,
}

impl TestSigner {
    fn from_seed(mode: SigningMode, seed: u8) -> Result<Self, String> {
        let mut scalar = [seed.max(1); 32];
        if let Some(last) = scalar.last_mut() {
            *last = seed.saturating_add(7).max(1);
        }
        let p256 =
            P256SigningKey::from_bytes(&scalar.into()).map_err(|err| format!("p256 key: {err}"))?;
        let ed25519 = Ed25519SigningKey::from_bytes(&scalar);
        Ok(Self {
            mode,
            p256,
            ed25519,
        })
    }

    fn public_key(&self) -> Result<PasskeyPublicKey, StepUpRefusal> {
        match self.mode {
            SigningMode::Es256Der | SigningMode::Es256Raw => {
                let point = self.p256.verifying_key().to_sec1_point(false);
                PasskeyPublicKey::from_es256_sec1(point.as_bytes())
            }
            SigningMode::Ed25519 => {
                PasskeyPublicKey::from_ed25519_bytes(self.ed25519.verifying_key().as_bytes())
            }
        }
    }

    fn sign_payload(&self, payload: &[u8]) -> Vec<u8> {
        match self.mode {
            SigningMode::Es256Der => {
                let sig: P256DerSignature = self.p256.sign(payload);
                sig.as_bytes().to_vec()
            }
            SigningMode::Es256Raw => {
                let sig: P256Signature = self.p256.sign(payload);
                sig.to_bytes().to_vec()
            }
            SigningMode::Ed25519 => self.ed25519.sign(payload).to_bytes().to_vec(),
        }
    }
}

fn digest_hex(label: &str) -> String {
    crate::uploads::sha256_hex(label.as_bytes())
}

fn build_auth_data(rp_id: &str, flags: u8, sign_count: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(37);
    out.extend_from_slice(Sha256::digest(rp_id.as_bytes()).as_slice());
    out.push(flags);
    out.extend_from_slice(&sign_count.to_be_bytes());
    out
}

fn build_assertion(
    signer: &TestSigner,
    challenge_id: &str,
    credential_id: &str,
    client_data_json: &str,
    auth_data: &[u8],
) -> WebAuthnAssertion {
    let client_data_hash = Sha256::digest(client_data_json.as_bytes());
    let mut payload = Vec::with_capacity(auth_data.len().saturating_add(32));
    payload.extend_from_slice(auth_data);
    payload.extend_from_slice(client_data_hash.as_slice());
    let sig_bytes = signer.sign_payload(&payload);
    WebAuthnAssertion {
        challenge_id: challenge_id.to_owned(),
        credential_id: credential_id.to_owned(),
        client_data_json_b64: URL_SAFE_NO_PAD.encode(client_data_json.as_bytes()),
        authenticator_data_b64: URL_SAFE_NO_PAD.encode(auth_data),
        signature_b64: URL_SAFE_NO_PAD.encode(sig_bytes),
    }
}

fn valid_p256dh_b64(seed: u8) -> Result<String, String> {
    let scalar = [seed.max(1); 32];
    let sk =
        P256SigningKey::from_bytes(&scalar.into()).map_err(|err| format!("p256dh key: {err}"))?;
    Ok(URL_SAFE_NO_PAD.encode(sk.verifying_key().to_sec1_point(false).as_bytes()))
}

fn valid_auth_b64(seed: u8) -> String {
    URL_SAFE_NO_PAD.encode([seed.max(1); 16])
}

fn challenge_request(proposal_digest: String, ttl_ms: u64) -> StepUpChallengeRequest {
    StepUpChallengeRequest {
        actor_id: ACTOR_A.to_owned(),
        proposal_digest,
        action_id: ACTION_ID.to_owned(),
        rp_id: RP_ID.to_owned(),
        expected_origin: ORIGIN.to_owned(),
        ttl_ms,
    }
}

fn check_flag_case(signer: &TestSigner, proposal: &str, flags: u8) -> Result<(), String> {
    let mut store = ChallengeStore::new();
    let pk = signer.public_key().map_err(|err| format!("{err:?}"))?;
    let mut cred = RegisteredPasskey::register("cred-flags", ACTOR_A, RP_ID, pk, 0)
        .map_err(|err| format!("{err:?}"))?;
    let mut nonce = [7_u8; CHALLENGE_NONCE_BYTES];
    if let Some(first) = nonce.first_mut() {
        *first = flags.max(1);
    }
    let challenge = store
        .mint_challenge_with_nonce(
            nonce,
            &challenge_request(proposal.to_owned(), DEFAULT_CHALLENGE_TTL_MS),
            NOW_MS,
        )
        .map_err(|err| format!("{err:?}"))?;
    let client_data = json!({
        "type": WEBAUTHN_GET_TYPE,
        "challenge": challenge.challenge(),
        "origin": ORIGIN,
        "crossOrigin": false,
    })
    .to_string();
    let auth_data = build_auth_data(RP_ID, flags, 1);
    let assertion = build_assertion(
        signer,
        challenge.challenge_id(),
        "cred-flags",
        &client_data,
        &auth_data,
    );
    let result = store.verify_assertion(
        ACTOR_A,
        proposal,
        ACTION_ID,
        &mut cred,
        &assertion,
        NOW_MS.saturating_add(1_000),
    );
    let up = flags & FLAG_UP != 0;
    let uv = flags & FLAG_UV != 0;
    if up && uv {
        let witness = result.map_err(|err| format!("{err:?}"))?;
        assert_eq!(witness.sign_count(), 1);
        assert_eq!(cred.sign_count(), 1);
    } else if !up {
        assert_eq!(result, Err(StepUpRefusal::UserPresenceRequired));
        assert_eq!(cred.sign_count(), 0);
    } else {
        assert_eq!(result, Err(StepUpRefusal::UserVerificationRequired));
        assert_eq!(cred.sign_count(), 0);
    }
    Ok(())
}

fn check_sign_count_case(
    signer: &TestSigner,
    proposal: &str,
    stored: u32,
    received: u32,
) -> Result<(), String> {
    let mut store = ChallengeStore::new();
    let pk = signer.public_key().map_err(|err| format!("{err:?}"))?;
    let mut cred = RegisteredPasskey::register("cred-cnt", ACTOR_A, RP_ID, pk, stored)
        .map_err(|err| format!("{err:?}"))?;
    let challenge = store
        .mint_challenge_with_nonce(
            [9_u8; CHALLENGE_NONCE_BYTES],
            &challenge_request(proposal.to_owned(), DEFAULT_CHALLENGE_TTL_MS),
            NOW_MS,
        )
        .map_err(|err| format!("{err:?}"))?;
    let client_data = json!({
        "type": WEBAUTHN_GET_TYPE,
        "challenge": challenge.challenge(),
        "origin": ORIGIN,
    })
    .to_string();
    let auth_data = build_auth_data(RP_ID, FLAG_UP | FLAG_UV, received);
    let assertion = build_assertion(
        signer,
        challenge.challenge_id(),
        "cred-cnt",
        &client_data,
        &auth_data,
    );
    let result = store.verify_assertion(
        ACTOR_A,
        proposal,
        ACTION_ID,
        &mut cred,
        &assertion,
        NOW_MS.saturating_add(500),
    );
    let should_accept = (stored == 0 && received == 0) || received > stored;
    if should_accept {
        let witness = result.map_err(|err| format!("{err:?}"))?;
        assert_eq!(witness.sign_count(), received);
        assert_eq!(cred.sign_count(), received);
    } else {
        assert_eq!(
            result,
            Err(StepUpRefusal::SignCountRollback { stored, received })
        );
        assert_eq!(cred.sign_count(), stored);
    }
    Ok(())
}

#[test]
fn webauthn_flags_and_sign_count_matrix_is_exhaustively_enforced() {
    let signer = TestSigner::from_seed(SigningMode::Es256Der, 11).unwrap();
    let proposal = digest_hex("proposal-flag-matrix");

    norn_testkit::finite::check_property(0_u8..=255_u8, |flags| {
        assert_eq!(check_flag_case(&signer, &proposal, flags), Ok(()));
    });

    let counters = [0_u32, 1, 2, 10, u32::MAX];
    let pairs = counters
        .into_iter()
        .flat_map(|stored| counters.into_iter().map(move |received| (stored, received)));
    norn_testkit::finite::check_property(pairs, |(stored, received)| {
        assert_eq!(
            check_sign_count_case(&signer, &proposal, stored, received),
            Ok(())
        );
    });
}

struct TamperContext<'a> {
    signer: &'a TestSigner,
    attacker: &'a TestSigner,
    proposal: &'a str,
    other_proposal: &'a str,
    ttl_ms: u64,
    verified_at: u64,
}

fn expect_step_up_refusal(
    store: &mut ChallengeStore,
    cred: &mut RegisteredPasskey,
    proposal: &str,
    assertion: &WebAuthnAssertion,
    at_ms: u64,
    expected: StepUpRefusal,
) {
    assert_eq!(
        store.verify_assertion(ACTOR_A, proposal, ACTION_ID, cred, assertion, at_ms),
        Err(expected)
    );
}

fn assert_tamper_refusals(
    store: &mut ChallengeStore,
    cred: &mut RegisteredPasskey,
    ctx: &TamperContext<'_>,
) -> Result<(), StepUpRefusal> {
    let counter = cred.sign_count().saturating_add(1);
    let good_ad = build_auth_data(RP_ID, FLAG_UP | FLAG_UV, counter);
    let req = challenge_request(ctx.proposal.to_owned(), ctx.ttl_ms);

    let c_type = store.mint_challenge(&req, NOW_MS)?;
    let bad_type_cd =
        json!({"type": "webauthn.create", "challenge": c_type.challenge(), "origin": ORIGIN})
            .to_string();
    expect_step_up_refusal(
        store,
        cred,
        ctx.proposal,
        &build_assertion(
            ctx.signer,
            c_type.challenge_id(),
            "cred-main",
            &bad_type_cd,
            &good_ad,
        ),
        ctx.verified_at,
        StepUpRefusal::InvalidAssertionType,
    );

    let c_origin = store.mint_challenge(&req, NOW_MS)?;
    let bad_origin_cd = json!({"type": WEBAUTHN_GET_TYPE, "challenge": c_origin.challenge(), "origin": "https://other.example.test"}).to_string();
    expect_step_up_refusal(
        store,
        cred,
        ctx.proposal,
        &build_assertion(
            ctx.signer,
            c_origin.challenge_id(),
            "cred-main",
            &bad_origin_cd,
            &good_ad,
        ),
        ctx.verified_at,
        StepUpRefusal::OriginMismatch,
    );

    let c_cross = store.mint_challenge(&req, NOW_MS)?;
    let cross_cd = json!({"type": WEBAUTHN_GET_TYPE, "challenge": c_cross.challenge(), "origin": ORIGIN, "crossOrigin": true}).to_string();
    expect_step_up_refusal(
        store,
        cred,
        ctx.proposal,
        &build_assertion(
            ctx.signer,
            c_cross.challenge_id(),
            "cred-main",
            &cross_cd,
            &good_ad,
        ),
        ctx.verified_at,
        StepUpRefusal::CrossOriginNotAllowed,
    );

    let c_rp = store.mint_challenge(&req, NOW_MS)?;
    let ok_cd = json!({"type": WEBAUTHN_GET_TYPE, "challenge": c_rp.challenge(), "origin": ORIGIN})
        .to_string();
    let bad_rp_ad = build_auth_data("wrong.example.test", FLAG_UP | FLAG_UV, counter);
    expect_step_up_refusal(
        store,
        cred,
        ctx.proposal,
        &build_assertion(
            ctx.signer,
            c_rp.challenge_id(),
            "cred-main",
            &ok_cd,
            &bad_rp_ad,
        ),
        ctx.verified_at,
        StepUpRefusal::RpIdHashMismatch,
    );

    assert_duplicate_client_data_key_refused(store, cred, ctx, &good_ad)?;
    assert_crypto_and_lifecycle_refusals(store, cred, ctx, &good_ad)
}

fn assert_duplicate_client_data_key_refused(
    store: &mut ChallengeStore,
    cred: &mut RegisteredPasskey,
    ctx: &TamperContext<'_>,
    good_ad: &[u8],
) -> Result<(), StepUpRefusal> {
    let req = challenge_request(ctx.proposal.to_owned(), ctx.ttl_ms);
    for (first_origin, second_origin) in [
        (ORIGIN, "https://evil.example.test"),
        ("https://evil.example.test", ORIGIN),
    ] {
        let c_dup = store.mint_challenge(&req, NOW_MS)?;
        let dup_cd = format!(
            r#"{{"type":"{WEBAUTHN_GET_TYPE}","challenge":"{}","origin":"{first_origin}","origin":"{second_origin}"}}"#,
            c_dup.challenge()
        );
        expect_step_up_refusal(
            store,
            cred,
            ctx.proposal,
            &build_assertion(
                ctx.signer,
                c_dup.challenge_id(),
                "cred-main",
                &dup_cd,
                good_ad,
            ),
            ctx.verified_at,
            StepUpRefusal::MalformedClientData,
        );
    }
    Ok(())
}

fn assert_crypto_and_lifecycle_refusals(
    store: &mut ChallengeStore,
    cred: &mut RegisteredPasskey,
    ctx: &TamperContext<'_>,
    good_ad: &[u8],
) -> Result<(), StepUpRefusal> {
    let req = challenge_request(ctx.proposal.to_owned(), ctx.ttl_ms);

    let c_sig = store.mint_challenge(&req, NOW_MS)?;
    let sig_cd =
        json!({"type": WEBAUTHN_GET_TYPE, "challenge": c_sig.challenge(), "origin": ORIGIN})
            .to_string();
    let wrong_key = build_assertion(
        ctx.attacker,
        c_sig.challenge_id(),
        "cred-main",
        &sig_cd,
        good_ad,
    );
    expect_step_up_refusal(
        store,
        cred,
        ctx.proposal,
        &wrong_key,
        ctx.verified_at,
        StepUpRefusal::InvalidSignature,
    );

    let c_prop = store.mint_challenge(&req, NOW_MS)?;
    let prop_cd =
        json!({"type": WEBAUTHN_GET_TYPE, "challenge": c_prop.challenge(), "origin": ORIGIN})
            .to_string();
    expect_step_up_refusal(
        store,
        cred,
        ctx.other_proposal,
        &build_assertion(
            ctx.signer,
            c_prop.challenge_id(),
            "cred-main",
            &prop_cd,
            good_ad,
        ),
        ctx.verified_at,
        StepUpRefusal::ProposalDigestMismatch,
    );

    let c_exp = store.mint_challenge(&req, NOW_MS)?;
    let exp_cd =
        json!({"type": WEBAUTHN_GET_TYPE, "challenge": c_exp.challenge(), "origin": ORIGIN})
            .to_string();
    expect_step_up_refusal(
        store,
        cred,
        ctx.proposal,
        &build_assertion(
            ctx.signer,
            c_exp.challenge_id(),
            "cred-main",
            &exp_cd,
            good_ad,
        ),
        NOW_MS.saturating_add(ctx.ttl_ms),
        StepUpRefusal::ChallengeExpired,
    );

    cred.revoke();
    assert_eq!(cred.status(), PasskeyStatus::Revoked);
    let c_rev = store.mint_challenge(&req, NOW_MS)?;
    let rev_cd =
        json!({"type": WEBAUTHN_GET_TYPE, "challenge": c_rev.challenge(), "origin": ORIGIN})
            .to_string();
    expect_step_up_refusal(
        store,
        cred,
        ctx.proposal,
        &build_assertion(
            ctx.signer,
            c_rev.challenge_id(),
            "cred-main",
            &rev_cd,
            good_ad,
        ),
        ctx.verified_at,
        StepUpRefusal::CredentialRevoked,
    );
    Ok(())
}

#[hegel::test(crate::hegel_cases(24))]
fn webauthn_es256_and_ed25519_verify_and_refuse_tampering(tc: hegel::TestCase) {
    let mode = match tc.draw(crate::ints::<u8>(0, 2)) {
        0 => SigningMode::Es256Der,
        1 => SigningMode::Es256Raw,
        _ => SigningMode::Ed25519,
    };
    let seed = tc.draw(crate::ints::<u8>(1, 200));
    let ttl_ms = tc.draw(crate::ints::<u64>(1_000, MAX_CHALLENGE_TTL_MS));
    let elapsed_ms = tc.draw(crate::ints::<u64>(0, ttl_ms.saturating_sub(1)));
    let stored_count = tc.draw(crate::ints::<u32>(0, 500));
    let next_count = stored_count.saturating_add(tc.draw(crate::ints::<u32>(1, 20)));
    let label = tc.draw(gs::from_regex("prop_[a-z0-9]{4,12}"));
    let proposal = digest_hex(&label);
    let other_proposal = digest_hex(&format!("other_{label}"));

    let signer = TestSigner::from_seed(mode, seed).unwrap();
    let attacker = TestSigner::from_seed(mode, seed.saturating_add(13)).unwrap();
    let mut store = ChallengeStore::new();
    let mut cred = RegisteredPasskey::register(
        "cred-main",
        ACTOR_A,
        RP_ID,
        signer.public_key().unwrap(),
        stored_count,
    )
    .unwrap();
    let expected_cose = match mode {
        SigningMode::Es256Der | SigningMode::Es256Raw => -7,
        SigningMode::Ed25519 => -8,
    };
    assert_eq!(cred.public_key().cose_algorithm(), expected_cose);

    let challenge = store
        .mint_challenge(&challenge_request(proposal.clone(), ttl_ms), NOW_MS)
        .unwrap();
    let client_data = json!({
        "type": WEBAUTHN_GET_TYPE,
        "challenge": challenge.challenge(),
        "origin": ORIGIN,
        "crossOrigin": false,
        "other_keys_can_be_added_here": "browser extension metadata",
    })
    .to_string();
    let auth_data = build_auth_data(RP_ID, FLAG_UP | FLAG_UV, next_count);
    let assertion = build_assertion(
        &signer,
        challenge.challenge_id(),
        "cred-main",
        &client_data,
        &auth_data,
    );

    let verified_at = NOW_MS.saturating_add(elapsed_ms);
    let witness = store
        .verify_assertion(
            ACTOR_A,
            &proposal,
            ACTION_ID,
            &mut cred,
            &assertion,
            verified_at,
        )
        .unwrap();
    assert_eq!(witness.actor_id(), ACTOR_A);
    assert_eq!(witness.credential_id(), "cred-main");
    assert_eq!(witness.proposal_digest(), proposal);
    assert_eq!(witness.action_id(), ACTION_ID);
    assert_eq!(witness.verified_at_ms(), verified_at);
    assert_eq!(witness.sign_count(), next_count);
    assert_eq!(witness.auth_evidence_digest().len(), 64);
    assert!(witness.matches_approval(ACTOR_A, &proposal, ACTION_ID));
    assert!(!witness.matches_approval(ACTOR_A, &other_proposal, ACTION_ID));
    assert_eq!(cred.sign_count(), next_count);
    assert_eq!(store.pending_len(), 0);
    assert_eq!(
        store.verify_assertion(
            ACTOR_A,
            &proposal,
            ACTION_ID,
            &mut cred,
            &assertion,
            verified_at
        ),
        Err(StepUpRefusal::ChallengeUnknownOrConsumed)
    );

    let c_stolen = store
        .mint_challenge(&challenge_request(proposal.clone(), ttl_ms), NOW_MS)
        .unwrap();
    let mut foreign_cred =
        RegisteredPasskey::register("cred-b", ACTOR_B, RP_ID, attacker.public_key().unwrap(), 0)
            .unwrap();
    let stolen_cd = json!({
        "type": WEBAUTHN_GET_TYPE,
        "challenge": c_stolen.challenge(),
        "origin": ORIGIN,
    })
    .to_string();
    let stolen_assertion = build_assertion(
        &attacker,
        c_stolen.challenge_id(),
        "cred-b",
        &stolen_cd,
        &build_auth_data(RP_ID, FLAG_UP | FLAG_UV, 1),
    );
    assert_eq!(
        store.verify_assertion(
            ACTOR_B,
            &proposal,
            ACTION_ID,
            &mut foreign_cred,
            &stolen_assertion,
            verified_at,
        ),
        Err(StepUpRefusal::ActorMismatch)
    );
    assert_eq!(store.pending_len(), 1);
    let legit_assertion = build_assertion(
        &signer,
        c_stolen.challenge_id(),
        "cred-main",
        &stolen_cd,
        &build_auth_data(RP_ID, FLAG_UP | FLAG_UV, next_count.saturating_add(1)),
    );
    assert!(
        store
            .verify_assertion(
                ACTOR_A,
                &proposal,
                ACTION_ID,
                &mut cred,
                &legit_assertion,
                verified_at,
            )
            .is_ok()
    );

    let tamper_ctx = TamperContext {
        signer: &signer,
        attacker: &attacker,
        proposal: &proposal,
        other_proposal: &other_proposal,
        ttl_ms,
        verified_at,
    };
    assert_eq!(
        assert_tamper_refusals(&mut store, &mut cred, &tamper_ctx),
        Ok(())
    );
}

#[test]
fn challenge_request_validation_and_refusal_mapping_cover_all_bounds() {
    let valid_digest = digest_hex("bound-check");
    let invalid_requests = [
        (
            StepUpChallengeRequest {
                ttl_ms: 0,
                ..challenge_request(valid_digest.clone(), DEFAULT_CHALLENGE_TTL_MS)
            },
            StepUpRefusal::InvalidTtl,
        ),
        (
            StepUpChallengeRequest {
                ttl_ms: MAX_CHALLENGE_TTL_MS.saturating_add(1),
                ..challenge_request(valid_digest.clone(), DEFAULT_CHALLENGE_TTL_MS)
            },
            StepUpRefusal::InvalidTtl,
        ),
        (
            StepUpChallengeRequest {
                proposal_digest: "not-a-sha256".to_owned(),
                ..challenge_request(valid_digest.clone(), DEFAULT_CHALLENGE_TTL_MS)
            },
            StepUpRefusal::InvalidProposalDigest,
        ),
        (
            StepUpChallengeRequest {
                actor_id: "service:norn.timer".to_owned(),
                ..challenge_request(valid_digest.clone(), DEFAULT_CHALLENGE_TTL_MS)
            },
            StepUpRefusal::InvalidActorId,
        ),
        (
            StepUpChallengeRequest {
                rp_id: "https://cell.example.test".to_owned(),
                ..challenge_request(valid_digest.clone(), DEFAULT_CHALLENGE_TTL_MS)
            },
            StepUpRefusal::InvalidRpId,
        ),
        (
            StepUpChallengeRequest {
                expected_origin: "http://cell.example.test".to_owned(),
                ..challenge_request(valid_digest.clone(), DEFAULT_CHALLENGE_TTL_MS)
            },
            StepUpRefusal::InvalidOrigin,
        ),
        (
            StepUpChallengeRequest {
                expected_origin: "https://evil-cell.example.test".to_owned(),
                ..challenge_request(valid_digest.clone(), DEFAULT_CHALLENGE_TTL_MS)
            },
            StepUpRefusal::InvalidOrigin,
        ),
        (
            StepUpChallengeRequest {
                expected_origin: "https://cell.example.test/path".to_owned(),
                ..challenge_request(valid_digest.clone(), DEFAULT_CHALLENGE_TTL_MS)
            },
            StepUpRefusal::InvalidOrigin,
        ),
    ];

    norn_testkit::finite::check_property(invalid_requests, |(req, expected)| {
        let mut store = ChallengeStore::new();
        let actual = store
            .mint_challenge_with_nonce([5_u8; CHALLENGE_NONCE_BYTES], &req, NOW_MS)
            .unwrap_err();
        assert_eq!(actual, expected);
        let refusal: Refusal = actual.into();
        assert_eq!(refusal.category, RefusalCategory::Invalid);
    });

    let mut store = ChallengeStore::new();
    let zero_nonce = store.mint_challenge_with_nonce(
        [0_u8; CHALLENGE_NONCE_BYTES],
        &challenge_request(valid_digest, DEFAULT_CHALLENGE_TTL_MS),
        NOW_MS,
    );
    assert_eq!(zero_nonce, Err(StepUpRefusal::InvalidNonce));
}

const SSRF_BLOCKED_ENDPOINTS: [&str; 16] = [
    "https://127.0.0.1/sub/1",
    "https://169.254.169.254/latest/meta-data",
    "https://10.0.0.5/sub/1",
    "https://172.16.0.1/sub/1",
    "https://192.168.1.10/sub/1",
    "https://100.64.0.1/sub/1",
    "https://[::1]/sub/1",
    "https://[::ffff:127.0.0.1]/sub/1",
    "https://[::ffff:169.254.169.254]/sub/1",
    "https://[fc00::1]/sub/1",
    "https://[fe80::1]/sub/1",
    "https://localhost/sub/1",
    "https://sub.localhost/sub/1",
    "https://metadata/sub/1",
    "https://metadata.google.internal/sub/1",
    "https://service.cluster.local/sub/1",
];

fn ssrf_endpoint_cases() -> Vec<(&'static str, PushRelayPolicy, Result<(), PushRefusal>)> {
    let allowlist =
        PushRelayPolicy::AllowlistedHosts(BTreeSet::from(["push.relay.example.test".to_owned()]));
    let mut cases = vec![
        (
            "http://push.relay.example.test/sub/1",
            PushRelayPolicy::AllowPublicHttps,
            Err(PushRefusal::InsecureEndpointScheme),
        ),
        (
            "ftp://push.relay.example.test/sub/1",
            PushRelayPolicy::AllowPublicHttps,
            Err(PushRefusal::InsecureEndpointScheme),
        ),
        (
            "https://user:secret@push.relay.example.test/sub/1",
            PushRelayPolicy::AllowPublicHttps,
            Err(PushRefusal::EndpointCredentialsForbidden),
        ),
        (
            "https://push.relay.example.test/sub/1#frag",
            PushRelayPolicy::AllowPublicHttps,
            Err(PushRefusal::EndpointFragmentForbidden),
        ),
        (
            "https://push.relay.example.test:8443/sub/1",
            PushRelayPolicy::AllowPublicHttps,
            Err(PushRefusal::EndpointPortForbidden),
        ),
        (
            "https://push.relay.example.test/sub/1",
            PushRelayPolicy::Disabled,
            Err(PushRefusal::PushDisabled),
        ),
        (
            "https://other.relay.example.test/sub/1",
            allowlist.clone(),
            Err(PushRefusal::EndpointHostNotAllowlisted),
        ),
        ("https://push.relay.example.test/sub/1", allowlist, Ok(())),
        (
            "https://push.relay.example.test/sub/1",
            PushRelayPolicy::AllowPublicHttps,
            Ok(()),
        ),
    ];
    for endpoint in SSRF_BLOCKED_ENDPOINTS {
        cases.push((
            endpoint,
            PushRelayPolicy::AllowPublicHttps,
            Err(PushRefusal::EndpointSsrfBlocked),
        ));
    }
    cases
}

#[test]
fn push_endpoint_ssrf_and_policy_matrix_is_exhaustively_enforced() {
    norn_testkit::finite::check_property(ssrf_endpoint_cases(), |(endpoint, policy, expected)| {
        let actual = validate_push_endpoint(endpoint, &policy).map(|_url| ());
        assert_eq!(actual, expected, "{endpoint}");
    });
}

fn forbidden_wake_frames() -> Vec<String> {
    let valid_end = NOW_MS.saturating_add(60_000);
    vec![
        json!({
            "schema_version": WAKE_SCHEMA_VERSION,
            "cell_id": "cell_01",
            "wake_id": "wk_01",
            "event_kind": "approval_requested",
            "issued_at_ms": NOW_MS,
            "expires_at_ms": valid_end,
            "title": "Approve transfer",
        })
        .to_string(),
        json!({
            "schema_version": WAKE_SCHEMA_VERSION,
            "cell_id": "cell_01",
            "wake_id": "wk_01",
            "event_kind": "approval_requested",
            "issued_at_ms": NOW_MS,
            "expires_at_ms": valid_end,
            "amount": "50000.00",
        })
        .to_string(),
        json!({
            "schema_version": WAKE_SCHEMA_VERSION,
            "cell_id": "cell_01",
            "wake_id": "wk_01",
            "event_kind": "approval_requested",
            "issued_at_ms": NOW_MS,
            "expires_at_ms": valid_end,
            "record_id": "rec_12345",
        })
        .to_string(),
        json!({
            "schema_version": WAKE_SCHEMA_VERSION,
            "cell_id": "cell_01",
            "wake_id": "wk_01",
            "event_kind": "custom_free_text",
            "issued_at_ms": NOW_MS,
            "expires_at_ms": valid_end,
        })
        .to_string(),
        json!({
            "schema_version": "norn.wake/2",
            "cell_id": "cell_01",
            "wake_id": "wk_01",
            "event_kind": "approval_requested",
            "issued_at_ms": NOW_MS,
            "expires_at_ms": valid_end,
        })
        .to_string(),
        json!({
            "schema_version": WAKE_SCHEMA_VERSION,
            "cell_id": "cell with spaces",
            "wake_id": "wk_01",
            "event_kind": "approval_requested",
            "issued_at_ms": NOW_MS,
            "expires_at_ms": valid_end,
        })
        .to_string(),
        json!({
            "schema_version": WAKE_SCHEMA_VERSION,
            "cell_id": "cell_01",
            "wake_id": "entity:123/secret",
            "event_kind": "approval_requested",
            "issued_at_ms": NOW_MS,
            "expires_at_ms": valid_end,
        })
        .to_string(),
        json!({
            "schema_version": WAKE_SCHEMA_VERSION,
            "cell_id": "cell_01",
            "wake_id": "wk_01",
            "event_kind": "approval_requested",
            "issued_at_ms": NOW_MS,
            "expires_at_ms": NOW_MS.saturating_add(MAX_WAKE_TTL_MS.saturating_add(1)),
        })
        .to_string(),
    ]
}

#[test]
fn zero_payload_wakeup_forbids_business_text_and_unknown_fields() {
    let kinds = [
        WakeEventKind::ApprovalRequested,
        WakeEventKind::AlertRaised,
        WakeEventKind::BriefingReady,
    ];
    norn_testkit::finite::check_property(kinds, |kind| {
        let wake = ZeroPayloadWakeup::new(
            "cell_primary_01",
            "wk_9f8e7d6c5b4a",
            kind,
            NOW_MS,
            NOW_MS.saturating_add(60_000),
        )
        .unwrap();
        assert_eq!(wake.schema_version(), WAKE_SCHEMA_VERSION);
        let json = wake.to_zero_payload_json().unwrap();
        assert!(json.len() <= MAX_WAKE_FRAME_BYTES);
        let audited = assert_zero_payload_wire_frame(&json).unwrap();
        assert_eq!(audited, wake);
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        let keys: BTreeSet<&str> = parsed
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            BTreeSet::from([
                "schema_version",
                "cell_id",
                "wake_id",
                "event_kind",
                "issued_at_ms",
                "expires_at_ms",
            ])
        );
    });

    norn_testkit::finite::check_property(forbidden_wake_frames(), |frame| {
        assert!(serde_json::from_str::<ZeroPayloadWakeup>(&frame).is_err());
        assert!(assert_zero_payload_wire_frame(&frame).is_err());
    });
}

#[hegel::test(crate::hegel_cases(24))]
fn push_subscription_revocation_and_suspension_immediately_invalidate_dispatches(
    tc: hegel::TestCase,
) {
    let seed = tc.draw(crate::ints::<u8>(1, 200));
    let device_a = tc.draw(gs::from_regex("dev_a_[a-z0-9]{3,8}"));
    let device_b = tc.draw(gs::from_regex("dev_b_[a-z0-9]{3,8}"));
    let allowlist = BTreeSet::from(["push.relay.example.test".to_owned()]);
    let mut store = PushSubscriptionStore::new(PushRelayPolicy::AllowlistedHosts(allowlist));

    let reg_a = PushSubscriptionRegistration {
        device_id: device_a.clone(),
        endpoint: "https://push.relay.example.test/sub/a".to_owned(),
        keys: PushSubscriptionKeys {
            p256dh: valid_p256dh_b64(seed).unwrap(),
            auth: valid_auth_b64(seed),
        },
    };
    let reg_b = PushSubscriptionRegistration {
        device_id: device_b.clone(),
        endpoint: "https://push.relay.example.test/sub/b".to_owned(),
        keys: PushSubscriptionKeys {
            p256dh: valid_p256dh_b64(seed.saturating_add(1)).unwrap(),
            auth: valid_auth_b64(seed.saturating_add(1)),
        },
    };

    let bad_p256 = PushSubscriptionRegistration {
        keys: PushSubscriptionKeys {
            p256dh: URL_SAFE_NO_PAD.encode([0x04_u8; 65]),
            auth: valid_auth_b64(seed),
        },
        ..reg_a.clone()
    };
    assert_eq!(
        store.register(ACTOR_A, &bad_p256, NOW_MS),
        Err(PushRefusal::InvalidP256dhKey)
    );

    let bad_auth = PushSubscriptionRegistration {
        keys: PushSubscriptionKeys {
            p256dh: valid_p256dh_b64(seed).unwrap(),
            auth: URL_SAFE_NO_PAD.encode([0_u8; 16]),
        },
        ..reg_a.clone()
    };
    assert_eq!(
        store.register(ACTOR_A, &bad_auth, NOW_MS),
        Err(PushRefusal::InvalidAuthSecret)
    );

    let extra_field_json = json!({
        "device_id": device_a,
        "endpoint": "https://push.relay.example.test/sub/a",
        "keys": {
            "p256dh": valid_p256dh_b64(seed).unwrap(),
            "auth": valid_auth_b64(seed),
        },
        "unexpected": true,
    })
    .to_string();
    assert!(serde_json::from_str::<PushSubscriptionRegistration>(&extra_field_json).is_err());

    let rec_a = store.register(ACTOR_A, &reg_a, NOW_MS).unwrap();
    let _rec_b = store.register(ACTOR_A, &reg_b, NOW_MS).unwrap();
    assert_eq!(store.deliverable_subscriptions(ACTOR_A).len(), 2);

    let wakeup = ZeroPayloadWakeup::new(
        "cell_01",
        "wk_1234",
        WakeEventKind::ApprovalRequested,
        NOW_MS,
        NOW_MS.saturating_add(60_000),
    )
    .unwrap();
    let dispatches = store
        .prepare_wakeup_dispatch(ACTOR_A, &wakeup, NOW_MS.saturating_add(100))
        .unwrap();
    assert_eq!(dispatches.len(), 2);
    for dispatch in &dispatches {
        assert_eq!(store.verify_dispatch_fresh(dispatch), Ok(()));
    }

    assert!(store.revoke_device(ACTOR_A, &device_a));
    assert_eq!(store.deliverable_subscriptions(ACTOR_A).len(), 1);
    let dispatch_a = dispatches
        .iter()
        .find(|d| d.device_id() == device_a)
        .unwrap();
    let dispatch_b = dispatches
        .iter()
        .find(|d| d.device_id() == device_b)
        .unwrap();
    assert_eq!(
        store.verify_dispatch_fresh(dispatch_a),
        Err(PushRefusal::DeviceRevoked)
    );
    assert_eq!(store.verify_dispatch_fresh(dispatch_b), Ok(()));

    let reregistered_a = store
        .register(ACTOR_A, &reg_a, NOW_MS.saturating_add(200))
        .unwrap();
    assert!(reregistered_a.device_generation() > rec_a.device_generation());
    assert_eq!(
        store.verify_dispatch_fresh(dispatch_a),
        Err(PushRefusal::DeviceRevoked)
    );

    let suspended_epoch = store.suspend_actor(ACTOR_A);
    assert_eq!(
        store.actor_status(ACTOR_A),
        ActorPushStatus::Suspended {
            epoch: suspended_epoch
        }
    );
    assert_eq!(store.deliverable_subscriptions(ACTOR_A).len(), 0);
    assert_eq!(
        store.verify_dispatch_fresh(dispatch_b),
        Err(PushRefusal::ActorSuspended)
    );
    assert_eq!(
        store.register(ACTOR_A, &reg_a, NOW_MS.saturating_add(300)),
        Err(PushRefusal::ActorSuspended)
    );
    assert_eq!(
        store.prepare_wakeup_dispatch(ACTOR_A, &wakeup, NOW_MS.saturating_add(300)),
        Err(PushRefusal::ActorSuspended)
    );

    let active_epoch = store.reactivate_actor(ACTOR_A);
    assert!(active_epoch > suspended_epoch);
    assert_eq!(
        store.prepare_wakeup_dispatch(ACTOR_A, &wakeup, NOW_MS.saturating_add(400)),
        Err(PushRefusal::NoActiveSubscriptions)
    );
}

#[test]
fn push_policy_narrowing_refuses_disallowed_subscriptions_and_dispatches() {
    norn_testkit::finite::check_oracle(
        ["narrow-prepare", "narrow-fresh", "narrow-deliverable"],
        |case| -> Result<(), String> {
            let mut store = PushSubscriptionStore::new(PushRelayPolicy::AllowPublicHttps);
            let reg = PushSubscriptionRegistration {
                device_id: "dev-narrow".to_owned(),
                endpoint: "https://old.relay.example.test/sub/1".to_owned(),
                keys: PushSubscriptionKeys {
                    p256dh: valid_p256dh_b64(19)?,
                    auth: valid_auth_b64(19),
                },
            };
            let _rec = store
                .register(ACTOR_A, &reg, NOW_MS)
                .map_err(|err| format!("{err:?}"))?;
            let wakeup = ZeroPayloadWakeup::new(
                "cell_01",
                "wk_narrow",
                WakeEventKind::ApprovalRequested,
                NOW_MS,
                NOW_MS.saturating_add(60_000),
            )
            .map_err(|err| format!("{err:?}"))?;
            let dispatch = store
                .prepare_wakeup_dispatch(ACTOR_A, &wakeup, NOW_MS.saturating_add(100))
                .map_err(|err| format!("{err:?}"))?
                .into_iter()
                .next()
                .ok_or_else(|| "missing dispatch".to_owned())?;

            store.set_policy(PushRelayPolicy::AllowlistedHosts(BTreeSet::from([
                "approved.relay.example.test".to_owned(),
            ])));

            match case {
                "narrow-prepare" => {
                    if store.prepare_wakeup_dispatch(ACTOR_A, &wakeup, NOW_MS.saturating_add(200))
                        != Err(PushRefusal::EndpointHostNotAllowlisted)
                    {
                        return Err("prepare_wakeup_dispatch ignored narrowed allowlist".to_owned());
                    }
                }
                "narrow-fresh" => {
                    if store.verify_dispatch_fresh(&dispatch)
                        != Err(PushRefusal::EndpointHostNotAllowlisted)
                    {
                        return Err("verify_dispatch_fresh ignored narrowed allowlist".to_owned());
                    }
                }
                "narrow-deliverable" => {
                    if !store.deliverable_subscriptions(ACTOR_A).is_empty() {
                        return Err("deliverable_subscriptions returned disallowed host".to_owned());
                    }
                }
                _ => return Err(format!("unknown case {case}")),
            }
            Ok(())
        },
    )
    .unwrap_or_else(|err| unreachable!("{err}"));
}
