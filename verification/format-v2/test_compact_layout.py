"""Unit & Roofline verification tests for Wave 9H compact SQLite schema prototype."""

from __future__ import annotations

import hashlib
import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import bench_compact_layout as bench  # noqa: E402


class CompactLayoutRooflineTest(unittest.TestCase):
    def test_10k_benchmark_lossless_parity_and_compression_bounds(self) -> None:
        res = bench.run_benchmark(num_links=10_000, num_facts=10_000, num_objects=2_000)
        self.assertEqual(res.wide_digest, res.compact_digest)
        self.assertGreaterEqual(res.link_dict_inclusive_ratio, 10.0)
        self.assertGreaterEqual(res.total_ratio, 8.0)
        self.assertGreater(res.shared_dict_bytes, 0)
        self.assertLessEqual(
            res.links_compact_bytes + res.facts_compact_bytes + res.shared_dict_bytes,
            res.total_compact_bytes,
        )

    def test_nfc_symbol_deduplication_in_compact_store(self) -> None:
        store = bench.CompactStore()
        id_composed = store.intern_sym("caf\u00e9")
        id_decomposed = store.intern_sym("cafe\u0301")
        self.assertEqual(id_composed, id_decomposed)
        self.assertEqual(len(store.sym_snapshot()), 1)
        store.conn.close()

    def test_tampering_changes_digest_or_fails_closed_on_unknown_id(self) -> None:
        links, facts = bench.generate_dataset(num_links=100, num_facts=100, num_objects=40)
        wide_db = bench.create_wide_db()
        bench.insert_wide_batch(wide_db, links, facts)
        wide_digest, _ = bench.canonical_digest_wide(wide_db)
        wide_db.close()

        store = bench.CompactStore()
        store.insert_batch(links, facts)
        clean_digest, _ = bench.canonical_digest_compact(store.conn)
        self.assertEqual(clean_digest, wide_digest)

        with store.conn:
            store.conn.execute(
                'UPDATE "_v2_link" SET "version" = "version" + 1 '
                'WHERE ("scope_id", "from_id", "to_id") = '
                '(SELECT "scope_id", "from_id", "to_id" FROM "_v2_link" LIMIT 1)'
            )
        tampered_digest, _ = bench.canonical_digest_compact(store.conn)
        self.assertNotEqual(tampered_digest, clean_digest)

        with store.conn:
            store.conn.execute(
                'UPDATE "_v2_link" SET "marking_set_id" = 999999 '
                'WHERE ("scope_id", "from_id", "to_id") = '
                '(SELECT "scope_id", "from_id", "to_id" FROM "_v2_link" LIMIT 1)'
            )
        with self.assertRaisesRegex(ValueError, "unknown compact marking_set_id"):
            bench.canonical_digest_compact(store.conn)

        store_bad_sym = bench.CompactStore()
        store_bad_sym.insert_batch(links, facts)
        with store_bad_sym.conn:
            store_bad_sym.conn.execute(
                'INSERT INTO "_v2_link" VALUES (0, 999999, 0, 0, 1, 1, 1, 0)'
            )
        with self.assertRaisesRegex(ValueError, "unknown compact symbol id"):
            bench.canonical_digest_compact(store_bad_sym.conn)

        store.conn.close()
        store_bad_sym.conn.close()

    def test_full_state_digest_detects_deletes_and_property_mutations(self) -> None:
        links, facts = bench.generate_dataset(num_links=40, num_facts=80, num_objects=20)
        wide_db = bench.create_wide_db()
        bench.insert_wide_batch(wide_db, links, facts)
        clean_wide, _ = bench.canonical_digest_wide(wide_db)

        for table in ("_norn_version", "_norn_marking_current", "_norn_marking_snapshot"):
            clone = bench.create_wide_db()
            bench.insert_wide_batch(clone, links, facts)
            with clone:
                clone.execute(f'DELETE FROM "{table}"')
            mutated, _ = bench.canonical_digest_wide(clone)
            self.assertNotEqual(mutated, clean_wide, f"deleting {table} must change digest")
            clone.close()

        prop_mut = bench.create_wide_db()
        bench.insert_wide_batch(prop_mut, links, facts)
        with prop_mut:
            prop_mut.execute(
                'UPDATE "_norn_marking_current" SET "property" = "property" || \'_mut\' '
                'WHERE rowid = (SELECT rowid FROM "_norn_marking_current" LIMIT 1)'
            )
        self.assertNotEqual(bench.canonical_digest_wide(prop_mut)[0], clean_wide)
        prop_mut.close()
        wide_db.close()

        store = bench.CompactStore()
        store.insert_batch(links, facts)
        clean_compact, _ = bench.canonical_digest_compact(store.conn)
        self.assertEqual(clean_compact, clean_wide)

        for table in ("_v2_version", "_v2_marking_current", "_v2_marking_snapshot"):
            clone_store = bench.CompactStore()
            clone_store.insert_batch(links, facts)
            with clone_store.conn:
                clone_store.conn.execute(f'DELETE FROM "{table}"')
            self.assertNotEqual(
                bench.canonical_digest_compact(clone_store.conn)[0],
                clean_compact,
                f"deleting {table} must change compact digest",
            )
            clone_store.conn.close()
        store.conn.close()

    def test_strict_zlib_rejects_trailing_bytes(self) -> None:
        links, facts = bench.generate_dataset(num_links=10, num_facts=10, num_objects=5)
        store = bench.CompactStore()
        store.insert_batch(links, facts)
        row = store.conn.execute(
            'SELECT "world_id", "root_type_id", "obj_id", "version", "snapshot" '
            'FROM "_v2_fact_meta" LIMIT 1'
        ).fetchone()
        with store.conn:
            store.conn.execute(
                'UPDATE "_v2_fact_meta" SET "snapshot" = ? '
                'WHERE "world_id" = ? AND "root_type_id" = ? AND "obj_id" = ? AND "version" = ?',
                (bytes(row[4]) + b"\xff", row[0], row[1], row[2], row[3]),
            )
        with self.assertRaisesRegex(ValueError, "trailing bytes"):
            bench.canonical_digest_compact(store.conn)
        store.conn.close()

    def test_nullable_link_creation_pk_replacement_and_marking_clearing(self) -> None:
        link_v1 = bench.LogicalLink(
            world="main",
            link_table="norn_link_order_customer",
            source="urn:norn:obj:1",
            target="urn:norn:obj:2",
            link="customer",
            source_type="Order",
            target_type="Customer",
            version=1,
            created_commit=None,
            creation_version=None,
            markings=("pii",),
        )
        link_v2 = bench.LogicalLink(
            world="main",
            link_table="norn_link_order_customer",
            source="urn:norn:obj:1",
            target="urn:norn:obj:2",
            link="primary_customer",
            source_type="Order",
            target_type="Customer",
            version=2,
            created_commit=None,
            creation_version=None,
            markings=(),
        )
        snap1 = '{"id":"urn:norn:obj:1","rev":1}'
        snap2 = '{"id":"urn:norn:obj:1","rev":2}'
        fact_v1 = bench.LogicalFact(
            world="main",
            root_type="Order",
            object_type="Order",
            obj_id="urn:norn:obj:1",
            version=1,
            commit_seq=10,
            markings_by_prop=(("email", ("pii",)), ("amount", ("financial",))),
            snapshot=snap1,
            hash_hex=hashlib.sha256(snap1.encode("utf-8")).hexdigest(),
        )
        fact_v2 = bench.LogicalFact(
            world="main",
            root_type="Order",
            object_type="Order",
            obj_id="urn:norn:obj:1",
            version=2,
            commit_seq=11,
            markings_by_prop=(("amount", ("financial",)),),
            snapshot=snap2,
            hash_hex=hashlib.sha256(snap2.encode("utf-8")).hexdigest(),
        )

        wide_db = bench.create_wide_db()
        store = bench.CompactStore()
        bench.insert_wide_batch(wide_db, [link_v1], [fact_v1])
        store.insert_batch([link_v1], [fact_v1])
        self.assertEqual(
            bench.canonical_digest_wide(wide_db)[0],
            bench.canonical_digest_compact(store.conn)[0],
        )

        bench.insert_wide_batch(wide_db, [link_v2], [fact_v2])
        store.insert_batch([link_v2], [fact_v2])
        self.assertEqual(
            wide_db.execute('SELECT COUNT(*) FROM "_norn_link_version"').fetchone()[0], 1
        )
        self.assertEqual(
            store.conn.execute('SELECT COUNT(*) FROM "_v2_link"').fetchone()[0], 1
        )
        self.assertEqual(
            wide_db.execute('SELECT COUNT(*) FROM "_norn_link_markings"').fetchone()[0], 0
        )
        self.assertEqual(
            wide_db.execute('SELECT COUNT(*) FROM "_norn_marking_current"').fetchone()[0], 1
        )
        self.assertEqual(
            store.conn.execute('SELECT COUNT(*) FROM "_v2_marking_current"').fetchone()[0], 1
        )
        self.assertEqual(
            bench.canonical_digest_wide(wide_db)[0],
            bench.canonical_digest_compact(store.conn)[0],
        )
        wide_db.close()
        store.conn.close()

    def test_same_batch_link_mark_then_clear_matches_wide_and_compact(self) -> None:
        link_marked = bench.LogicalLink(
            world="main",
            link_table="norn_link_order_customer",
            source="urn:norn:obj:10",
            target="urn:norn:obj:20",
            link="customer",
            source_type="Order",
            target_type="Customer",
            version=1,
            created_commit=1,
            creation_version=1,
            markings=("pii",),
        )
        link_cleared = bench.LogicalLink(
            world="main",
            link_table="norn_link_order_customer",
            source="urn:norn:obj:10",
            target="urn:norn:obj:20",
            link="customer",
            source_type="Order",
            target_type="Customer",
            version=2,
            created_commit=1,
            creation_version=1,
            markings=(),
        )
        wide_db = bench.create_wide_db()
        store = bench.CompactStore()
        bench.insert_wide_batch(wide_db, [link_marked, link_cleared], [])
        store.insert_batch([link_marked, link_cleared], [])
        self.assertEqual(
            wide_db.execute('SELECT COUNT(*) FROM "_norn_link_markings"').fetchone()[0], 0
        )
        self.assertEqual(
            bench.canonical_digest_wide(wide_db)[0],
            bench.canonical_digest_compact(store.conn)[0],
        )
        wide_db.close()
        store.conn.close()

    def test_dictionary_append_stability_across_multi_batch_inserts(self) -> None:
        links, facts = bench.generate_dataset(num_links=300, num_facts=300, num_objects=100)
        wide_db = bench.create_wide_db()
        store = bench.CompactStore()

        batch1_links, batch1_facts = links[:100], facts[:100]
        batch2_links, batch2_facts = links[100:200], facts[100:200]
        batch3_links, batch3_facts = links[200:], facts[200:]

        bench.insert_wide_batch(wide_db, batch1_links, batch1_facts)
        store.insert_batch(batch1_links, batch1_facts)
        snap1 = store.sym_snapshot()
        self.assertGreater(len(snap1), 0)
        self.assertEqual(
            bench.canonical_digest_wide(wide_db)[0],
            bench.canonical_digest_compact(store.conn)[0],
        )

        bench.insert_wide_batch(wide_db, batch2_links, batch2_facts)
        store.insert_batch(batch2_links, batch2_facts)
        snap2 = store.sym_snapshot()
        self.assertGreaterEqual(len(snap2), len(snap1))
        for sym, sym_id in snap1.items():
            self.assertEqual(snap2[sym], sym_id)
        self.assertEqual(
            bench.canonical_digest_wide(wide_db)[0],
            bench.canonical_digest_compact(store.conn)[0],
        )

        bench.insert_wide_batch(wide_db, batch3_links, batch3_facts)
        store.insert_batch(batch3_links, batch3_facts)
        snap3 = store.sym_snapshot()
        self.assertGreaterEqual(len(snap3), len(snap2))
        for sym, sym_id in snap2.items():
            self.assertEqual(snap3[sym], sym_id)
        self.assertEqual(
            bench.canonical_digest_wide(wide_db)[0],
            bench.canonical_digest_compact(store.conn)[0],
        )

        wide_db.close()
        store.conn.close()


if __name__ == "__main__":
    unittest.main()
