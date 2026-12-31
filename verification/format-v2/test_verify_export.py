"""Anti-Goodhart unittest suite for the standalone canonical format vNext verifier.

Scope disclosures (Stage 0 format freeze vs Stage 2 9D):
- Gate 2's 1-vs-6 file extraction test exercises CanonicalDefinitionPreimage and
  definition_content_hash over a standalone reference grammar; production TS/.norn
  frontend lowering is wired in Stage 2 (9D).
- Gate 4's archived evaluator runner is a deterministic reference rule-spec fixture
  validating pinning, digest checks, orderAction checks, and offline replay mechanics;
  production archived evaluator bytecode execution is wired in Stage 2 (9D).
"""

from __future__ import annotations

import copy
import decimal
import hashlib
import json
import re
import sqlite3
import sys
import unittest
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
VECTORS_DIR = HERE / "vectors"
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import verify_export as ve

TEST_KEYS = {
    "epoch-key-1": b"norn-format-v2-epoch-transition-signing-key",
    "split-key-1": b"norn-format-v2-split-forwarding-signing-key",
}
SIGNATURE_VERIFIER = ve.make_hmac_verifier(TEST_KEYS)
WRONG_KEY_VERIFIER = ve.make_hmac_verifier(
    {"epoch-key-1": b"wrong-key-material", "split-key-1": b"wrong-split-key"}
)

EVAL_V14_BYTES = ve.canonical_json_bytes(
    {
        "evaluatorVersion": "v14",
        "abiVersion": "abi/1",
        "codecVersion": "codec/1",
        "feeBps": 0,
        "currency": "USD",
        "orderAction": "retail.create_order",
    }
)
EVAL_V15_BYTES = ve.canonical_json_bytes(
    {
        "evaluatorVersion": "v15",
        "abiVersion": "abi/2",
        "codecVersion": "codec/2",
        "feeBps": 100,
        "currency": "USD",
        "orderAction": "retail.create_order",
    }
)
EVAL_V16_BYTES = ve.canonical_json_bytes(
    {
        "evaluatorVersion": "v16",
        "abiVersion": "abi/3",
        "codecVersion": "codec/3",
        "feeBps": 250,
        "currency": "USD",
        "orderAction": "retail.create_order",
    }
)

ARCHIVED_EVALUATORS = {
    hashlib.sha256(EVAL_V14_BYTES).hexdigest(): EVAL_V14_BYTES,
    hashlib.sha256(EVAL_V15_BYTES).hexdigest(): EVAL_V15_BYTES,
    hashlib.sha256(EVAL_V16_BYTES).hexdigest(): EVAL_V16_BYTES,
}


def load_vector(name: str) -> dict[str, Any]:
    """Load a frozen JSON vector strictly."""
    return ve.parse_json_strict((VECTORS_DIR / name).read_text(encoding="utf-8"))


def flip_value(value: Any, key_name: str) -> Any:
    """Deterministically mutate a JSON field to a valid alternative value."""
    if value is None:
        if (
            key_name.endswith("Digest")
            or key_name.endswith("Hash")
            or key_name.endswith("Root")
        ):
            return "f" * 64
        return "mutated-value"
    if isinstance(value, bool):
        return not value
    if isinstance(value, int):
        return value + 1
    if isinstance(value, decimal.Decimal):
        return value + decimal.Decimal("1")
    if isinstance(value, str):
        if len(value) == 64 and all(ch in "0123456789abcdef" for ch in value):
            first = "1" if value[0] != "1" else "2"
            return first + value[1:]
        if key_name.endswith("Utc"):
            return (
                "2027-01-01T00:00:01Z"
                if value != "2027-01-01T00:00:01Z"
                else "2027-01-01T00:00:02Z"
            )
        if key_name == "op":
            alternates = {
                "create": "delete",
                "set": "delete",
                "delete": "create",
                "transition": "delete",
                "apply": "revoke",
                "revoke": "apply",
                "schedule": "cancel",
                "cancel": "fire",
                "fire": "cancel",
                "rename_field": "deprecate_field",
                "add_field": "deprecate_field",
                "change_encoding": "deprecate_field",
                "tighten_law": "add_action",
                "add_action": "tighten_law",
                "deprecate_field": "add_action",
            }
            return alternates.get(value, value + "-mut")
        if key_name == "cellId" or key_name.endswith("Cell"):
            return value + "-alt"
        return value + "-alt"
    if isinstance(value, list):
        return value + [copy.deepcopy(value[0])] if value else ["mutated"]
    if isinstance(value, dict):
        mutated = copy.deepcopy(value)
        if "key" in mutated and isinstance(mutated["key"], str):
            mutated["key"] = mutated["key"] + "-alt"
        elif "status" in mutated and isinstance(mutated["status"], str):
            mutated["status"] = mutated["status"] + "-alt"
        elif "evaluatorSha256" in mutated:
            mutated["evaluatorSha256"] = flip_value(mutated["evaluatorSha256"], "evaluatorSha256")
        else:
            mutated["altField"] = "1"
        return mutated
    return "mutated"


def extract_canonical_definition(files: dict[str, str]) -> dict[str, Any]:
    """Reference grammar parser converting arbitrary file layouts into CanonicalDefinitionPreimage."""
    permanent_id: str | None = None
    kind: str | None = None
    properties: dict[str, dict[str, Any]] = {}
    keys: set[str] = set()

    for content in files.values():
        for raw_line in content.splitlines():
            line = re.sub(r"//.*$", "", raw_line).strip()
            if not line:
                continue
            m_def = re.match(r"^(?:export\s+)?entity\s+\w+\s+@id\(([^)]+)\)", line)
            if m_def:
                permanent_id = m_def.group(1).strip()
                kind = "entity"
                continue
            m_enum = re.match(r"^prop\s+([a-z0-9_]+)\s+enum\(([^)]+)\)", line)
            if m_enum:
                values = [v.strip() for v in m_enum.group(2).split(",") if v.strip()]
                properties[m_enum.group(1)] = {"type": "enum", "values": values}
                continue
            m_dec = re.match(r"^prop\s+([a-z0-9_]+)\s+decimal\(scale=(\d+)\)", line)
            if m_dec:
                properties[m_dec.group(1)] = {"type": "decimal", "scale": int(m_dec.group(2))}
                continue
            m_key = re.match(r"^key\s+([a-z0-9_]+)", line)
            if m_key:
                keys.add(m_key.group(1))

    if permanent_id is None or kind is None:
        raise AssertionError("source files did not declare a permanent entity id")
    return {
        "kind": kind,
        "permanentId": permanent_id,
        "semanticIr": {"keys": sorted(keys), "properties": properties},
    }


def load_and_extract_sqlite_layout_a(export: dict[str, Any]) -> tuple[dict[str, Any], str]:
    """Store logical history in wide-text SQLite tables + 4 covering indexes and extract it."""
    conn = sqlite3.connect(":memory:")
    conn.executescript(
        """
        CREATE TABLE wide_header (
            id INTEGER PRIMARY KEY,
            world_tag TEXT NOT NULL,
            lineage_tag TEXT NOT NULL,
            header_json TEXT NOT NULL,
            chain_root TEXT NOT NULL,
            state_root TEXT NOT NULL
        );
        CREATE TABLE wide_commits (
            commit_seq INTEGER PRIMARY KEY,
            commit_hash TEXT NOT NULL,
            world_tag TEXT NOT NULL,
            envelope_json TEXT NOT NULL,
            effect_json TEXT NOT NULL,
            decision_input_json TEXT
        );
        CREATE TABLE wide_receipts (
            receipt_id TEXT PRIMARY KEY,
            commit_seq INTEGER NOT NULL,
            receipt_hash TEXT NOT NULL,
            envelope_json TEXT NOT NULL
        );
        CREATE TABLE wide_migrations (
            migration_id TEXT PRIMARY KEY,
            migration_hash TEXT NOT NULL,
            record_json TEXT NOT NULL
        );
        CREATE INDEX idx_wide_commits_hash ON wide_commits(commit_hash, commit_seq);
        CREATE INDEX idx_wide_commits_world ON wide_commits(world_tag, commit_seq);
        CREATE INDEX idx_wide_receipts_seq ON wide_receipts(commit_seq, receipt_id);
        CREATE INDEX idx_wide_migrations_hash ON wide_migrations(migration_hash);
        """
    )
    conn.execute(
        "INSERT INTO wide_header VALUES (1, 'world-wide-a', 'lin-001', ?, ?, ?)",
        (
            ve.canonical_json_bytes(export["header"]).decode("utf-8"),
            export["chainRoot"],
            export["logicalStateRoot"],
        ),
    )
    for entry in export["commits"]:
        di = entry.get("decisionInput")
        conn.execute(
            "INSERT INTO wide_commits VALUES (?, ?, 'world-wide-a', ?, ?, ?)",
            (
                entry["envelope"]["commitSeq"],
                entry["commitHash"],
                ve.canonical_json_bytes(entry["envelope"]).decode("utf-8"),
                ve.canonical_json_bytes(entry["effect"]).decode("utf-8"),
                ve.canonical_json_bytes(di).decode("utf-8") if di is not None else None,
            ),
        )
    for rcpt in export["receipts"]:
        conn.execute(
            "INSERT INTO wide_receipts VALUES (?, ?, ?, ?)",
            (
                rcpt["envelope"]["receiptId"],
                rcpt["envelope"]["commitSeq"],
                rcpt["receiptHash"],
                ve.canonical_json_bytes(rcpt["envelope"]).decode("utf-8"),
            ),
        )
    for mig in export["migrations"]:
        conn.execute(
            "INSERT INTO wide_migrations VALUES (?, ?, ?)",
            (
                mig["record"]["migrationId"],
                mig["migrationHash"],
                ve.canonical_json_bytes(mig["record"]).decode("utf-8"),
            ),
        )

    ddl_rows = conn.execute(
        "SELECT sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name"
    ).fetchall()
    ddl_fingerprint = "\n".join(row[0] for row in ddl_rows)

    hdr_json, chain_root, state_root = conn.execute(
        "SELECT header_json, chain_root, state_root FROM wide_header WHERE id = 1"
    ).fetchone()
    commits = []
    for chash, env_json, eff_json, di_json in conn.execute(
        "SELECT commit_hash, envelope_json, effect_json, decision_input_json "
        "FROM wide_commits ORDER BY commit_seq"
    ).fetchall():
        item: dict[str, Any] = {
            "envelope": ve.parse_json_strict(env_json),
            "effect": ve.parse_json_strict(eff_json),
            "commitHash": chash,
        }
        if di_json is not None:
            item["decisionInput"] = ve.parse_json_strict(di_json)
        commits.append(item)
    receipts = [
        {"envelope": ve.parse_json_strict(ej), "receiptHash": rh}
        for rh, ej in conn.execute(
            "SELECT receipt_hash, envelope_json FROM wide_receipts ORDER BY commit_seq, receipt_id"
        ).fetchall()
    ]
    migrations = [
        {"record": ve.parse_json_strict(rj), "migrationHash": mh}
        for mh, rj in conn.execute(
            "SELECT migration_hash, record_json FROM wide_migrations ORDER BY migration_id"
        ).fetchall()
    ]
    conn.close()
    return (
        {
            "header": ve.parse_json_strict(hdr_json),
            "commits": commits,
            "receipts": receipts,
            "migrations": migrations,
            "chainRoot": chain_root,
            "logicalStateRoot": state_root,
        },
        ddl_fingerprint,
    )


