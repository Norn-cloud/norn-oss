"""Standalone independent verifier for Norn canonical format vNext (norn.commit/2)."""

from __future__ import annotations

import copy
import datetime
import decimal
import hashlib
import hmac
import json
import re
import unicodedata
from dataclasses import dataclass
from typing import Any, Callable

FORMAT_V14 = "norn.commit/1"
FORMAT_V15 = "norn.commit/2"
FORMAT_V16 = "norn.commit/3-next"

KNOWN_EPOCH_FORMATS = frozenset({FORMAT_V14, FORMAT_V15, FORMAT_V16})
KNOWN_V2_FORMATS = frozenset({FORMAT_V15, FORMAT_V16})
UTC_TIMESTAMP_RE = re.compile(
    r"^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]{1,9})?Z$"
)

DOMAIN_QUALIFIED_FACT_REF = b"norn.fact_ref/2\x00"
DOMAIN_LOGICAL_EFFECT = b"norn.logical_effect/2\x00"
DOMAIN_COMMIT_ENVELOPE_V2 = b"norn.commit_envelope/2\x00"
DOMAIN_RECEIPT_V2 = b"norn.receipt/2\x00"
DOMAIN_RECEIPT_ENVELOPE_V2 = b"norn.receipt_envelope/2\x00"
DOMAIN_EPOCH_HEADER = b"norn.epoch_header/2\x00"
DOMAIN_EPOCH_TRANSITION = b"norn.epoch_transition/2\x00"
DOMAIN_MIGRATION = b"norn.migration/2\x00"
DOMAIN_SPLIT_FORWARD = b"norn.split_forward/2\x00"
DOMAIN_DEFINITION_CONTENT = b"norn.definition_content/2\x00"
DOMAIN_STATE_ROOT = b"norn.state_root/2\x00"
DOMAIN_DECISION_INPUT = b"norn.decision_input/2\x00"
DOMAIN_LEGACY_COMMIT_V14 = b"norn.legacy_commit/14\x00"
DOMAIN_COMMIT_ENVELOPE_V16 = b"norn.commit_envelope/3-next\x00"

MAX_CELL_ID_BYTES = 128
MAX_U64 = (1 << 64) - 1
MAX_NORN_DECIMAL_MANTISSA = (1 << 96) - 1
MAX_NORN_DECIMAL_SCALE = 28

DECIMAL_CTX = decimal.Context(
    prec=38,
    traps=[decimal.Inexact, decimal.Overflow, decimal.InvalidOperation],
)

FORBIDDEN_LOGICAL_KEYS = frozenset(
    {"ddlSql", "ddlHash", "world", "lineage", "ddl_sql", "ddl_hash"}
)

ARTIFACT_KINDS = frozenset(
    {
        "entity",
        "relation",
        "action",
        "rule",
        "connector",
        "widget",
        "customization",
        "setting",
        "business_pack",
        "policy",
        "derived",
        "source_schema",
        "mapping",
        "law",
        "defined_concept",
        "labels",
        "model",
        "membership",
    }
)

AUDIT_UNAVAILABLE_REASONS = frozenset(
    {
        "missing_archived_evaluator",
        "evaluator_digest_mismatch",
        "unsupported_abi_version",
        "unsupported_codec_version",
        "evaluator_execution_failed",
    }
)

LOGICAL_EFFECT_KEYS = frozenset(
    {
        "facts",
        "links",
        "markings",
        "consumedClaims",
        "quantityDeltas",
        "timers",
        "outboxIntents",
        "definitions",
        "receipts",
    }
)

FACT_MUTATION_KEYS = frozenset(
    {"op", "target", "property", "value", "values", "lifecycle", "transition"}
)
LINK_MUTATION_KEYS = frozenset({"op", "linkId", "from", "to"})
MARKING_ASSIGNMENT_KEYS = frozenset({"op", "target", "property", "markingId"})
CONSUMED_CLAIM_KEYS = frozenset({"target", "claimId", "mode"})
QUANTITY_DELTA_KEYS = frozenset({"target", "poolId", "property", "delta", "unit"})
TIMER_EFFECT_KEYS = frozenset({"op", "timerId", "target", "dueAtUtc", "actionId"})
OUTBOX_INTENT_KEYS = frozenset({"intentId", "target", "connectorId", "payloadDigest"})
DEFINITION_VERSION_KEYS = frozenset(
    {"permanentId", "kind", "version", "definitionContentHash", "modelHash"}
)
RECEIPT_REF_KEYS = frozenset({"receiptId", "receiptDigest", "actionId"})

COMMIT_V15_KEYS = frozenset(
    {
        "format",
        "cellId",
        "epoch",
        "generation",
        "commitSeq",
        "prevCommitHash",
        "modelHash",
        "effectDigest",
        "stateRoot",
        "receiptDigest",
        "migrationDigest",
        "changeId",
        "intentDigest",
        "authorityDigest",
        "traceDigest",
        "decisionInputDigest",
        "recordedAtUtc",
    }
)

COMMIT_V14_KEYS = frozenset(
    {
        "format",
        "cellId",
        "epoch",
        "commitSeq",
        "prevCommitHash",
        "modelHash",
        "effectDigest",
        "stateRoot",
        "decisionInputDigest",
        "recordedAtUtc",
    }
)

RECEIPT_CORE_KEYS = frozenset(
    {
        "format",
        "receiptId",
        "cellId",
        "epoch",
        "generation",
        "commitSeq",
        "actionId",
        "subject",
        "modelHash",
        "effectDigest",
        "changeId",
        "intentDigest",
        "authorityDigest",
        "traceDigest",
        "recordedAtUtc",
    }
)

RECEIPT_V15_KEYS = RECEIPT_CORE_KEYS | frozenset({"commitHash"})

EVALUATOR_PIN_KEYS = frozenset(
    {
        "evaluatorSha256",
        "abiVersion",
        "codecVersion",
        "tzdbVersion",
        "modelHash",
        "policyHash",
    }
)

EPOCH_HEADER_PREIMAGE_KEYS = frozenset(
    {"epoch", "format", "cellId", "prevEpochChainRoot", "evaluatorPin", "openedAtUtc"}
)

EPOCH_HEADER_KEYS = EPOCH_HEADER_PREIMAGE_KEYS | frozenset({"genesisHash"})

EPOCH_TRANSITION_PREIMAGE_KEYS = frozenset(
    {
        "format",
        "cellId",
        "fromEpoch",
        "toEpoch",
        "oldFormat",
        "newFormat",
        "oldChainRoot",
        "newEpochGenesis",
        "logicalStateRoot",
        "checkpointStateRoot",
        "newEvaluatorPin",
        "transitionedAtUtc",
    }
)

MIGRATION_KEYS = frozenset(
    {
        "format",
        "migrationId",
        "changeId",
        "cellId",
        "epoch",
        "fromModelHash",
        "toModelHash",
        "operations",
        "preStateRoot",
        "postStateRoot",
        "appliedAtUtc",
    }
)

SEMANTIC_CHANGE_OP_SCHEMAS: dict[str, frozenset[str]] = {
    "add_field": frozenset({"op", "objectType", "propertyId", "propertyType", "defaultValue"}),
    "rename_field": frozenset({"op", "objectType", "propertyId", "oldName", "newName"}),
    "change_encoding": frozenset(
        {"op", "objectType", "propertyId", "fromEncoding", "toEncoding"}
    ),
    "tighten_law": frozenset({"op", "lawId"}),
    "add_action": frozenset({"op", "actionId"}),
    "deprecate_field": frozenset({"op", "objectType", "propertyId"}),
}

SPLIT_FORWARD_PREIMAGE_KEYS = frozenset(
    {
        "format",
        "splitId",
        "epoch",
        "fromCell",
        "toCell",
        "objectType",
        "key",
        "cutoverCommitSeq",
        "cutoverCommitHash",
        "preservedOriginRef",
        "forwardedAtUtc",
    }
)

SIGNATURE_KEYS = frozenset({"algorithm", "keyId", "signatureHex"})

EVALUATOR_SPEC_KEYS = frozenset(
    {
        "evaluatorVersion",
        "abiVersion",
        "codecVersion",
        "feeBps",
        "currency",
        "orderAction",
    }
)

SignatureVerifier = Callable[[bytes, dict[str, Any]], bool]
EvaluatorCallback = Callable[[bytes, dict[str, Any], dict[str, Any]], dict[str, Any]]


class VerificationError(ValueError):
    """Raised when a format, schema, cryptographic, or replay check fails."""


def _nfc(text: str) -> str:
    return unicodedata.normalize("NFC", text)


