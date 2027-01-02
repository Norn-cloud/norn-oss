use super::push::{
    MAX_DEVICE_GENERATIONS_PER_ACTOR, PushRelayPolicy, PushSubscriptionKeys,
    PushSubscriptionRegistration, PushSubscriptionStore, WakeEventKind, ZeroPayloadWakeup,
};
use super::routes::{self, DispatchQuery};
use super::store::{
    CompanionPolicy, CompanionStore, MAX_REVOKED_PASSKEYS_PER_ACTOR, STORE_SCHEMA_VERSION,
    StoreRefusal,
};
use crate::companion::webauthn::{
    ChallengePurpose, FLAG_AT, FLAG_ED, FLAG_UP, FLAG_UV, MAX_CHALLENGE_TTL_MS,
    MAX_CHALLENGES_PER_ACTOR_WINDOW, PASSKEY_ENROLL_ACTION, PASSKEY_REVOKE_ACTION,
    WEBAUTHN_CREATE_ACTION, WEBAUTHN_CREATE_TYPE, WEBAUTHN_GET_TYPE,
};
use crate::policy::{LEGACY_STATIC_KEY_AUTH_METHOD, LocalActor};
use crate::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, LocalCellPacks};
use crate::scope::CellScope;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer as _, SigningKey as Ed25519SigningKey};
use norn_kernel::authz::ActorKind;
use p256::ecdsa::{Signature as P256Signature, SigningKey as P256SigningKey};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};

fn auth_b64() -> String {
    URL_SAFE_NO_PAD.encode([1_u8; 16])
}
const ACTOR_A: &str = "user:approver_a";
const ACTOR_B: &str = "user:approver_b";
const RP_ID: &str = "cell.example.test";
const ORIGIN: &str = "https://cell.example.test";
const NOW_MS: u64 = DEFAULT_LOCAL_CLOCK_MS;
const ACTION_ID: &str = "approval.confirm";
const DIGEST: &str = "0000000000000000000000000000000000000000000000000000000000000000";

fn actor(id: &str) -> LocalActor {
    LocalActor::new(id, vec!["member".to_owned()])
}

fn owner() -> LocalActor {
    LocalActor::owner("user:owner")
}