def load_and_extract_sqlite_layout_b(export: dict[str, Any]) -> tuple[dict[str, Any], str]:
    """Store the same history in WITHOUT ROWID + interned string IDs + 32-byte BLOB hashes."""
    conn = sqlite3.connect(":memory:")
    conn.executescript(
        """
        CREATE TABLE intern_pool (
            str_id INTEGER PRIMARY KEY,
            raw_text TEXT NOT NULL UNIQUE
        );
        CREATE TABLE compact_meta (
            slot INTEGER PRIMARY KEY,
            header_sid INTEGER NOT NULL,
            chain_root_blob BLOB NOT NULL,
            state_root_blob BLOB NOT NULL
        ) WITHOUT ROWID;
        CREATE TABLE compact_commits (
            seq INTEGER PRIMARY KEY,
            hash_blob BLOB NOT NULL,
            env_sid INTEGER NOT NULL,
            eff_sid INTEGER NOT NULL,
            input_sid INTEGER
        ) WITHOUT ROWID;
        CREATE TABLE compact_receipts (
            ord_idx INTEGER PRIMARY KEY,
            hash_blob BLOB NOT NULL,
            env_sid INTEGER NOT NULL
        ) WITHOUT ROWID;
        CREATE TABLE compact_migrations (
            ord_idx INTEGER PRIMARY KEY,
            hash_blob BLOB NOT NULL,
            rec_sid INTEGER NOT NULL
        ) WITHOUT ROWID;
        """
    )
    pool: dict[str, int] = {}

    def intern(text: str) -> int:
        if text not in pool:
            sid = len(pool) + 1
            pool[text] = sid
            conn.execute("INSERT INTO intern_pool VALUES (?, ?)", (sid, text))
        return pool[text]

    conn.execute(
        "INSERT INTO compact_meta VALUES (0, ?, ?, ?)",
        (
            intern(ve.canonical_json_bytes(export["header"]).decode("utf-8")),
            bytes.fromhex(export["chainRoot"]),
            bytes.fromhex(export["logicalStateRoot"]),
        ),
    )
    for entry in export["commits"]:
        di = entry.get("decisionInput")
        conn.execute(
            "INSERT INTO compact_commits VALUES (?, ?, ?, ?, ?)",
            (
                entry["envelope"]["commitSeq"],
                bytes.fromhex(entry["commitHash"]),
                intern(ve.canonical_json_bytes(entry["envelope"]).decode("utf-8")),
                intern(ve.canonical_json_bytes(entry["effect"]).decode("utf-8")),
                intern(ve.canonical_json_bytes(di).decode("utf-8")) if di is not None else None,
            ),
        )
    for idx, rcpt in enumerate(export["receipts"]):
        conn.execute(
            "INSERT INTO compact_receipts VALUES (?, ?, ?)",
            (
                idx,
                bytes.fromhex(rcpt["receiptHash"]),
                intern(ve.canonical_json_bytes(rcpt["envelope"]).decode("utf-8")),
            ),
        )
    for idx, mig in enumerate(export["migrations"]):
        conn.execute(
            "INSERT INTO compact_migrations VALUES (?, ?, ?)",
            (
                idx,
                bytes.fromhex(mig["migrationHash"]),
                intern(ve.canonical_json_bytes(mig["record"]).decode("utf-8")),
            ),
        )

    ddl_rows = conn.execute(
        "SELECT sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name"
    ).fetchall()
    ddl_fingerprint = "\n".join(row[0] for row in ddl_rows)

    def lookup(sid: int) -> str:
        return conn.execute(
            "SELECT raw_text FROM intern_pool WHERE str_id = ?", (sid,)
        ).fetchone()[0]

    hdr_sid, chain_blob, state_blob = conn.execute(
        "SELECT header_sid, chain_root_blob, state_root_blob FROM compact_meta WHERE slot = 0"
    ).fetchone()
    commits = []
    for hblob, esid, fsid, isid in conn.execute(
        "SELECT hash_blob, env_sid, eff_sid, input_sid FROM compact_commits ORDER BY seq"
    ).fetchall():
        item: dict[str, Any] = {
            "envelope": ve.parse_json_strict(lookup(esid)),
            "effect": ve.parse_json_strict(lookup(fsid)),
            "commitHash": hblob.hex(),
        }
        if isid is not None:
            item["decisionInput"] = ve.parse_json_strict(lookup(isid))
        commits.append(item)
    receipts = [
        {"envelope": ve.parse_json_strict(lookup(esid)), "receiptHash": hblob.hex()}
        for hblob, esid in conn.execute(
            "SELECT hash_blob, env_sid FROM compact_receipts ORDER BY ord_idx"
        ).fetchall()
    ]
    migrations = [
        {"record": ve.parse_json_strict(lookup(rsid)), "migrationHash": hblob.hex()}
        for hblob, rsid in conn.execute(
            "SELECT hash_blob, rec_sid FROM compact_migrations ORDER BY ord_idx"
        ).fetchall()
    ]
    header_text = lookup(hdr_sid)
    conn.close()
    return (
        {
            "header": ve.parse_json_strict(header_text),
            "commits": commits,
            "receipts": receipts,
            "migrations": migrations,
            "chainRoot": chain_blob.hex(),
            "logicalStateRoot": state_blob.hex(),
        },
        ddl_fingerprint,
    )


def rechain_v2_epoch(
    epoch_export: dict[str, Any], initial_state: dict[str, Any] | None = None
) -> dict[str, Any]:
    """Deterministically recompute header genesisHash, commit hashes, receipts, and roots."""
    out = copy.deepcopy(epoch_export)
    hdr = out["header"]
    hdr["genesisHash"] = ve.compute_epoch_genesis_hash(hdr)
    cell_id = hdr["cellId"]
    state = copy.deepcopy(initial_state) if initial_state is not None else ve.empty_logical_state()
    prev_hash = hdr["genesisHash"]

    rcpt_by_seq = {r["envelope"]["commitSeq"]: r for r in out.get("receipts", [])}
    new_receipts = []

    for entry in out["commits"]:
        env = entry["envelope"]
        norm = ve.normalize_logical_effect(entry["effect"], cell_id)
        eff_digest = ve.domain_hash_hex(ve.DOMAIN_LOGICAL_EFFECT, norm)
        state = ve.apply_normalized_effect(state, norm)
        state_root = ve.compute_state_root(state)
        env["prevCommitHash"] = prev_hash
        env["effectDigest"] = eff_digest
        env["stateRoot"] = state_root
        if "decisionInput" in entry:
            env["decisionInputDigest"] = ve.decision_input_digest_hex(entry["decisionInput"])
        seq = env["commitSeq"]
        rcpt = rcpt_by_seq.get(seq)
        if rcpt is not None:
            renv = rcpt["envelope"]
            renv["effectDigest"] = eff_digest
            env["receiptDigest"] = ve.receipt_core_digest_hex(renv)
        chash = ve.validate_and_hash_commit_envelope(env)
        entry["commitHash"] = chash
        if rcpt is not None:
            rcpt["envelope"]["commitHash"] = chash
            _, rhash = ve.validate_and_hash_receipt(rcpt["envelope"])
            rcpt["receiptHash"] = rhash
            new_receipts.append(rcpt)
        prev_hash = chash

    out["receipts"] = new_receipts
    out["chainRoot"] = prev_hash
    out["logicalStateRoot"] = state_root
    return out


