pub mod push;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub mod relay;
#[cfg(not(target_arch = "wasm32"))]
pub mod routes;
#[cfg(not(target_arch = "wasm32"))]
pub mod store;
pub mod webauthn;

#[cfg(all(test, feature = "native", not(target_arch = "wasm32")))]
mod runtime_tests;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

pub use push::{
    ActorPushStatus, MAX_WAKE_FRAME_BYTES, MAX_WAKE_TTL_MS, PushRefusal, PushRelayPolicy,
    PushSubscriptionKeys, PushSubscriptionRecord, PushSubscriptionRegistration,
    PushSubscriptionStore, WAKE_SCHEMA_VERSION, WakeEventKind, WakeupDispatch, ZeroPayloadWakeup,
    assert_zero_payload_wire_frame, validate_push_endpoint,
};
#[cfg(not(target_arch = "wasm32"))]
pub use store::{CompanionPolicy, CompanionStore};
pub use webauthn::{
    CHALLENGE_NONCE_BYTES, ChallengePurpose, ChallengeStore, DEFAULT_CHALLENGE_TTL_MS, FLAG_AT,
    FLAG_ED, FLAG_UP, FLAG_UV, MAX_CHALLENGE_TTL_MS, MIN_AUTHENTICATOR_DATA_BYTES,
    PASSKEY_ENROLL_ACTION, PASSKEY_REVOKE_ACTION, PasskeyPublicKey, PasskeyStatus,
    RegisteredPasskey, StepUpAuditEvidence, StepUpChallenge, StepUpChallengeRequest, StepUpRefusal,
    VerifiedStepUpApproval, WEBAUTHN_CREATE_ACTION, WEBAUTHN_CREATE_TYPE, WEBAUTHN_GET_TYPE,
    WebAuthnAssertion,
};

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    use subtle::ConstantTimeEq as _;
    bool::from(left.ct_eq(right))
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (&lhs, &rhs) in left.iter().zip(right.iter()) {
        diff |= lhs ^ rhs;
    }
    diff == 0
}

pub(crate) fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn is_valid_actor_id(actor_id: &str) -> bool {
    !actor_id.is_empty()
        && actor_id.len() <= 256
        && actor_id.trim() == actor_id
        && !actor_id.bytes().any(|byte| byte.is_ascii_control())
        && !crate::principal::is_reserved_principal(actor_id)
}