fn policy() -> CompanionPolicy {
    CompanionPolicy::new(
        RP_ID,
        ORIGIN,
        PushRelayPolicy::AllowlistedHosts(["push.example.test".to_owned()].into_iter().collect()),
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"))
}

fn signing_key() -> P256SigningKey {
    P256SigningKey::from_bytes(&[0x42_u8; 32].into()).unwrap_or_else(|err| unreachable!("{err}"))
}

fn ed_signing_key() -> Ed25519SigningKey {
    Ed25519SigningKey::from_bytes(&[0x24_u8; 32])
}

fn public_key_b64() -> String {
    URL_SAFE_NO_PAD.encode(
        signing_key()
            .verifying_key()
            .to_sec1_point(false)
            .as_bytes(),
    )
}

fn ed_public_key_b64() -> String {
    URL_SAFE_NO_PAD.encode(ed_signing_key().verifying_key().as_bytes())
}

fn configured_store() -> CompanionStore {
    let mut store = CompanionStore::in_memory();
    store
        .apply_policy(policy())
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    store.clear_dirty();
    store
}

fn configured_runtime() -> CellRuntime<norn_cell::engine::NativeEngine> {
    let runtime = CellRuntime::open_in_memory(
        CellScope {
            org_id: "org_demo".into(),
            environment_id: "dev".into(),
        },
        NOW_MS,
        &LocalCellPacks::default(),
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    runtime
        .configure_companion(policy())
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    runtime
}

fn request(method: &str, path: &str, query: &str, body: String) -> HttpRequest {
    HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        query: query.to_owned(),
        headers: BTreeMap::new(),
        body,
    }
}

fn mint_body(action_id: &str) -> String {
    json!({
        "proposal_digest": DIGEST,
        "action_id": action_id
    })
    .to_string()
}

fn cred_id(label: &str) -> String {
    URL_SAFE_NO_PAD.encode(label.as_bytes())
}

fn cose_es256_cbor(sk: &P256SigningKey) -> Vec<u8> {
    let point = sk.verifying_key().to_sec1_point(false);
    let bytes = point.as_bytes();
    let x = bytes.get(1..33).unwrap_or_default();
    let y = bytes.get(33..65).unwrap_or_default();
    let mut out = Vec::with_capacity(77);
    out.extend_from_slice(&[0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
    out.extend_from_slice(x);
    out.extend_from_slice(&[0x22, 0x58, 0x20]);
    out.extend_from_slice(y);
    out
}

fn cose_ed25519_cbor(sk: &Ed25519SigningKey) -> Vec<u8> {
    let mut out = Vec::with_capacity(43);
    out.extend_from_slice(&[0xa4, 0x01, 0x01, 0x03, 0x27, 0x20, 0x06, 0x21, 0x58, 0x20]);
    out.extend_from_slice(sk.verifying_key().as_bytes());
    out
}

fn auth_data_bytes(rp_id: &str, flags: u8, sign_count: u32) -> Vec<u8> {
    let mut auth_data = Vec::with_capacity(37);
    auth_data.extend_from_slice(Sha256::digest(rp_id.as_bytes()).as_slice());
    auth_data.push(flags);
    auth_data.extend_from_slice(&sign_count.to_be_bytes());
    auth_data
}

fn reg_auth_data_bytes(
    rp_id: &str,
    flags: u8,
    sign_count: u32,
    raw_cred_id: &[u8],
    cose_key: &[u8],
    extra: &[u8],
) -> Vec<u8> {
    let mut auth_data = auth_data_bytes(rp_id, flags, sign_count);
    auth_data.extend_from_slice(&[0x11_u8; 16]);
    let len = u16::try_from(raw_cred_id.len()).unwrap_or(0);
    auth_data.extend_from_slice(&len.to_be_bytes());
    auth_data.extend_from_slice(raw_cred_id);
    auth_data.extend_from_slice(cose_key);
    auth_data.extend_from_slice(extra);
    auth_data
}

fn sign_es256_payload(client_data: &str, auth_data: &[u8]) -> String {
    let mut payload = auth_data.to_vec();
    payload.extend_from_slice(Sha256::digest(client_data.as_bytes()).as_slice());
    let signature: P256Signature = signing_key().sign(&payload);
    URL_SAFE_NO_PAD.encode(signature.to_bytes())
}

fn sign_ed25519_payload(client_data: &str, auth_data: &[u8]) -> String {
    let mut payload = auth_data.to_vec();
    payload.extend_from_slice(Sha256::digest(client_data.as_bytes()).as_slice());
    let signature = ed_signing_key().sign(&payload);
    URL_SAFE_NO_PAD.encode(signature.to_bytes())
}

fn registration_body(
    label: &str,
    challenge_id: &str,
    nonce: &str,
    sign_count: u32,
    ed25519: bool,
    step_up_token: Option<&str>,
    target_actor_id: Option<&str>,
) -> String {
    let client_data = json!({
        "type": WEBAUTHN_CREATE_TYPE,
        "challenge": nonce,
        "origin": ORIGIN,
        "crossOrigin": false
    })
    .to_string();
    let cose_key = if ed25519 {
        cose_ed25519_cbor(&ed_signing_key())
    } else {
        cose_es256_cbor(&signing_key())
    };
    let auth_data = reg_auth_data_bytes(
        RP_ID,
        FLAG_UP | FLAG_UV | FLAG_AT,
        sign_count,
        label.as_bytes(),
        &cose_key,
        &[],
    );
    let (algorithm, pk_b64, sig_b64) = if ed25519 {
        (
            "ed25519",
            ed_public_key_b64(),
            sign_ed25519_payload(&client_data, &auth_data),
        )
    } else {
        (
            "es256",
            public_key_b64(),
            sign_es256_payload(&client_data, &auth_data),
        )
    };
    let mut body = json!({
        "credential_id": cred_id(label),
        "challenge_id": challenge_id,
        "algorithm": algorithm,
        "public_key_b64": pk_b64,
        "client_data_json_b64": URL_SAFE_NO_PAD.encode(client_data.as_bytes()),
        "authenticator_data_b64": URL_SAFE_NO_PAD.encode(auth_data),
        "proof_signature_b64": sig_b64
    });
    if let Some(map) = body.as_object_mut() {
        if let Some(token) = step_up_token {
            map.insert("step_up_token".to_owned(), json!(token));
        }
        if let Some(target) = target_actor_id {
            map.insert("target_actor_id".to_owned(), json!(target));
        }
    }
    body.to_string()
}

fn mint_from_store(
    store: &mut CompanionStore,
    actor: &LocalActor,
    action_id: &str,
    now_ms: u64,
) -> Result<(String, String), String> {
    let minted = routes::dispatch(
        store,
        "POST",
        routes::CHALLENGES_PATH,
        DispatchQuery::default(),
        Some(actor),
        &mint_body(action_id),
        now_ms,
    );
    if minted.status != 200 {
        return Err(minted.body);
    }
    let challenge: Value = serde_json::from_str(&minted.body).map_err(|err| err.to_string())?;
    let challenge_id = challenge
        .get("challenge_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "challenge_id".to_owned())?
        .to_owned();
    let nonce = challenge
        .get("challenge")
        .and_then(Value::as_str)
        .ok_or_else(|| "challenge".to_owned())?
        .to_owned();
    Ok((challenge_id, nonce))
}

fn register_passkey(
    store: &mut CompanionStore,
    actor: &LocalActor,
    credential_id: &str,
) -> Result<(), String> {
    let (challenge_id, nonce) = mint_from_store(store, actor, WEBAUTHN_CREATE_ACTION, NOW_MS)?;
    let registered = routes::dispatch(
        store,
        "POST",
        routes::PASSKEYS_PATH,
        DispatchQuery::default(),
        Some(actor),
        &registration_body(credential_id, &challenge_id, &nonce, 0, false, None, None),
        NOW_MS,
    );
    if registered.status != 200 {
        return Err(registered.body);
    }
    Ok(())
}

fn signed_assertion_for(
    challenge_id: &str,
    challenge: &str,
    credential_id: &str,
    sign_count: u32,
    action_id: &str,
    ed25519: bool,
) -> String {
    let client_data = json!({
        "type": WEBAUTHN_GET_TYPE,
        "challenge": challenge,
        "origin": ORIGIN,
        "crossOrigin": false
    })
    .to_string();
    let auth_data = auth_data_bytes(RP_ID, FLAG_UP | FLAG_UV, sign_count);
    let sig_b64 = if ed25519 {
        sign_ed25519_payload(&client_data, &auth_data)
    } else {
        sign_es256_payload(&client_data, &auth_data)
    };
    json!({
        "challenge_id": challenge_id,
        "credential_id": credential_id,
        "client_data_json_b64": URL_SAFE_NO_PAD.encode(client_data.as_bytes()),
        "authenticator_data_b64": URL_SAFE_NO_PAD.encode(auth_data),
        "signature_b64": sig_b64,
        "proposal_digest": DIGEST,
        "action_id": action_id
    })
    .to_string()
}

fn signed_assertion(
    challenge_id: &str,
    challenge: &str,
    credential_id: &str,
    sign_count: u32,
) -> String {
    signed_assertion_for(
        challenge_id,
        challenge,
        credential_id,
        sign_count,
        ACTION_ID,
        false,
    )
}

fn obtain_step_up_token(
    store: &mut CompanionStore,
    actor: &LocalActor,
    credential_id: &str,
    action_id: &str,
    sign_count: u32,
    now_ms: u64,
) -> Result<String, String> {
    let (challenge_id, nonce) = mint_from_store(store, actor, action_id, now_ms)?;
    let verified = routes::dispatch(
        store,
        "POST",
        routes::VERIFY_PATH,
        DispatchQuery::default(),
        Some(actor),
        &signed_assertion_for(
            &challenge_id,
            &nonce,
            credential_id,
            sign_count,
            action_id,
            false,
        ),
        now_ms,
    );
    if verified.status != 200 {
        return Err(verified.body);
    }
    let parsed: Value = serde_json::from_str(&verified.body).map_err(|err| err.to_string())?;
    parsed
        .get("auth_evidence_digest")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "missing auth_evidence_digest".to_owned())
}

fn refusal_code(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| value.get("code").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_default()
}

#[test]
fn companion_store_and_routes_survive_restart_and_refuse_cross_actor_use() {
    norn_testkit::finite::check_oracle(
        [
            "restart",
            "restart-ed25519",
            "cross-actor",
            "unconfigured",
            "unknown-fields",
            "scope",
            "tamper",
            "fork-isolation",
        ],
        |case| -> Result<(), String> {
            match case {
                "restart" => restart_preserves_revocation_and_consumed_challenge(false),
                "restart-ed25519" => restart_preserves_revocation_and_consumed_challenge(true),
                "cross-actor" => cross_actor_cannot_touch_foreign_passkey(),
                "unconfigured" => unconfigured_store_fails_closed(),
                "unknown-fields" => unknown_fields_are_refused(),
                "scope" => companion_scope_is_required(),
                "tamper" => tampered_state_fails_closed(),
                "fork-isolation" => forked_runtime_cannot_read_or_write_companion_state(),
                _ => Err(format!("unknown case {case}")),
            }
        },
    )
    .unwrap_or_else(|err| unreachable!("{err}"));
}

fn restart_preserves_revocation_and_consumed_challenge(ed25519: bool) -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|err| err.to_string())?;
    let db = directory.path().join("cell.sqlite");
    let actor_a = actor(ACTOR_A);
    let (_challenge_id, consumed_body) = persist_verified_session(&db, &actor_a, ed25519)?;
    let runtime = CellRuntime::open_file(
        &db,
        CellScope {
            org_id: "org_demo".into(),
            environment_id: "dev".into(),
        },
        NOW_MS,
        &LocalCellPacks::default(),
    )
    .map_err(|err| format!("{err:?}"))?;
    let replay = runtime.dispatch(
        &request(
            "POST",
            routes::VERIFY_PATH,
            "orgId=org_demo&environmentId=dev",
            consumed_body,
        ),
        Some(&actor_a),
    );
    if replay.status != 409
        || refusal_code(&replay.body) != "companion.step_up.challenge_unknown_or_consumed"
    {
        return Err(format!("replay {} {}", replay.status, replay.body));
    }
    rollback_after_restart(&runtime, &actor_a, ed25519)?;
    let revoked = runtime.dispatch(
        &request(
            "DELETE",
            "/v1/companion/push/subscriptions/device-restart",
            "orgId=org_demo&environmentId=dev",
            String::new(),
        ),
        Some(&actor_a),
    );
    if revoked.status == 200 {
        return Err("push revocation lost across restart".to_owned());
    }
    Ok(())
}

fn persist_verified_session(
    db: &std::path::Path,
    actor_a: &LocalActor,
    ed25519: bool,
) -> Result<(String, String), String> {
    let runtime = CellRuntime::open_file(
        db,
        CellScope {
            org_id: "org_demo".into(),
            environment_id: "dev".into(),
        },
        NOW_MS,
        &LocalCellPacks::default(),
    )
    .map_err(|err| format!("{err:?}"))?;
    runtime
        .configure_companion(policy())
        .map_err(|err| format!("{err:?}"))?;
    register_over_http(&runtime, actor_a, "cred-restart", 0, ed25519)?;
    let minted = runtime.dispatch(
        &request(
            "POST",
            routes::CHALLENGES_PATH,
            "orgId=org_demo&environmentId=dev",
            mint_body(ACTION_ID),
        ),
        Some(actor_a),
    );
    if minted.status != 200 {
        return Err(minted.body);
    }
    let challenge: Value = serde_json::from_str(&minted.body).map_err(|err| err.to_string())?;
    let challenge_id = challenge
        .get("challenge_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "challenge_id".to_owned())?
        .to_owned();
    let nonce = challenge
        .get("challenge")
        .and_then(Value::as_str)
        .ok_or_else(|| "challenge".to_owned())?;
    let body = signed_assertion_for(
        &challenge_id,
        nonce,
        &cred_id("cred-restart"),
        1,
        ACTION_ID,
        ed25519,
    );
    let verified = runtime.dispatch(
        &request(
            "POST",
            routes::VERIFY_PATH,
            "orgId=org_demo&environmentId=dev",
            body.clone(),
        ),
        Some(actor_a),
    );
    if verified.status != 200 {
        return Err(format!("verify {}", verified.body));
    }
    register_and_revoke_push(&runtime, actor_a)?;
    Ok((challenge_id, body))
}

fn register_over_http(
    runtime: &CellRuntime<norn_cell::engine::NativeEngine>,
    actor_a: &LocalActor,
    credential_id: &str,
    sign_count: u32,
    ed25519: bool,
) -> Result<(), String> {
    let minted = runtime.dispatch(
        &request(
            "POST",
            routes::CHALLENGES_PATH,
            "orgId=org_demo&environmentId=dev",
            mint_body(WEBAUTHN_CREATE_ACTION),
        ),
        Some(actor_a),
    );
    if minted.status != 200 {
        return Err(minted.body);
    }
    let challenge: Value = serde_json::from_str(&minted.body).map_err(|err| err.to_string())?;
    let challenge_id = challenge
        .get("challenge_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "challenge_id".to_owned())?;
    let nonce = challenge
        .get("challenge")
        .and_then(Value::as_str)
        .ok_or_else(|| "challenge".to_owned())?;
    let registered = runtime.dispatch(
        &request(
            "POST",
            routes::PASSKEYS_PATH,
            "orgId=org_demo&environmentId=dev",
            registration_body(
                credential_id,
                challenge_id,
                nonce,
                sign_count,
                ed25519,
                None,
                None,
            ),
        ),
        Some(actor_a),
    );
    if registered.status != 200 {
        return Err(registered.body);
    }
    Ok(())
}

fn register_and_revoke_push(
    runtime: &CellRuntime<norn_cell::engine::NativeEngine>,
    actor_a: &LocalActor,
) -> Result<(), String> {
    let registered = runtime.dispatch(
        &request(
            "POST",
            routes::PUSH_PATH,
            "orgId=org_demo&environmentId=dev",
            json!({
                "device_id": "device-restart",
                "endpoint": "https://push.example.test/v1/sub/opaque",
                "keys": { "p256dh": public_key_b64(), "auth": auth_b64() }
            })
            .to_string(),
        ),
        Some(actor_a),
    );
    if registered.status != 200 {
        return Err(registered.body);
    }
    let revoked = runtime.dispatch(
        &request(
            "DELETE",
            "/v1/companion/push/subscriptions/device-restart",
            "orgId=org_demo&environmentId=dev",
            String::new(),
        ),
        Some(actor_a),
    );
    if revoked.status != 200 {
        return Err(revoked.body);
    }
    Ok(())
}

fn rollback_after_restart(
    runtime: &CellRuntime<norn_cell::engine::NativeEngine>,
    actor_a: &LocalActor,
    ed25519: bool,
) -> Result<(), String> {
    let minted = runtime.dispatch(
        &request(
            "POST",
            routes::CHALLENGES_PATH,
            "orgId=org_demo&environmentId=dev",
            mint_body(ACTION_ID),
        ),
        Some(actor_a),
    );
    if minted.status != 200 {
        return Err(minted.body);
    }
    let challenge: Value = serde_json::from_str(&minted.body).map_err(|err| err.to_string())?;
    let challenge_id = challenge
        .get("challenge_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "challenge_id".to_owned())?;
    let nonce = challenge
        .get("challenge")
        .and_then(Value::as_str)
        .ok_or_else(|| "challenge".to_owned())?;
    let rolled = runtime.dispatch(
        &request(
            "POST",
            routes::VERIFY_PATH,
            "orgId=org_demo&environmentId=dev",
            signed_assertion_for(
                challenge_id,
                nonce,
                &cred_id("cred-restart"),
                1,
                ACTION_ID,
                ed25519,
            ),
        ),
        Some(actor_a),
    );
    if rolled.status != 409 || refusal_code(&rolled.body) != "companion.step_up.sign_count_rollback"
    {
        return Err(format!("rollback {} {}", rolled.status, rolled.body));
    }
    Ok(())
}

fn tampered_state_fails_closed() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|err| err.to_string())?;
    let db = directory.path().join("cell.sqlite");
    {
        let runtime = CellRuntime::open_file(
            &db,
            CellScope {
                org_id: "org_demo".into(),
                environment_id: "dev".into(),
            },
            NOW_MS,
            &LocalCellPacks::default(),
        )
        .map_err(|err| format!("{err:?}"))?;
        runtime
            .configure_companion(policy())
            .map_err(|err| format!("{err:?}"))?;
    }
    let engine = norn_cell::engine::NativeEngine::open(&db, norn_cell::StoreOptions::default())
        .map_err(|err| format!("{err:?}"))?;
    norn_cell::engine::SqlEngine::execute(
        &engine,
        "UPDATE \"_norn_companion_state\" SET \"envelope\" = ?1 WHERE \"slot\" = 1",
        &[norn_cell::engine::SqlValue::Text(
            "{\"tampered\":true}".to_owned(),
        )],
    )
    .map_err(|err| format!("{err:?}"))?;
    drop(engine);
    match CellRuntime::open_file(
        &db,
        CellScope {
            org_id: "org_demo".into(),
            environment_id: "dev".into(),
        },
        NOW_MS,
        &LocalCellPacks::default(),
    ) {
        Err(refusal) if refusal.status == 500 => Ok(()),
        Err(refusal) => Err(format!("unexpected status {}", refusal.status)),
        Ok(_) => Err("tampered companion state reopened".to_owned()),
    }
}

fn forked_runtime_cannot_read_or_write_companion_state() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|err| err.to_string())?;
    let parent_db = directory.path().join("parent.sqlite");
    let fork_db = directory.path().join("fork.sqlite");
    let scope = CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    };
    let actor_a = actor(ACTOR_A);
    {
        let parent = CellRuntime::open_file(
            &parent_db,
            scope.clone(),
            NOW_MS,
            &LocalCellPacks::default(),
        )
        .map_err(|err| format!("{err:?}"))?;
        parent
            .configure_companion(policy())
            .map_err(|err| format!("{err:?}"))?;
        register_over_http(&parent, &actor_a, "cred-parent", 0, false)?;
        let cell = parent.host().cell().map_err(|err| format!("{err:?}"))?;
        let head = cell
            .owner()
            .verified_head()
            .map_err(|err| format!("{err:?}"))?;
        let forked = cell
            .owner()
            .fork("sim-companion", &head)
            .map_err(|err| format!("{err:?}"))?;
        forked
            .backup_to_file(&fork_db)
            .map_err(|err| format!("{err:?}"))?;
    }
    let forked_runtime =
        CellRuntime::open_file(&fork_db, scope, NOW_MS, &LocalCellPacks::default())
            .map_err(|err| format!("{err:?}"))?;
    let unconfigured = forked_runtime.dispatch(
        &request(
            "POST",
            routes::CHALLENGES_PATH,
            "orgId=org_demo&environmentId=dev",
            mint_body(ACTION_ID),
        ),
        Some(&actor_a),
    );
    if unconfigured.status != 403 || refusal_code(&unconfigured.body) != "companion.unconfigured" {
        return Err(format!(
            "forked companion not isolated: {} {}",
            unconfigured.status, unconfigured.body
        ));
    }
    match forked_runtime.configure_companion(policy()) {
        Err(refusal) if refusal.status == 503 => Ok(()),
        other => Err(format!("fork configure_companion {other:?}")),
    }
}

