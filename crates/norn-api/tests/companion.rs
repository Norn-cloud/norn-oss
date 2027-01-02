use std::collections::BTreeSet;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer as _, SigningKey as Ed25519SigningKey};
use norn_api::companion::{
    ChallengeStore, DEFAULT_CHALLENGE_TTL_MS, FLAG_AT, FLAG_UP, FLAG_UV, PasskeyPublicKey,
    PushRefusal, PushRelayPolicy, PushSubscriptionKeys, PushSubscriptionRegistration,
    PushSubscriptionStore, RegisteredPasskey, StepUpChallengeRequest, StepUpRefusal,
    VerifiedStepUpApproval, WEBAUTHN_GET_TYPE, WakeEventKind, WakeupDispatch, WebAuthnAssertion,
    ZeroPayloadWakeup, assert_zero_payload_wire_frame,
};
use p256::ecdsa::{
    DerSignature as P256DerSignature, Signature as P256Signature, SigningKey as P256SigningKey,
};
use serde_json::json;
use sha2::{Digest as _, Sha256};

const CELL_ID: &str = "cell_vpc_primary";
const RP_ID: &str = "vpc.example.test";
const ORIGIN: &str = "https://vpc.example.test";
const APPROVER: &str = "user:operator_1";
const ACTION_ID: &str = "proposal.approve";
const NOW_MS: u64 = 1_767_225_600_000;

#[derive(Clone, Copy)]
enum KeyAlgorithm {
    Es256Der,
    Es256Raw,
    Ed25519,
}

struct PendingVpcProposal {
    proposal_id: &'static str,
    title: &'static str,
    sensitive_amount: &'static str,
    counterparty_email: &'static str,
}

impl PendingVpcProposal {
    fn digest_hex(&self) -> String {
        let canonical = format!(
            "{}\0{}\0{}\0{}",
            self.proposal_id, self.title, self.sensitive_amount, self.counterparty_email
        );
        norn_api::uploads::sha256_hex(canonical.as_bytes())
    }
}

fn commit_step_up_approval(
    witness: &VerifiedStepUpApproval,
    proposal_digest: &str,
    action_id: &str,
) -> Result<String, &'static str> {
    if !witness.matches_approval(witness.actor_id(), proposal_digest, action_id) {
        return Err("witness does not match target proposal");
    }
    Ok(witness.to_audit_evidence().auth_evidence_digest)
}

fn build_auth_data(rp_id: &str, flags: u8, sign_count: u32) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(37);
    bytes.extend_from_slice(Sha256::digest(rp_id.as_bytes()).as_slice());
    bytes.push(flags);
    bytes.extend_from_slice(&sign_count.to_be_bytes());
    bytes
}

fn setup_push_and_verify_wakeup(
    proposal: &PendingVpcProposal,
) -> Result<(PushSubscriptionStore, WakeupDispatch), String> {
    let relay_allowlist = BTreeSet::from(["push.relay.example.test".to_owned()]);
    let mut push_store =
        PushSubscriptionStore::new(PushRelayPolicy::AllowlistedHosts(relay_allowlist));
    let push_sk =
        P256SigningKey::from_bytes(&[0x33_u8; 32].into()).map_err(|err| format!("{err}"))?;
    let registration = PushSubscriptionRegistration {
        device_id: "mobile-device-01".to_owned(),
        endpoint: "https://push.relay.example.test/v1/sub/opaque".to_owned(),
        keys: PushSubscriptionKeys {
            p256dh: URL_SAFE_NO_PAD.encode(push_sk.verifying_key().to_sec1_point(false).as_bytes()),
            auth: URL_SAFE_NO_PAD.encode([0x5a_u8; 16]),
        },
    };
    let _record = push_store
        .register(APPROVER, &registration, NOW_MS)
        .map_err(|err| format!("{err:?}"))?;

    let wakeup = ZeroPayloadWakeup::new(
        CELL_ID,
        "wk_01960a1b2c3d",
        WakeEventKind::ApprovalRequested,
        NOW_MS,
        NOW_MS.saturating_add(120_000),
    )
    .map_err(|err| format!("{err:?}"))?;
    let dispatches = push_store
        .prepare_wakeup_dispatch(APPROVER, &wakeup, NOW_MS.saturating_add(1_000))
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(dispatches.len(), 1);
    let dispatch = dispatches
        .into_iter()
        .next()
        .ok_or_else(|| "missing dispatch".to_owned())?;
    assert_eq!(push_store.verify_dispatch_fresh(&dispatch), Ok(()));

    let wire_frame = dispatch.frame_json();
    let audited_wakeup =
        assert_zero_payload_wire_frame(wire_frame).map_err(|err| format!("{err:?}"))?;
    assert_eq!(
        assert_zero_payload_wire_frame(&format!(" {wire_frame} ")),
        Err(PushRefusal::WakeFrameAuditFailed)
    );
    assert_eq!(audited_wakeup.cell_id(), CELL_ID);
    assert_eq!(
        audited_wakeup.event_kind(),
        WakeEventKind::ApprovalRequested
    );
    for sensitive in [
        proposal.proposal_id,
        proposal.title,
        proposal.sensitive_amount,
        proposal.counterparty_email,
        APPROVER,
    ] {
        assert!(!wire_frame.contains(sensitive));
    }
    Ok((push_store, dispatch))
}

