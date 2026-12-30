"""Unit and Roofline regression tests for Wave 9-RAM SharedModelPool and PackedRow."""

from __future__ import annotations

import json
import sys
import unittest
from decimal import Decimal
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from bench_ram_roofline import (
    PackedRow,
    PropertyInterner,
    SharedModelPool,
    btree_b6_nodes,
    build_compiled_pack_model,
    canonical_json_bytes,
    plain_json_bytes,
    run_workload_a,
    run_workload_b,
    sha256_hex,
)


class RamRooflineTests(unittest.TestCase):
    """Verify multi-tenant model pool and flat-slab PackedRow roofline reductions and invariants."""

    def test_workload_a_model_pool_exceeds_50x_reduction_and_verifies_all_1000_leases(self) -> None:
        result = run_workload_a(tenants=1_000, packs=5)
        self.assertTrue(result.parity_verified)
        self.assertEqual(result.verified_leases, 1_000)
        self.assertEqual(result.baseline_model_allocs, 1_000)
        self.assertEqual(result.pooled_model_allocs, 5)
        self.assertGreaterEqual(result.tracemalloc_reduction_x, 50.0)
        self.assertGreaterEqual(result.rust_estimate_reduction_x, 50.0)

    def test_workload_b_packed_row_exceeds_4x_tm_4_5x_rust_10x_allocs_with_exhaustive_parity(
        self,
    ) -> None:
        self.assertEqual(btree_b6_nodes(16), (1, 2))
        result = run_workload_b(rows=10_000)
        self.assertTrue(result.parity_verified)
        self.assertEqual(result.verified_decode_rows, 10_000)
        self.assertEqual(result.verified_get_rows, 10_000)
        self.assertEqual(result.verified_insert_rows, 10_000)
        self.assertEqual(result.verified_update_rows, 10_000)
        self.assertEqual(result.verified_delete_rows, 10_000)
        self.assertGreaterEqual(result.tracemalloc_reduction_x, 4.0)
        self.assertGreaterEqual(result.rust_estimate_byte_reduction_x, 4.5)
        self.assertGreaterEqual(result.rust_estimate_alloc_reduction_x, 10.0)

    def test_model_pool_lru_eviction_and_pinned_fail_closed(self) -> None:
        pool = SharedModelPool(max_entries=2)
        b0 = plain_json_bytes(build_compiled_pack_model(0))
        b1 = plain_json_bytes(build_compiled_pack_model(1))
        b2 = plain_json_bytes(build_compiled_pack_model(2))

        parse = lambda raw: json.loads(raw.decode("utf-8"))
        lease0 = pool.acquire(b0, parse)
        lease1 = pool.acquire(b1, parse)
        with self.assertRaisesRegex(RuntimeError, "PoolFullPinned"):
            pool.acquire(b2, parse)

        lease0.release()
        lease2 = pool.acquire(b2, parse)
        self.assertEqual(lease2.slot_index, 0)
        self.assertEqual(pool.evictions, 1)
        self.assertEqual(lease1.model["pack_id"], "domain-pack-01")
        lease1.release()
        lease2.release()
        self.assertEqual(pool.active_leases(), 0)

    def test_packed_row_same_namespace_opposite_order_and_nfc_fail_closed(self) -> None:
        interner_a = PropertyInterner("pack.hr/v1")
        interner_a.intern("salary")
        interner_a.intern("public_age")

        interner_b = PropertyInterner("pack.hr/v1")
        interner_b.intern("public_age")
        interner_b.intern("salary")

        row_a = PackedRow.from_object(interner_a, {"salary": 9, "public_age": 3})
        with self.assertRaisesRegex(ValueError, "InternerMismatch"):
            row_a.get(interner_b, "public_age")
        with self.assertRaisesRegex(ValueError, "InternerMismatch"):
            row_a.to_object(interner_b)
        with self.assertRaisesRegex(ValueError, "InternerMismatch"):
            row_a.upsert(interner_b, "salary", 0)
        with self.assertRaisesRegex(ValueError, "InternerMismatch"):
            row_a.remove(interner_b, "salary")

        billing = PropertyInterner("pack.billing/v2")
        original = {
            "cafe\u0301": "espresso",
            "amount": Decimal("42.50"),
            "approved": True,
            "deleted_at": None,
            "meta": {"tier": "gold"},
        }
        row = PackedRow.from_object(billing, original)
        original["meta"]["tier"] = "mutated"
        self.assertEqual(row.get(billing, "meta"), {"tier": "gold"})
        original["meta"]["tier"] = "gold"
        self.assertEqual(row.get(billing, "caf\u00e9"), "espresso")
        self.assertEqual(row.get(billing, "amount"), Decimal("42.50"))
        self.assertEqual(
            sha256_hex(canonical_json_bytes(row.to_object(billing))),
            sha256_hex(canonical_json_bytes(original)),
        )
        with self.assertRaisesRegex(ValueError, "DuplicateNormalizedKey"):
            PackedRow.from_object(billing, {"cafe\u0301": "a", "caf\u00e9": "b"})

    def test_canonical_hash_rejects_decimal_vs_sentinel_string_and_bool_vs_int(self) -> None:
        interner = PropertyInterner("pack.types/v1")
        row_dec = PackedRow.from_object(interner, {"amount": Decimal("42.50")})
        row_sentinel = PackedRow.from_object(interner, {"amount": "__dec__:42.5"})
        row_plain_str = PackedRow.from_object(interner, {"amount": "42.5"})
        self.assertNotEqual(
            sha256_hex(canonical_json_bytes(row_dec.to_object(interner))),
            sha256_hex(canonical_json_bytes(row_sentinel.to_object(interner))),
        )
        self.assertNotEqual(
            sha256_hex(canonical_json_bytes(row_dec.to_object(interner))),
            sha256_hex(canonical_json_bytes(row_plain_str.to_object(interner))),
        )
        row_bool = PackedRow.from_object(interner, {"flag": True})
        row_int = PackedRow.from_object(interner, {"flag": 1})
        self.assertNotEqual(
            sha256_hex(canonical_json_bytes(row_bool.to_object(interner))),
            sha256_hex(canonical_json_bytes(row_int.to_object(interner))),
        )


if __name__ == "__main__":
    unittest.main()