fn companion_scope_is_required() -> Result<(), String> {
    let runtime = configured_runtime();
    let missing = runtime.dispatch(
        &request("POST", routes::PASSKEYS_PATH, "", "{}".to_owned()),
        Some(&actor(ACTOR_A)),
    );
    if missing.status != 400 || refusal_code(&missing.body) != "scope.missing" {
        return Err(format!("missing scope {} {}", missing.status, missing.body));
    }
    let denied = runtime.dispatch(
        &request(
            "POST",
            routes::PASSKEYS_PATH,
            "orgId=org_other&environmentId=dev",
            "{}".to_owned(),
        ),
        Some(&actor(ACTOR_A)),
    );
    if denied.status != 403 || refusal_code(&denied.body) != "scope.denied" {
        return Err(format!("denied scope {} {}", denied.status, denied.body));
    }
    Ok(())
}

fn cross_actor_cannot_touch_foreign_passkey() -> Result<(), String> {
    let mut store = configured_store();
    let actor_a = actor(ACTOR_A);
    let actor_b = actor(ACTOR_B);
    register_passkey(&mut store, &actor_a, "cred-owned")?;
    let path = format!("/v1/companion/passkeys/{}", cred_id("cred-owned"));
    let stolen = routes::dispatch(
        &mut store,
        "DELETE",
        &path,
        DispatchQuery::default(),
        Some(&actor_b),
        "",
        NOW_MS,
    );
    if stolen.status != 403 {
        return Err(format!("cross-actor revoke {}", stolen.status));
    }
    let owner_revoke = routes::dispatch(
        &mut store,
        "DELETE",
        &path,
        DispatchQuery::default(),
        Some(&owner()),
        "",
        NOW_MS,
    );
    if owner_revoke.status != 200 {
        return Err(owner_revoke.body);
    }
    Ok(())
}

fn unconfigured_store_fails_closed() -> Result<(), String> {
    let mut store = CompanionStore::unconfigured();
    let refused = routes::dispatch(
        &mut store,
        "POST",
        routes::PASSKEYS_PATH,
        DispatchQuery::default(),
        Some(&actor(ACTOR_A)),
        "{}",
        NOW_MS,
    );
    if refused.status != 403 {
        return Err(format!("unconfigured {}", refused.status));
    }
    let anonymous = routes::dispatch(
        &mut store,
        "POST",
        routes::PASSKEYS_PATH,
        DispatchQuery::default(),
        None,
        "{}",
        NOW_MS,
    );
    if anonymous.status != 401 {
        return Err(format!("anonymous {}", anonymous.status));
    }
    Ok(())
}

fn unknown_fields_are_refused() -> Result<(), String> {
    let mut store = configured_store();
    let refused = routes::dispatch(
        &mut store,
        "POST",
        routes::PASSKEYS_PATH,
        DispatchQuery::default(),
        Some(&actor(ACTOR_A)),
        &json!({
            "credential_id": "cred-extra",
            "challenge_id": "missing",
            "algorithm": "es256",
            "public_key_b64": public_key_b64(),
            "client_data_json_b64": "e30",
            "authenticator_data_b64": "e30",
            "proof_signature_b64": "e30",
            "actor_id": ACTOR_B
        })
        .to_string(),
        NOW_MS,
    );
    if refused.status != 400 {
        return Err(format!("unknown fields {}", refused.status));
    }
    Ok(())
}

#[test]
fn companion_challenge_purpose_and_registration_proof_are_enforced() {
    norn_testkit::finite::check_oracle(
        [
            "reg-to-verify",
            "stepup-to-reg",
            "mint-mismatch",
            "bad-sig",
            "bad-type",
            "bad-origin",
            "cross-origin",
            "bad-rp-hash",
            "missing-up",
            "missing-uv",
            "missing-at",
            "cred-id-mismatch",
            "cose-key-mismatch",
            "ed25519-cose-mismatch",
            "trailing-garbage",
            "ed-trailing-garbage",
            "ed-extension-accepted",
            "dup-client-key",
            "sign-count",
            "origin-code",
        ],
        |case| -> Result<(), String> {
            match case {
                "reg-to-verify" => registration_challenge_cannot_verify_step_up(),
                "stepup-to-reg" => step_up_challenge_cannot_register_passkey(),
                "mint-mismatch" => mint_purpose_mismatch_refused(),
                "bad-sig" | "bad-type" | "bad-origin" | "cross-origin" | "bad-rp-hash"
                | "missing-up" | "missing-uv" => registration_tamper_refused(case),
                "missing-at"
                | "cred-id-mismatch"
                | "cose-key-mismatch"
                | "ed25519-cose-mismatch"
                | "trailing-garbage"
                | "ed-trailing-garbage"
                | "ed-extension-accepted"
                | "dup-client-key" => registration_attested_data_case(case),
                "sign-count" => registration_extracts_sign_count_from_auth_data(),
                "origin-code" => expected_origin_mismatch_returns_origin_mismatch(),
                _ => Err(format!("unknown case {case}")),
            }
        },
    )
    .unwrap_or_else(|err| unreachable!("{err}"));
}