fn sign_assertion(
    alg: KeyAlgorithm,
    p256_key: &P256SigningKey,
    ed_key: &Ed25519SigningKey,
    ch_id: &str,
    ch_b64: &str,
    sign_count: u32,
) -> WebAuthnAssertion {
    let client_data = json!({
        "type": WEBAUTHN_GET_TYPE,
        "challenge": ch_b64,
        "origin": ORIGIN,
        "crossOrigin": false,
    })
    .to_string();
    let auth_data = build_auth_data(RP_ID, FLAG_UP | FLAG_UV, sign_count);
    let client_data_hash = Sha256::digest(client_data.as_bytes());
    let mut payload = Vec::with_capacity(auth_data.len().saturating_add(32));
    payload.extend_from_slice(&auth_data);
    payload.extend_from_slice(client_data_hash.as_slice());
    let sig_bytes = match alg {
        KeyAlgorithm::Es256Der => {
            let sig: P256DerSignature = p256_key.sign(&payload);
            sig.as_bytes().to_vec()
        }
        KeyAlgorithm::Es256Raw => {
            let sig: P256Signature = p256_key.sign(&payload);
            sig.to_bytes().to_vec()
        }
        KeyAlgorithm::Ed25519 => ed_key.sign(&payload).to_bytes().to_vec(),
    };
    WebAuthnAssertion {
        challenge_id: ch_id.to_owned(),
        credential_id: "pk-mobile-01".to_owned(),
        client_data_json_b64: URL_SAFE_NO_PAD.encode(client_data.as_bytes()),
        authenticator_data_b64: URL_SAFE_NO_PAD.encode(auth_data),
        signature_b64: URL_SAFE_NO_PAD.encode(sig_bytes),
    }
}