class TestFormatV2AntiGoodhartGates(unittest.TestCase):
    """Verifies all 6 Anti-Goodhart gates, Rust parity bounds, and fail-closed checks."""

    def test_gate1_canonical_chain_nfc_decimals_forbidden_keys_and_bijective_bindings(self) -> None:
        """Gate 1: chain, NFC dedup, delimiter/unit state roots, rust_decimal parity, bijective bindings."""
        export = load_vector("canonical_v15_export.json")
        result = ve.verify_single_epoch(export)
        self.assertEqual(result.epoch, 15)
        self.assertEqual(result.format_tag, ve.FORMAT_V15)
        self.assertEqual(result.commit_count, 2)
        self.assertEqual(result.chain_root, export["chainRoot"])
        self.assertEqual(result.state_root, export["logicalStateRoot"])
        self.assertEqual(set(result.receipt_hashes.keys()), {"rcpt-ord-001", "rcpt-mig-001"})
        self.assertEqual(set(result.migration_hashes.keys()), {"mig-2026-001"})

        self.assertEqual(
            export["commits"][0]["effect"]["quantityDeltas"][0]["delta"],
            decimal.Decimal("3.125"),
        )
        self.assertEqual(
            export["migrations"][0]["record"]["operations"][0]["defaultValue"],
            decimal.Decimal("12.345678901234567891"),
        )

        eff_nfc = {
            "facts": [
                {
                    "op": "create",
                    "target": {"objectType": "retail.Order", "key": "\u00e9"},
                    "property": None,
                    "value": None,
                    "values": {"label": "z"},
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
        eff_nfd = copy.deepcopy(eff_nfc)
        eff_nfd["facts"][0]["target"]["key"] = "e\u0301"
        state_nfc = ve.apply_normalized_effect(
            ve.empty_logical_state(), ve.normalize_logical_effect(eff_nfc, "cell-nfc-01")
        )
        state_nfd = ve.apply_normalized_effect(
            ve.empty_logical_state(), ve.normalize_logical_effect(eff_nfd, "cell-nfc-01")
        )
        self.assertEqual(ve.compute_state_root(state_nfc), ve.compute_state_root(state_nfd))
        state_dedup = ve.apply_normalized_effect(
            state_nfc, ve.normalize_logical_effect(eff_nfd, "cell-nfc-01")
        )
        self.assertEqual(len(state_dedup["facts"]), 1)
        self.assertEqual(ve.compute_state_root(state_dedup), ve.compute_state_root(state_nfc))

        eff_a = {
            "facts": [],
            "links": [],
            "markings": [],
            "consumedClaims": [
                {
                    "target": {"objectType": "retail.Order", "key": "k|x"},
                    "claimId": "y",
                    "mode": "exclusive",
                }
            ],
            "quantityDeltas": [],
            "timers": [],
            "outboxIntents": [],
            "definitions": [],
            "receipts": [],
        }
        eff_b = copy.deepcopy(eff_a)
        eff_b["consumedClaims"][0]["target"]["key"] = "k"
        eff_b["consumedClaims"][0]["claimId"] = "x|y"
        self.assertNotEqual(
            ve.compute_state_root(
                ve.apply_normalized_effect(
                    ve.empty_logical_state(), ve.normalize_logical_effect(eff_a, "cell-col-01")
                )
            ),
            ve.compute_state_root(
                ve.apply_normalized_effect(
                    ve.empty_logical_state(), ve.normalize_logical_effect(eff_b, "cell-col-01")
                )
            ),
        )

        qty_kg = {
            "facts": [],
            "links": [],
            "markings": [],
            "consumedClaims": [],
            "quantityDeltas": [
                {
                    "target": {"objectType": "retail.Order", "key": "ord-1"},
                    "poolId": "stock",
                    "property": "weight",
                    "delta": 1,
                    "unit": "kg",
                }
            ],
            "timers": [],
            "outboxIntents": [],
            "definitions": [],
            "receipts": [],
        }
        qty_each = copy.deepcopy(qty_kg)
        qty_each["quantityDeltas"][0]["unit"] = "each"
        self.assertNotEqual(
            ve.compute_state_root(
                ve.apply_normalized_effect(
                    ve.empty_logical_state(), ve.normalize_logical_effect(qty_kg, "cell-col-01")
                )
            ),
            ve.compute_state_root(
                ve.apply_normalized_effect(
                    ve.empty_logical_state(), ve.normalize_logical_effect(qty_each, "cell-col-01")
                )
            ),
        )

        self.assertEqual(
            ve.exact_decimal_add(
                decimal.Decimal("8"),
                decimal.Decimal("-0.1234567890123456789012345678"),
                "widened_case_1",
            ),
            decimal.Decimal("7.8765432109876543210987654322"),
        )
        self.assertEqual(
            ve.exact_decimal_add(
                decimal.Decimal("7922816252"),
                decimal.Decimal("-0.6000000000000000001"),
                "widened_case_2",
            ),
            decimal.Decimal("7922816251.3999999999999999999"),
        )
        with self.assertRaises(ve.VerificationError):
            ve.exact_decimal_add(
                decimal.Decimal("7922816251426433759354395033.5"),
                decimal.Decimal("0.5"),
                "scale_preserving_overflow",
            )

        forbidden_set = {
            "facts": [
                {
                    "op": "set",
                    "target": {"objectType": "retail.Order", "key": "ord-1"},
                    "property": "world",
                    "value": "leak",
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
            "definitions": [],
            "receipts": [],
        }
        with self.assertRaises(ve.VerificationError):
            ve.normalize_logical_effect(forbidden_set, "cell-primary-01")

        forbidden_marking = {
            "facts": [],
            "links": [],
            "markings": [
                {
                    "op": "apply",
                    "target": {"objectType": "retail.Order", "key": "ord-1"},
                    "property": "world",
                    "markingId": "finance.sensitive",
                }
            ],
            "consumedClaims": [],
            "quantityDeltas": [],
            "timers": [],
            "outboxIntents": [],
            "definitions": [],
            "receipts": [],
        }
        with self.assertRaises(ve.VerificationError):
            ve.normalize_logical_effect(forbidden_marking, "cell-primary-01")

        forbidden_outbox = {
            "facts": [],
            "links": [],
            "markings": [],
            "consumedClaims": [],
            "quantityDeltas": [],
            "timers": [],
            "outboxIntents": [
                {
                    "intentId": "lineage",
                    "target": {"objectType": "retail.Order", "key": "ord-1"},
                    "connectorId": "connector.email",
                    "payloadDigest": "0" * 64,
                }
            ],
            "definitions": [],
            "receipts": [],
        }
        with self.assertRaises(ve.VerificationError):
            ve.normalize_logical_effect(forbidden_outbox, "cell-primary-01")

        forbidden_def = {
            "facts": [],
            "links": [],
            "markings": [],
            "consumedClaims": [],
            "quantityDeltas": [],
            "timers": [],
            "outboxIntents": [],
            "definitions": [
                {
                    "permanentId": "world",
                    "kind": "entity",
                    "version": "1.0.0",
                    "definitionContentHash": "0" * 64,
                    "modelHash": "0" * 64,
                }
            ],
            "receipts": [],
        }
        with self.assertRaises(ve.VerificationError):
            ve.normalize_logical_effect(forbidden_def, "cell-primary-01")

        unknown_artifact_def = copy.deepcopy(forbidden_def)
        unknown_artifact_def["definitions"][0]["permanentId"] = "def_01H_unknown"
        unknown_artifact_def["definitions"][0]["kind"] = "unknown_artifact"
        with self.assertRaises(ve.VerificationError):
            ve.normalize_logical_effect(unknown_artifact_def, "cell-primary-01")

        with self.assertRaises(ve.VerificationError):
            ve.definition_content_hash("unknown_artifact", "def_01H_unknown", {"keys": []})
        with self.assertRaises(ve.VerificationError):
            ve.definition_content_hash("entity", "world", {"keys": []})

        forbidden_qty = {
            "facts": [],
            "links": [],
            "markings": [],
            "consumedClaims": [],
            "quantityDeltas": [
                {
                    "target": {"objectType": "retail.Order", "key": "ord-1"},
                    "poolId": "inventory.us_east",
                    "property": "world",
                    "delta": 1,
                    "unit": "each",
                }
            ],
            "timers": [],
            "outboxIntents": [],
            "definitions": [],
            "receipts": [],
        }
        with self.assertRaises(ve.VerificationError):
            ve.normalize_logical_effect(forbidden_qty, "cell-primary-01")

        forbidden_rcpt_ref = {
            "facts": [],
            "links": [],
            "markings": [],
            "consumedClaims": [],
            "quantityDeltas": [],
            "timers": [],
            "outboxIntents": [],
            "definitions": [],
            "receipts": [
                {
                    "receiptId": "world",
                    "receiptDigest": "0" * 64,
                    "actionId": "retail.approve_order",
                }
            ],
        }
        with self.assertRaises(ve.VerificationError):
            ve.normalize_logical_effect(forbidden_rcpt_ref, "cell-primary-01")

        forbidden_rcpt_env = copy.deepcopy(export["receipts"][0]["envelope"])
        forbidden_rcpt_env["receiptId"] = "world"
        with self.assertRaises(ve.VerificationError):
            ve.validate_and_hash_receipt(forbidden_rcpt_env)

        for bad_ts in (
            "not-a-time",
            "2026-02-30T00:00:00Z",
            "2026-12-29 18:00:00Z",
            "2026-12-29T18:00:00Z\n",
        ):
            bad_commit_ts = copy.deepcopy(export["commits"][0]["envelope"])
            bad_commit_ts["recordedAtUtc"] = bad_ts
            with self.assertRaises(ve.VerificationError):
                ve.validate_and_hash_commit_envelope(bad_commit_ts)

            bad_header_ts = copy.deepcopy(export["header"])
            bad_header_ts["openedAtUtc"] = bad_ts
            with self.assertRaises(ve.VerificationError):
                ve.compute_epoch_genesis_hash(bad_header_ts)

            bad_mig_ts = copy.deepcopy(export["migrations"][0]["record"])
            bad_mig_ts["appliedAtUtc"] = bad_ts
            with self.assertRaises(ve.VerificationError):
                ve.validate_and_hash_migration(bad_mig_ts)

            bad_timer_eff = copy.deepcopy(export["commits"][0]["effect"])
            bad_timer_eff["timers"][0]["dueAtUtc"] = bad_ts
            with self.assertRaises(ve.VerificationError):
                ve.normalize_logical_effect(bad_timer_eff, "cell-primary-01")

        null_chain_root = copy.deepcopy(export)
        null_chain_root["chainRoot"] = None
        with self.assertRaises(ve.VerificationError):
            ve.verify_single_epoch(null_chain_root)

        null_state_root = copy.deepcopy(export)
        null_state_root["logicalStateRoot"] = None
        with self.assertRaises(ve.VerificationError):
            ve.verify_single_epoch(null_state_root)

        multi_sample = load_vector("epoch_transitions_v14_v15_v16.json")
        bad_trans_fmt = copy.deepcopy(multi_sample["transitions"][0])
        bad_trans_fmt["format"] = "invalid"
        with self.assertRaises(ve.VerificationError):
            ve.epoch_transition_preimage_digest(bad_trans_fmt)

        for bad_nested in (
            {"nested": {"ddlSql": "CREATE TABLE x(a INT)"}},
            {"nested": {"world": "w1"}},
            {"nested": {"huge": 1 << 200}},
            {"nested": {"tooPrecise": decimal.Decimal("0." + ("0" * 39) + "1")}},
            {"nested": {"floatVal": 0.5}},
        ):
            with self.assertRaises(ve.VerificationError):
                ve.validate_runtime_value(bad_nested, "nested_test")

        for invalid_cell in (
            "",
            "0",
            "0000",
            "00000000000000000000000000000000",
            "00000000-0000-0000-0000-000000000000",
            "CELL-UPPER",
            "-leading-dash",
            "trailing-dash-",
            "cell with space",
            "a" * 129,
        ):
            with self.assertRaises(ve.VerificationError):
                ve.validate_cell_id(invalid_cell)

        with self.assertRaises(ve.VerificationError):
            ve.normalize_qualified_ref(
                {"objectType": "retail.Order", "key": "ord-1", "generation": 1},
                "cell-primary-01",
            )

        string_delta = copy.deepcopy(export)
        string_delta["commits"][0]["effect"]["quantityDeltas"][0]["delta"] = "3.125"
        with self.assertRaises(ve.VerificationError):
            ve.verify_single_epoch(string_delta)

        overflow_u64 = copy.deepcopy(export)
        overflow_u64["commits"][0]["envelope"]["generation"] = 1 << 64
        with self.assertRaises(ve.VerificationError):
            ve.verify_single_epoch(overflow_u64)

        deleted_last_receipt = copy.deepcopy(export)
        deleted_last_receipt["receipts"] = [deleted_last_receipt["receipts"][0]]
        with self.assertRaises(ve.VerificationError):
            ve.verify_single_epoch(deleted_last_receipt)

        forged_action_receipt = copy.deepcopy(export)
        forged_action_receipt["receipts"][1]["envelope"]["actionId"] = "retail.forged_action"
        _, forged_hash = ve.validate_and_hash_receipt(
            forged_action_receipt["receipts"][1]["envelope"]
        )
        forged_action_receipt["receipts"][1]["receiptHash"] = forged_hash
        with self.assertRaises(ve.VerificationError):
            ve.verify_single_epoch(forged_action_receipt)

        invented_receipt = copy.deepcopy(export)
        extra = copy.deepcopy(invented_receipt["receipts"][1])
        extra["envelope"]["receiptId"] = "rcpt-invented-999"
        _, extra_hash = ve.validate_and_hash_receipt(extra["envelope"])
        extra["receiptHash"] = extra_hash
        invented_receipt["receipts"].append(extra)
        with self.assertRaises(ve.VerificationError):
            ve.verify_single_epoch(invented_receipt)

        deleted_migrations = copy.deepcopy(export)
        deleted_migrations["migrations"] = []
        with self.assertRaises(ve.VerificationError):
            ve.verify_single_epoch(deleted_migrations)

        dup_migration = copy.deepcopy(export)
        dup_migration["migrations"].append(copy.deepcopy(dup_migration["migrations"][0]))
        with self.assertRaises(ve.VerificationError):
            ve.verify_single_epoch(dup_migration)

    def test_gate2_real_sqlite_layout_and_unison_source_independence(self) -> None:
        """Gate 2: two distinct real SQLite schemas + 1-vs-6 file reference grammar extraction."""
        base = load_vector("canonical_v15_export.json")
        extracted_a, ddl_a = load_and_extract_sqlite_layout_a(base)
        extracted_b, ddl_b = load_and_extract_sqlite_layout_b(base)

        self.assertNotEqual(ddl_a, ddl_b)
        self.assertIn("CREATE INDEX", ddl_a)
        self.assertIn("WITHOUT ROWID", ddl_b)

        res_a = ve.verify_single_epoch(extracted_a)
        res_b = ve.verify_single_epoch(extracted_b)

        self.assertEqual(res_a.chain_root, res_b.chain_root)
        self.assertEqual(res_a.state_root, res_b.state_root)
        self.assertEqual(res_a.commit_hashes, res_b.commit_hashes)
        self.assertEqual(res_a.receipt_hashes, res_b.receipt_hashes)
        self.assertEqual(res_a.migration_hashes, res_b.migration_hashes)

        layout_a = load_vector("layout_a_export.json")
        layout_b = load_vector("layout_b_export.json")
        vec_a = ve.verify_single_epoch(layout_a)
        vec_b = ve.verify_single_epoch(layout_b)
        self.assertEqual(vec_a.chain_root, vec_b.chain_root)
        self.assertEqual(vec_a.state_root, vec_b.state_root)
        self.assertEqual(vec_a.chain_root, res_a.chain_root)

        for forbidden_key in ("ddlSql", "ddlHash", "world", "lineage"):
            tampered_effect = copy.deepcopy(base)
            tampered_effect["commits"][0]["effect"][forbidden_key] = "injected"
            with self.assertRaises(ve.VerificationError):
                ve.verify_single_epoch(tampered_effect)

            tampered_env = copy.deepcopy(base)
            tampered_env["commits"][0]["envelope"][forbidden_key] = "injected"
            with self.assertRaises(ve.VerificationError):
                ve.verify_single_epoch(tampered_env)

        single_file_ts = {
            "src/order.ts": (
                "// single-file TypeScript layout\n"
                "export entity Order @id(def_01H_retail_order)\n"
                "prop prop_01_status enum(draft, approved, shipped)\n"
                "prop prop_02_total decimal(scale=2)\n"
                "key primary\n"
            )
        }
        split_six_file_norn = {
            "domain/order/a.norn": "// split header with renamed alias\nentity SalesOrderRenamed @id(def_01H_retail_order)\n",
            "domain/order/b.norn": "\n\nprop prop_02_total decimal(scale=2) // moved to file b\n",
            "domain/order/c.norn": "prop prop_01_status enum(draft, approved, shipped)\n",
            "domain/order/d.norn": "// extra comments only\n",
            "domain/order/e.norn": "key primary\n",
            "domain/order/f.norn": "\n",
        }
        pre_ts = extract_canonical_definition(single_file_ts)
        pre_norn = extract_canonical_definition(split_six_file_norn)
        self.assertEqual(
            ve.definition_content_hash(pre_ts["kind"], pre_ts["permanentId"], pre_ts["semanticIr"]),
            ve.definition_content_hash(
                pre_norn["kind"], pre_norn["permanentId"], pre_norn["semanticIr"]
            ),
        )

    def test_gate3_complete_field_coverage_and_migration_digest_binding(self) -> None:
        """Gate 3: flipping/omitting EVERY field + recomputing migrationHash after edits fails."""
        base = load_vector("canonical_v15_export.json")
        ve.verify_single_epoch(base)

        self.assertEqual(set(base["header"].keys()), ve.EPOCH_HEADER_KEYS)
        for field, val in base["header"].items():
            omitted = copy.deepcopy(base)
            del omitted["header"][field]
            with self.assertRaises(ve.VerificationError, msg=f"omitted header.{field}"):
                ve.verify_single_epoch(omitted)

            flipped = copy.deepcopy(base)
            flipped["header"][field] = flip_value(val, field)
            with self.assertRaises(ve.VerificationError, msg=f"flipped header.{field}"):
                ve.verify_single_epoch(flipped)

        self.assertEqual(set(base["header"]["evaluatorPin"].keys()), ve.EVALUATOR_PIN_KEYS)
        for field, val in base["header"]["evaluatorPin"].items():
            omitted = copy.deepcopy(base)
            del omitted["header"]["evaluatorPin"][field]
            with self.assertRaises(ve.VerificationError, msg=f"omitted evaluatorPin.{field}"):
                ve.verify_single_epoch(omitted)

            flipped = copy.deepcopy(base)
            flipped["header"]["evaluatorPin"][field] = flip_value(val, field)
            with self.assertRaises(ve.VerificationError, msg=f"flipped evaluatorPin.{field}"):
                ve.verify_single_epoch(flipped)

        for field in sorted(ve.LOGICAL_EFFECT_KEYS):
            commit_idx = 1 if field == "receipts" else 0
            self.assertTrue(
                base["commits"][commit_idx]["effect"][field],
                f"golden vector must populate logicalEffect.{field}",
            )
            omitted = copy.deepcopy(base)
            del omitted["commits"][commit_idx]["effect"][field]
            with self.assertRaises(ve.VerificationError, msg=f"omitted logicalEffect.{field}"):
                ve.verify_single_epoch(omitted)

            emptied = copy.deepcopy(base)
            emptied["commits"][commit_idx]["effect"][field] = []
            with self.assertRaises(ve.VerificationError, msg=f"emptied logicalEffect.{field}"):
                ve.verify_single_epoch(emptied)

            first_item = base["commits"][commit_idx]["effect"][field][0]
            for sub_key, sub_val in first_item.items():
                sub_omitted = copy.deepcopy(base)
                del sub_omitted["commits"][commit_idx]["effect"][field][0][sub_key]
                with self.assertRaises(
                    ve.VerificationError, msg=f"omitted logicalEffect.{field}[0].{sub_key}"
                ):
                    ve.verify_single_epoch(sub_omitted)

                sub_flipped = copy.deepcopy(base)
                sub_flipped["commits"][commit_idx]["effect"][field][0][sub_key] = flip_value(
                    sub_val, sub_key
                )
                with self.assertRaises(
                    ve.VerificationError, msg=f"flipped logicalEffect.{field}[0].{sub_key}"
                ):
                    ve.verify_single_epoch(sub_flipped)

        envelope_c2 = base["commits"][1]["envelope"]
        self.assertEqual(set(envelope_c2.keys()), ve.COMMIT_V15_KEYS)
        for reserved in (
            "receiptDigest",
            "migrationDigest",
            "changeId",
            "intentDigest",
            "authorityDigest",
            "traceDigest",
            "decisionInputDigest",
        ):
            self.assertIsNotNone(envelope_c2[reserved])

        for field, val in envelope_c2.items():
            omitted = copy.deepcopy(base)
            del omitted["commits"][1]["envelope"][field]
            with self.assertRaises(ve.VerificationError, msg=f"omitted envelope.{field}"):
                ve.verify_single_epoch(omitted)

            flipped = copy.deepcopy(base)
            flipped["commits"][1]["envelope"][field] = flip_value(val, field)
            with self.assertRaises(ve.VerificationError, msg=f"flipped envelope.{field}"):
                ve.verify_single_epoch(flipped)

        for label, mutator in (
            ("rename_field.newName", lambda m: m["operations"][1].__setitem__("newName", "forged_total")),
            ("add_field.defaultValue", lambda m: m["operations"][0].__setitem__("defaultValue", decimal.Decimal("99.5"))),
            ("appliedAtUtc", lambda m: m.__setitem__("appliedAtUtc", "2027-01-01T00:00:00Z")),
            ("changeId", lambda m: m.__setitem__("changeId", "chg_forged_999")),
            ("migrationId", lambda m: m.__setitem__("migrationId", "mig-forged-999")),
        ):
            tampered = copy.deepcopy(base)
            mutator(tampered["migrations"][0]["record"])
            tampered["migrations"][0]["migrationHash"] = ve.validate_and_hash_migration(
                tampered["migrations"][0]["record"]
            )
            with self.assertRaises(
                ve.VerificationError, msg=f"recomputed migrationHash bypassed for {label}"
            ):
                ve.verify_single_epoch(tampered)

        receipt = base["receipts"][0]["envelope"]
        self.assertEqual(set(receipt.keys()), ve.RECEIPT_V15_KEYS)
        for field, val in receipt.items():
            omitted = copy.deepcopy(base)
            del omitted["receipts"][0]["envelope"][field]
            with self.assertRaises(ve.VerificationError, msg=f"omitted receipt.{field}"):
                ve.verify_single_epoch(omitted)

            flipped = copy.deepcopy(base)
            flipped["receipts"][0]["envelope"][field] = flip_value(val, field)
            with self.assertRaises(ve.VerificationError, msg=f"flipped receipt.{field}"):
                ve.verify_single_epoch(flipped)

        migration = base["migrations"][0]["record"]
        self.assertEqual(set(migration.keys()), ve.MIGRATION_KEYS)
        for field, val in migration.items():
            omitted = copy.deepcopy(base)
            del omitted["migrations"][0]["record"][field]
            with self.assertRaises(ve.VerificationError, msg=f"omitted migration.{field}"):
                ve.verify_single_epoch(omitted)

            flipped = copy.deepcopy(base)
            flipped["migrations"][0]["record"][field] = flip_value(val, field)
            with self.assertRaises(ve.VerificationError, msg=f"flipped migration.{field}"):
                ve.verify_single_epoch(flipped)

        ops = migration["operations"]
        self.assertEqual({op["op"] for op in ops}, set(ve.SEMANTIC_CHANGE_OP_SCHEMAS.keys()))
        for idx, op_item in enumerate(ops):
            dropped_op = copy.deepcopy(base)
            del dropped_op["migrations"][0]["record"]["operations"][idx]
            with self.assertRaises(ve.VerificationError, msg=f"omitted op {op_item['op']}"):
                ve.verify_single_epoch(dropped_op)

            for op_key, op_val in op_item.items():
                omitted_field = copy.deepcopy(base)
                del omitted_field["migrations"][0]["record"]["operations"][idx][op_key]
                with self.assertRaises(
                    ve.VerificationError, msg=f"omitted {op_item['op']}.{op_key}"
                ):
                    ve.verify_single_epoch(omitted_field)

                flipped_field = copy.deepcopy(base)
                flipped_field["migrations"][0]["record"]["operations"][idx][op_key] = flip_value(
                    op_val, op_key
                )
                with self.assertRaises(
                    ve.VerificationError, msg=f"flipped {op_item['op']}.{op_key}"
                ):
                    ve.verify_single_epoch(flipped_field)

        multi = load_vector("epoch_transitions_v14_v15_v16.json")
        trans = multi["transitions"][0]
        for field, val in trans.items():
            omitted = copy.deepcopy(multi)
            del omitted["transitions"][0][field]
            with self.assertRaises(ve.VerificationError, msg=f"omitted transition.{field}"):
                ve.verify_multi_epoch_bundle(omitted, SIGNATURE_VERIFIER)

            flipped = copy.deepcopy(multi)
            flipped["transitions"][0][field] = flip_value(val, field)
            with self.assertRaises(ve.VerificationError, msg=f"flipped transition.{field}"):
                ve.verify_multi_epoch_bundle(flipped, SIGNATURE_VERIFIER)

        for sig_field, sig_val in trans["signature"].items():
            omitted = copy.deepcopy(multi)
            del omitted["transitions"][0]["signature"][sig_field]
            with self.assertRaises(ve.VerificationError):
                ve.verify_multi_epoch_bundle(omitted, SIGNATURE_VERIFIER)

            flipped = copy.deepcopy(multi)
            flipped["transitions"][0]["signature"][sig_field] = flip_value(sig_val, sig_field)
            with self.assertRaises(ve.VerificationError):
                ve.verify_multi_epoch_bundle(flipped, SIGNATURE_VERIFIER)

        split = load_vector("split_drill_export.json")
        fwd = split["splitForwardings"][0]
        for field, val in fwd.items():
            omitted = copy.deepcopy(split)
            del omitted["splitForwardings"][0][field]
            with self.assertRaises(ve.VerificationError, msg=f"omitted split.{field}"):
                ve.verify_split_bundle(omitted, SIGNATURE_VERIFIER)

            flipped = copy.deepcopy(split)
            flipped["splitForwardings"][0][field] = flip_value(val, field)
            with self.assertRaises(ve.VerificationError, msg=f"flipped split.{field}"):
                ve.verify_split_bundle(flipped, SIGNATURE_VERIFIER)

        for ref_field, ref_val in fwd["preservedOriginRef"].items():
            omitted = copy.deepcopy(split)
            del omitted["splitForwardings"][0]["preservedOriginRef"][ref_field]
            with self.assertRaises(ve.VerificationError):
                ve.verify_split_bundle(omitted, SIGNATURE_VERIFIER)

            flipped = copy.deepcopy(split)
            flipped["splitForwardings"][0]["preservedOriginRef"][ref_field] = flip_value(
                ref_val, ref_field
            )
            with self.assertRaises(ve.VerificationError):
                ve.verify_split_bundle(flipped, SIGNATURE_VERIFIER)

    def test_gate4_real_archived_evaluator_arithmetic_traps_and_planted_lie(self) -> None:
        """Gate 4: rule-spec audit on canonical & planted-lie exports, repinning, and arithmetic traps."""
        canonical = load_vector("canonical_v15_export.json")
        canon_audit = ve.audit_epoch_offline(canonical, ARCHIVED_EVALUATORS)
        self.assertEqual(canon_audit["status"], "verified")
        self.assertEqual(canon_audit["checkedCommits"], 2)

        planted = load_vector("planted_lie_export.json")
        chain_res = ve.verify_single_epoch(planted)
        self.assertEqual(chain_res.commit_count, 3)

        audit_mismatch = ve.audit_epoch_offline(planted, ARCHIVED_EVALUATORS)
        self.assertEqual(audit_mismatch["status"], "mismatch")
        self.assertEqual(audit_mismatch["commitSeq"], 2)
        self.assertNotEqual(
            audit_mismatch["expectedEffectDigest"], audit_mismatch["observedEffectDigest"]
        )

        tampered_input = copy.deepcopy(planted)
        tampered_input["commits"][0]["decisionInput"]["qty"] = 99
        with self.assertRaises(ve.VerificationError):
            ve.verify_single_epoch(tampered_input)

        audit_missing = ve.audit_epoch_offline(planted, {})
        self.assertEqual(audit_missing["status"], "unavailable")
        self.assertEqual(audit_missing["reason"], "missing_archived_evaluator")
        self.assertIn(audit_missing["reason"], ve.AUDIT_UNAVAILABLE_REASONS)

        pinned_sha = planted["header"]["evaluatorPin"]["evaluatorSha256"]
        audit_corrupt = ve.audit_epoch_offline(planted, {pinned_sha: b"tampered-junk-bytes"})
        self.assertEqual(audit_corrupt["status"], "unavailable")
        self.assertEqual(audit_corrupt["reason"], "evaluator_digest_mismatch")
        self.assertIn(audit_corrupt["reason"], ve.AUDIT_UNAVAILABLE_REASONS)

        bundle = load_vector("epoch_transitions_v14_v15_v16.json")
        v14 = copy.deepcopy(bundle["epochs"][0])
        honest_v14 = ve.audit_epoch_offline(v14, ARCHIVED_EVALUATORS)
        self.assertEqual(honest_v14["status"], "verified")
        self.assertEqual(honest_v14["checkedCommits"], 1)

        alt_action_bytes = ve.canonical_json_bytes(
            {
                "evaluatorVersion": "v14",
                "abiVersion": "abi/1",
                "codecVersion": "codec/1",
                "feeBps": 0,
                "currency": "USD",
                "orderAction": "retail.different_action",
            }
        )
        alt_action_sha = hashlib.sha256(alt_action_bytes).hexdigest()

        repinned_v14 = copy.deepcopy(v14)
        repinned_v14["header"]["evaluatorPin"]["evaluatorSha256"] = alt_action_sha
        with self.assertRaises(ve.VerificationError):
            ve.audit_epoch_offline(repinned_v14, {alt_action_sha: alt_action_bytes})

        rechained_wrong_action = copy.deepcopy(v14)
        rechained_wrong_action["header"]["evaluatorPin"]["evaluatorSha256"] = alt_action_sha
        rechained_wrong_action = rechain_v2_epoch(rechained_wrong_action)
        action_audit = ve.audit_epoch_offline(
            rechained_wrong_action, {alt_action_sha: alt_action_bytes}
        )
        self.assertEqual(action_audit["status"], "unavailable")
        self.assertEqual(action_audit["reason"], "evaluator_execution_failed")
        self.assertIn(action_audit["reason"], ve.AUDIT_UNAVAILABLE_REASONS)

        missing_field_v14 = copy.deepcopy(v14)
        del missing_field_v14["commits"][0]["decisionInput"]["unitPrice"]
        missing_field_v14 = rechain_v2_epoch(missing_field_v14)
        missing_field_audit = ve.audit_epoch_offline(missing_field_v14, ARCHIVED_EVALUATORS)
        self.assertEqual(missing_field_audit["status"], "unavailable")
        self.assertEqual(missing_field_audit["reason"], "evaluator_execution_failed")

        extreme_arith = copy.deepcopy(v14)
        extreme_arith["commits"][0]["decisionInput"]["qty"] = (1 << 64) - 1
        extreme_arith["commits"][0]["decisionInput"]["unitPrice"] = (1 << 96) - 1
        extreme_arith = rechain_v2_epoch(extreme_arith)
        arith_audit = ve.audit_epoch_offline(extreme_arith, ARCHIVED_EVALUATORS)
        self.assertEqual(arith_audit["status"], "unavailable")
        self.assertEqual(arith_audit["reason"], "evaluator_execution_failed")

        for bad_field in ("customerCell", "orderKey", "outboxPayloadDigest"):
            bad_replayed = copy.deepcopy(canonical)
            bad_replayed["commits"] = [bad_replayed["commits"][0]]
            bad_replayed["receipts"] = [bad_replayed["receipts"][0]]
            bad_replayed["migrations"] = []
            bad_replayed["commits"][0]["decisionInput"][bad_field] = ""
            bad_replayed = rechain_v2_epoch(bad_replayed)
            bad_replay_audit = ve.audit_epoch_offline(bad_replayed, ARCHIVED_EVALUATORS)
            self.assertEqual(bad_replay_audit["status"], "unavailable")
            self.assertEqual(bad_replay_audit["reason"], "evaluator_execution_failed")
            self.assertIn(bad_replay_audit["reason"], ve.AUDIT_UNAVAILABLE_REASONS)

    def test_gate5_epoch_transitions_mandatory_signed_checkpoint_and_fail_closed(self) -> None:
        """Gate 5: v14->v15->v16, mandatory signed checkpoint on truncated v16, fail-closed signatures."""
        bundle = load_vector("epoch_transitions_v14_v15_v16.json")

        with self.assertRaises(ve.VerificationError):
            ve.verify_multi_epoch_bundle(bundle, None)
        with self.assertRaises(ve.VerificationError):
            ve.verify_multi_epoch_bundle(bundle, WRONG_KEY_VERIFIER)

        results = ve.verify_multi_epoch_bundle(bundle, SIGNATURE_VERIFIER)
        self.assertEqual([r.epoch for r in results], [14, 15, 16])
        self.assertEqual(
            [r.format_tag for r in results], [ve.FORMAT_V14, ve.FORMAT_V15, ve.FORMAT_V16]
        )

        self.assertEqual(
            ve.find_fact_in_state(
                results[0].final_state, "cell-epoch-01", "retail.Order", "ord-legacy-1"
            )["total"],
            "100",
        )
        self.assertEqual(
            ve.find_fact_in_state(
                results[1].final_state, "cell-epoch-01", "retail.Order", "ord-v15-2"
            )["total"],
            "101",
        )
        self.assertEqual(
            ve.find_fact_in_state(
                results[2].final_state, "cell-epoch-01", "retail.Order", "ord-v16-3"
            )["total"],
            "102.5",
        )

        audit_v14 = ve.audit_epoch_offline(bundle["epochs"][0], ARCHIVED_EVALUATORS)
        audit_v15 = ve.audit_epoch_offline(
            bundle["epochs"][1], ARCHIVED_EVALUATORS, initial_state=results[0].final_state
        )
        audit_v16 = ve.audit_epoch_offline(
            bundle["epochs"][2], ARCHIVED_EVALUATORS, initial_state=results[1].final_state
        )
        self.assertEqual(audit_v14["status"], "verified")
        self.assertEqual(audit_v15["status"], "verified")
        self.assertEqual(audit_v16["status"], "verified")

        truncated_v16_bundle = {
            "epochs": [bundle["epochs"][2]],
            "transitions": [],
            "checkpointTransition": bundle["transitions"][1],
            "initialCheckpointState": bundle["checkpointSnapshots"]["afterEpoch15"],
        }
        truncated_res = ve.verify_multi_epoch_bundle(truncated_v16_bundle, SIGNATURE_VERIFIER)
        self.assertEqual(truncated_res[0].chain_root, results[2].chain_root)
        self.assertEqual(truncated_res[0].state_root, results[2].state_root)

        rechained_v16_only = copy.deepcopy(bundle["epochs"][2])
        rechained_v16_only["header"]["prevEpochChainRoot"] = None
        rechained_v16_only["commits"][0]["envelope"]["commitSeq"] = 1
        rechained_v16_only["receipts"][0]["envelope"]["commitSeq"] = 1
        rechained_v16_only = rechain_v2_epoch(
            rechained_v16_only, initial_state=ve.empty_logical_state()
        )
        with self.assertRaises(ve.VerificationError):
            ve.verify_multi_epoch_bundle(
                {"epochs": [rechained_v16_only], "transitions": []},
                SIGNATURE_VERIFIER,
            )

        unsigned_cp = copy.deepcopy(truncated_v16_bundle)
        del unsigned_cp["checkpointTransition"]
        with self.assertRaises(ve.VerificationError):
            ve.verify_multi_epoch_bundle(unsigned_cp, SIGNATURE_VERIFIER)

        forged_cp_state = copy.deepcopy(truncated_v16_bundle)
        for entry in forged_cp_state["initialCheckpointState"]["facts"]:
            if entry["target"]["key"] == "ord-v15-2":
                entry["values"]["total"] = "0"
        with self.assertRaises(ve.VerificationError):
            ve.verify_multi_epoch_bundle(forged_cp_state, SIGNATURE_VERIFIER)

        forged_cp_sig = copy.deepcopy(truncated_v16_bundle)
        forged_cp_sig["checkpointTransition"]["signature"]["signatureHex"] = "0" * 64
        with self.assertRaises(ve.VerificationError):
            ve.verify_multi_epoch_bundle(forged_cp_sig, SIGNATURE_VERIFIER)

        cell_mismatch = copy.deepcopy(bundle)
        cell_mismatch["epochs"][1]["header"]["cellId"] = "cell-rogue-99"
        with self.assertRaises(ve.VerificationError):
            ve.verify_multi_epoch_bundle(cell_mismatch, SIGNATURE_VERIFIER)

    def test_gate6_split_drill_full_transfer_single_writer_and_canonical_equality(self) -> None:
        """Gate 6: single-writer rule, full 6-component canonical transfer, bool-vs-int, epoch match."""
        bundle = load_vector("split_drill_export.json")

        with self.assertRaises(ve.VerificationError):
            ve.verify_split_bundle(bundle, None)
        with self.assertRaises(ve.VerificationError):
            ve.verify_split_bundle(bundle, WRONG_KEY_VERIFIER)

        origin_res, target_res = ve.verify_split_bundle(bundle, SIGNATURE_VERIFIER)
        split_records = bundle["splitForwardings"]

        moved_obj = ve.find_fact_in_state(
            target_res.final_state, "cell-beta", "retail.Order", "ord-200"
        )
        self.assertIsNotNone(moved_obj)
        self.assertEqual(moved_obj["total"], "200")
        self.assertEqual(moved_obj["currency"], "USD")
        self.assertIs(moved_obj["expedited"], True)
        self.assertEqual(moved_obj["status"], "shipped")

        for pre_raw, post_raw in zip(
            bundle["rawHistoricalReceiptsPreSplit"],
            bundle["rawHistoricalReceiptsPostSplit"],
            strict=True,
        ):
            self.assertEqual(pre_raw.encode("utf-8"), post_raw.encode("utf-8"))

        local_ref_on_alpha = {"objectType": "retail.Order", "key": "ord-200"}
        explicit_ref_on_beta = {
            "ownerCell": "cell-alpha",
            "objectType": "retail.Order",
            "key": "ord-200",
        }
        origin_ref_hash = ve.normalized_fact_ref_hash(split_records[0]["preservedOriginRef"])
        self.assertEqual(ve.fact_ref_hash(local_ref_on_alpha, "cell-alpha"), origin_ref_hash)
        self.assertEqual(ve.fact_ref_hash(explicit_ref_on_beta, "cell-beta"), origin_ref_hash)

        self.assertEqual(
            ve.resolve_fact_owner(local_ref_on_alpha, "cell-alpha", split_records),
            "cell-beta",
        )
        self.assertEqual(
            ve.resolve_fact_owner(explicit_ref_on_beta, "cell-beta", split_records),
            "cell-beta",
        )
        self.assertEqual(
            ve.resolve_fact_owner(
                {"objectType": "retail.Order", "key": "ord-100"},
                "cell-alpha",
                split_records,
            ),
            "cell-alpha",
        )
        self.assertEqual(set(origin_res.receipt_hashes.keys()), {"rcpt-ord-100", "rcpt-ord-200"})
        self.assertEqual(
            set(target_res.receipt_hashes.keys()),
            {"rcpt-ord-200-import", "rcpt-ord-200-post-split"},
        )

        foreign_origin_write = copy.deepcopy(bundle["originCell"]["commits"][1]["effect"])
        foreign_origin_write["facts"][0]["target"]["ownerCell"] = "cell-beta"
        with self.assertRaises(ve.VerificationError):
            ve.normalize_logical_effect(foreign_origin_write, "cell-alpha")

        foreign_target_write = copy.deepcopy(bundle["targetCell"]["commits"][1]["effect"])
        foreign_target_write["facts"][0]["target"]["ownerCell"] = "cell-alpha"
        with self.assertRaises(ve.VerificationError):
            ve.normalize_logical_effect(foreign_target_write, "cell-beta")

        bool_as_int = copy.deepcopy(bundle)
        bool_as_int["targetCell"]["commits"][0]["effect"]["facts"][0]["values"]["expedited"] = 1
        bool_as_int["targetCell"] = rechain_v2_epoch(bool_as_int["targetCell"])
        with self.assertRaises(ve.VerificationError):
            ve.verify_split_bundle(bool_as_int, SIGNATURE_VERIFIER)

        for dropped_component in ("markings", "quantityDeltas", "consumedClaims", "timers", "links"):
            dropped = copy.deepcopy(bundle)
            dropped["targetCell"]["commits"][0]["effect"][dropped_component] = []
            dropped["targetCell"] = rechain_v2_epoch(dropped["targetCell"])
            with self.assertRaises(
                ve.VerificationError, msg=f"allowed dropping {dropped_component} during split"
            ):
                ve.verify_split_bundle(dropped, SIGNATURE_VERIFIER)

        qty_before_import = copy.deepcopy(bundle)
        early_qty_commit = copy.deepcopy(qty_before_import["targetCell"]["commits"][0])
        early_qty_commit["envelope"]["commitSeq"] = 1
        early_qty_commit["envelope"]["receiptDigest"] = None
        early_qty_commit["effect"] = {
            "facts": [],
            "links": [],
            "markings": [],
            "consumedClaims": [],
            "quantityDeltas": [
                {
                    "target": {"ownerCell": "cell-beta", "objectType": "retail.Order", "key": "ord-200"},
                    "poolId": "inventory.us_east",
                    "property": "reserved_units",
                    "delta": 1,
                    "unit": "each",
                }
            ],
            "timers": [],
            "outboxIntents": [],
            "definitions": [],
            "receipts": [],
        }
        qty_before_import["targetCell"]["commits"][0]["envelope"]["commitSeq"] = 2
        qty_before_import["targetCell"]["commits"][1]["envelope"]["commitSeq"] = 3
        qty_before_import["targetCell"]["receipts"][0]["envelope"]["commitSeq"] = 2
        qty_before_import["targetCell"]["receipts"][1]["envelope"]["commitSeq"] = 3
        qty_before_import["targetCell"]["commits"].insert(0, early_qty_commit)
        qty_before_import["targetCell"] = rechain_v2_epoch(qty_before_import["targetCell"])
        with self.assertRaises(ve.VerificationError):
            ve.verify_split_bundle(qty_before_import, SIGNATURE_VERIFIER)

        wrong_import_total = copy.deepcopy(bundle)
        wrong_import_total["targetCell"]["commits"][0]["effect"]["facts"][0]["values"]["total"] = "1"
        wrong_import_total["targetCell"] = rechain_v2_epoch(wrong_import_total["targetCell"])
        with self.assertRaises(ve.VerificationError):
            ve.verify_split_bundle(wrong_import_total, SIGNATURE_VERIFIER)

        missing_import = copy.deepcopy(bundle)
        missing_import["targetCell"]["commits"] = [
            {
                "envelope": copy.deepcopy(missing_import["targetCell"]["commits"][0]["envelope"]),
                "effect": {
                    "facts": [
                        {
                            "op": "create",
                            "target": {
                                "ownerCell": "cell-beta",
                                "objectType": "retail.Order",
                                "key": "ord-999",
                            },
                            "property": None,
                            "value": None,
                            "values": {"status": "open", "total": "50", "currency": "USD"},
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
                },
                "commitHash": "0" * 64,
            }
        ]
        missing_import["targetCell"]["commits"][0]["envelope"]["receiptDigest"] = None
        missing_import["targetCell"]["receipts"] = []
        missing_import["targetCell"] = rechain_v2_epoch(missing_import["targetCell"])
        with self.assertRaises(ve.VerificationError):
            ve.verify_split_bundle(missing_import, SIGNATURE_VERIFIER)

        dual_write = copy.deepcopy(bundle)
        post_cutover_commit = copy.deepcopy(dual_write["originCell"]["commits"][1])
        post_cutover_commit["envelope"]["commitSeq"] = 3
        post_cutover_commit["envelope"]["receiptDigest"] = None
        post_cutover_commit["effect"] = {
            "facts": [
                {
                    "op": "set",
                    "target": {"objectType": "retail.Order", "key": "ord-200"},
                    "property": "status",
                    "value": "rogue_origin_edit",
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
            "definitions": [],
            "receipts": [],
        }
        dual_write["originCell"]["commits"].append(post_cutover_commit)
        dual_write["originCell"] = rechain_v2_epoch(dual_write["originCell"])
        with self.assertRaises(ve.VerificationError):
            ve.verify_split_bundle(dual_write, SIGNATURE_VERIFIER)

        bad_epoch_split = copy.deepcopy(bundle)
        bad_epoch_split["splitForwardings"][0]["epoch"] = 16
        _, bad_ep_digest = ve.split_forwarding_preimage_digest(
            bad_epoch_split["splitForwardings"][0]
        )
        bad_epoch_split["splitForwardings"][0]["signature"] = ve.make_hmac_signer(TEST_KEYS)(
            bytes.fromhex(bad_ep_digest), "split-key-1"
        )
        with self.assertRaises(ve.VerificationError):
            ve.verify_split_bundle(bad_epoch_split, SIGNATURE_VERIFIER)

        truncated_origin = copy.deepcopy(bundle)
        truncated_origin["originCell"]["header"]["prevEpochChainRoot"] = "a" * 64
        truncated_origin["originCell"] = rechain_v2_epoch(truncated_origin["originCell"])
        with self.assertRaises(ve.VerificationError):
            ve.verify_split_bundle(truncated_origin, SIGNATURE_VERIFIER)

        for non_genesis_epoch in (16, 42):
            rechained_origin = copy.deepcopy(bundle)
            rechained_origin["originCell"]["header"]["epoch"] = non_genesis_epoch
            for c in rechained_origin["originCell"]["commits"]:
                c["envelope"]["epoch"] = non_genesis_epoch
            for r in rechained_origin["originCell"]["receipts"]:
                r["envelope"]["epoch"] = non_genesis_epoch
            rechained_origin["originCell"] = rechain_v2_epoch(rechained_origin["originCell"])
            rechained_origin["splitForwardings"][0]["epoch"] = non_genesis_epoch
            rechained_origin["splitForwardings"][0]["cutoverCommitHash"] = (
                rechained_origin["originCell"]["commits"][1]["commitHash"]
            )
            _, dig = ve.split_forwarding_preimage_digest(rechained_origin["splitForwardings"][0])
            rechained_origin["splitForwardings"][0]["signature"] = ve.make_hmac_signer(TEST_KEYS)(
                bytes.fromhex(dig), "split-key-1"
            )
            refreshed_raw = [
                ve.canonical_json_bytes(r).decode("utf-8")
                for r in rechained_origin["originCell"]["receipts"]
            ]
            rechained_origin["rawHistoricalReceiptsPreSplit"] = refreshed_raw
            rechained_origin["rawHistoricalReceiptsPostSplit"] = list(refreshed_raw)
            with self.assertRaises(
                ve.VerificationError, msg=f"allowed non-genesis origin epoch {non_genesis_epoch}"
            ) as ctx:
                ve.verify_split_bundle(rechained_origin, SIGNATURE_VERIFIER)
            self.assertIn("requires a signed checkpointTransition", str(ctx.exception))

        target_seq5 = copy.deepcopy(bundle)
        target_seq5["targetCell"]["commits"][0]["envelope"]["commitSeq"] = 5
        target_seq5["targetCell"]["commits"][1]["envelope"]["commitSeq"] = 6
        target_seq5["targetCell"]["receipts"][0]["envelope"]["commitSeq"] = 5
        target_seq5["targetCell"]["receipts"][1]["envelope"]["commitSeq"] = 6
        target_seq5["targetCell"] = rechain_v2_epoch(target_seq5["targetCell"])
        with self.assertRaises(ve.VerificationError) as ctx_seq5:
            ve.verify_split_bundle(target_seq5, SIGNATURE_VERIFIER)
        self.assertIn("requires a signed checkpointTransition", str(ctx_seq5.exception))

        target_prev_chain = copy.deepcopy(bundle)
        target_prev_chain["targetCell"]["header"]["prevEpochChainRoot"] = "b" * 64
        target_prev_chain["targetCell"] = rechain_v2_epoch(target_prev_chain["targetCell"])
        with self.assertRaises(ve.VerificationError) as ctx_prev:
            ve.verify_split_bundle(target_prev_chain, SIGNATURE_VERIFIER)
        self.assertIn("requires a signed checkpointTransition", str(ctx_prev.exception))

        def build_signed_target_cp_split(cp_state: dict[str, Any]) -> dict[str, Any]:
            out = copy.deepcopy(bundle)
            old_chain_root = "c" * 64
            cp_root = ve.compute_state_root(cp_state)
            target_ep = out["targetCell"]
            target_ep["header"]["epoch"] = 1
            target_ep["header"]["prevEpochChainRoot"] = old_chain_root
            for c in target_ep["commits"]:
                c["envelope"]["epoch"] = 1
            for r in target_ep["receipts"]:
                r["envelope"]["epoch"] = 1
            out["targetCell"] = rechain_v2_epoch(target_ep, initial_state=cp_state)
            cp_transition: dict[str, Any] = {
                "format": ve.FORMAT_V15,
                "cellId": "cell-beta",
                "fromEpoch": 0,
                "toEpoch": 1,
                "oldFormat": ve.FORMAT_V15,
                "newFormat": ve.FORMAT_V15,
                "oldChainRoot": old_chain_root,
                "newEpochGenesis": out["targetCell"]["header"]["genesisHash"],
                "logicalStateRoot": cp_root,
                "checkpointStateRoot": cp_root,
                "newEvaluatorPin": copy.deepcopy(out["targetCell"]["header"]["evaluatorPin"]),
                "transitionedAtUtc": "2026-12-29T18:09:00Z",
            }
            _, tr_digest = ve.epoch_transition_preimage_digest(cp_transition)
            cp_transition["signature"] = ve.make_hmac_signer(TEST_KEYS)(
                bytes.fromhex(tr_digest), "epoch-key-1"
            )
            out["targetCheckpointTransition"] = cp_transition
            out["targetInitialCheckpointState"] = cp_state
            return out

        unrelated_cp_state = ve.apply_normalized_effect(
            ve.empty_logical_state(),
            ve.normalize_logical_effect(
                {
                    "facts": [
                        {
                            "op": "create",
                            "target": {"objectType": "retail.Order", "key": "ord-777"},
                            "property": None,
                            "value": None,
                            "values": {"status": "open", "total": "77"},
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
                },
                "cell-beta",
            ),
        )
        ve.verify_split_bundle(build_signed_target_cp_split(unrelated_cp_state), SIGNATURE_VERIFIER)

        colliding_fact_cp = ve.apply_normalized_effect(
            ve.empty_logical_state(),
            ve.normalize_logical_effect(
                {
                    "facts": [
                        {
                            "op": "create",
                            "target": {"objectType": "retail.Order", "key": "ord-200"},
                            "property": None,
                            "value": None,
                            "values": {"status": "preexisting", "total": "999"},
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
                },
                "cell-beta",
            ),
        )
        with self.assertRaises(ve.VerificationError) as ctx_cp_fact:
            ve.verify_split_bundle(build_signed_target_cp_split(colliding_fact_cp), SIGNATURE_VERIFIER)
        self.assertIn("already contains moved object", str(ctx_cp_fact.exception))

        colliding_marking_cp = ve.apply_normalized_effect(
            ve.empty_logical_state(),
            ve.normalize_logical_effect(
                {
                    "facts": [],
                    "links": [],
                    "markings": [
                        {
                            "op": "apply",
                            "target": {"objectType": "retail.Order", "key": "ord-200"},
                            "property": "total",
                            "markingId": "finance.preexisting",
                        }
                    ],
                    "consumedClaims": [],
                    "quantityDeltas": [],
                    "timers": [],
                    "outboxIntents": [],
                    "definitions": [],
                    "receipts": [],
                },
                "cell-beta",
            ),
        )
        with self.assertRaises(ve.VerificationError) as ctx_cp_mark:
            ve.verify_split_bundle(
                build_signed_target_cp_split(colliding_marking_cp), SIGNATURE_VERIFIER
            )
        self.assertIn("already contains moved object", str(ctx_cp_mark.exception))

        dup_raw = copy.deepcopy(bundle)
        dup_raw["rawHistoricalReceiptsPreSplit"] = [
            dup_raw["rawHistoricalReceiptsPreSplit"][0],
            dup_raw["rawHistoricalReceiptsPreSplit"][0],
        ]
        dup_raw["rawHistoricalReceiptsPostSplit"] = list(dup_raw["rawHistoricalReceiptsPreSplit"])
        with self.assertRaises(ve.VerificationError):
            ve.verify_split_bundle(dup_raw, SIGNATURE_VERIFIER)

        bad_cutover = copy.deepcopy(bundle)
        bad_cutover["splitForwardings"][0]["cutoverCommitSeq"] = 99
        with self.assertRaises(ve.VerificationError):
            ve.verify_split_bundle(bad_cutover, SIGNATURE_VERIFIER)

        mutated_raw = copy.deepcopy(bundle)
        mutated_raw["rawHistoricalReceiptsPostSplit"][0] = (
            mutated_raw["rawHistoricalReceiptsPostSplit"][0] + " "
        )
        with self.assertRaises(ve.VerificationError):
            ve.verify_split_bundle(mutated_raw, SIGNATURE_VERIFIER)


if __name__ == "__main__":
    unittest.main()