fn registration_challenge_cannot_verify_step_up() -> Result<(), String> {
    let mut store = configured_store();
    let actor_a = actor(ACTOR_A);
    register_passkey(&mut store, &actor_a, "cred-purpose")?;
    let (reg_id, reg_nonce) =
        mint_from_store(&mut store, &actor_a, WEBAUTHN_CREATE_ACTION, NOW_MS)?;
    let misused = routes::dispatch(
        &mut store,
        "POST",
        routes::VERIFY_PATH,
        DispatchQuery::default(),
        Some(&actor_a),
        &signed_assertion_for(
            &reg_id,
            &reg_nonce,
            &cred_id("cred-purpose"),
            1,
            WEBAUTHN_CREATE_ACTION,
            false,
        ),
        NOW_MS,
    );
    if misused.status != 403
        || refusal_code(&misused.body) != "companion.step_up.challenge_purpose_mismatch"
    {
        return Err(format!("reg-to-verify {} {}", misused.status, misused.body));
    }
    Ok(())
}

fn step_up_challenge_cannot_register_passkey() -> Result<(), String> {
    let mut store = configured_store();
    let actor_a = actor(ACTOR_A);
    let (step_id, step_nonce) = mint_from_store(&mut store, &actor_a, ACTION_ID, NOW_MS)?;
    let misused = routes::dispatch(
        &mut store,
        "POST",
        routes::PASSKEYS_PATH,
        DispatchQuery::default(),
        Some(&actor_a),
        &registration_body(
            "cred-wrong-purpose",
            &step_id,
            &step_nonce,
            0,
            false,
            None,
            None,
        ),
        NOW_MS,
    );
    if misused.status != 403
        || refusal_code(&misused.body) != "companion.step_up.challenge_purpose_mismatch"
    {
        return Err(format!("stepup-to-reg {} {}", misused.status, misused.body));
    }
    Ok(())
}

fn mint_purpose_mismatch_refused() -> Result<(), String> {
    let mut store = configured_store();
    let actor_a = actor(ACTOR_A);
    let bad = routes::dispatch(
        &mut store,
        "POST",
        routes::CHALLENGES_PATH,
        DispatchQuery::default(),
        Some(&actor_a),
        &json!({
            "proposal_digest": DIGEST,
            "action_id": WEBAUTHN_CREATE_ACTION,
            "purpose": ChallengePurpose::StepUp
        })
        .to_string(),
        NOW_MS,
    );
    if bad.status != 403
        || refusal_code(&bad.body) != "companion.step_up.challenge_purpose_mismatch"
    {
        return Err(format!("mint mismatch {} {}", bad.status, bad.body));
    }
    Ok(())
}

fn registration_tamper_refused(kind: &str) -> Result<(), String> {
    let mut store = configured_store();
    let actor_a = actor(ACTOR_A);
    let (challenge_id, nonce) =
        mint_from_store(&mut store, &actor_a, WEBAUTHN_CREATE_ACTION, NOW_MS)?;
    let full_flags = FLAG_UP | FLAG_UV | FLAG_AT;
    let (ceremony_type, origin, cross_origin, rp_id, flags, corrupt_sig) = match kind {
        "bad-sig" => (WEBAUTHN_CREATE_TYPE, ORIGIN, false, RP_ID, full_flags, true),
        "bad-type" => (WEBAUTHN_GET_TYPE, ORIGIN, false, RP_ID, full_flags, false),
        "bad-origin" => (
            WEBAUTHN_CREATE_TYPE,
            "https://evil.example.test",
            false,
            RP_ID,
            full_flags,
            false,
        ),
        "cross-origin" => (WEBAUTHN_CREATE_TYPE, ORIGIN, true, RP_ID, full_flags, false),
        "bad-rp-hash" => (
            WEBAUTHN_CREATE_TYPE,
            ORIGIN,
            false,
            "wrong.example.test",
            full_flags,
            false,
        ),
        "missing-up" => (
            WEBAUTHN_CREATE_TYPE,
            ORIGIN,
            false,
            RP_ID,
            FLAG_UV | FLAG_AT,
            false,
        ),
        "missing-uv" => (
            WEBAUTHN_CREATE_TYPE,
            ORIGIN,
            false,
            RP_ID,
            FLAG_UP | FLAG_AT,
            false,
        ),
        _ => return Err(format!("unknown tamper {kind}")),
    };
    let label = format!("cred-{kind}");
    let cid = cred_id(&label);
    let client_data = json!({
        "type": ceremony_type,
        "challenge": nonce,
        "origin": origin,
        "crossOrigin": cross_origin
    })
    .to_string();
    let auth_data = reg_auth_data_bytes(
        rp_id,
        flags,
        1,
        label.as_bytes(),
        &cose_es256_cbor(&signing_key()),
        &[],
    );
    let sig_b64 = if corrupt_sig {
        URL_SAFE_NO_PAD.encode([0x55_u8; 64])
    } else {
        sign_es256_payload(&client_data, &auth_data)
    };
    let res = routes::dispatch(
        &mut store,
        "POST",
        routes::PASSKEYS_PATH,
        DispatchQuery::default(),
        Some(&actor_a),
        &json!({
            "credential_id": cid,
            "challenge_id": challenge_id,
            "algorithm": "es256",
            "public_key_b64": public_key_b64(),
            "client_data_json_b64": URL_SAFE_NO_PAD.encode(client_data.as_bytes()),
            "authenticator_data_b64": URL_SAFE_NO_PAD.encode(auth_data),
            "proof_signature_b64": sig_b64
        })
        .to_string(),
        NOW_MS,
    );
    if res.status == 200 {
        return Err(format!("tamper {kind} accepted"));
    }
    if store.has_passkey(&cid) {
        return Err(format!("tamper {kind} inserted passkey"));
    }
    Ok(())
}

fn attested_case_inputs(
    kind: &str,
    label: &str,
    nonce: &str,
) -> Result<(String, Vec<u8>, bool), String> {
    let valid_client = json!({
        "type": WEBAUTHN_CREATE_TYPE,
        "challenge": nonce,
        "origin": ORIGIN,
        "crossOrigin": false
    })
    .to_string();
    let other_p256 = P256SigningKey::from_bytes(&[0x99_u8; 32].into())
        .map_err(|err| format!("other p256: {err}"))?;
    let other_ed = Ed25519SigningKey::from_bytes(&[0x99_u8; 32]);
    let es_cose = cose_es256_cbor(&signing_key());
    let full = FLAG_UP | FLAG_UV | FLAG_AT;
    let out = match kind {
        "missing-at" => (
            valid_client,
            auth_data_bytes(RP_ID, FLAG_UP | FLAG_UV, 1),
            false,
        ),
        "cred-id-mismatch" => (
            valid_client,
            reg_auth_data_bytes(RP_ID, full, 1, b"cred-other", &es_cose, &[]),
            false,
        ),
        "cose-key-mismatch" => (
            valid_client,
            reg_auth_data_bytes(
                RP_ID,
                full,
                1,
                label.as_bytes(),
                &cose_es256_cbor(&other_p256),
                &[],
            ),
            false,
        ),
        "ed25519-cose-mismatch" => (
            valid_client,
            reg_auth_data_bytes(
                RP_ID,
                full,
                1,
                label.as_bytes(),
                &cose_ed25519_cbor(&other_ed),
                &[],
            ),
            true,
        ),
        "trailing-garbage" => (
            valid_client,
            reg_auth_data_bytes(RP_ID, full, 1, label.as_bytes(), &es_cose, &[0x00]),
            false,
        ),
        "ed-trailing-garbage" => (
            valid_client,
            reg_auth_data_bytes(
                RP_ID,
                full | FLAG_ED,
                1,
                label.as_bytes(),
                &es_cose,
                &[0xa1, 0x01, 0xf5, 0x00],
            ),
            false,
        ),
        "ed-extension-accepted" => (
            valid_client,
            reg_auth_data_bytes(
                RP_ID,
                full | FLAG_ED,
                1,
                label.as_bytes(),
                &es_cose,
                &[0xa1, 0x01, 0xf5],
            ),
            false,
        ),
        "dup-client-key" => (
            format!(
                r#"{{"type":"{WEBAUTHN_CREATE_TYPE}","challenge":"{nonce}","origin":"https://evil.example.test","origin":"{ORIGIN}"}}"#
            ),
            reg_auth_data_bytes(RP_ID, full, 1, label.as_bytes(), &es_cose, &[]),
            false,
        ),
        _ => return Err(format!("unknown attested case {kind}")),
    };
    Ok(out)
}

fn registration_attested_data_case(kind: &str) -> Result<(), String> {
    let mut store = configured_store();
    let actor_a = actor(ACTOR_A);
    let (challenge_id, nonce) =
        mint_from_store(&mut store, &actor_a, WEBAUTHN_CREATE_ACTION, NOW_MS)?;
    let label = format!("cred-{kind}");
    let cid = cred_id(&label);
    let (client_data, auth_data, ed25519) = attested_case_inputs(kind, &label, &nonce)?;
    let (algorithm, pk_b64, sig_b64) = if ed25519 {
        (
            "ed25519",
            ed_public_key_b64(),
            sign_ed25519_payload(&client_data, &auth_data),
        )
    } else {
        (
            "es256",
            public_key_b64(),
            sign_es256_payload(&client_data, &auth_data),
        )
    };
    let res = routes::dispatch(
        &mut store,
        "POST",
        routes::PASSKEYS_PATH,
        DispatchQuery::default(),
        Some(&actor_a),
        &json!({
            "credential_id": cid,
            "challenge_id": challenge_id,
            "algorithm": algorithm,
            "public_key_b64": pk_b64,
            "client_data_json_b64": URL_SAFE_NO_PAD.encode(client_data.as_bytes()),
            "authenticator_data_b64": URL_SAFE_NO_PAD.encode(auth_data),
            "proof_signature_b64": sig_b64
        })
        .to_string(),
        NOW_MS,
    );
    if kind == "ed-extension-accepted" {
        if res.status != 200 || !store.has_passkey(&cid) {
            return Err(format!("ed extension refused {} {}", res.status, res.body));
        }
        return Ok(());
    }
    let (expected_status, expected_code) = match kind {
        "cred-id-mismatch" => (403, "companion.step_up.credential_mismatch"),
        "cose-key-mismatch" | "ed25519-cose-mismatch" => {
            (400, "companion.step_up.invalid_public_key")
        }
        "dup-client-key" => (400, "companion.step_up.malformed_client_data"),
        _ => (400, "companion.step_up.malformed_authenticator_data"),
    };
    if res.status != expected_status || refusal_code(&res.body) != expected_code {
        return Err(format!(
            "case {kind} got {} {} (expected {expected_status} {expected_code})",
            res.status, res.body
        ));
    }
    if store.has_passkey(&cid) {
        return Err(format!("case {kind} inserted passkey"));
    }
    Ok(())
}