fn verify_step_up_flow(alg: KeyAlgorithm, proposal_digest: &str) -> Result<(), String> {
    let p256_key =
        P256SigningKey::from_bytes(&[0x42_u8; 32].into()).map_err(|err| format!("{err}"))?;
    let ed_key = Ed25519SigningKey::from_bytes(&[0x42_u8; 32]);
    let public_key = match alg {
        KeyAlgorithm::Es256Der | KeyAlgorithm::Es256Raw => {
            let sec1 = p256_key.verifying_key().to_sec1_point(false);
            PasskeyPublicKey::from_es256_sec1(sec1.as_bytes())
        }
        KeyAlgorithm::Ed25519 => {
            PasskeyPublicKey::from_ed25519_bytes(ed_key.verifying_key().as_bytes())
        }
    }
    .map_err(|err| format!("{err:?}"))?;
    let mut credential =
        RegisteredPasskey::register("pk-mobile-01", APPROVER, RP_ID, public_key, 4)
            .map_err(|err| format!("{err:?}"))?;

    let mut challenge_store = ChallengeStore::new();
    let req = StepUpChallengeRequest {
        actor_id: APPROVER.to_owned(),
        proposal_digest: proposal_digest.to_owned(),
        action_id: ACTION_ID.to_owned(),
        rp_id: RP_ID.to_owned(),
        expected_origin: ORIGIN.to_owned(),
        ttl_ms: DEFAULT_CHALLENGE_TTL_MS,
    };
    let challenge = challenge_store
        .mint_challenge(&req, NOW_MS.saturating_add(2_000))
        .map_err(|err| format!("{err:?}"))?;
    let assertion = sign_assertion(
        alg,
        &p256_key,
        &ed_key,
        challenge.challenge_id(),
        challenge.challenge(),
        5,
    );
    let witness = challenge_store
        .verify_assertion(
            APPROVER,
            proposal_digest,
            ACTION_ID,
            &mut credential,
            &assertion,
            NOW_MS.saturating_add(5_000),
        )
        .map_err(|err| format!("{err:?}"))?;
    let evidence_digest = commit_step_up_approval(&witness, proposal_digest, ACTION_ID)?;
    assert_eq!(evidence_digest, witness.auth_evidence_digest());
    assert_eq!(credential.sign_count(), 5);

    assert_eq!(
        challenge_store.verify_assertion(
            APPROVER,
            proposal_digest,
            ACTION_ID,
            &mut credential,
            &assertion,
            NOW_MS.saturating_add(6_000),
        ),
        Err(StepUpRefusal::ChallengeUnknownOrConsumed)
    );

    let second = challenge_store
        .mint_challenge(&req, NOW_MS.saturating_add(7_000))
        .map_err(|err| format!("{err:?}"))?;
    let rollback = sign_assertion(
        alg,
        &p256_key,
        &ed_key,
        second.challenge_id(),
        second.challenge(),
        5,
    );
    assert_eq!(
        challenge_store.verify_assertion(
            APPROVER,
            proposal_digest,
            ACTION_ID,
            &mut credential,
            &rollback,
            NOW_MS.saturating_add(8_000),
        ),
        Err(StepUpRefusal::SignCountRollback {
            stored: 5,
            received: 5,
        })
    );
    Ok(())
}

#[test]
fn mobile_companion_zero_payload_wake_vpc_readback_and_step_up_approval_flow() {
    let algorithms = [
        KeyAlgorithm::Es256Der,
        KeyAlgorithm::Es256Raw,
        KeyAlgorithm::Ed25519,
    ];
    let proposal = PendingVpcProposal {
        proposal_id: "prop-912-confidential",
        title: "Sensitive Capital Release",
        sensitive_amount: "987654.32 USD",
        counterparty_email: "treasury@counterparty.example.test",
    };
    let proposal_digest = proposal.digest_hex();

    norn_testkit::finite::check_property(algorithms, |alg| {
        let (mut push_store, dispatch) = setup_push_and_verify_wakeup(&proposal).unwrap();
        assert_eq!(verify_step_up_flow(alg, &proposal_digest), Ok(()));
        assert!(push_store.revoke_device(APPROVER, "mobile-device-01"));
        assert_eq!(
            push_store.verify_dispatch_fresh(&dispatch),
            Err(PushRefusal::DeviceRevoked)
        );
    });
}