def parse_json_strict(raw_text: str) -> Any:
    """Parse JSON while rejecting duplicate keys and IEEE floats."""

    def reject_duplicates(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
        seen: dict[str, Any] = {}
        for key, value in pairs:
            nfc_key = _nfc(key)
            if nfc_key in seen:
                raise VerificationError(f"duplicate JSON key: {key!r}")
            seen[nfc_key] = value
        return seen

    def parse_decimal(token: str) -> decimal.Decimal:
        try:
            value = decimal.Decimal(token)
        except decimal.InvalidOperation as exc:
            raise VerificationError(f"invalid decimal token: {token!r}") from exc
        if not value.is_finite():
            raise VerificationError(f"non-finite number: {token!r}")
        return value

    def reject_constant(token: str) -> Any:
        raise VerificationError(f"non-standard JSON constant: {token!r}")

    return json.loads(
        raw_text,
        object_pairs_hook=reject_duplicates,
        parse_float=parse_decimal,
        parse_constant=reject_constant,
    )


def _normalize_decimal(value: decimal.Decimal) -> str:
    if not value.is_finite():
        raise VerificationError("non-finite decimal value")
    if value == 0:
        return "0"
    sign, digits, exponent = value.as_tuple()
    if not isinstance(exponent, int):
        raise VerificationError("non-finite decimal exponent")
    digit_str = "".join(str(d) for d in digits)
    if exponent >= 0:
        rendered = digit_str + ("0" * exponent)
    else:
        split = len(digit_str) + exponent
        if split > 0:
            int_part = digit_str[:split]
            frac_part = digit_str[split:].rstrip("0")
        else:
            int_part = "0"
            frac_part = (("0" * (-split)) + digit_str).rstrip("0")
        rendered = f"{int_part}.{frac_part}" if frac_part else int_part
    if rendered == "0":
        return "0"
    return f"-{rendered}" if sign else rendered


def _norn_decimal_parts(value: Any, context: str) -> tuple[int, int, decimal.Decimal]:
    """Validate and return (signed_mantissa, normalized_scale, normalized_decimal)."""
    if isinstance(value, bool) or not isinstance(value, (int, decimal.Decimal)):
        raise VerificationError(f"{context} must be a JSON number (strings and floats rejected)")
    dec = decimal.Decimal(value) if isinstance(value, int) else value
    if not dec.is_finite():
        raise VerificationError(f"{context} must be finite")
    canonical_text = _normalize_decimal(dec)
    normalized = decimal.Decimal(canonical_text)
    if normalized == 0:
        return 0, 0, decimal.Decimal(0)
    sign, digits, exponent = normalized.as_tuple()
    if not isinstance(exponent, int):
        raise VerificationError(f"{context} has non-finite exponent")
    if exponent < 0:
        scale = -exponent
        unsigned_mantissa = int("".join(str(d) for d in digits))
    else:
        scale = 0
        unsigned_mantissa = int("".join(str(d) for d in digits) + ("0" * exponent))
    if scale > MAX_NORN_DECIMAL_SCALE:
        raise VerificationError(f"{context} scale {scale} exceeds {MAX_NORN_DECIMAL_SCALE}")
    if unsigned_mantissa > MAX_NORN_DECIMAL_MANTISSA:
        raise VerificationError(f"{context} mantissa exceeds 96-bit exact bound")
    signed_mantissa = -unsigned_mantissa if sign else unsigned_mantissa
    return signed_mantissa, scale, normalized


def validate_norn_decimal(value: Any, context: str) -> decimal.Decimal:
    """Validate an exact JSON number matching norn_ir::Decimal (96-bit mantissa, scale <= 28)."""
    _, _, normalized = _norn_decimal_parts(value, context)
    return normalized


def exact_decimal_add(
    left: decimal.Decimal, right: decimal.Decimal, context: str
) -> decimal.Decimal:
    """Exact mirror of norn_ir::Decimal::checked_add (widened sum at max scale, 96-bit result)."""
    l_mant, l_scale, _ = _norn_decimal_parts(left, f"{context}.left")
    r_mant, r_scale, _ = _norn_decimal_parts(right, f"{context}.right")
    target_scale = max(l_scale, r_scale)
    if target_scale > MAX_NORN_DECIMAL_SCALE:
        raise VerificationError(
            f"{context} target scale {target_scale} exceeds {MAX_NORN_DECIMAL_SCALE}"
        )
    l_scaled = l_mant * (10 ** (target_scale - l_scale))
    r_scaled = r_mant * (10 ** (target_scale - r_scale))
    sum_mant = l_scaled + r_scaled
    if abs(sum_mant) > MAX_NORN_DECIMAL_MANTISSA:
        raise VerificationError(
            f"{context} exact decimal sum exceeds 96-bit mantissa at scale {target_scale}"
        )
    result = decimal.Decimal(sum_mant).scaleb(-target_scale, context=DECIMAL_CTX)
    return validate_norn_decimal(result, context)


def validate_runtime_value(value: Any, context: str) -> Any:
    """Recursively validate and NFC-normalize RuntimeValue leaves."""
    if value is None or isinstance(value, bool):
        return value
    if isinstance(value, str):
        return _nfc(value)
    if isinstance(value, float):
        raise VerificationError(f"{context} forbids IEEE-754 float")
    if isinstance(value, (int, decimal.Decimal)):
        return validate_norn_decimal(value, context)
    if isinstance(value, list):
        return [validate_runtime_value(item, f"{context}[{idx}]") for idx, item in enumerate(value)]
    if isinstance(value, dict):
        out: dict[str, Any] = {}
        for key, item in value.items():
            if not isinstance(key, str):
                raise VerificationError(f"{context} object keys must be strings")
            nfc_key = _nfc(key)
            if nfc_key in FORBIDDEN_LOGICAL_KEYS:
                raise VerificationError(
                    f"{context} contains forbidden storage/lineage key {nfc_key!r}"
                )
            if nfc_key in out:
                raise VerificationError(f"{context} contains NFC-duplicate key {nfc_key!r}")
            out[nfc_key] = validate_runtime_value(item, f"{context}.{nfc_key}")
        return out
    raise VerificationError(f"{context} has unsupported value type {type(value).__name__}")


def _escape_canonical_string(text: str) -> str:
    normalized = _nfc(text)
    out = ['"']
    for ch in normalized:
        code = ord(ch)
        if ch == '"':
            out.append('\\"')
        elif ch == "\\":
            out.append("\\\\")
        elif ch == "\b":
            out.append("\\b")
        elif ch == "\f":
            out.append("\\f")
        elif ch == "\n":
            out.append("\\n")
        elif ch == "\r":
            out.append("\\r")
        elif ch == "\t":
            out.append("\\t")
        elif code < 0x20:
            out.append(f"\\u{code:04x}")
        else:
            out.append(ch)
    out.append('"')
    return "".join(out)


def _write_canonical(value: Any, parts: list[str]) -> None:
    if value is None:
        parts.append("null")
    elif isinstance(value, bool):
        parts.append("true" if value else "false")
    elif isinstance(value, int):
        parts.append(str(value))
    elif isinstance(value, decimal.Decimal):
        parts.append(_normalize_decimal(value))
    elif isinstance(value, float):
        raise VerificationError("IEEE-754 floats are forbidden in canonical preimages")
    elif isinstance(value, str):
        parts.append(_escape_canonical_string(value))
    elif isinstance(value, list):
        parts.append("[")
        for idx, item in enumerate(value):
            if idx:
                parts.append(",")
            _write_canonical(item, parts)
        parts.append("]")
    elif isinstance(value, dict):
        parts.append("{")
        normalized_items: list[tuple[bytes, str, Any]] = []
        seen_keys: set[str] = set()
        for key, item in value.items():
            if not isinstance(key, str):
                raise VerificationError("JSON object keys must be strings")
            nfc_key = _nfc(key)
            if nfc_key in seen_keys:
                raise VerificationError(f"duplicate NFC key in object: {nfc_key!r}")
            seen_keys.add(nfc_key)
            normalized_items.append((nfc_key.encode("utf-8"), nfc_key, item))
        normalized_items.sort(key=lambda entry: entry[0])
        for idx, (_, nfc_key, item) in enumerate(normalized_items):
            if idx:
                parts.append(",")
            parts.append(_escape_canonical_string(nfc_key))
            parts.append(":")
            _write_canonical(item, parts)
        parts.append("}")
    else:
        raise VerificationError(f"unsupported canonical JSON value type: {type(value).__name__}")


def canonical_json_bytes(value: Any) -> bytes:
    """Encode value as Norn1 canonical JSON UTF-8 bytes."""
    parts: list[str] = []
    _write_canonical(value, parts)
    return "".join(parts).encode("utf-8")


def domain_hash_hex(domain: bytes, value: Any) -> str:
    """Compute SHA-256(domain || canonical_json_bytes(value)) as lowercase hex."""
    hasher = hashlib.sha256()
    hasher.update(domain)
    hasher.update(canonical_json_bytes(value))
    return hasher.hexdigest()


def validate_cell_id(value: Any, field_name: str = "cellId") -> str:
    """Validate canonical CellId rules, rejecting empty and all-zero fallback IDs."""
    if not isinstance(value, str):
        raise VerificationError(f"{field_name} must be a string")
    if not value:
        raise VerificationError(f"{field_name} must not be empty")
    raw = value.encode("utf-8")
    if len(raw) > MAX_CELL_ID_BYTES:
        raise VerificationError(f"{field_name} exceeds {MAX_CELL_ID_BYTES} bytes")
    allowed_sep = frozenset({".", "_", ":", "-"})
    if not (value[0].isascii() and (value[0].islower() or value[0].isdigit())):
        raise VerificationError(f"{field_name} has invalid leading character: {value!r}")
    if not (value[-1].isascii() and (value[-1].islower() or value[-1].isdigit())):
        raise VerificationError(f"{field_name} has invalid trailing character: {value!r}")
    alnum_chars: list[str] = []
    for ch in value:
        if not ch.isascii():
            raise VerificationError(f"{field_name} must be ASCII: {value!r}")
        if ch.islower() or ch.isdigit():
            alnum_chars.append(ch)
        elif ch not in allowed_sep:
            raise VerificationError(f"{field_name} contains disallowed character {ch!r}")
    if not alnum_chars or all(ch == "0" for ch in alnum_chars):
        raise VerificationError(f"{field_name} rejects all-zero fallback identifier: {value!r}")
    return value


def _require_exact_keys(
    obj: Any,
    expected: frozenset[str],
    context: str,
    optional: frozenset[str] = frozenset(),
) -> dict[str, Any]:
    if not isinstance(obj, dict):
        raise VerificationError(f"{context} must be a JSON object")
    keys = set(obj.keys())
    forbidden = keys & FORBIDDEN_LOGICAL_KEYS
    if forbidden:
        raise VerificationError(
            f"{context} contains forbidden storage/lineage keys: {sorted(forbidden)}"
        )
    missing = expected - keys
    if missing:
        raise VerificationError(f"{context} missing required keys: {sorted(missing)}")
    extra = keys - expected - optional
    if extra:
        raise VerificationError(f"{context} contains unknown keys: {sorted(extra)}")
    return obj


def _require_hex64(value: Any, context: str) -> str:
    if not isinstance(value, str) or len(value) != 64:
        raise VerificationError(f"{context} must be a 64-character lowercase hex digest")
    for ch in value:
        if ch not in "0123456789abcdef":
            raise VerificationError(f"{context} contains non-hex character {ch!r}")
    return value


def _require_non_empty_str(value: Any, context: str) -> str:
    if not isinstance(value, str) or not value:
        raise VerificationError(f"{context} must be a non-empty string")
    return _nfc(value)


def _require_utc_timestamp(value: Any, context: str) -> str:
    text = _require_non_empty_str(value, context)
    if not UTC_TIMESTAMP_RE.fullmatch(text):
        raise VerificationError(f"{context} must be a valid RFC 3339 UTC timestamp: {text!r}")
    base = text[:19]
    try:
        datetime.datetime.strptime(base, "%Y-%m-%dT%H:%M:%S")
    except ValueError as exc:
        raise VerificationError(
            f"{context} has invalid calendar/clock timestamp: {text!r}"
        ) from exc
    return text


def _require_opt_utc_timestamp(value: Any, context: str) -> str | None:
    if value is None:
        return None
    return _require_utc_timestamp(value, context)


def _require_opt_str(value: Any, context: str) -> str | None:
    if value is None:
        return None
    if not isinstance(value, str) or not value:
        raise VerificationError(f"{context} must be null or a non-empty string")
    return _nfc(value)


def _require_opt_hex64(value: Any, context: str) -> str | None:
    if value is None:
        return None
    return _require_hex64(value, context)


def _require_u64(value: Any, context: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value < 0 or value > MAX_U64:
        raise VerificationError(f"{context} must be an integer in 0..={MAX_U64}")
    return value


def _require_signature_verifier(signature_verifier: Any) -> SignatureVerifier:
    if signature_verifier is None or not callable(signature_verifier):
        raise VerificationError("signature_verifier callback is required (fail-closed)")
    return signature_verifier


def normalize_qualified_ref(ref: Any, recording_cell: str, context: str = "ref") -> dict[str, Any]:
    """Normalize QualifiedFactRef against recording_cell (with NFC), rejecting generation."""
    if not isinstance(ref, dict):
        raise VerificationError(f"{context} must be a JSON object")
    if "generation" in ref:
        raise VerificationError(f"{context} must not contain generation")
    _require_exact_keys(
        ref,
        frozenset({"objectType", "key"}),
        context,
        optional=frozenset({"ownerCell"}),
    )
    owner = ref.get("ownerCell")
    resolved_owner = (
        validate_cell_id(owner, f"{context}.ownerCell")
        if owner is not None
        else validate_cell_id(recording_cell, f"{context}.recordingCell")
    )
    return {
        "ownerCell": resolved_owner,
        "objectType": _require_non_empty_str(ref["objectType"], f"{context}.objectType"),
        "key": _require_non_empty_str(ref["key"], f"{context}.key"),
    }


def validate_normalized_ref(ref: Any, context: str = "normalizedRef") -> dict[str, Any]:
    """Validate a NormalizedFactRef requiring explicit non-empty ownerCell on the wire."""
    if not isinstance(ref, dict):
        raise VerificationError(f"{context} must be a JSON object")
    if "generation" in ref:
        raise VerificationError(f"{context} must not contain generation")
    obj = _require_exact_keys(ref, frozenset({"ownerCell", "objectType", "key"}), context)
    return {
        "ownerCell": validate_cell_id(obj["ownerCell"], f"{context}.ownerCell"),
        "objectType": _require_non_empty_str(obj["objectType"], f"{context}.objectType"),
        "key": _require_non_empty_str(obj["key"], f"{context}.key"),
    }


def fact_ref_hash(ref: dict[str, Any], recording_cell: str) -> str:
    """Compute canonical domain-separated hash of a QualifiedFactRef."""
    normalized = normalize_qualified_ref(ref, recording_cell)
    return domain_hash_hex(DOMAIN_QUALIFIED_FACT_REF, normalized)


def normalized_fact_ref_hash(ref: dict[str, Any]) -> str:
    """Compute canonical domain-separated hash of a NormalizedFactRef directly."""
    validated = validate_normalized_ref(ref)
    return domain_hash_hex(DOMAIN_QUALIFIED_FACT_REF, validated)


def definition_content_hash(kind: str, permanent_id: str, semantic_ir: dict[str, Any]) -> str:
    """Compute Unison-style file-layout- and display-alias-independent definition hash."""
    clean_kind = _require_non_empty_str(kind, "definition.kind")
    if clean_kind not in ARTIFACT_KINDS:
        raise VerificationError(f"definition.kind unknown artifact kind: {clean_kind!r}")
    clean_perm = _require_non_empty_str(permanent_id, "definition.permanentId")
    if clean_perm in FORBIDDEN_LOGICAL_KEYS:
        raise VerificationError(
            f"definition.permanentId forbids storage/lineage key {clean_perm!r}"
        )
    preimage = {
        "kind": clean_kind,
        "permanentId": clean_perm,
        "semanticIr": validate_runtime_value(semantic_ir, "definition.semanticIr"),
    }
    return domain_hash_hex(DOMAIN_DEFINITION_CONTENT, preimage)


def decision_input_digest_hex(decision_input: Any) -> str:
    """Compute canonical domain-separated digest of a commit's decisionInput."""
    validated = validate_runtime_value(decision_input, "decisionInput")
    return domain_hash_hex(DOMAIN_DECISION_INPUT, validated)


def compute_epoch_genesis_hash(header: dict[str, Any]) -> str:
    """Compute deterministic genesisHash from EpochHeaderPreimage."""
    fmt = _require_non_empty_str(header["format"], "epoch.header.format")
    if fmt not in KNOWN_EPOCH_FORMATS:
        raise VerificationError(f"unsupported epoch.header.format: {fmt!r}")
    preimage = {
        "epoch": _require_u64(header["epoch"], "epoch.header.epoch"),
        "format": fmt,
        "cellId": validate_cell_id(header["cellId"], "epoch.header.cellId"),
        "prevEpochChainRoot": _require_opt_hex64(
            header["prevEpochChainRoot"], "epoch.header.prevEpochChainRoot"
        ),
        "evaluatorPin": validate_evaluator_pin(header["evaluatorPin"], "epoch.header.evaluatorPin"),
        "openedAtUtc": _require_utc_timestamp(header["openedAtUtc"], "epoch.header.openedAtUtc"),
    }
    return domain_hash_hex(DOMAIN_EPOCH_HEADER, preimage)


def normalize_logical_effect(effect: Any, recording_cell: str) -> dict[str, Any]:
    """Validate, enforce single-writer ownership, NFC-normalize, and return LogicalEffectRecord."""
    obj = _require_exact_keys(effect, LOGICAL_EFFECT_KEYS, "logicalEffect")
    cell = validate_cell_id(recording_cell, "recordingCell")

    def require_local_owner(ref: dict[str, Any], context: str) -> dict[str, Any]:
        if ref["ownerCell"] != cell:
            raise VerificationError(
                f"{context} ownerCell {ref['ownerCell']!r} != recording cell {cell!r} "
                f"(single-writer exclusivity)"
            )
        return ref

    def require_list(name: str) -> list[Any]:
        items = obj[name]
        if not isinstance(items, list):
            raise VerificationError(f"logicalEffect.{name} must be an array")
        return items

    facts: list[dict[str, Any]] = []
    for idx, item in enumerate(require_list("facts")):
        entry = _require_exact_keys(item, FACT_MUTATION_KEYS, f"facts[{idx}]")
        op = entry["op"]
        prop = _require_opt_str(entry["property"], f"facts[{idx}].property")
        if prop is not None and prop in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(f"facts[{idx}].property forbids storage/lineage key {prop!r}")
        val = (
            validate_runtime_value(entry["value"], f"facts[{idx}].value")
            if entry["value"] is not None
            else None
        )
        vals = (
            validate_runtime_value(entry["values"], f"facts[{idx}].values")
            if entry["values"] is not None
            else None
        )
        lifecycle = _require_opt_str(entry["lifecycle"], f"facts[{idx}].lifecycle")
        if lifecycle is not None and lifecycle in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(
                f"facts[{idx}].lifecycle forbids storage/lineage key {lifecycle!r}"
            )
        transition = _require_opt_str(entry["transition"], f"facts[{idx}].transition")
        if op == "create":
            if not isinstance(vals, dict):
                raise VerificationError(f"facts[{idx}] create requires object values")
            if prop is not None or val is not None or lifecycle is not None or transition is not None:
                raise VerificationError(
                    f"facts[{idx}] create forbids property/value/lifecycle/transition"
                )
        elif op == "set":
            if prop is None or val is None:
                raise VerificationError(f"facts[{idx}] set requires property and non-null value")
            if vals is not None or lifecycle is not None or transition is not None:
                raise VerificationError(f"facts[{idx}] set forbids values/lifecycle/transition")
        elif op == "delete":
            if any(x is not None for x in (prop, val, vals, lifecycle, transition)):
                raise VerificationError(f"facts[{idx}] delete forbids payload fields")
        elif op == "transition":
            if lifecycle is None or transition is None:
                raise VerificationError(f"facts[{idx}] transition requires lifecycle and transition")
            if prop is not None or val is not None or vals is not None:
                raise VerificationError(f"facts[{idx}] transition forbids property/value/values")
        else:
            raise VerificationError(f"facts[{idx}].op invalid: {op!r}")
        target = require_local_owner(
            normalize_qualified_ref(entry["target"], cell, f"facts[{idx}].target"),
            f"facts[{idx}].target",
        )
        facts.append(
            {
                "op": op,
                "target": target,
                "property": prop,
                "value": val,
                "values": vals,
                "lifecycle": lifecycle,
                "transition": transition,
            }
        )

    links: list[dict[str, Any]] = []
    for idx, item in enumerate(require_list("links")):
        entry = _require_exact_keys(item, LINK_MUTATION_KEYS, f"links[{idx}]")
        op = entry["op"]
        if op not in {"create", "delete"}:
            raise VerificationError(f"links[{idx}].op invalid: {op!r}")
        src = require_local_owner(
            normalize_qualified_ref(entry["from"], cell, f"links[{idx}].from"),
            f"links[{idx}].from",
        )
        dst = normalize_qualified_ref(entry["to"], cell, f"links[{idx}].to")
        links.append(
            {
                "op": op,
                "linkId": _require_non_empty_str(entry["linkId"], f"links[{idx}].linkId"),
                "from": src,
                "to": dst,
            }
        )

    markings: list[dict[str, Any]] = []
    for idx, item in enumerate(require_list("markings")):
        entry = _require_exact_keys(item, MARKING_ASSIGNMENT_KEYS, f"markings[{idx}]")
        op = entry["op"]
        if op not in {"apply", "revoke"}:
            raise VerificationError(f"markings[{idx}].op invalid: {op!r}")
        target = require_local_owner(
            normalize_qualified_ref(entry["target"], cell, f"markings[{idx}].target"),
            f"markings[{idx}].target",
        )
        prop = _require_opt_str(entry["property"], f"markings[{idx}].property")
        if prop is not None and prop in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(
                f"markings[{idx}].property forbids storage/lineage key {prop!r}"
            )
        markings.append(
            {
                "op": op,
                "target": target,
                "property": prop,
                "markingId": _require_non_empty_str(
                    entry["markingId"], f"markings[{idx}].markingId"
                ),
            }
        )

    consumed_claims: list[dict[str, Any]] = []
    for idx, item in enumerate(require_list("consumedClaims")):
        entry = _require_exact_keys(item, CONSUMED_CLAIM_KEYS, f"consumedClaims[{idx}]")
        target = require_local_owner(
            normalize_qualified_ref(entry["target"], cell, f"consumedClaims[{idx}].target"),
            f"consumedClaims[{idx}].target",
        )
        consumed_claims.append(
            {
                "target": target,
                "claimId": _require_non_empty_str(
                    entry["claimId"], f"consumedClaims[{idx}].claimId"
                ),
                "mode": _require_non_empty_str(entry["mode"], f"consumedClaims[{idx}].mode"),
            }
        )

    quantity_deltas: list[dict[str, Any]] = []
    for idx, item in enumerate(require_list("quantityDeltas")):
        entry = _require_exact_keys(item, QUANTITY_DELTA_KEYS, f"quantityDeltas[{idx}]")
        delta_val = validate_norn_decimal(entry["delta"], f"quantityDeltas[{idx}].delta")
        target = require_local_owner(
            normalize_qualified_ref(entry["target"], cell, f"quantityDeltas[{idx}].target"),
            f"quantityDeltas[{idx}].target",
        )
        prop = _require_non_empty_str(entry["property"], f"quantityDeltas[{idx}].property")
        if prop in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(
                f"quantityDeltas[{idx}].property forbids storage/lineage key {prop!r}"
            )
        quantity_deltas.append(
            {
                "target": target,
                "poolId": _require_non_empty_str(entry["poolId"], f"quantityDeltas[{idx}].poolId"),
                "property": prop,
                "delta": delta_val,
                "unit": _require_opt_str(entry["unit"], f"quantityDeltas[{idx}].unit"),
            }
        )

    timers: list[dict[str, Any]] = []
    for idx, item in enumerate(require_list("timers")):
        entry = _require_exact_keys(item, TIMER_EFFECT_KEYS, f"timers[{idx}]")
        op = entry["op"]
        if op not in {"schedule", "cancel", "fire"}:
            raise VerificationError(f"timers[{idx}].op invalid: {op!r}")
        due_at = _require_opt_utc_timestamp(entry["dueAtUtc"], f"timers[{idx}].dueAtUtc")
        if op == "schedule" and due_at is None:
            raise VerificationError(f"timers[{idx}] schedule requires dueAtUtc")
        target = require_local_owner(
            normalize_qualified_ref(entry["target"], cell, f"timers[{idx}].target"),
            f"timers[{idx}].target",
        )
        timers.append(
            {
                "op": op,
                "timerId": _require_non_empty_str(entry["timerId"], f"timers[{idx}].timerId"),
                "target": target,
                "dueAtUtc": due_at,
                "actionId": _require_non_empty_str(entry["actionId"], f"timers[{idx}].actionId"),
            }
        )

    outbox_intents: list[dict[str, Any]] = []
    for idx, item in enumerate(require_list("outboxIntents")):
        entry = _require_exact_keys(item, OUTBOX_INTENT_KEYS, f"outboxIntents[{idx}]")
        target = require_local_owner(
            normalize_qualified_ref(entry["target"], cell, f"outboxIntents[{idx}].target"),
            f"outboxIntents[{idx}].target",
        )
        intent_id = _require_non_empty_str(entry["intentId"], f"outboxIntents[{idx}].intentId")
        if intent_id in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(
                f"outboxIntents[{idx}].intentId forbids storage/lineage key {intent_id!r}"
            )
        outbox_intents.append(
            {
                "intentId": intent_id,
                "target": target,
                "connectorId": _require_non_empty_str(
                    entry["connectorId"], f"outboxIntents[{idx}].connectorId"
                ),
                "payloadDigest": _require_hex64(
                    entry["payloadDigest"], f"outboxIntents[{idx}].payloadDigest"
                ),
            }
        )

    definitions: list[dict[str, Any]] = []
    for idx, item in enumerate(require_list("definitions")):
        entry = _require_exact_keys(item, DEFINITION_VERSION_KEYS, f"definitions[{idx}]")
        permanent_id = _require_non_empty_str(
            entry["permanentId"], f"definitions[{idx}].permanentId"
        )
        if permanent_id in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(
                f"definitions[{idx}].permanentId forbids storage/lineage key {permanent_id!r}"
            )
        kind = _require_non_empty_str(entry["kind"], f"definitions[{idx}].kind")
        if kind not in ARTIFACT_KINDS:
            raise VerificationError(
                f"definitions[{idx}].kind unknown artifact kind: {kind!r}"
            )
        definitions.append(
            {
                "permanentId": permanent_id,
                "kind": kind,
                "version": _require_non_empty_str(entry["version"], f"definitions[{idx}].version"),
                "definitionContentHash": _require_hex64(
                    entry["definitionContentHash"], f"definitions[{idx}].definitionContentHash"
                ),
                "modelHash": _require_hex64(
                    entry["modelHash"], f"definitions[{idx}].modelHash"
                ),
            }
        )

    receipts: list[dict[str, Any]] = []
    seen_receipt_refs: set[str] = set()
    for idx, item in enumerate(require_list("receipts")):
        entry = _require_exact_keys(item, RECEIPT_REF_KEYS, f"receipts[{idx}]")
        rid = _require_non_empty_str(entry["receiptId"], f"receipts[{idx}].receiptId")
        if rid in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(
                f"receipts[{idx}].receiptId forbids storage/lineage key {rid!r}"
            )
        if rid in seen_receipt_refs:
            raise VerificationError(f"duplicate receiptId in effect.receipts: {rid!r}")
        seen_receipt_refs.add(rid)
        receipts.append(
            {
                "receiptId": rid,
                "receiptDigest": _require_hex64(
                    entry["receiptDigest"], f"receipts[{idx}].receiptDigest"
                ),
                "actionId": _require_non_empty_str(entry["actionId"], f"receipts[{idx}].actionId"),
            }
        )

    return {
        "facts": facts,
        "links": links,
        "markings": markings,
        "consumedClaims": consumed_claims,
        "quantityDeltas": quantity_deltas,
        "timers": timers,
        "outboxIntents": outbox_intents,
        "definitions": definitions,
        "receipts": receipts,
    }


def effect_digest_hex(effect: dict[str, Any], recording_cell: str) -> str:
    """Compute canonical domain-separated digest of LogicalEffectRecord."""
    normalized = normalize_logical_effect(effect, recording_cell)
    return domain_hash_hex(DOMAIN_LOGICAL_EFFECT, normalized)


def empty_logical_state() -> dict[str, Any]:
    """Return initial empty LogicalStateSnapshot matching Rust LogicalStateSnapshot::empty."""
    return {
        "facts": [],
        "links": [],
        "markings": [],
        "consumedClaims": [],
        "quantities": [],
        "timers": [],
        "outboxIntents": {},
        "definitions": {},
        "receipts": {},
    }


def _nfc_ref(ref: dict[str, Any]) -> dict[str, Any]:
    return {
        "ownerCell": ref["ownerCell"],
        "objectType": _nfc(ref["objectType"]),
        "key": _nfc(ref["key"]),
    }


def _ref_tuple(ref: dict[str, Any]) -> tuple[str, str, str]:
    return (ref["ownerCell"], _nfc(ref["objectType"]), _nfc(ref["key"]))


def _opt_str_key(val: str | None) -> tuple[int, str]:
    return (0, "") if val is None else (1, _nfc(val))


def find_fact_in_state(
    state: dict[str, Any], owner_cell: str, object_type: str, key: str
) -> dict[str, Any] | None:
    """Lookup a fact's values in a LogicalStateSnapshot by NFC NormalizedFactRef tuple."""
    target = (owner_cell, _nfc(object_type), _nfc(key))
    for entry in state["facts"]:
        if _ref_tuple(entry["target"]) == target:
            return entry["values"]
    return None


def extract_object_state_bundle(
    state: dict[str, Any],
    owner_cell: str,
    object_type: str,
    key: str,
    remap_owner_to: str | None = None,
) -> dict[str, Any]:
    """Extract ALL state entries for one object (facts, markings, quantities, claims, timers, links)."""
    target_tuple = (owner_cell, _nfc(object_type), _nfc(key))
    out_owner = remap_owner_to if remap_owner_to is not None else owner_cell

    def remap_ref(ref: dict[str, Any]) -> dict[str, Any]:
        clean = _nfc_ref(ref)
        if _ref_tuple(clean) == target_tuple:
            return {
                "ownerCell": out_owner,
                "objectType": clean["objectType"],
                "key": clean["key"],
            }
        return clean

    fact_values = find_fact_in_state(state, owner_cell, object_type, key)
    markings = [
        {"property": e["property"], "markingId": _nfc(e["markingId"])}
        for e in state["markings"]
        if _ref_tuple(e["target"]) == target_tuple
    ]
    markings.sort(key=lambda m: (_opt_str_key(m["property"]), m["markingId"]))

    quantities = [
        {
            "poolId": _nfc(e["poolId"]),
            "property": _nfc(e["property"]),
            "unit": _nfc(e["unit"]) if e["unit"] is not None else None,
            "amount": validate_norn_decimal(e["amount"], "bundle.quantity"),
        }
        for e in state["quantities"]
        if _ref_tuple(e["target"]) == target_tuple
    ]
    quantities.sort(key=lambda q: (q["poolId"], q["property"], _opt_str_key(q["unit"])))

    consumed_claims = [
        {"claimId": _nfc(e["claimId"]), "mode": _nfc(e["mode"])}
        for e in state["consumedClaims"]
        if _ref_tuple(e["target"]) == target_tuple
    ]
    consumed_claims.sort(key=lambda c: c["claimId"])

    timers = [
        {
            "timerId": _nfc(e["timerId"]),
            "dueAtUtc": e["dueAtUtc"],
            "actionId": _nfc(e["actionId"]),
        }
        for e in state["timers"]
        if _ref_tuple(e["target"]) == target_tuple
    ]
    timers.sort(key=lambda t: t["timerId"])

    outgoing_links = [
        {"linkId": _nfc(e["linkId"]), "from": remap_ref(e["from"]), "to": remap_ref(e["to"])}
        for e in state["links"]
        if _ref_tuple(e["from"]) == target_tuple
    ]
    outgoing_links.sort(key=lambda l: (l["linkId"], _ref_tuple(l["from"]), _ref_tuple(l["to"])))

    return {
        "fact": fact_values,
        "markings": markings,
        "quantities": quantities,
        "consumedClaims": consumed_claims,
        "timers": timers,
        "outgoingLinks": outgoing_links,
    }


def apply_normalized_effect(state: dict[str, Any], normalized: dict[str, Any]) -> dict[str, Any]:
    """Apply a normalized LogicalEffectRecord to NFC tuple-keyed LogicalStateSnapshot."""
    facts_map: dict[tuple[str, str, str], tuple[dict[str, Any], dict[str, Any]]] = {}
    for e in state["facts"]:
        ref = _nfc_ref(e["target"])
        facts_map[_ref_tuple(ref)] = (
            ref,
            validate_runtime_value(copy.deepcopy(e["values"]), "state.facts.values"),
        )

    links_map: dict[tuple[str, tuple[str, str, str], tuple[str, str, str]], dict[str, Any]] = {}
    for e in state["links"]:
        lid = _nfc(e["linkId"])
        src = _nfc_ref(e["from"])
        dst = _nfc_ref(e["to"])
        links_map[(lid, _ref_tuple(src), _ref_tuple(dst))] = {
            "linkId": lid,
            "from": src,
            "to": dst,
        }

    markings_map: dict[tuple[tuple[str, str, str], tuple[int, str], str], dict[str, Any]] = {}
    for e in state["markings"]:
        ref = _nfc_ref(e["target"])
        prop = _nfc(e["property"]) if e["property"] is not None else None
        if prop is not None and prop in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(
                f"state.markings.property forbids storage/lineage key {prop!r}"
            )
        mid = _nfc(e["markingId"])
        markings_map[(_ref_tuple(ref), _opt_str_key(prop), mid)] = {
            "target": ref,
            "property": prop,
            "markingId": mid,
        }

    claims_map: dict[tuple[tuple[str, str, str], str], dict[str, Any]] = {}
    for e in state["consumedClaims"]:
        ref = _nfc_ref(e["target"])
        cid = _nfc(e["claimId"])
        claims_map[(_ref_tuple(ref), cid)] = {
            "target": ref,
            "claimId": cid,
            "mode": _nfc(e["mode"]),
        }

    quantities_map: dict[
        tuple[tuple[str, str, str], str, str, tuple[int, str]], dict[str, Any]
    ] = {}
    for e in state["quantities"]:
        ref = _nfc_ref(e["target"])
        pid = _nfc(e["poolId"])
        prop = _nfc(e["property"])
        if prop in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(
                f"state.quantities.property forbids storage/lineage key {prop!r}"
            )
        unit = _nfc(e["unit"]) if e["unit"] is not None else None
        quantities_map[(_ref_tuple(ref), pid, prop, _opt_str_key(unit))] = {
            "target": ref,
            "poolId": pid,
            "property": prop,
            "unit": unit,
            "amount": validate_norn_decimal(e["amount"], "state.quantities.amount"),
        }

    timers_map: dict[tuple[tuple[str, str, str], str], dict[str, Any]] = {}
    for e in state["timers"]:
        ref = _nfc_ref(e["target"])
        tid = _nfc(e["timerId"])
        due_at = _require_opt_utc_timestamp(e["dueAtUtc"], "state.timers.dueAtUtc")
        timers_map[(_ref_tuple(ref), tid)] = {
            "target": ref,
            "timerId": tid,
            "dueAtUtc": due_at,
            "actionId": _nfc(e["actionId"]),
        }

    outbox_intents: dict[str, dict[str, Any]] = {}
    for k, v in state["outboxIntents"].items():
        clean_k = _nfc(k)
        if clean_k in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(
                f"state.outboxIntents key forbids storage/lineage key {clean_k!r}"
            )
        outbox_intents[clean_k] = {
            "target": _nfc_ref(v["target"]),
            "connectorId": _nfc(v["connectorId"]),
            "payloadDigest": v["payloadDigest"],
        }
    definitions: dict[str, dict[str, Any]] = {}
    for k, v in state["definitions"].items():
        clean_k = _nfc(k)
        if clean_k in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(
                f"state.definitions key forbids storage/lineage key {clean_k!r}"
            )
        clean_kind = _nfc(v["kind"])
        if clean_kind not in ARTIFACT_KINDS:
            raise VerificationError(
                f"state.definitions[{clean_k!r}].kind unknown artifact kind: {clean_kind!r}"
            )
        definitions[clean_k] = {
            "kind": clean_kind,
            "version": _nfc(v["version"]),
            "definitionContentHash": v["definitionContentHash"],
            "modelHash": v["modelHash"],
        }
    receipts: dict[str, dict[str, Any]] = {}
    for k, v in state["receipts"].items():
        clean_k = _nfc(k)
        if clean_k in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(
                f"state.receipts key forbids storage/lineage key {clean_k!r}"
            )
        receipts[clean_k] = {
            "receiptDigest": v["receiptDigest"],
            "actionId": _nfc(v["actionId"]),
        }

    for fact in normalized["facts"]:
        ref = _nfc_ref(fact["target"])
        fk = _ref_tuple(ref)
        op = fact["op"]
        if op == "create":
            facts_map[fk] = (ref, validate_runtime_value(copy.deepcopy(fact["values"]), "fact.values"))
        elif op == "set":
            prop = _nfc(fact["property"])
            if prop in FORBIDDEN_LOGICAL_KEYS:
                raise VerificationError(f"set forbids storage/lineage property {prop!r}")
            target_obj, vals = facts_map.get(fk, (ref, {}))
            vals[prop] = validate_runtime_value(copy.deepcopy(fact["value"]), "fact.value")
            facts_map[fk] = (target_obj, vals)
        elif op == "delete":
            facts_map.pop(fk, None)
        elif op == "transition":
            lc = _nfc(fact["lifecycle"])
            if lc in FORBIDDEN_LOGICAL_KEYS:
                raise VerificationError(f"transition forbids storage/lineage lifecycle {lc!r}")
            target_obj, vals = facts_map.get(fk, (ref, {}))
            vals[lc] = _nfc(fact["transition"])
            facts_map[fk] = (target_obj, vals)

    for link in normalized["links"]:
        lid = _nfc(link["linkId"])
        src = _nfc_ref(link["from"])
        dst = _nfc_ref(link["to"])
        lk = (lid, _ref_tuple(src), _ref_tuple(dst))
        if link["op"] == "create":
            links_map[lk] = {"linkId": lid, "from": src, "to": dst}
        else:
            links_map.pop(lk, None)

    for mark in normalized["markings"]:
        ref = _nfc_ref(mark["target"])
        prop = _nfc(mark["property"]) if mark["property"] is not None else None
        if prop is not None and prop in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(f"marking forbids storage/lineage property {prop!r}")
        mid = _nfc(mark["markingId"])
        mk = (_ref_tuple(ref), _opt_str_key(prop), mid)
        if mark["op"] == "apply":
            markings_map[mk] = {"target": ref, "property": prop, "markingId": mid}
        else:
            markings_map.pop(mk, None)

    for claim in normalized["consumedClaims"]:
        ref = _nfc_ref(claim["target"])
        cid = _nfc(claim["claimId"])
        claims_map[(_ref_tuple(ref), cid)] = {
            "target": ref,
            "claimId": cid,
            "mode": _nfc(claim["mode"]),
        }

    for qty in normalized["quantityDeltas"]:
        ref = _nfc_ref(qty["target"])
        pid = _nfc(qty["poolId"])
        prop = _nfc(qty["property"])
        if prop in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(f"quantityDelta forbids storage/lineage property {prop!r}")
        unit = _nfc(qty["unit"]) if qty["unit"] is not None else None
        qk = (_ref_tuple(ref), pid, prop, _opt_str_key(unit))
        existing_entry = quantities_map.get(qk)
        existing_amount = (
            existing_entry["amount"] if existing_entry is not None else decimal.Decimal(0)
        )
        delta = validate_norn_decimal(qty["delta"], f"quantityDelta[{prop}]")
        updated = exact_decimal_add(existing_amount, delta, f"quantities[{prop}]")
        quantities_map[qk] = {
            "target": ref,
            "poolId": pid,
            "property": prop,
            "unit": unit,
            "amount": updated,
        }

    for timer in normalized["timers"]:
        ref = _nfc_ref(timer["target"])
        tid = _nfc(timer["timerId"])
        tk = (_ref_tuple(ref), tid)
        if timer["op"] == "schedule":
            timers_map[tk] = {
                "target": ref,
                "timerId": tid,
                "dueAtUtc": timer["dueAtUtc"],
                "actionId": _nfc(timer["actionId"]),
            }
        else:
            timers_map.pop(tk, None)

    for outbox in normalized["outboxIntents"]:
        intent_id = _nfc(outbox["intentId"])
        if intent_id in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(f"outbox forbids storage/lineage intentId {intent_id!r}")
        outbox_intents[intent_id] = {
            "target": _nfc_ref(outbox["target"]),
            "connectorId": _nfc(outbox["connectorId"]),
            "payloadDigest": outbox["payloadDigest"],
        }

    for defn in normalized["definitions"]:
        permanent_id = _nfc(defn["permanentId"])
        if permanent_id in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(
                f"definition forbids storage/lineage permanentId {permanent_id!r}"
            )
        kind = _nfc(defn["kind"])
        if kind not in ARTIFACT_KINDS:
            raise VerificationError(f"definition unknown artifact kind: {kind!r}")
        definitions[permanent_id] = {
            "kind": kind,
            "version": _nfc(defn["version"]),
            "definitionContentHash": defn["definitionContentHash"],
            "modelHash": defn["modelHash"],
        }

    for rcpt in normalized["receipts"]:
        rid = _nfc(rcpt["receiptId"])
        if rid in FORBIDDEN_LOGICAL_KEYS:
            raise VerificationError(f"receipt forbids storage/lineage receiptId {rid!r}")
        receipts[rid] = {
            "receiptDigest": rcpt["receiptDigest"],
            "actionId": _nfc(rcpt["actionId"]),
        }

    return {
        "facts": [
            {"target": target, "values": values}
            for _, (target, values) in sorted(facts_map.items(), key=lambda kv: kv[0])
        ],
        "links": [v for _, v in sorted(links_map.items(), key=lambda kv: kv[0])],
        "markings": [v for _, v in sorted(markings_map.items(), key=lambda kv: kv[0])],
        "consumedClaims": [v for _, v in sorted(claims_map.items(), key=lambda kv: kv[0])],
        "quantities": [v for _, v in sorted(quantities_map.items(), key=lambda kv: kv[0])],
        "timers": [v for _, v in sorted(timers_map.items(), key=lambda kv: kv[0])],
        "outboxIntents": outbox_intents,
        "definitions": definitions,
        "receipts": receipts,
    }


def compute_state_root(state: dict[str, Any]) -> str:
    """Compute canonical domain-separated LogicalStateSnapshot root."""
    return domain_hash_hex(DOMAIN_STATE_ROOT, state)


def validate_and_hash_commit_envelope(envelope: Any) -> str:
    """Validate CommitEnvelope for v14, v15, or v16 and return its commit hash."""
    if not isinstance(envelope, dict):
        raise VerificationError("commit envelope must be an object")
    fmt = envelope.get("format")
    if fmt == FORMAT_V14:
        obj = _require_exact_keys(envelope, COMMIT_V14_KEYS, "commitEnvelope(v14)")
        validate_cell_id(obj["cellId"], "commitEnvelope.cellId")
        _require_u64(obj["epoch"], "commitEnvelope.epoch")
        _require_u64(obj["commitSeq"], "commitEnvelope.commitSeq")
        _require_hex64(obj["prevCommitHash"], "commitEnvelope.prevCommitHash")
        _require_hex64(obj["modelHash"], "commitEnvelope.modelHash")
        _require_hex64(obj["effectDigest"], "commitEnvelope.effectDigest")
        _require_hex64(obj["stateRoot"], "commitEnvelope.stateRoot")
        _require_opt_hex64(obj["decisionInputDigest"], "commitEnvelope.decisionInputDigest")
        _require_utc_timestamp(obj["recordedAtUtc"], "commitEnvelope.recordedAtUtc")
        return domain_hash_hex(DOMAIN_LEGACY_COMMIT_V14, obj)

    if fmt in {FORMAT_V15, FORMAT_V16}:
        obj = _require_exact_keys(envelope, COMMIT_V15_KEYS, f"commitEnvelope({fmt})")
        validate_cell_id(obj["cellId"], "commitEnvelope.cellId")
        _require_u64(obj["epoch"], "commitEnvelope.epoch")
        _require_u64(obj["generation"], "commitEnvelope.generation")
        _require_u64(obj["commitSeq"], "commitEnvelope.commitSeq")
        _require_hex64(obj["prevCommitHash"], "commitEnvelope.prevCommitHash")
        _require_hex64(obj["modelHash"], "commitEnvelope.modelHash")
        _require_hex64(obj["effectDigest"], "commitEnvelope.effectDigest")
        _require_hex64(obj["stateRoot"], "commitEnvelope.stateRoot")
        _require_opt_hex64(obj["receiptDigest"], "commitEnvelope.receiptDigest")
        _require_opt_hex64(obj["migrationDigest"], "commitEnvelope.migrationDigest")
        _require_opt_str(obj["changeId"], "commitEnvelope.changeId")
        _require_opt_hex64(obj["intentDigest"], "commitEnvelope.intentDigest")
        _require_opt_hex64(obj["authorityDigest"], "commitEnvelope.authorityDigest")
        _require_opt_hex64(obj["traceDigest"], "commitEnvelope.traceDigest")
        _require_opt_hex64(obj["decisionInputDigest"], "commitEnvelope.decisionInputDigest")
        _require_utc_timestamp(obj["recordedAtUtc"], "commitEnvelope.recordedAtUtc")
        domain = DOMAIN_COMMIT_ENVELOPE_V2 if fmt == FORMAT_V15 else DOMAIN_COMMIT_ENVELOPE_V16
        return domain_hash_hex(domain, obj)

    raise VerificationError(f"unsupported commit envelope format: {fmt!r}")


def receipt_core_digest_hex(receipt_core: Any) -> str:
    """Validate NormalizedReceiptCore fields and compute DOMAIN_RECEIPT_V2 core digest."""
    obj = _require_exact_keys(
        receipt_core,
        RECEIPT_CORE_KEYS,
        "receiptCore",
        optional=frozenset({"commitHash"}),
    )
    fmt = obj["format"]
    if fmt not in {FORMAT_V15, FORMAT_V16}:
        raise VerificationError(f"unsupported receipt format: {fmt!r}")
    cell = validate_cell_id(obj["cellId"], "receiptCore.cellId")
    rid = _require_non_empty_str(obj["receiptId"], "receiptCore.receiptId")
    if rid in FORBIDDEN_LOGICAL_KEYS:
        raise VerificationError(f"receiptCore.receiptId forbids storage/lineage key {rid!r}")
    _require_u64(obj["epoch"], "receiptCore.epoch")
    _require_u64(obj["generation"], "receiptCore.generation")
    _require_u64(obj["commitSeq"], "receiptCore.commitSeq")
    _require_non_empty_str(obj["actionId"], "receiptCore.actionId")
    _require_hex64(obj["modelHash"], "receiptCore.modelHash")
    _require_hex64(obj["effectDigest"], "receiptCore.effectDigest")
    _require_opt_str(obj["changeId"], "receiptCore.changeId")
    _require_opt_hex64(obj["intentDigest"], "receiptCore.intentDigest")
    _require_opt_hex64(obj["authorityDigest"], "receiptCore.authorityDigest")
    _require_opt_hex64(obj["traceDigest"], "receiptCore.traceDigest")
    _require_utc_timestamp(obj["recordedAtUtc"], "receiptCore.recordedAtUtc")
    core = {k: obj[k] for k in RECEIPT_CORE_KEYS}
    core["subject"] = normalize_qualified_ref(obj["subject"], cell, "receiptCore.subject")
    return domain_hash_hex(DOMAIN_RECEIPT_V2, core)


def validate_and_hash_receipt(receipt: Any) -> tuple[str, str]:
    """Validate ReceiptEnvelopeV2 and return (coreDigest, fullReceiptHash)."""
    obj = _require_exact_keys(receipt, RECEIPT_V15_KEYS, "receiptEnvelope")
    _require_hex64(obj["commitHash"], "receiptEnvelope.commitHash")
    core_digest = receipt_core_digest_hex(obj)
    cell = obj["cellId"]
    normalized = dict(obj)
    normalized["subject"] = normalize_qualified_ref(
        obj["subject"], cell, "receiptEnvelope.subject"
    )
    full_hash = domain_hash_hex(DOMAIN_RECEIPT_ENVELOPE_V2, normalized)
    return core_digest, full_hash


def validate_evaluator_pin(pin: Any, context: str = "evaluatorPin") -> dict[str, Any]:
    """Validate EvaluatorArtifactPin structure."""
    obj = _require_exact_keys(pin, EVALUATOR_PIN_KEYS, context)
    _require_hex64(obj["evaluatorSha256"], f"{context}.evaluatorSha256")
    _require_non_empty_str(obj["abiVersion"], f"{context}.abiVersion")
    _require_non_empty_str(obj["codecVersion"], f"{context}.codecVersion")
    _require_non_empty_str(obj["tzdbVersion"], f"{context}.tzdbVersion")
    _require_hex64(obj["modelHash"], f"{context}.modelHash")
    _require_hex64(obj["policyHash"], f"{context}.policyHash")
    return obj


def validate_and_hash_migration(migration: Any) -> str:
    """Validate MigrationRecord and its SemanticChangeOp list, returning commitment hex."""
    obj = _require_exact_keys(migration, MIGRATION_KEYS, "migrationRecord")
    if obj["format"] not in {FORMAT_V15, FORMAT_V16}:
        raise VerificationError(f"unsupported migration format: {obj['format']!r}")
    _require_non_empty_str(obj["migrationId"], "migration.migrationId")
    _require_opt_str(obj["changeId"], "migration.changeId")
    validate_cell_id(obj["cellId"], "migration.cellId")
    _require_u64(obj["epoch"], "migration.epoch")
    _require_hex64(obj["fromModelHash"], "migration.fromModelHash")
    _require_hex64(obj["toModelHash"], "migration.toModelHash")
    _require_hex64(obj["preStateRoot"], "migration.preStateRoot")
    _require_hex64(obj["postStateRoot"], "migration.postStateRoot")
    _require_utc_timestamp(obj["appliedAtUtc"], "migration.appliedAtUtc")
    ops = obj["operations"]
    if not isinstance(ops, list) or not ops:
        raise VerificationError("migration.operations must be a non-empty array")
    for idx, op_item in enumerate(ops):
        if not isinstance(op_item, dict):
            raise VerificationError(f"migration.operations[{idx}] must be an object")
        op_name = op_item.get("op")
        if op_name not in SEMANTIC_CHANGE_OP_SCHEMAS:
            raise VerificationError(f"migration.operations[{idx}].op unknown: {op_name!r}")
        expected_keys = SEMANTIC_CHANGE_OP_SCHEMAS[op_name]
        entry = _require_exact_keys(op_item, expected_keys, f"migration.operations[{idx}]")
        for key in expected_keys:
            if key == "defaultValue":
                if entry[key] is not None:
                    validate_runtime_value(
                        entry[key], f"migration.operations[{idx}].defaultValue"
                    )
                continue
            _require_non_empty_str(entry[key], f"migration.operations[{idx}].{key}")
    return domain_hash_hex(DOMAIN_MIGRATION, obj)


def make_hmac_signer(
    keys_by_id: dict[str, bytes], algorithm: str = "ed25519-test-hmac"
) -> Callable[[bytes, str], dict[str, str]]:
    """Create a deterministic stdlib signer callback for offline vector tests."""

    def sign(message: bytes, key_id: str) -> dict[str, str]:
        secret = keys_by_id[key_id]
        sig = hmac.new(secret, message, hashlib.sha256).hexdigest()
        return {"algorithm": algorithm, "keyId": key_id, "signatureHex": sig}

    return sign


def make_hmac_verifier(
    keys_by_id: dict[str, bytes], expected_algorithm: str = "ed25519-test-hmac"
) -> SignatureVerifier:
    """Create a strict pluggable stdlib signature verifier callback."""

    def verify(message: bytes, signature: dict[str, Any]) -> bool:
        sig = _require_exact_keys(signature, SIGNATURE_KEYS, "signature")
        if sig["algorithm"] != expected_algorithm:
            return False
        secret = keys_by_id.get(sig["keyId"])
        if secret is None:
            return False
        expected = hmac.new(secret, message, hashlib.sha256).hexdigest()
        return hmac.compare_digest(expected, sig["signatureHex"])

    return verify


def epoch_transition_preimage_digest(record: Any) -> tuple[dict[str, Any], str]:
    """Validate EpochTransitionRecord preimage fields and compute its domain digest."""
    obj = _require_exact_keys(
        record,
        EPOCH_TRANSITION_PREIMAGE_KEYS,
        "epochTransition",
        optional=frozenset({"signature"}),
    )
    validate_cell_id(obj["cellId"], "epochTransition.cellId")
    from_epoch = _require_u64(obj["fromEpoch"], "epochTransition.fromEpoch")
    to_epoch = _require_u64(obj["toEpoch"], "epochTransition.toEpoch")
    if to_epoch != from_epoch + 1:
        raise VerificationError(
            f"epochTransition must advance by 1 (got {from_epoch} -> {to_epoch})"
        )
    fmt = _require_non_empty_str(obj["format"], "epochTransition.format")
    if fmt not in KNOWN_V2_FORMATS:
        raise VerificationError(f"unsupported epochTransition format: {fmt!r}")
    old_fmt = _require_non_empty_str(obj["oldFormat"], "epochTransition.oldFormat")
    if old_fmt not in KNOWN_EPOCH_FORMATS:
        raise VerificationError(f"unsupported epochTransition oldFormat: {old_fmt!r}")
    new_fmt = _require_non_empty_str(obj["newFormat"], "epochTransition.newFormat")
    if new_fmt not in KNOWN_V2_FORMATS:
        raise VerificationError(f"unsupported epochTransition newFormat: {new_fmt!r}")
    _require_hex64(obj["oldChainRoot"], "epochTransition.oldChainRoot")
    _require_hex64(obj["newEpochGenesis"], "epochTransition.newEpochGenesis")
    logical_state_root = _require_hex64(
        obj["logicalStateRoot"], "epochTransition.logicalStateRoot"
    )
    checkpoint = _require_opt_hex64(
        obj["checkpointStateRoot"], "epochTransition.checkpointStateRoot"
    )
    if checkpoint is not None and checkpoint != logical_state_root:
        raise VerificationError(
            "epochTransition checkpointStateRoot must equal logicalStateRoot"
        )
    validate_evaluator_pin(obj["newEvaluatorPin"], "epochTransition.newEvaluatorPin")
    _require_utc_timestamp(obj["transitionedAtUtc"], "epochTransition.transitionedAtUtc")
    preimage = {k: obj[k] for k in EPOCH_TRANSITION_PREIMAGE_KEYS}
    commitment = domain_hash_hex(DOMAIN_EPOCH_TRANSITION, preimage)
    return preimage, commitment


def validate_epoch_transition(
    record: Any,
    signature_verifier: SignatureVerifier,
) -> tuple[dict[str, Any], str]:
    """Fail-closed validation of EpochTransitionRecord and its mandatory signature."""
    verifier = _require_signature_verifier(signature_verifier)
    preimage, commitment = epoch_transition_preimage_digest(record)
    signature = record.get("signature")
    if signature is None:
        raise VerificationError("epochTransition missing required signature")
    _require_exact_keys(signature, SIGNATURE_KEYS, "epochTransition.signature")
    if not verifier(bytes.fromhex(commitment), signature):
        raise VerificationError("epochTransition signature verification failed")
    return preimage, commitment


def split_forwarding_preimage_digest(record: Any) -> tuple[dict[str, Any], str]:
    """Validate SplitForwardingRecord preimage (with explicit ownerCell) and compute digest."""
    obj = _require_exact_keys(
        record,
        SPLIT_FORWARD_PREIMAGE_KEYS,
        "splitForwarding",
        optional=frozenset({"signature"}),
    )
    if obj["format"] not in {FORMAT_V15, FORMAT_V16}:
        raise VerificationError(f"unsupported splitForwarding format: {obj['format']!r}")
    _require_non_empty_str(obj["splitId"], "splitForwarding.splitId")
    _require_u64(obj["epoch"], "splitForwarding.epoch")
    from_cell = validate_cell_id(obj["fromCell"], "splitForwarding.fromCell")
    to_cell = validate_cell_id(obj["toCell"], "splitForwarding.toCell")
    if from_cell == to_cell:
        raise VerificationError("splitForwarding fromCell and toCell must differ")
    object_type = _require_non_empty_str(obj["objectType"], "splitForwarding.objectType")
    key = _require_non_empty_str(obj["key"], "splitForwarding.key")
    _require_u64(obj["cutoverCommitSeq"], "splitForwarding.cutoverCommitSeq")
    _require_hex64(obj["cutoverCommitHash"], "splitForwarding.cutoverCommitHash")
    origin_ref = validate_normalized_ref(
        obj["preservedOriginRef"], "splitForwarding.preservedOriginRef"
    )
    if (
        origin_ref["ownerCell"] != from_cell
        or origin_ref["objectType"] != object_type
        or origin_ref["key"] != key
    ):
        raise VerificationError("splitForwarding preservedOriginRef disagrees with split target")
    _require_utc_timestamp(obj["forwardedAtUtc"], "splitForwarding.forwardedAtUtc")
    preimage = {k: obj[k] for k in SPLIT_FORWARD_PREIMAGE_KEYS}
    commitment = domain_hash_hex(DOMAIN_SPLIT_FORWARD, preimage)
    return preimage, commitment


def validate_split_forwarding(
    record: Any,
    signature_verifier: SignatureVerifier,
) -> tuple[dict[str, Any], str]:
    """Fail-closed validation of SplitForwardingRecord and its mandatory signature."""
    verifier = _require_signature_verifier(signature_verifier)
    preimage, commitment = split_forwarding_preimage_digest(record)
    signature = record.get("signature")
    if signature is None:
        raise VerificationError("splitForwarding missing required signature")
    _require_exact_keys(signature, SIGNATURE_KEYS, "splitForwarding.signature")
    if not verifier(bytes.fromhex(commitment), signature):
        raise VerificationError("splitForwarding signature verification failed")
    return preimage, commitment


def resolve_fact_owner(
    ref: dict[str, Any],
    recording_cell: str,
    split_records: list[dict[str, Any]],
) -> str:
    """Resolve current owner CellId of a QualifiedFactRef through split forwarding records."""
    current = normalize_qualified_ref(ref, recording_cell)
    visited: set[str] = {current["ownerCell"]}
    while True:
        advanced = False
        for record in split_records:
            origin = validate_normalized_ref(
                record["preservedOriginRef"], "splitForwarding.preservedOriginRef"
            )
            if (
                origin["ownerCell"] == current["ownerCell"]
                and origin["objectType"] == current["objectType"]
                and origin["key"] == current["key"]
            ):
                next_cell = record["toCell"]
                if next_cell in visited:
                    raise VerificationError("cycle detected in split forwarding records")
                visited.add(next_cell)
                current = {
                    "ownerCell": next_cell,
                    "objectType": current["objectType"],
                    "key": current["key"],
                }
                advanced = True
                break
        if not advanced:
            return current["ownerCell"]


@dataclass(frozen=True)
class EpochVerificationResult:
    """Verified summary for a single epoch chain."""

    epoch: int
    format_tag: str
    cell_id: str
    commit_count: int
    chain_root: str
    state_root: str
    commit_hashes: list[str]
    commit_hash_by_seq: dict[int, str]
    state_by_seq: dict[int, dict[str, Any]]
    normalized_effects_by_seq: dict[int, dict[str, Any]]
    receipt_hashes: dict[str, str]
    migration_hashes: dict[str, str]
    final_state: dict[str, Any]


def verify_single_epoch(
    epoch_export: dict[str, Any],
    initial_state: dict[str, Any] | None = None,
    expected_checkpoint_root: str | None = None,
) -> EpochVerificationResult:
    """Verify header, genesisHash, commits, effects, bijective receipts & bijective migrations."""
    if not isinstance(epoch_export, dict):
        raise VerificationError("epoch export must be a JSON object")
    header = _require_exact_keys(epoch_export.get("header"), EPOCH_HEADER_KEYS, "epoch.header")
    epoch_num = _require_u64(header["epoch"], "epoch.header.epoch")
    fmt = _require_non_empty_str(header["format"], "epoch.header.format")
    if fmt not in KNOWN_EPOCH_FORMATS:
        raise VerificationError(f"unsupported epoch.header.format: {fmt!r}")
    cell_id = validate_cell_id(header["cellId"], "epoch.header.cellId")
    _require_opt_hex64(header["prevEpochChainRoot"], "epoch.header.prevEpochChainRoot")
    genesis_hash = _require_hex64(header["genesisHash"], "epoch.header.genesisHash")
    pin = validate_evaluator_pin(header["evaluatorPin"], "epoch.header.evaluatorPin")
    _require_utc_timestamp(header["openedAtUtc"], "epoch.header.openedAtUtc")

    expected_genesis = compute_epoch_genesis_hash(header)
    if genesis_hash != expected_genesis:
        raise VerificationError(
            f"epoch.header.genesisHash mismatch: {genesis_hash} != {expected_genesis}"
        )

    state = copy.deepcopy(initial_state) if initial_state is not None else empty_logical_state()
    initial_root = compute_state_root(state)
    if expected_checkpoint_root is not None and initial_root != expected_checkpoint_root:
        raise VerificationError(
            f"initial state root {initial_root} does not match checkpoint {expected_checkpoint_root}"
        )

    commits = epoch_export.get("commits")
    if not isinstance(commits, list) or not commits:
        raise VerificationError("epoch.commits must be a non-empty array")

    prev_hash = genesis_hash
    prev_state_root = initial_root
    prev_model_hash = pin["modelHash"]
    last_seq: int | None = None
    commit_hashes: list[str] = []
    commit_hash_by_seq: dict[int, str] = {}
    commit_env_by_seq: dict[int, dict[str, Any]] = {}
    state_by_seq: dict[int, dict[str, Any]] = {}
    normalized_effects_by_seq: dict[int, dict[str, Any]] = {}
    cited_receipt_refs: list[tuple[int, dict[str, Any]]] = []
    expected_migrations: list[tuple[str, str, str, str, str]] = []
    expected_receipt_commits: dict[int, str] = {}

    for idx, entry in enumerate(commits):
        if not isinstance(entry, dict):
            raise VerificationError(f"commits[{idx}] must be an object")
        envelope = entry.get("envelope")
        effect = entry.get("effect")
        recorded_hash = _require_hex64(entry.get("commitHash"), f"commits[{idx}].commitHash")
        computed_hash = validate_and_hash_commit_envelope(envelope)
        if envelope["format"] != fmt:
            raise VerificationError(
                f"commits[{idx}] format {envelope['format']!r} != header {fmt!r}"
            )
        if envelope["cellId"] != cell_id:
            raise VerificationError(
                f"commits[{idx}] cellId {envelope['cellId']!r} != header {cell_id!r}"
            )
        if envelope["epoch"] != epoch_num:
            raise VerificationError(
                f"commits[{idx}] epoch {envelope['epoch']} != header {epoch_num}"
            )
        seq = envelope["commitSeq"]
        if last_seq is not None and seq != last_seq + 1:
            raise VerificationError(f"commits[{idx}] non-contiguous commitSeq {seq}")
        last_seq = seq
        if envelope["prevCommitHash"] != prev_hash:
            raise VerificationError(
                f"commits[{idx}] prevCommitHash mismatch: {envelope['prevCommitHash']} != {prev_hash}"
            )

        decision_input = entry.get("decisionInput")
        committed_input_digest = envelope["decisionInputDigest"]
        if decision_input is not None:
            computed_input_digest = decision_input_digest_hex(decision_input)
            if committed_input_digest != computed_input_digest:
                raise VerificationError(
                    f"commits[{idx}] decisionInputDigest mismatch: "
                    f"{committed_input_digest} != {computed_input_digest}"
                )

        normalized_effect = normalize_logical_effect(effect, cell_id)
        computed_effect_digest = domain_hash_hex(DOMAIN_LOGICAL_EFFECT, normalized_effect)
        if envelope["effectDigest"] != computed_effect_digest:
            raise VerificationError(
                f"commits[{idx}] effectDigest mismatch: "
                f"{envelope['effectDigest']} != {computed_effect_digest}"
            )
        state = apply_normalized_effect(state, normalized_effect)
        computed_state_root = compute_state_root(state)
        if envelope["stateRoot"] != computed_state_root:
            raise VerificationError(
                f"commits[{idx}] stateRoot mismatch: "
                f"{envelope['stateRoot']} != {computed_state_root}"
            )
        if recorded_hash != computed_hash:
            raise VerificationError(
                f"commits[{idx}] commitHash mismatch: {recorded_hash} != {computed_hash}"
            )

        if idx == 0 and envelope["modelHash"] != pin["modelHash"]:
            raise VerificationError(
                f"commits[0] modelHash {envelope['modelHash']} != evaluatorPin.modelHash {pin['modelHash']}"
            )

        if fmt in {FORMAT_V15, FORMAT_V16}:
            emitted_rcpt_digest = envelope["receiptDigest"]
            if emitted_rcpt_digest is not None:
                expected_receipt_commits[seq] = emitted_rcpt_digest
            mig_digest = envelope["migrationDigest"]
            if envelope["modelHash"] != prev_model_hash:
                if mig_digest is None:
                    raise VerificationError(
                        f"commits[{idx}] changed modelHash without committing migrationDigest"
                    )
                expected_migrations.append(
                    (
                        prev_model_hash,
                        envelope["modelHash"],
                        prev_state_root,
                        computed_state_root,
                        mig_digest,
                    )
                )
                prev_model_hash = envelope["modelHash"]
            elif mig_digest is not None:
                expected_migrations.append(
                    (
                        prev_model_hash,
                        envelope["modelHash"],
                        prev_state_root,
                        computed_state_root,
                        mig_digest,
                    )
                )
        elif envelope["modelHash"] != prev_model_hash:
            raise VerificationError("legacy v14 commits do not support inline modelHash transitions")

        for rcpt_ref in normalized_effect["receipts"]:
            cited_receipt_refs.append((seq, rcpt_ref))

        prev_hash = computed_hash
        prev_state_root = computed_state_root
        commit_hashes.append(computed_hash)
        commit_hash_by_seq[seq] = computed_hash
        commit_env_by_seq[seq] = envelope
        state_by_seq[seq] = copy.deepcopy(state)
        normalized_effects_by_seq[seq] = normalized_effect

    receipt_hashes: dict[str, str] = {}
    receipt_meta_by_id: dict[str, tuple[int, str, str]] = {}
    observed_receipt_commits: dict[int, str] = {}
    for idx, rcpt_entry in enumerate(epoch_export.get("receipts", [])):
        if not isinstance(rcpt_entry, dict):
            raise VerificationError(f"receipts[{idx}] must be an object")
        envelope = rcpt_entry.get("envelope")
        recorded_rcpt_hash = _require_hex64(
            rcpt_entry.get("receiptHash"), f"receipts[{idx}].receiptHash"
        )
        computed_core_digest, computed_rcpt_hash = validate_and_hash_receipt(envelope)
        if recorded_rcpt_hash != computed_rcpt_hash:
            raise VerificationError(
                f"receipts[{idx}] receiptHash mismatch: {recorded_rcpt_hash} != {computed_rcpt_hash}"
            )
        rid = _nfc(envelope["receiptId"])
        if rid in receipt_hashes:
            raise VerificationError(f"duplicate receiptId in epoch.receipts: {rid!r}")
        seq = envelope["commitSeq"]
        if seq in observed_receipt_commits:
            raise VerificationError(f"duplicate receipt emitted for commitSeq {seq}")
        commit_env = commit_env_by_seq.get(seq)
        if commit_env is None:
            raise VerificationError(f"receipts[{idx}] references unknown commitSeq {seq}")
        if commit_hash_by_seq[seq] != envelope["commitHash"]:
            raise VerificationError(f"receipts[{idx}] commitHash does not match commit {seq}")
        expected_core = expected_receipt_commits.get(seq)
        if expected_core is None:
            raise VerificationError(
                f"receipts[{idx}] invented for commit {seq} whose receiptDigest is null"
            )
        if computed_core_digest != expected_core:
            raise VerificationError(
                f"receipts[{idx}] coreDigest mismatch with commit {seq} receiptDigest"
            )
        for bound_field in (
            "format",
            "cellId",
            "epoch",
            "generation",
            "modelHash",
            "effectDigest",
            "changeId",
            "intentDigest",
            "authorityDigest",
            "traceDigest",
            "recordedAtUtc",
        ):
            if envelope[bound_field] != commit_env[bound_field]:
                raise VerificationError(
                    f"receipts[{idx}].{bound_field} disagrees with commit {seq}"
                )
        observed_receipt_commits[seq] = computed_core_digest
        receipt_hashes[rid] = computed_rcpt_hash
        receipt_meta_by_id[rid] = (seq, computed_rcpt_hash, _nfc(envelope["actionId"]))

    if observed_receipt_commits != expected_receipt_commits:
        missing_seqs = sorted(set(expected_receipt_commits) - set(observed_receipt_commits))
        raise VerificationError(
            f"missing exported receipts for committed receiptDigests at commitSeqs {missing_seqs}"
        )

    for citing_seq, ref in cited_receipt_refs:
        rid = _nfc(ref["receiptId"])
        resolved = receipt_meta_by_id.get(rid)
        if resolved is None:
            raise VerificationError(
                f"commit {citing_seq} cites receiptId {rid!r} absent from exported receipts"
            )
        emitted_seq, emitted_hash, emitted_action = resolved
        if emitted_seq >= citing_seq:
            raise VerificationError(
                f"commit {citing_seq} cites non-prior receipt {rid!r} from commit {emitted_seq}"
            )
        if emitted_hash != ref["receiptDigest"]:
            raise VerificationError(
                f"commit {citing_seq} receiptDigest mismatch for {rid!r}"
            )
        if emitted_action != _nfc(ref["actionId"]):
            raise VerificationError(
                f"commit {citing_seq} receipt actionId mismatch for {rid!r}"
            )

    migration_hashes: dict[str, str] = {}
    observed_migrations: list[tuple[str, str, str, str, str]] = []
    for idx, mig_entry in enumerate(epoch_export.get("migrations", [])):
        if not isinstance(mig_entry, dict):
            raise VerificationError(f"migrations[{idx}] must be an object")
        record = mig_entry.get("record")
        recorded_mig_hash = _require_hex64(
            mig_entry.get("migrationHash"), f"migrations[{idx}].migrationHash"
        )
        computed_mig_hash = validate_and_hash_migration(record)
        if recorded_mig_hash != computed_mig_hash:
            raise VerificationError(
                f"migrations[{idx}] migrationHash mismatch: {recorded_mig_hash} != {computed_mig_hash}"
            )
        mid = _nfc(record["migrationId"])
        if mid in migration_hashes:
            raise VerificationError(f"duplicate migrationId in epoch.migrations: {mid!r}")
        if record["cellId"] != cell_id or record["epoch"] != epoch_num:
            raise VerificationError(f"migrations[{idx}] cellId/epoch mismatch with epoch header")
        if record["format"] != fmt:
            raise VerificationError(f"migrations[{idx}] format mismatch with epoch header")
        migration_hashes[mid] = computed_mig_hash
        observed_migrations.append(
            (
                record["fromModelHash"],
                record["toModelHash"],
                record["preStateRoot"],
                record["postStateRoot"],
                computed_mig_hash,
            )
        )

    if observed_migrations != expected_migrations:
        raise VerificationError(
            "epoch.migrations does not bijectively match committed migrationDigests and transitions"
        )

    if "chainRoot" in epoch_export:
        declared_chain_root = _require_hex64(epoch_export["chainRoot"], "epoch.chainRoot")
        if declared_chain_root != prev_hash:
            raise VerificationError(
                f"declared chainRoot {declared_chain_root} != computed {prev_hash}"
            )
    final_state_root = compute_state_root(state)
    if "logicalStateRoot" in epoch_export:
        declared_state_root = _require_hex64(
            epoch_export["logicalStateRoot"], "epoch.logicalStateRoot"
        )
        if declared_state_root != final_state_root:
            raise VerificationError(
                f"declared logicalStateRoot {declared_state_root} != computed {final_state_root}"
            )

    return EpochVerificationResult(
        epoch=epoch_num,
        format_tag=fmt,
        cell_id=cell_id,
        commit_count=len(commits),
        chain_root=prev_hash,
        state_root=final_state_root,
        commit_hashes=commit_hashes,
        commit_hash_by_seq=commit_hash_by_seq,
        state_by_seq=state_by_seq,
        normalized_effects_by_seq=normalized_effects_by_seq,
        receipt_hashes=receipt_hashes,
        migration_hashes=migration_hashes,
        final_state=state,
    )


def _validate_signed_checkpoint_start(
    first_epoch_export: dict[str, Any],
    checkpoint_transition: Any,
    initial_state: Any,
    verifier: SignatureVerifier,
) -> tuple[dict[str, Any], str]:
    first_header = _require_exact_keys(
        first_epoch_export.get("header"), EPOCH_HEADER_KEYS, "epoch.header"
    )
    first_epoch = _require_u64(first_header["epoch"], "epoch.header.epoch")
    first_prev_chain = _require_opt_hex64(
        first_header["prevEpochChainRoot"], "epoch.header.prevEpochChainRoot"
    )
    if checkpoint_transition is None:
        raise VerificationError(
            "truncated or non-genesis epoch requires a signed checkpointTransition"
        )
    if initial_state is None:
        raise VerificationError("truncated or non-genesis epoch requires initialCheckpointState")
    cp_preimage, _ = validate_epoch_transition(checkpoint_transition, verifier)
    cp_root = cp_preimage["checkpointStateRoot"]
    if cp_root is None:
        raise VerificationError("checkpointTransition must specify checkpointStateRoot")
    if cp_preimage["cellId"] != first_header["cellId"]:
        raise VerificationError("checkpointTransition cellId mismatch with resumed epoch")
    if cp_preimage["toEpoch"] != first_epoch:
        raise VerificationError("checkpointTransition toEpoch mismatch with resumed epoch")
    if cp_preimage["newFormat"] != first_header["format"]:
        raise VerificationError("checkpointTransition newFormat mismatch with resumed epoch")
    if cp_preimage["oldChainRoot"] != first_prev_chain:
        raise VerificationError(
            "checkpointTransition oldChainRoot disagrees with resumed prevEpochChainRoot"
        )
    if cp_preimage["newEpochGenesis"] != first_header["genesisHash"]:
        raise VerificationError("checkpointTransition newEpochGenesis mismatch with resumed epoch")
    if cp_preimage["newEvaluatorPin"] != first_header["evaluatorPin"]:
        raise VerificationError("checkpointTransition newEvaluatorPin mismatch with resumed epoch")
    return initial_state, cp_root


def _is_original_genesis(epoch_export: dict[str, Any], label: str) -> bool:
    header = _require_exact_keys(epoch_export.get("header"), EPOCH_HEADER_KEYS, f"{label}.header")
    commits = epoch_export.get("commits")
    if not isinstance(commits, list) or not commits:
        raise VerificationError(f"{label}.commits must be a non-empty array")
    first_seq = _require_u64(
        commits[0].get("envelope", {}).get("commitSeq"), f"{label}.commits[0].commitSeq"
    )
    first_epoch = _require_u64(header["epoch"], f"{label}.header.epoch")
    first_prev_chain = _require_opt_hex64(
        header["prevEpochChainRoot"], f"{label}.header.prevEpochChainRoot"
    )
    return (
        first_prev_chain is None
        and first_seq == 1
        and (first_epoch == 0 or (first_epoch == 14 and header["format"] == FORMAT_V14))
    )


def _resolve_epoch_start_state(
    epoch_export: dict[str, Any],
    label: str,
    checkpoint_transition: Any,
    has_checkpoint_transition_key: bool,
    initial_state: dict[str, Any] | None,
    verifier: SignatureVerifier,
) -> tuple[dict[str, Any] | None, str | None]:
    is_genesis = _is_original_genesis(epoch_export, label)
    if not is_genesis or initial_state is not None or has_checkpoint_transition_key:
        return _validate_signed_checkpoint_start(
            epoch_export, checkpoint_transition, initial_state, verifier
        )
    return None, None


def verify_multi_epoch_bundle(
    bundle: dict[str, Any],
    signature_verifier: SignatureVerifier,
) -> list[EpochVerificationResult]:
    """Fail-closed verification of a multi-epoch bundle, transitions, and mandatory checkpoints."""
    verifier = _require_signature_verifier(signature_verifier)
    epochs = bundle.get("epochs")
    transitions = bundle.get("transitions", [])
    if not isinstance(epochs, list) or not epochs:
        raise VerificationError("bundle.epochs must be a non-empty array")
    if not isinstance(transitions, list) or len(transitions) != len(epochs) - 1:
        raise VerificationError("bundle.transitions must have length len(epochs) - 1")

    carry_state, expected_checkpoint_root = _resolve_epoch_start_state(
        epochs[0],
        "epochs[0]",
        bundle.get("checkpointTransition"),
        "checkpointTransition" in bundle,
        bundle.get("initialCheckpointState"),
        verifier,
    )

    results: list[EpochVerificationResult] = []
    for idx, epoch_export in enumerate(epochs):
        result = verify_single_epoch(
            epoch_export,
            initial_state=carry_state,
            expected_checkpoint_root=expected_checkpoint_root,
        )
        results.append(result)
        carry_state = result.final_state
        expected_checkpoint_root = None

        if idx < len(transitions):
            transition = transitions[idx]
            preimage, _ = validate_epoch_transition(transition, verifier)
            next_header = _require_exact_keys(
                epochs[idx + 1].get("header"), EPOCH_HEADER_KEYS, f"epochs[{idx + 1}].header"
            )
            if preimage["cellId"] != result.cell_id:
                raise VerificationError("epoch transition cellId mismatch with source epoch")
            if preimage["cellId"] != next_header["cellId"]:
                raise VerificationError("epoch transition cellId mismatch with target epoch")
            if preimage["fromEpoch"] != result.epoch:
                raise VerificationError("epoch transition fromEpoch mismatch")
            if preimage["toEpoch"] != next_header["epoch"]:
                raise VerificationError("epoch transition toEpoch mismatch")
            if preimage["oldFormat"] != result.format_tag:
                raise VerificationError("epoch transition oldFormat mismatch")
            if preimage["newFormat"] != next_header["format"]:
                raise VerificationError("epoch transition newFormat mismatch")
            if preimage["oldChainRoot"] != result.chain_root:
                raise VerificationError("epoch transition oldChainRoot mismatch")
            if next_header["prevEpochChainRoot"] != result.chain_root:
                raise VerificationError("next epoch prevEpochChainRoot != previous chainRoot")
            if preimage["newEpochGenesis"] != next_header["genesisHash"]:
                raise VerificationError("epoch transition newEpochGenesis mismatch")
            if preimage["logicalStateRoot"] != result.state_root:
                raise VerificationError("epoch transition logicalStateRoot mismatch")
            if preimage["newEvaluatorPin"] != next_header["evaluatorPin"]:
                raise VerificationError("epoch transition newEvaluatorPin mismatch")
            expected_checkpoint_root = preimage["checkpointStateRoot"]

    return results


def execute_archived_evaluator(
    archived_bytes: bytes,
    header: dict[str, Any],
    decision_input: dict[str, Any],
) -> dict[str, Any]:
    """Reference deterministic rule-spec evaluator fixture validating replay & pinning mechanics."""
    try:
        spec = parse_json_strict(archived_bytes.decode("utf-8"))
    except (UnicodeDecodeError, VerificationError, json.JSONDecodeError) as exc:
        raise VerificationError(f"archived evaluator artifact is malformed: {exc}") from exc
    rule_spec = _require_exact_keys(spec, EVALUATOR_SPEC_KEYS, "archivedEvaluatorSpec")
    pin = header["evaluatorPin"]
    if rule_spec["abiVersion"] != pin["abiVersion"]:
        raise VerificationError("archived evaluator abiVersion disagrees with header pin")
    if rule_spec["codecVersion"] != pin["codecVersion"]:
        raise VerificationError("archived evaluator codecVersion disagrees with header pin")
    if not isinstance(decision_input, dict):
        raise VerificationError("decisionInput must be a JSON object")

    action = decision_input.get("action")
    if action is not None and action != rule_spec["orderAction"]:
        raise VerificationError(
            f"decisionInput action {action!r} != evaluator orderAction {rule_spec['orderAction']!r}"
        )

    if decision_input.get("kind") == "canonical_approve_order":
        for req in (
            "orderKey",
            "customerCell",
            "customerKey",
            "claimId",
            "reservedUnits",
            "timerId",
            "dueAtUtc",
            "outboxIntentId",
            "outboxPayloadDigest",
            "definitionId",
            "definitionContentHash",
            "modelHash",
        ):
            if req not in decision_input:
                raise VerificationError(f"decisionInput missing required field {req!r}")
        reserved = validate_norn_decimal(
            decision_input["reservedUnits"], "decisionInput.reservedUnits"
        )
        return {
            "facts": [
                {
                    "op": "create",
                    "target": {"objectType": "retail.Order", "key": decision_input["orderKey"]},
                    "property": None,
                    "value": None,
                    "values": {
                        "action": rule_spec["orderAction"],
                        "status": "draft",
                        "total": "125.50",
                        "currency": rule_spec["currency"],
                    },
                    "lifecycle": None,
                    "transition": None,
                },
                {
                    "op": "transition",
                    "target": {"objectType": "retail.Order", "key": decision_input["orderKey"]},
                    "property": None,
                    "value": None,
                    "values": None,
                    "lifecycle": "status",
                    "transition": "approve",
                },
            ],
            "links": [
                {
                    "op": "create",
                    "linkId": "placed_by",
                    "from": {"objectType": "retail.Order", "key": decision_input["orderKey"]},
                    "to": {
                        "ownerCell": decision_input["customerCell"],
                        "objectType": "crm.Customer",
                        "key": decision_input["customerKey"],
                    },
                }
            ],
            "markings": [
                {
                    "op": "apply",
                    "target": {"objectType": "retail.Order", "key": decision_input["orderKey"]},
                    "property": "total",
                    "markingId": "finance.sensitive",
                }
            ],
            "consumedClaims": [
                {
                    "target": {"objectType": "retail.Order", "key": decision_input["orderKey"]},
                    "claimId": decision_input["claimId"],
                    "mode": "exclusive",
                }
            ],
            "quantityDeltas": [
                {
                    "target": {"objectType": "retail.Order", "key": decision_input["orderKey"]},
                    "poolId": "inventory.us_east",
                    "property": "reserved_units",
                    "delta": reserved,
                    "unit": "each",
                }
            ],
            "timers": [
                {
                    "op": "schedule",
                    "timerId": decision_input["timerId"],
                    "target": {"objectType": "retail.Order", "key": decision_input["orderKey"]},
                    "dueAtUtc": decision_input["dueAtUtc"],
                    "actionId": "retail.expire_order",
                }
            ],
            "outboxIntents": [
                {
                    "intentId": decision_input["outboxIntentId"],
                    "target": {"objectType": "retail.Order", "key": decision_input["orderKey"]},
                    "connectorId": "connector.email",
                    "payloadDigest": decision_input["outboxPayloadDigest"],
                }
            ],
            "definitions": [
                {
                    "permanentId": decision_input["definitionId"],
                    "kind": "entity",
                    "version": "1.0.0",
                    "definitionContentHash": decision_input["definitionContentHash"],
                    "modelHash": decision_input["modelHash"],
                }
            ],
            "receipts": [],
        }

    if decision_input.get("kind") == "canonical_apply_migration":
        for req in (
            "orderKey",
            "taxAmount",
            "definitionId",
            "definitionContentHash",
            "targetModelHash",
            "citedReceiptId",
            "citedReceiptDigest",
            "citedReceiptAction",
        ):
            if req not in decision_input:
                raise VerificationError(f"decisionInput missing required field {req!r}")
        tax = validate_norn_decimal(decision_input["taxAmount"], "decisionInput.taxAmount")
        return {
            "facts": [
                {
                    "op": "set",
                    "target": {"objectType": "retail.Order", "key": decision_input["orderKey"]},
                    "property": "tax_amount",
                    "value": tax,
                    "values": None,
                    "lifecycle": None,
                    "transition": None,
                }
            ],
            "links": [],
            "markings": [],
            "consumedClaims": [],
            "quantityDeltas": [],
            "timers": [],
            "outboxIntents": [],
            "definitions": [
                {
                    "permanentId": decision_input["definitionId"],
                    "kind": "entity",
                    "version": "2.0.0",
                    "definitionContentHash": decision_input["definitionContentHash"],
                    "modelHash": decision_input["targetModelHash"],
                }
            ],
            "receipts": [
                {
                    "receiptId": decision_input["citedReceiptId"],
                    "receiptDigest": decision_input["citedReceiptDigest"],
                    "actionId": decision_input["citedReceiptAction"],
                }
            ],
        }

    for required_key in ("orderKey", "qty", "unitPrice"):
        if required_key not in decision_input:
            raise VerificationError(f"decisionInput missing required field {required_key!r}")

    qty = _require_u64(decision_input["qty"], "decisionInput.qty")
    unit_price = validate_norn_decimal(decision_input["unitPrice"], "decisionInput.unitPrice")
    fee_bps = _require_u64(rule_spec["feeBps"], "archivedEvaluatorSpec.feeBps")
    try:
        subtotal = validate_norn_decimal(
            DECIMAL_CTX.multiply(unit_price, decimal.Decimal(qty)), "subtotal"
        )
        fee = validate_norn_decimal(
            DECIMAL_CTX.divide(
                DECIMAL_CTX.multiply(subtotal, decimal.Decimal(fee_bps)), decimal.Decimal(10000)
            ),
            "fee",
        )
        total = exact_decimal_add(subtotal, fee, "total")
    except (decimal.DecimalException, ArithmeticError) as exc:
        raise VerificationError(f"evaluator decimal arithmetic failure: {exc}") from exc

    return {
        "facts": [
            {
                "op": "create",
                "target": {
                    "objectType": "retail.Order",
                    "key": _require_non_empty_str(
                        decision_input["orderKey"], "decisionInput.orderKey"
                    ),
                },
                "property": None,
                "value": None,
                "values": {
                    "action": rule_spec["orderAction"],
                    "qty": qty,
                    "unitPrice": _normalize_decimal(unit_price),
                    "currency": rule_spec["currency"],
                    "evaluatorVersion": rule_spec["evaluatorVersion"],
                    "total": _normalize_decimal(total),
                },
                "lifecycle": None,
                "transition": None,
            }
        ],
        "links": [],
        "markings": [],
        "consumedClaims": [],
        "quantityDeltas": [],
        "timers": [],
        "outboxIntents": [],
        "definitions": [],
        "receipts": [],
    }


def audit_epoch_offline(
    epoch_export: dict[str, Any],
    archived_evaluators: dict[str, bytes],
    evaluator_callback: EvaluatorCallback = execute_archived_evaluator,
    initial_state: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Audit a cryptographically verified epoch against its pinned archived evaluator."""
    verify_single_epoch(epoch_export, initial_state=initial_state)
    header = epoch_export["header"]
    pin = header["evaluatorPin"]
    pinned_sha256 = pin["evaluatorSha256"]
    archived_bytes = archived_evaluators.get(pinned_sha256)
    if archived_bytes is None:
        return {
            "status": "unavailable",
            "reason": "missing_archived_evaluator",
            "evaluatorSha256": pinned_sha256,
        }
    actual_sha256 = hashlib.sha256(archived_bytes).hexdigest()
    if actual_sha256 != pinned_sha256:
        return {
            "status": "unavailable",
            "reason": "evaluator_digest_mismatch",
            "evaluatorSha256": pinned_sha256,
        }

    cell_id = header["cellId"]
    checked = 0
    for entry in epoch_export["commits"]:
        envelope = entry["envelope"]
        decision_input = entry.get("decisionInput")
        if decision_input is None:
            raise VerificationError(
                f"commit {envelope['commitSeq']} missing decisionInput for offline audit"
            )
        if envelope["decisionInputDigest"] != decision_input_digest_hex(decision_input):
            raise VerificationError(
                f"commit {envelope['commitSeq']} decisionInputDigest mismatch"
            )
        try:
            replayed_effect = evaluator_callback(archived_bytes, header, decision_input)
            expected_digest = effect_digest_hex(replayed_effect, cell_id)
        except (VerificationError, decimal.DecimalException, ArithmeticError):
            return {
                "status": "unavailable",
                "reason": "evaluator_execution_failed",
                "evaluatorSha256": pinned_sha256,
            }
        observed_digest = envelope["effectDigest"]
        if expected_digest != observed_digest:
            return {
                "status": "mismatch",
                "commitSeq": envelope["commitSeq"],
                "expectedEffectDigest": expected_digest,
                "observedEffectDigest": observed_digest,
            }
        checked += 1

    return {
        "status": "verified",
        "checkedCommits": checked,
        "evaluatorSha256": pinned_sha256,
    }


def _effect_touches_ref(normalized_effect: dict[str, Any], target_tuple: tuple[str, str, str]) -> bool:
    for fact in normalized_effect["facts"]:
        if _ref_tuple(fact["target"]) == target_tuple:
            return True
    for link in normalized_effect["links"]:
        if _ref_tuple(link["from"]) == target_tuple or _ref_tuple(link["to"]) == target_tuple:
            return True
    for mark in normalized_effect["markings"]:
        if _ref_tuple(mark["target"]) == target_tuple:
            return True
    for claim in normalized_effect["consumedClaims"]:
        if _ref_tuple(claim["target"]) == target_tuple:
            return True
    for qty in normalized_effect["quantityDeltas"]:
        if _ref_tuple(qty["target"]) == target_tuple:
            return True
    for timer in normalized_effect["timers"]:
        if _ref_tuple(timer["target"]) == target_tuple:
            return True
    for outbox in normalized_effect["outboxIntents"]:
        if _ref_tuple(outbox["target"]) == target_tuple:
            return True
    return False


def verify_split_bundle(
    split_bundle: dict[str, Any],
    signature_verifier: SignatureVerifier,
) -> tuple[EpochVerificationResult, EpochVerificationResult]:
    """Fail-closed split verification: checkpoints, epoch match, full canonical state transfer, raw receipts."""
    verifier = _require_signature_verifier(signature_verifier)
    origin_export = split_bundle["originCell"]
    target_export = split_bundle["targetCell"]

    origin_initial_state, origin_cp_root = _resolve_epoch_start_state(
        origin_export,
        "originCell",
        split_bundle.get("originCheckpointTransition"),
        "originCheckpointTransition" in split_bundle,
        split_bundle.get("originInitialCheckpointState"),
        verifier,
    )
    target_initial_state, target_cp_root = _resolve_epoch_start_state(
        target_export,
        "targetCell",
        split_bundle.get("targetCheckpointTransition"),
        "targetCheckpointTransition" in split_bundle,
        split_bundle.get("targetInitialCheckpointState"),
        verifier,
    )

    origin_res = verify_single_epoch(
        origin_export,
        initial_state=origin_initial_state,
        expected_checkpoint_root=origin_cp_root,
    )
    target_res = verify_single_epoch(
        target_export,
        initial_state=target_initial_state,
        expected_checkpoint_root=target_cp_root,
    )

    split_records = split_bundle.get("splitForwardings")
    if not isinstance(split_records, list) or not split_records:
        raise VerificationError("splitForwardings must be a non-empty array")

    for idx, record in enumerate(split_records):
        preimage, _ = validate_split_forwarding(record, verifier)
        from_cell = preimage["fromCell"]
        to_cell = preimage["toCell"]
        object_type = preimage["objectType"]
        key = preimage["key"]
        if preimage["epoch"] != origin_res.epoch:
            raise VerificationError(
                f"splitForwardings[{idx}].epoch {preimage['epoch']} != originCell.epoch {origin_res.epoch}"
            )
        if from_cell != origin_res.cell_id:
            raise VerificationError(f"splitForwardings[{idx}].fromCell != originCell.cellId")
        if to_cell != target_res.cell_id:
            raise VerificationError(f"splitForwardings[{idx}].toCell != targetCell.cellId")
        cutover_seq = preimage["cutoverCommitSeq"]
        actual_hash = origin_res.commit_hash_by_seq.get(cutover_seq)
        if actual_hash != preimage["cutoverCommitHash"]:
            raise VerificationError(
                f"splitForwardings[{idx}] cutover ({cutover_seq}, {preimage['cutoverCommitHash']}) "
                f"does not match originCell chain ({actual_hash})"
            )

        origin_tuple = (from_cell, _nfc(object_type), _nfc(key))
        for seq, norm_eff in origin_res.normalized_effects_by_seq.items():
            if seq > cutover_seq and _effect_touches_ref(norm_eff, origin_tuple):
                raise VerificationError(
                    f"originCell mutated moved object {origin_tuple} at commitSeq {seq} "
                    f"after cutoverCommitSeq {cutover_seq} (dual ownership forbidden)"
                )

        cutover_state = origin_res.state_by_seq[cutover_seq]
        origin_bundle = extract_object_state_bundle(
            cutover_state, from_cell, object_type, key, remap_owner_to=to_cell
        )
        if origin_bundle["fact"] is None:
            raise VerificationError(
                f"moved object {origin_tuple} does not exist in originCell state at cutover {cutover_seq}"
            )

        target_tuple = (to_cell, _nfc(object_type), _nfc(key))
        target_start_state = (
            target_initial_state if target_initial_state is not None else empty_logical_state()
        )
        existing_target_bundle = extract_object_state_bundle(
            target_start_state, to_cell, object_type, key
        )
        existing_outbox = any(
            _ref_tuple(entry["target"]) == target_tuple
            for entry in target_start_state["outboxIntents"].values()
        )
        if (
            existing_target_bundle["fact"] is not None
            or existing_target_bundle["markings"]
            or existing_target_bundle["quantities"]
            or existing_target_bundle["consumedClaims"]
            or existing_target_bundle["timers"]
            or existing_target_bundle["outgoingLinks"]
            or existing_outbox
        ):
            raise VerificationError(
                f"targetCell initial/checkpoint state already contains moved object {target_tuple}"
            )

        import_seq: int | None = None
        for seq in sorted(target_res.normalized_effects_by_seq.keys()):
            norm_eff = target_res.normalized_effects_by_seq[seq]
            if not _effect_touches_ref(norm_eff, target_tuple):
                continue
            target_facts = [f for f in norm_eff["facts"] if _ref_tuple(f["target"]) == target_tuple]
            if not target_facts or target_facts[0]["op"] != "create":
                raise VerificationError(
                    f"targetCell touched moved object {target_tuple} at commitSeq {seq} "
                    f"before import create"
                )
            import_seq = seq
            break

        if import_seq is None:
            raise VerificationError(f"targetCell never imported moved object {target_tuple}")

        target_import_bundle = extract_object_state_bundle(
            target_res.state_by_seq[import_seq], to_cell, object_type, key
        )
        if canonical_json_bytes(target_import_bundle) != canonical_json_bytes(origin_bundle):
            raise VerificationError(
                f"targetCell imported full object bundle disagrees canonically with originCell "
                f"cutover state for {target_tuple}"
            )

    raw_pre = split_bundle.get("rawHistoricalReceiptsPreSplit")
    raw_post = split_bundle.get("rawHistoricalReceiptsPostSplit")
    if not isinstance(raw_pre, list) or not raw_pre:
        raise VerificationError("rawHistoricalReceiptsPreSplit must be a non-empty array")
    if raw_pre != raw_post:
        raise VerificationError("raw historical receipt bytes changed across cell split")

    seen_raw_ids: set[str] = set()
    for idx, raw_str in enumerate(raw_pre):
        if not isinstance(raw_str, str):
            raise VerificationError(f"rawHistoricalReceiptsPreSplit[{idx}] must be raw JSON text")
        parsed = parse_json_strict(raw_str)
        _, recomputed = validate_and_hash_receipt(parsed["envelope"])
        if recomputed != parsed["receiptHash"]:
            raise VerificationError(f"raw historical receipt[{idx}] hash mismatch")
        rid = _nfc(parsed["envelope"]["receiptId"])
        if rid in seen_raw_ids:
            raise VerificationError(f"duplicate receiptId {rid!r} in raw historical receipts")
        seen_raw_ids.add(rid)
        if origin_res.receipt_hashes.get(rid) != recomputed:
            raise VerificationError(f"raw historical receipt {rid!r} disagrees with originCell")

    if seen_raw_ids != set(origin_res.receipt_hashes.keys()):
        raise VerificationError(
            "raw historical receipt IDs do not match originCell receipt set 1:1"
        )

    return origin_res, target_res