fn registration_extracts_sign_count_from_auth_data() -> Result<(), String> {
    let mut store = configured_store();
    let actor_a = actor(ACTOR_A);
    let (challenge_id, nonce) =
        mint_from_store(&mut store, &actor_a, WEBAUTHN_CREATE_ACTION, NOW_MS)?;
    let reg = routes::dispatch(
        &mut store,
        "POST",
        routes::PASSKEYS_PATH,
        DispatchQuery::default(),
        Some(&actor_a),
        &registration_body("cred-cnt7", &challenge_id, &nonce, 7, false, None, None),
        NOW_MS,
    );
    if reg.status != 200 {
        return Err(reg.body);
    }
    let parsed: Value = serde_json::from_str(&reg.body).map_err(|err| err.to_string())?;
    if parsed.get("sign_count").and_then(Value::as_u64) != Some(7) {
        return Err(format!("expected sign_count 7, got {}", reg.body));
    }
    let (step_id, step_nonce) = mint_from_store(&mut store, &actor_a, ACTION_ID, NOW_MS)?;
    let rollback = routes::dispatch(
        &mut store,
        "POST",
        routes::VERIFY_PATH,
        DispatchQuery::default(),
        Some(&actor_a),
        &signed_assertion(&step_id, &step_nonce, &cred_id("cred-cnt7"), 7),
        NOW_MS,
    );
    if rollback.status != 409
        || refusal_code(&rollback.body) != "companion.step_up.sign_count_rollback"
    {
        return Err(format!(
            "expected rollback {} {}",
            rollback.status, rollback.body
        ));
    }
    Ok(())
}

fn expected_origin_mismatch_returns_origin_mismatch() -> Result<(), String> {
    let mut store = configured_store();
    let actor_a = actor(ACTOR_A);
    let res = routes::dispatch(
        &mut store,
        "POST",
        routes::CHALLENGES_PATH,
        DispatchQuery::default(),
        Some(&actor_a),
        &json!({
            "proposal_digest": DIGEST,
            "action_id": ACTION_ID,
            "expected_origin": "https://other.example.test"
        })
        .to_string(),
        NOW_MS,
    );
    if res.status != 403 || refusal_code(&res.body) != "companion.step_up.origin_mismatch" {
        return Err(format!("origin mismatch {} {}", res.status, res.body));
    }
    Ok(())
}

#[test]
fn companion_second_passkey_bypasses_and_actor_kinds_are_closed() {
    norn_testkit::finite::check_oracle(
        [
            "self-revoke-needs-step-up",
            "self-revoke-then-enroll-blocked",
            "owner-self-enroll-needs-step-up",
            "wrong-action-token-refused",
            "single-use-enroll-token",
            "cross-actor-owner-recovery",
            "actor-kinds-refused",
        ],
        |case| -> Result<(), String> {
            match case {
                "self-revoke-needs-step-up" => self_revoke_requires_step_up(),
                "self-revoke-then-enroll-blocked" => self_revoke_does_not_reset_bootstrap(),
                "owner-self-enroll-needs-step-up" => owner_self_enroll_requires_step_up(),
                "wrong-action-token-refused" => wrong_action_step_up_token_refused(),
                "single-use-enroll-token" => enroll_token_is_single_use(),
                "cross-actor-owner-recovery" => cross_actor_owner_recovery_enforced(),
                "actor-kinds-refused" => non_human_and_invalid_actors_refused(),
                _ => Err(format!("unknown case {case}")),
            }
        },
    )
    .unwrap_or_else(|err| unreachable!("{err}"));
}

fn self_revoke_requires_step_up() -> Result<(), String> {
    let mut store = configured_store();
    let actor_a = actor(ACTOR_A);
    register_passkey(&mut store, &actor_a, "cred-self-1")?;
    let without_token = routes::dispatch(
        &mut store,
        "DELETE",
        &format!("/v1/companion/passkeys/{}", cred_id("cred-self-1")),
        DispatchQuery::default(),
        Some(&actor_a),
        "",
        NOW_MS,
    );
    if without_token.status != 403
        || refusal_code(&without_token.body) != "companion.passkey.step_up_required"
    {
        return Err(format!(
            "self revoke without step-up {} {}",
            without_token.status, without_token.body
        ));
    }
    Ok(())
}

fn self_revoke_does_not_reset_bootstrap() -> Result<(), String> {
    let mut store = configured_store();
    let actor_a = actor(ACTOR_A);
    register_passkey(&mut store, &actor_a, "cred-boot-1")?;
    let cid = cred_id("cred-boot-1");
    let revoke_token =
        obtain_step_up_token(&mut store, &actor_a, &cid, PASSKEY_REVOKE_ACTION, 1, NOW_MS)?;
    let revoked = routes::dispatch(
        &mut store,
        "DELETE",
        &format!("/v1/companion/passkeys/{cid}"),
        DispatchQuery {
            actor_id: None,
            step_up_token: Some(&revoke_token),
        },
        Some(&actor_a),
        "",
        NOW_MS,
    );
    if revoked.status != 200 {
        return Err(revoked.body);
    }
    let (ch_id, nonce) = mint_from_store(&mut store, &actor_a, WEBAUTHN_CREATE_ACTION, NOW_MS)?;
    let bypass = routes::dispatch(
        &mut store,
        "POST",
        routes::PASSKEYS_PATH,
        DispatchQuery::default(),
        Some(&actor_a),
        &registration_body("cred-boot-2", &ch_id, &nonce, 0, false, None, None),
        NOW_MS,
    );
    if bypass.status != 403 || refusal_code(&bypass.body) != "companion.passkey.step_up_required" {
        return Err(format!(
            "self-revoke-then-enroll bypassed {} {}",
            bypass.status, bypass.body
        ));
    }
    Ok(())
}

fn owner_self_enroll_requires_step_up() -> Result<(), String> {
    let mut store = configured_store();
    let admin = owner();
    register_passkey(&mut store, &admin, "cred-owner-1")?;
    let (ch_id, nonce) = mint_from_store(&mut store, &admin, WEBAUTHN_CREATE_ACTION, NOW_MS)?;
    let bypass = routes::dispatch(
        &mut store,
        "POST",
        routes::PASSKEYS_PATH,
        DispatchQuery::default(),
        Some(&admin),
        &registration_body("cred-owner-2", &ch_id, &nonce, 0, false, None, None),
        NOW_MS,
    );
    if bypass.status != 403 || refusal_code(&bypass.body) != "companion.passkey.step_up_required" {
        return Err(format!(
            "owner self enroll bypassed {} {}",
            bypass.status, bypass.body
        ));
    }
    Ok(())
}

fn wrong_action_step_up_token_refused() -> Result<(), String> {
    let mut store = configured_store();
    let actor_a = actor(ACTOR_A);
    register_passkey(&mut store, &actor_a, "cred-scope-1")?;
    let cid = cred_id("cred-scope-1");
    let general_token = obtain_step_up_token(&mut store, &actor_a, &cid, ACTION_ID, 1, NOW_MS)?;
    let revoke_token =
        obtain_step_up_token(&mut store, &actor_a, &cid, PASSKEY_REVOKE_ACTION, 2, NOW_MS)?;
    for bad_token in [general_token.as_str(), revoke_token.as_str()] {
        let (ch_id, nonce) = mint_from_store(&mut store, &actor_a, WEBAUTHN_CREATE_ACTION, NOW_MS)?;
        let res = routes::dispatch(
            &mut store,
            "POST",
            routes::PASSKEYS_PATH,
            DispatchQuery::default(),
            Some(&actor_a),
            &registration_body(
                "cred-scope-2",
                &ch_id,
                &nonce,
                0,
                false,
                Some(bad_token),
                None,
            ),
            NOW_MS,
        );
        if res.status != 403 || refusal_code(&res.body) != "companion.passkey.step_up_required" {
            return Err(format!(
                "wrong action token accepted {} {}",
                res.status, res.body
            ));
        }
    }
    Ok(())
}