fn suite_passkey_registration_body(minted_body: &str) -> String {
    let challenge_json: serde_json::Value = serde_json::from_str(minted_body).unwrap_or_default();
    let challenge_id = challenge_json
        .get("challenge_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let challenge_nonce = challenge_json
        .get("challenge")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let passkey_sk = P256SigningKey::from_bytes(&[0x21_u8; 32].into())
        .unwrap_or_else(|err| unreachable!("{err}"));
    let sec1 = passkey_sk.verifying_key().to_sec1_point(false);
    let sec1_bytes = sec1.as_bytes();
    let raw_cred_id = b"cred-suite";
    let credential_id = URL_SAFE_NO_PAD.encode(raw_cred_id);
    let create_client_data = serde_json::json!({
        "type": norn_api::companion::WEBAUTHN_CREATE_TYPE,
        "challenge": challenge_nonce,
        "origin": ORIGIN,
        "crossOrigin": false
    })
    .to_string();
    let mut create_auth_data = build_auth_data(RP_ID, FLAG_UP | FLAG_UV | FLAG_AT, 3);
    create_auth_data.extend_from_slice(&[0x11_u8; 16]);
    create_auth_data
        .extend_from_slice(&u16::try_from(raw_cred_id.len()).unwrap_or(0).to_be_bytes());
    create_auth_data.extend_from_slice(raw_cred_id);
    create_auth_data
        .extend_from_slice(&[0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
    create_auth_data.extend_from_slice(sec1_bytes.get(1..33).unwrap_or_default());
    create_auth_data.extend_from_slice(&[0x22, 0x58, 0x20]);
    create_auth_data.extend_from_slice(sec1_bytes.get(33..65).unwrap_or_default());
    let mut create_payload = create_auth_data.clone();
    create_payload.extend_from_slice(Sha256::digest(create_client_data.as_bytes()).as_slice());
    let create_sig: P256Signature = passkey_sk.sign(&create_payload);
    serde_json::json!({
        "credential_id": credential_id,
        "challenge_id": challenge_id,
        "algorithm": "es256",
        "public_key_b64": URL_SAFE_NO_PAD.encode(sec1_bytes),
        "client_data_json_b64": URL_SAFE_NO_PAD.encode(create_client_data.as_bytes()),
        "authenticator_data_b64": URL_SAFE_NO_PAD.encode(create_auth_data),
        "proof_signature_b64": URL_SAFE_NO_PAD.encode(create_sig.to_bytes())
    })
    .to_string()
}

#[test]
fn companion_http_routes_register_and_refuse_disabled_push() {
    let checked = norn_testkit::finite::check_oracle(["passkey", "push"], |case| {
        let runtime = norn_api::runtime::CellRuntime::open_in_memory(
            norn_api::scope::CellScope {
                org_id: "org_demo".into(),
                environment_id: "dev".into(),
            },
            NOW_MS,
            &norn_api::runtime::LocalCellPacks::default(),
        )
        .unwrap();
        runtime
            .configure_companion(
                norn_api::companion::CompanionPolicy::new(
                    RP_ID,
                    ORIGIN,
                    norn_api::companion::PushRelayPolicy::Disabled,
                )
                .unwrap(),
            )
            .unwrap();
        let actor = norn_api::policy::LocalActor::new(APPROVER, vec!["member".to_owned()]);
        let minted = runtime.dispatch(
            &norn_api::runtime::HttpRequest {
                method: "POST".to_owned(),
                path: "/v1/companion/step-up/challenges".to_owned(),
                query: "orgId=org_demo&environmentId=dev".to_owned(),
                headers: std::collections::BTreeMap::new(),
                body: serde_json::json!({
                    "proposal_digest": "0".repeat(64),
                    "action_id": norn_api::companion::WEBAUTHN_CREATE_ACTION
                })
                .to_string(),
            },
            Some(&actor),
        );
        let (path, body, wanted) = match case {
            "passkey" => (
                "/v1/companion/passkeys",
                suite_passkey_registration_body(&minted.body),
                200,
            ),
            "push" => (
                "/v1/companion/push/subscriptions",
                serde_json::json!({
                    "device_id": "device-suite",
                    "endpoint": "https://push.relay.example.test/v1/sub/opaque",
                    "keys": {
                        "p256dh": URL_SAFE_NO_PAD.encode(
                            P256SigningKey::from_bytes(&[0x33_u8; 32].into())
                                .unwrap()
                                .verifying_key()
                                .to_sec1_point(false)
                                .as_bytes()
                        ),
                        "auth": URL_SAFE_NO_PAD.encode([0x44_u8; 16])
                    }
                })
                .to_string(),
                403,
            ),
            _ => unreachable!(),
        };
        let answer = runtime.dispatch(
            &norn_api::runtime::HttpRequest {
                method: "POST".to_owned(),
                path: path.to_owned(),
                query: "orgId=org_demo&environmentId=dev".to_owned(),
                headers: std::collections::BTreeMap::new(),
                body,
            },
            Some(&actor),
        );
        assert_eq!(answer.status, wanted, "{}", answer.body);
        Ok::<(), String>(())
    });
    assert_eq!(checked, Ok(()));
}