fn enroll_token_is_single_use() -> Result<(), String> {
    let mut store = configured_store();
    let actor_a = actor(ACTOR_A);
    register_passkey(&mut store, &actor_a, "cred-use-1")?;
    let enroll_token = obtain_step_up_token(
        &mut store,
        &actor_a,
        &cred_id("cred-use-1"),
        PASSKEY_ENROLL_ACTION,
        1,
        NOW_MS,
    )?;
    let (ch2, nonce2) = mint_from_store(&mut store, &actor_a, WEBAUTHN_CREATE_ACTION, NOW_MS)?;
    let second = routes::dispatch(
        &mut store,
        "POST",
        routes::PASSKEYS_PATH,
        DispatchQuery::default(),
        Some(&actor_a),
        &registration_body(
            "cred-use-2",
            &ch2,
            &nonce2,
            0,
            false,
            Some(&enroll_token),
            None,
        ),
        NOW_MS,
    );
    if second.status != 200 {
        return Err(second.body);
    }
    let (ch3, nonce3) = mint_from_store(&mut store, &actor_a, WEBAUTHN_CREATE_ACTION, NOW_MS)?;
    let replay = routes::dispatch(
        &mut store,
        "POST",
        routes::PASSKEYS_PATH,
        DispatchQuery::default(),
        Some(&actor_a),
        &registration_body(
            "cred-use-3",
            &ch3,
            &nonce3,
            0,
            false,
            Some(&enroll_token),
            None,
        ),
        NOW_MS,
    );
    if replay.status != 403 || refusal_code(&replay.body) != "companion.passkey.step_up_required" {
        return Err(format!(
            "enroll token reused {} {}",
            replay.status, replay.body
        ));
    }
    Ok(())
}

fn cross_actor_owner_recovery_enforced() -> Result<(), String> {
    let mut store = configured_store();
    let actor_a = actor(ACTOR_A);
    let actor_b = actor(ACTOR_B);
    let admin = owner();
    register_passkey(&mut store, &actor_a, "cred-rec-1")?;
    let (ch_b, nonce_b) = mint_from_store(&mut store, &actor_b, WEBAUTHN_CREATE_ACTION, NOW_MS)?;
    let non_owner = routes::dispatch(
        &mut store,
        "POST",
        routes::PASSKEYS_PATH,
        DispatchQuery::default(),
        Some(&actor_b),
        &registration_body(
            "cred-rec-forged",
            &ch_b,
            &nonce_b,
            0,
            false,
            None,
            Some(ACTOR_A),
        ),
        NOW_MS,
    );
    if non_owner.status != 403 || refusal_code(&non_owner.body) != "companion.passkey.not_owned" {
        return Err(format!(
            "non-owner cross-actor {} {}",
            non_owner.status, non_owner.body
        ));
    }
    let (ch_o, nonce_o) = mint_from_store(&mut store, &admin, WEBAUTHN_CREATE_ACTION, NOW_MS)?;
    let recovery = routes::dispatch(
        &mut store,
        "POST",
        routes::PASSKEYS_PATH,
        DispatchQuery::default(),
        Some(&admin),
        &registration_body("cred-rec-2", &ch_o, &nonce_o, 0, false, None, Some(ACTOR_A)),
        NOW_MS,
    );
    if recovery.status != 200 {
        return Err(recovery.body);
    }
    Ok(())
}

fn non_human_and_invalid_actors_refused() -> Result<(), String> {
    let mut store = configured_store();
    let mut service =
        LocalActor::new("service:worker", vec!["owner".to_owned()]).with_auth_method("api_key");
    service.actor_kind = ActorKind::Service;
    let mut agent = LocalActor::new("agent:bot", vec!["owner".to_owned()]);
    agent.actor_kind = ActorKind::Agent;
    let legacy = LocalActor::owner("user:legacy").with_auth_method(LEGACY_STATIC_KEY_AUTH_METHOD);
    let invalid = LocalActor::new("", vec!["owner".to_owned()]);

    for (caller, expected_status, expected_code) in [
        (service, 403, "companion.human_required"),
        (agent, 401, "auth.unauthenticated"),
        (legacy, 403, "companion.human_required"),
        (invalid, 401, "auth.unauthenticated"),
    ] {
        let res = routes::dispatch(
            &mut store,
            "POST",
            routes::CHALLENGES_PATH,
            DispatchQuery::default(),
            Some(&caller),
            &mint_body(ACTION_ID),
            NOW_MS,
        );
        if res.status != expected_status || refusal_code(&res.body) != expected_code {
            return Err(format!(
                "actor {:?} got {} {}",
                caller.user_id, res.status, res.body
            ));
        }
    }
    Ok(())
}

#[test]
fn companion_bounds_policy_and_routing_are_enforced() {
    norn_testkit::finite::check_oracle(
        [
            "bounded-device-generations",
            "bounded-consumed-challenges",
            "passkey-rotation",
            "revoke-missing-unchanged",
            "policy-validation",
            "policy-conflicts",
            "exact-404-vs-405",
            "restore-revalidation",
        ],
        |case| -> Result<(), String> {
            match case {
                "bounded-device-generations" => bounded_device_generations_and_invalidation(),
                "bounded-consumed-challenges" => bounded_consumed_challenges_enforced(),
                "passkey-rotation" => passkey_rotation_prunes_revoked_without_lockout(),
                "revoke-missing-unchanged" => revoke_missing_device_does_not_grow(),
                "policy-validation" => companion_policy_rejects_bad_allowlists(),
                "policy-conflicts" => apply_policy_refuses_restart_bricking_changes(),
                "exact-404-vs-405" => exact_404_vs_405_path_classification(),
                "restore-revalidation" => from_payload_revalidation_refuses_corrupt_envelopes(),
                _ => Err(format!("unknown case {case}")),
            }
        },
    )
    .unwrap_or_else(|err| unreachable!("{err}"));
}

fn bounded_device_generations_and_invalidation() -> Result<(), String> {
    let mut store = PushSubscriptionStore::new(PushRelayPolicy::AllowPublicHttps);
    let make_reg = |device_id: String| PushSubscriptionRegistration {
        device_id,
        endpoint: "https://push.example.test/v1/sub/opaque".to_owned(),
        keys: PushSubscriptionKeys {
            p256dh: public_key_b64(),
            auth: auth_b64(),
        },
    };
    let _first = store
        .register(ACTOR_A, &make_reg("dev-0".to_owned()), NOW_MS)
        .map_err(|err| format!("{err:?}"))?;
    let wakeup = ZeroPayloadWakeup::new(
        "cell_1",
        "wk_gen",
        WakeEventKind::ApprovalRequested,
        NOW_MS,
        NOW_MS.saturating_add(60_000),
    )
    .map_err(|err| format!("{err:?}"))?;
    let stale_dispatch = store
        .prepare_wakeup_dispatch(ACTOR_A, &wakeup, NOW_MS.saturating_add(10))
        .map_err(|err| format!("{err:?}"))?
        .into_iter()
        .next()
        .ok_or_else(|| "missing dispatch".to_owned())?;
    let _rev = store.revoke_device(ACTOR_A, "dev-0");
    for idx in 1..48_usize {
        let dev = format!("dev-{idx}");
        let _r = store
            .register(ACTOR_A, &make_reg(dev.clone()), NOW_MS)
            .map_err(|err| format!("{err:?}"))?;
        if !store.revoke_device(ACTOR_A, &dev) {
            return Err(format!("failed to revoke {dev}"));
        }
    }
    let (_actors, generations, _subs) = store.snapshot();
    if generations.len() > MAX_DEVICE_GENERATIONS_PER_ACTOR {
        return Err(format!(
            "unbounded device_generations: {}",
            generations.len()
        ));
    }
    let _re = store
        .register(ACTOR_A, &make_reg("dev-0".to_owned()), NOW_MS)
        .map_err(|err| format!("{err:?}"))?;
    if store.verify_dispatch_fresh(&stale_dispatch).is_ok() {
        return Err("stale epoch-1 dispatch accepted after compaction".to_owned());
    }
    Ok(())
}

fn bounded_consumed_challenges_enforced() -> Result<(), String> {
    let mut store = configured_store();
    let actor_a = actor(ACTOR_A);
    let (reg_id, reg_nonce) =
        mint_from_store(&mut store, &actor_a, WEBAUTHN_CREATE_ACTION, NOW_MS)?;
    let reg = routes::dispatch(
        &mut store,
        "POST",
        routes::PASSKEYS_PATH,
        DispatchQuery::default(),
        Some(&actor_a),
        &registration_body("cred-cap", &reg_id, &reg_nonce, 1, false, None, None),
        NOW_MS,
    );
    if reg.status != 200 {
        return Err(reg.body);
    }
    let cap_cid = cred_id("cred-cap");
    for _ in 0..(MAX_CHALLENGES_PER_ACTOR_WINDOW.saturating_sub(1)) {
        let (ch_id, nonce) = mint_from_store(&mut store, &actor_a, ACTION_ID, NOW_MS)?;
        let bad = routes::dispatch(
            &mut store,
            "POST",
            routes::VERIFY_PATH,
            DispatchQuery::default(),
            Some(&actor_a),
            &signed_assertion(&ch_id, &nonce, &cap_cid, 0),
            NOW_MS,
        );
        if bad.status != 409 {
            return Err(format!(
                "expected rollback refusal, got {} {}",
                bad.status, bad.body
            ));
        }
    }
    let capped = routes::dispatch(
        &mut store,
        "POST",
        routes::CHALLENGES_PATH,
        DispatchQuery::default(),
        Some(&actor_a),
        &mint_body(ACTION_ID),
        NOW_MS,
    );
    if capped.status != 429
        || refusal_code(&capped.body) != "companion.step_up.challenge_store_full"
    {
        return Err(format!(
            "expected 429 cap, got {} {}",
            capped.status, capped.body
        ));
    }
    Ok(())
}

fn passkey_rotation_prunes_revoked_without_lockout() -> Result<(), String> {
    let mut store = configured_store();
    let admin = owner();
    let mut now = NOW_MS;
    for idx in 0..20_usize {
        now = now.saturating_add(MAX_CHALLENGE_TTL_MS.saturating_add(1));
        let cred = format!("cred-rot-{idx}");
        let (ch_id, nonce) = mint_from_store(&mut store, &admin, WEBAUTHN_CREATE_ACTION, now)?;
        let reg = routes::dispatch(
            &mut store,
            "POST",
            routes::PASSKEYS_PATH,
            DispatchQuery::default(),
            Some(&admin),
            &registration_body(&cred, &ch_id, &nonce, 0, false, None, Some(ACTOR_A)),
            now,
        );
        if reg.status != 200 {
            return Err(format!("rotation {idx} failed: {}", reg.body));
        }
        let rev = routes::dispatch(
            &mut store,
            "DELETE",
            &format!("/v1/companion/passkeys/{}", cred_id(&cred)),
            DispatchQuery::default(),
            Some(&admin),
            "",
            now,
        );
        if rev.status != 200 {
            return Err(format!("revoke {idx} failed: {}", rev.body));
        }
    }
    if store.revoked_passkey_count(ACTOR_A) > MAX_REVOKED_PASSKEYS_PER_ACTOR {
        return Err(format!(
            "revoked passkeys not pruned: {}",
            store.revoked_passkey_count(ACTOR_A)
        ));
    }
    if !store.has_ever_enrolled(ACTOR_A) {
        return Err("enrolled_actors lost after pruning revoked passkeys".to_owned());
    }
    Ok(())
}

fn revoke_missing_device_does_not_grow() -> Result<(), String> {
    let mut store = configured_store();
    let before_snapshot = store.push().snapshot();
    store.clear_dirty();
    for index in 0..32 {
        let refused = routes::dispatch(
            &mut store,
            "DELETE",
            &format!("/v1/companion/push/subscriptions/missing-{index}"),
            DispatchQuery::default(),
            Some(&actor(ACTOR_A)),
            "",
            NOW_MS,
        );
        if refused.status == 200 {
            return Err("missing device revoke succeeded".to_owned());
        }
    }
    if store.is_dirty() {
        return Err("missing device revoke marked store dirty".to_owned());
    }
    if store.push().snapshot() != before_snapshot {
        return Err("missing device revoke mutated push store".to_owned());
    }
    Ok(())
}

fn companion_policy_rejects_bad_allowlists() -> Result<(), String> {
    let bad_policies = [
        PushRelayPolicy::AllowlistedHosts(BTreeSet::new()),
        PushRelayPolicy::AllowlistedHosts(["localhost".to_owned()].into_iter().collect()),
        PushRelayPolicy::AllowlistedHosts(["127.0.0.1".to_owned()].into_iter().collect()),
        PushRelayPolicy::AllowlistedHosts(["push.internal".to_owned()].into_iter().collect()),
        PushRelayPolicy::AllowlistedHosts(["Push.Example.Test".to_owned()].into_iter().collect()),
        PushRelayPolicy::AllowlistedHosts(
            ["push.example.test:443".to_owned()].into_iter().collect(),
        ),
    ];
    for relay_policy in bad_policies {
        if CompanionPolicy::new(RP_ID, ORIGIN, relay_policy.clone()).is_ok() {
            return Err(format!("accepted invalid allowlist {relay_policy:?}"));
        }
    }
    Ok(())
}

fn apply_policy_refuses_restart_bricking_changes() -> Result<(), String> {
    let mut store = configured_store();
    let actor_a = actor(ACTOR_A);
    register_passkey(&mut store, &actor_a, "cred-pin")?;
    if store.challenges().pending_len() != 0 {
        return Err("expected zero pending challenges after registration".to_owned());
    }
    let other_rp = CompanionPolicy::new(
        "other.example.test",
        "https://other.example.test",
        PushRelayPolicy::Disabled,
    )
    .map_err(|err| format!("{err:?}"))?;
    if store.apply_policy(other_rp) != Err(StoreRefusal::PolicyConflict) {
        return Err("allowed rp_id change while passkeys exist".to_owned());
    }
    let other_origin = CompanionPolicy::new(
        RP_ID,
        "https://sub.cell.example.test",
        PushRelayPolicy::Disabled,
    )
    .map_err(|err| format!("{err:?}"))?;
    if store.apply_policy(other_origin.clone()) != Err(StoreRefusal::PolicyConflict) {
        return Err(
            "allowed expected_origin change while passkeys exist and zero pending challenges"
                .to_owned(),
        );
    }
    let same_identity_new_relay = CompanionPolicy::new(RP_ID, ORIGIN, PushRelayPolicy::Disabled)
        .map_err(|err| format!("{err:?}"))?;
    if store.apply_policy(same_identity_new_relay).is_err() {
        return Err("refused push_relay_policy-only update with unchanged rp_id/origin".to_owned());
    }
    let runtime = configured_runtime();
    register_over_http(&runtime, &actor_a, "cred-rt-pin", 0, false)?;
    match runtime.configure_companion(other_origin) {
        Err(refusal) if refusal.status == 409 && refusal.code == "companion.policy_conflict" => {}
        other => {
            return Err(format!(
                "expected 409 policy_conflict for origin change, got {other:?}"
            ));
        }
    }
    let conflict_rp = CompanionPolicy::new(
        "other.example.test",
        "https://other.example.test",
        PushRelayPolicy::Disabled,
    )
    .map_err(|err| format!("{err:?}"))?;
    match runtime.configure_companion(conflict_rp) {
        Err(refusal) if refusal.status == 409 && refusal.code == "companion.policy_conflict" => {
            Ok(())
        }
        other => Err(format!("expected 409 policy_conflict, got {other:?}")),
    }
}

fn exact_404_vs_405_path_classification() -> Result<(), String> {
    let mut store = configured_store();
    let caller = actor(ACTOR_A);
    for (method, path) in [
        ("GET", "/v1/companion/passkeys/"),
        ("DELETE", "/v1/companion/passkeys/"),
        ("GET", "/v1/companion/passkeys/a/b"),
        ("DELETE", "/v1/companion/passkeys/a/b"),
        ("GET", "/v1/companion/push/subscriptions/"),
        ("DELETE", "/v1/companion/push/subscriptions/a/b"),
    ] {
        let res = routes::dispatch(
            &mut store,
            method,
            path,
            DispatchQuery::default(),
            Some(&caller),
            "",
            NOW_MS,
        );
        if res.status != 404 || refusal_code(&res.body) != "route.not_found" {
            return Err(format!("{method} {path} got {} {}", res.status, res.body));
        }
    }
    for (method, path) in [
        ("GET", routes::PASSKEYS_PATH),
        ("GET", "/v1/companion/passkeys/cred-1"),
        ("GET", "/v1/companion/push/subscriptions/dev-1"),
    ] {
        let res = routes::dispatch(
            &mut store,
            method,
            path,
            DispatchQuery::default(),
            Some(&caller),
            "",
            NOW_MS,
        );
        if res.status != 405 {
            return Err(format!("{method} {path} expected 405 got {}", res.status));
        }
    }
    Ok(())
}

fn rewrap_envelope(payload: &Value) -> Result<Vec<u8>, String> {
    let payload_bytes =
        norn_ir::canonical::canonical_json_exact_of(payload).map_err(|err| err.to_string())?;
    let digest = Sha256::new()
        .chain_update(b"norn.companion.store/1\0")
        .chain_update(&payload_bytes)
        .finalize();
    let envelope = json!({
        "schema_version": STORE_SCHEMA_VERSION,
        "payload": payload,
        "sha256": crate::uploads::hex(digest.as_slice())
    });
    norn_ir::canonical::canonical_json_exact_of(&envelope).map_err(|err| err.to_string())
}

fn set_first_array_field(
    payload: &mut Value,
    array_key: &str,
    field_key: &str,
    value: Value,
) -> Result<(), String> {
    let first = payload
        .get_mut(array_key)
        .and_then(Value::as_array_mut)
        .and_then(|items| items.first_mut())
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("missing {array_key}[0]"))?;
    let _prev = first.insert(field_key.to_owned(), value);
    Ok(())
}

fn corrupt_payload_variants(base_payload: &Value) -> Result<Vec<(&'static str, Value)>, String> {
    let mut dup_passkey = base_payload.clone();
    let first_pk = dup_passkey
        .get("passkeys")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .cloned()
        .ok_or_else(|| "missing passkeys[0]".to_owned())?;
    dup_passkey
        .get_mut("passkeys")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| "passkeys".to_owned())?
        .push(first_pk);

    let mut zero_epoch_sub = base_payload.clone();
    set_first_array_field(
        &mut zero_epoch_sub,
        "subscriptions",
        "revocation_epoch",
        json!(0),
    )?;
    let mut zero_gen_sub = base_payload.clone();
    set_first_array_field(
        &mut zero_gen_sub,
        "subscriptions",
        "device_generation",
        json!(0),
    )?;
    let mut huge_ttl = base_payload.clone();
    set_first_array_field(
        &mut huge_ttl,
        "pending_challenges",
        "expires_at_ms",
        json!(
            NOW_MS
                .saturating_add(MAX_CHALLENGE_TTL_MS)
                .saturating_add(1)
        ),
    )?;
    let mut bad_origin_ch = base_payload.clone();
    set_first_array_field(
        &mut bad_origin_ch,
        "pending_challenges",
        "expected_origin",
        json!("https://sub.cell.example.test"),
    )?;
    let mut bad_id_ch = base_payload.clone();
    set_first_array_field(
        &mut bad_id_ch,
        "pending_challenges",
        "challenge_id",
        json!("a".repeat(64)),
    )?;
    let mut bad_purpose_ch = base_payload.clone();
    set_first_array_field(
        &mut bad_purpose_ch,
        "pending_challenges",
        "purpose",
        json!("registration"),
    )?;
    let mut missing_enrolled = base_payload.clone();
    missing_enrolled
        .as_object_mut()
        .ok_or_else(|| "payload object".to_owned())?
        .insert("enrolled_actors".to_owned(), json!([]));

    Ok(vec![
        ("dup_passkey", dup_passkey),
        ("zero_epoch_sub", zero_epoch_sub),
        ("zero_gen_sub", zero_gen_sub),
        ("huge_ttl", huge_ttl),
        ("bad_origin_ch", bad_origin_ch),
        ("bad_id_ch", bad_id_ch),
        ("bad_purpose_ch", bad_purpose_ch),
        ("missing_enrolled", missing_enrolled),
    ])
}

fn from_payload_revalidation_refuses_corrupt_envelopes() -> Result<(), String> {
    let mut store = configured_store();
    let actor_a = actor(ACTOR_A);
    register_passkey(&mut store, &actor_a, "cred-valid")?;
    let _ch = mint_from_store(&mut store, &actor_a, ACTION_ID, NOW_MS)?;
    let _push = routes::dispatch(
        &mut store,
        "POST",
        routes::PUSH_PATH,
        DispatchQuery::default(),
        Some(&actor_a),
        &json!({
            "device_id": "dev-valid",
            "endpoint": "https://push.example.test/v1/sub/opaque",
            "keys": { "p256dh": public_key_b64(), "auth": auth_b64() }
        })
        .to_string(),
        NOW_MS,
    );
    let encoded = store
        .encode_envelope_for_test()
        .map_err(|err| format!("{err:?}"))?;
    let base: Value = serde_json::from_str(&encoded).map_err(|err| err.to_string())?;
    let base_payload = base
        .get("payload")
        .ok_or_else(|| "missing payload".to_owned())?;

    for (label, mutated) in corrupt_payload_variants(base_payload)? {
        let bytes = rewrap_envelope(&mutated)?;
        if !matches!(
            CompanionStore::decode_envelope_for_test(&bytes),
            Err(StoreRefusal::Corrupt)
        ) {
            return Err(format!("corrupt case {label} was not refused"));
        }
    }
    Ok(())
}

#[test]
fn companion_http_dispatch_and_dns_pin_refuse_closed() {
    norn_testkit::finite::check_oracle(
        [
            "http-register",
            "http-push-disabled",
            "pin-localhost",
            "pin-port",
            "pin-ipv6",
            "method",
        ],
        |case| -> Result<(), String> {
            match case {
                "http-register" => http_register_passkey(),
                "http-push-disabled" => http_push_disabled(),
                "pin-localhost" => pin_localhost(),
                "pin-port" => pin_port(),
                "pin-ipv6" => pin_ipv6_loopback(),
                "method" => wrong_method_is_405(),
                _ => Err(format!("unknown case {case}")),
            }
        },
    )
    .unwrap_or_else(|err| unreachable!("{err}"));
}

fn http_register_passkey() -> Result<(), String> {
    let runtime = configured_runtime();
    register_over_http(&runtime, &actor(ACTOR_A), "cred-http", 0, false)
}

fn http_push_disabled() -> Result<(), String> {
    let runtime = CellRuntime::open_in_memory(
        CellScope {
            org_id: "org_demo".into(),
            environment_id: "dev".into(),
        },
        NOW_MS,
        &LocalCellPacks::default(),
    )
    .map_err(|err| format!("{err:?}"))?;
    runtime
        .configure_companion(
            CompanionPolicy::new(RP_ID, ORIGIN, PushRelayPolicy::Disabled)
                .map_err(|err| format!("{err:?}"))?,
        )
        .map_err(|err| format!("{err:?}"))?;
    let answer = runtime.dispatch(
        &request(
            "POST",
            routes::PUSH_PATH,
            "orgId=org_demo&environmentId=dev",
            json!({
                "device_id": "device-http",
                "endpoint": "https://push.example.test/v1/sub/opaque",
                "keys": { "p256dh": public_key_b64(), "auth": auth_b64() }
            })
            .to_string(),
        ),
        Some(&actor(ACTOR_A)),
    );
    if answer.status != 403 {
        return Err(format!("push disabled {}", answer.status));
    }
    Ok(())
}

fn pin_localhost() -> Result<(), String> {
    match crate::net::PinnedHttpsResolver::resolve_public_https("localhost", 443) {
        Err(crate::net::PinRefusal::AddressBlocked | crate::net::PinRefusal::ResolveFailed) => {
            Ok(())
        }
        other => Err(format!("localhost pin {other:?}")),
    }
}

fn pin_port() -> Result<(), String> {
    match crate::net::PinnedHttpsResolver::resolve_public_https("example.test", 80) {
        Err(crate::net::PinRefusal::PortForbidden) => Ok(()),
        other => Err(format!("port pin {other:?}")),
    }
}

fn pin_ipv6_loopback() -> Result<(), String> {
    match crate::net::PinnedHttpsResolver::resolve_public_https("[::1]", 443) {
        Err(crate::net::PinRefusal::AddressBlocked) => Ok(()),
        other => Err(format!("ipv6 pin {other:?}")),
    }
}

fn wrong_method_is_405() -> Result<(), String> {
    let mut store = configured_store();
    let refused = routes::dispatch(
        &mut store,
        "GET",
        routes::PASSKEYS_PATH,
        DispatchQuery::default(),
        Some(&actor(ACTOR_A)),
        "",
        NOW_MS,
    );
    if refused.status != 405 {
        return Err(format!("method {}", refused.status));
    }
    Ok(())
}

#[cfg(feature = "http-server")]
#[test]
fn companion_relay_refuses_disabled_policy_and_noncanonical_frames() {
    norn_testkit::finite::check_oracle(
        [
            "disabled",
            "expired",
            "not-yet-valid",
            "non-canonical",
            "dns-pin",
        ],
        relay_case,
    )
    .unwrap_or_else(|err| unreachable!("{err}"));
}

#[cfg(feature = "http-server")]
fn relay_case(case: &str) -> Result<(), String> {
    match case {
        "disabled" => relay_disabled(),
        "expired" => relay_expired(),
        "not-yet-valid" => relay_not_yet_valid(),
        "non-canonical" => relay_non_canonical(),
        "dns-pin" => relay_dns_pin(),
        _ => Err(format!("unknown case {case}")),
    }
}

#[cfg(feature = "http-server")]
fn relay_ready_store() -> Result<
    (
        super::push::PushSubscriptionStore,
        super::push::WakeupDispatch,
    ),
    String,
> {
    let mut store =
        super::push::PushSubscriptionStore::new(super::push::PushRelayPolicy::AllowPublicHttps);
    let _record = store
        .register(
            ACTOR_A,
            &super::push::PushSubscriptionRegistration {
                device_id: "device-relay".to_owned(),
                endpoint: "https://norn-companion-pin.invalid/wake".to_owned(),
                keys: super::push::PushSubscriptionKeys {
                    p256dh: public_key_b64(),
                    auth: auth_b64(),
                },
            },
            NOW_MS,
        )
        .map_err(|err| format!("{err:?}"))?;
    let wakeup = super::push::ZeroPayloadWakeup::new(
        "cell_1",
        "wake_1",
        super::push::WakeEventKind::ApprovalRequested,
        NOW_MS,
        NOW_MS.saturating_add(1_000),
    )
    .map_err(|err| format!("{err:?}"))?;
    let dispatch = store
        .prepare_wakeup_dispatch(ACTOR_A, &wakeup, NOW_MS)
        .map_err(|err| format!("{err:?}"))?
        .into_iter()
        .next()
        .ok_or_else(|| "dispatch".to_owned())?;
    Ok((store, dispatch))
}

#[cfg(feature = "http-server")]
fn relay_disabled() -> Result<(), String> {
    let (_enabled, dispatch) = relay_ready_store()?;
    let disabled = super::push::PushSubscriptionStore::new(super::push::PushRelayPolicy::Disabled);
    match super::relay::deliver_wakeup(&disabled, &dispatch, NOW_MS) {
        Err(super::relay::RelayRefusal::Push(super::push::PushRefusal::PushDisabled)) => Ok(()),
        other => Err(format!("disabled {other:?}")),
    }
}

#[cfg(feature = "http-server")]
fn relay_expired() -> Result<(), String> {
    let (store, dispatch) = relay_ready_store()?;
    match super::relay::deliver_wakeup(&store, &dispatch, NOW_MS.saturating_add(1_000)) {
        Err(super::relay::RelayRefusal::Expired) => Ok(()),
        other => Err(format!("expired {other:?}")),
    }
}

#[cfg(feature = "http-server")]
fn relay_not_yet_valid() -> Result<(), String> {
    let (store, dispatch) = relay_ready_store()?;
    match super::relay::deliver_wakeup(&store, &dispatch, NOW_MS.saturating_sub(1)) {
        Err(super::relay::RelayRefusal::Push(super::push::PushRefusal::WakeupNotYetValid)) => {
            Ok(())
        }
        other => Err(format!("not-yet-valid {other:?}")),
    }
}

#[cfg(feature = "http-server")]
fn relay_non_canonical() -> Result<(), String> {
    let (store, dispatch) = relay_ready_store()?;
    let padded = format!(" {} ", dispatch.frame_json());
    let non_canonical = dispatch.with_frame_json_for_test(padded);
    match super::relay::deliver_wakeup(&store, &non_canonical, NOW_MS) {
        Err(super::relay::RelayRefusal::Push(super::push::PushRefusal::WakeFrameAuditFailed)) => {
            Ok(())
        }
        other => Err(format!("non-canonical {other:?}")),
    }
}

#[cfg(feature = "http-server")]
fn relay_dns_pin() -> Result<(), String> {
    let (store, dispatch) = relay_ready_store()?;
    match super::relay::deliver_wakeup(&store, &dispatch, NOW_MS) {
        Err(super::relay::RelayRefusal::DnsPinFailed) => Ok(()),
        other => Err(format!("dns pin {other:?}")),
    }
}
