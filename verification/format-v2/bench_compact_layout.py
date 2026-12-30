"""Standalone Roofline SQLite schema prototype benchmark for Wave 9H.

This harness benchmarks the vNext SQLite storage schema prototype (WITHOUT ROWID
tables, append-only integer dictionaries, key/frontier/reverse/marking secondary
indexes, and _v2_pack_dict snapshot compression) against the exact e920bfe4a7
wide SYSTEM_DDL schema. Index-ordering caveat: integer-keyed indexes preserve
key, frontier, reverse-link, and non-empty marking lookup parity, while lexical
ORDER BY on text keys/tables requires a dictionary join + sort rather than a
covering text B-tree scan. The core binary dictionary and row codec lives in
crates/norn-cell/src/compact_layout.rs (verified core in
crates/norn-cell/src/compact_layout_core.rs).
"""

from __future__ import annotations

import hashlib
import json
import sqlite3
import time
import unicodedata
import zlib
from dataclasses import dataclass
from typing import Iterable, Sequence

WIDE_DDL: tuple[str, ...] = (
    'CREATE TABLE "_norn_version" ("world" TEXT NOT NULL, "root_type" TEXT NOT NULL, "id" TEXT NOT NULL, "version" INTEGER NOT NULL, PRIMARY KEY ("world", "root_type", "id"))',
    'CREATE TABLE "_norn_link_version" ("world" TEXT NOT NULL, "link_table" TEXT NOT NULL, "source" TEXT NOT NULL, "target" TEXT NOT NULL, "link" TEXT NOT NULL, "source_type" TEXT NOT NULL, "target_type" TEXT NOT NULL, "version" INTEGER NOT NULL, PRIMARY KEY ("world", "link_table", "source", "target"))',
    'CREATE INDEX "_norn_link_version/source_order" ON "_norn_link_version" ("world", "source", "link_table", "target", "link", "source_type", "target_type")',
    'CREATE INDEX "_norn_link_version/target_order" ON "_norn_link_version" ("world", "target", "link_table", "source", "link", "source_type", "target_type")',
    'CREATE INDEX "_norn_link_version/source_link_order" ON "_norn_link_version" ("world", "source", "link", "link_table", "target", "source_type", "target_type")',
    'CREATE INDEX "_norn_link_version/target_link_order" ON "_norn_link_version" ("world", "target", "link", "link_table", "source", "source_type", "target_type")',
    'CREATE TABLE "_norn_link_creation" ("world" TEXT NOT NULL, "link_table" TEXT NOT NULL, "source" TEXT NOT NULL, "target" TEXT NOT NULL, "created_commit" INTEGER, "creation_version" INTEGER, PRIMARY KEY ("world", "link_table", "source", "target"))',
    'CREATE TABLE "_norn_link_markings" ("world" TEXT NOT NULL, "link_table" TEXT NOT NULL, "source" TEXT NOT NULL, "target" TEXT NOT NULL, "markings" TEXT NOT NULL, PRIMARY KEY ("world", "link_table", "source", "target"))',
    'CREATE TABLE "_norn_fact_values" ("world" TEXT NOT NULL, "root_type" TEXT NOT NULL, "object_type" TEXT NOT NULL, "id" TEXT NOT NULL, "version" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL, "snapshot" TEXT NOT NULL, "hash" TEXT NOT NULL, PRIMARY KEY ("world", "root_type", "id", "version"))',
    'CREATE INDEX "_norn_fact_values/commit" ON "_norn_fact_values" ("world", "commit_seq", "root_type", "id", "version")',
    'CREATE INDEX "_norn_fact_values/key_frontier" ON "_norn_fact_values" ("world", "id", "commit_seq", "root_type", "version")',
    'CREATE INDEX "_norn_fact_values/root_frontier" ON "_norn_fact_values" ("world", "root_type", "commit_seq", "id", "version")',
    'CREATE TABLE "_norn_marking_subject" ("subject" INTEGER NOT NULL PRIMARY KEY, "world" TEXT NOT NULL, "object_type" TEXT NOT NULL, "id" TEXT NOT NULL)',
    'CREATE UNIQUE INDEX "_norn_marking_subject/identity" ON "_norn_marking_subject" ("world", "object_type", "id")',
    'CREATE TABLE "_norn_marking_current" ("world" TEXT NOT NULL, "object_type" TEXT NOT NULL, "subject" INTEGER NOT NULL, "property" TEXT NOT NULL, "version" INTEGER NOT NULL, "markings" TEXT NOT NULL, PRIMARY KEY ("world", "object_type", "subject", "property"))',
    'CREATE TABLE "_norn_marking_version" ("world" TEXT NOT NULL, "object_type" TEXT NOT NULL, "subject" INTEGER NOT NULL, "property" TEXT NOT NULL, "version" INTEGER NOT NULL, "markings" TEXT NOT NULL, PRIMARY KEY ("world", "object_type", "subject", "property", "version"))',
    'CREATE TABLE "_norn_marking_snapshot" ("world" TEXT NOT NULL, "object_type" TEXT NOT NULL, "id" TEXT NOT NULL, "version" INTEGER NOT NULL, "is_current" INTEGER NOT NULL, "nonempty_slots" INTEGER NOT NULL DEFAULT 0, PRIMARY KEY ("world", "object_type", "id", "version", "is_current"))',
    'CREATE INDEX "_norn_marking_current_nonempty" ON "_norn_marking_current" ("world", "object_type", "property") WHERE "markings" != \'[]\'',
    'CREATE INDEX "_norn_marking_version_nonempty" ON "_norn_marking_version" ("world", "object_type", "property") WHERE "markings" != \'[]\'',
)

COMPACT_DDL: tuple[str, ...] = (
    'CREATE TABLE "_v2_pack_dict" ("dict_id" INTEGER PRIMARY KEY, "dict" BLOB NOT NULL)',
    'CREATE TABLE "_v2_dict_sym" ("id" INTEGER PRIMARY KEY, "sym" TEXT NOT NULL UNIQUE)',
    'CREATE TABLE "_v2_dict_marking_set" ("id" INTEGER PRIMARY KEY, "markings" TEXT NOT NULL UNIQUE)',
    'CREATE TABLE "_v2_dict_link_scope" ("id" INTEGER PRIMARY KEY, "world_id" INTEGER NOT NULL, "link_table_id" INTEGER NOT NULL, UNIQUE ("world_id", "link_table_id"))',
    'CREATE TABLE "_v2_dict_link_kind" ("id" INTEGER PRIMARY KEY, "link_id" INTEGER NOT NULL, "source_type_id" INTEGER NOT NULL, "target_type_id" INTEGER NOT NULL, UNIQUE ("link_id", "source_type_id", "target_type_id"))',
    'CREATE TABLE "_v2_link" ("scope_id" INTEGER NOT NULL, "from_id" INTEGER NOT NULL, "to_id" INTEGER NOT NULL, "kind_id" INTEGER NOT NULL, "version" INTEGER NOT NULL, "created_commit" INTEGER, "creation_version" INTEGER, "marking_set_id" INTEGER NOT NULL, PRIMARY KEY ("scope_id", "from_id", "to_id")) WITHOUT ROWID',
    'CREATE INDEX "_v2_link_rev" ON "_v2_link" ("scope_id", "to_id", "from_id")',
    'CREATE INDEX "_v2_link_src_kind" ON "_v2_link" ("from_id", "kind_id", "scope_id", "to_id")',
    'CREATE INDEX "_v2_link_tgt_kind" ON "_v2_link" ("to_id", "kind_id", "scope_id", "from_id")',
    'CREATE TABLE "_v2_version" ("world_id" INTEGER NOT NULL, "root_type_id" INTEGER NOT NULL, "obj_id" INTEGER NOT NULL, "version" INTEGER NOT NULL, PRIMARY KEY ("world_id", "root_type_id", "obj_id")) WITHOUT ROWID',
    'CREATE TABLE "_v2_fact_meta" ("world_id" INTEGER NOT NULL, "root_type_id" INTEGER NOT NULL, "obj_id" INTEGER NOT NULL, "version" INTEGER NOT NULL, "object_type_id" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL, "hash" BLOB NOT NULL, "snapshot" BLOB NOT NULL, PRIMARY KEY ("world_id", "root_type_id", "obj_id", "version")) WITHOUT ROWID',
    'CREATE INDEX "_v2_fact_commit" ON "_v2_fact_meta" ("world_id", "commit_seq", "root_type_id", "obj_id", "version")',
    'CREATE INDEX "_v2_fact_key_frontier" ON "_v2_fact_meta" ("world_id", "obj_id", "commit_seq", "root_type_id", "version")',
    'CREATE INDEX "_v2_fact_root_frontier" ON "_v2_fact_meta" ("world_id", "root_type_id", "commit_seq", "obj_id", "version")',
    'CREATE TABLE "_v2_marking_current" ("world_id" INTEGER NOT NULL, "object_type_id" INTEGER NOT NULL, "obj_id" INTEGER NOT NULL, "prop_id" INTEGER NOT NULL, "version" INTEGER NOT NULL, "marking_set_id" INTEGER NOT NULL, PRIMARY KEY ("world_id", "object_type_id", "obj_id", "prop_id")) WITHOUT ROWID',
    'CREATE INDEX "_v2_marking_current_nonempty" ON "_v2_marking_current" ("world_id", "object_type_id", "prop_id")',
    'CREATE TABLE "_v2_marking_version" ("world_id" INTEGER NOT NULL, "object_type_id" INTEGER NOT NULL, "obj_id" INTEGER NOT NULL, "prop_id" INTEGER NOT NULL, "version" INTEGER NOT NULL, "marking_set_id" INTEGER NOT NULL, PRIMARY KEY ("world_id", "object_type_id", "obj_id", "prop_id", "version")) WITHOUT ROWID',
    'CREATE INDEX "_v2_marking_version_nonempty" ON "_v2_marking_version" ("world_id", "object_type_id", "prop_id")',
    'CREATE TABLE "_v2_marking_snapshot" ("world_id" INTEGER NOT NULL, "object_type_id" INTEGER NOT NULL, "obj_id" INTEGER NOT NULL, "version" INTEGER NOT NULL, "is_current" INTEGER NOT NULL, "nonempty_slots" INTEGER NOT NULL, PRIMARY KEY ("world_id", "object_type_id", "obj_id", "version", "is_current")) WITHOUT ROWID',
)

WIDE_LINK_RELATIONS: frozenset[str] = frozenset(
    {
        "_norn_link_version",
        "_norn_link_version/source_order",
        "_norn_link_version/target_order",
        "_norn_link_version/source_link_order",
        "_norn_link_version/target_link_order",
        "_norn_link_creation",
        "_norn_link_markings",
        "sqlite_autoindex__norn_link_version_1",
        "sqlite_autoindex__norn_link_creation_1",
        "sqlite_autoindex__norn_link_markings_1",
    }
)

COMPACT_LINK_RELATIONS: frozenset[str] = frozenset(
    {
        "_v2_link",
        "_v2_link_rev",
        "_v2_link_src_kind",
        "_v2_link_tgt_kind",
        "_v2_dict_link_scope",
        "_v2_dict_link_kind",
        "sqlite_autoindex__v2_dict_link_scope_1",
        "sqlite_autoindex__v2_dict_link_kind_1",
    }
)

COMPACT_FACT_RELATIONS: frozenset[str] = frozenset(
    {
        "_v2_version",
        "_v2_fact_meta",
        "_v2_fact_commit",
        "_v2_fact_key_frontier",
        "_v2_fact_root_frontier",
        "_v2_marking_current",
        "_v2_marking_current_nonempty",
        "_v2_marking_version",
        "_v2_marking_version_nonempty",
        "_v2_marking_snapshot",
        "_v2_pack_dict",
    }
)

PACK_DICT_BYTES: bytes = (
    b'{"amount_minor":,"currency":"USD","id":"urn:norn:obj:-7f3a-4b2c-9d1e-",'
    b'"prop":"total_amount","prop":"email","prop":"balance_due","prop":"unit_price",'
    b'"rev":1,"rev":2,"rev":3,"rev":4,"rev":5,'
    b'"status":"active","status":"settled",'
    b'"type":"Order","type":"Customer","type":"Invoice","type":"LineItem"}'
)

LINK_SPECS: tuple[tuple[str, str, str, str], ...] = (
    ("norn_link_order_customer", "customer", "Order", "Customer"),
    ("norn_link_order_line_item", "line_item", "Order", "LineItem"),
    ("norn_link_invoice_order", "order", "Invoice", "Order"),
    ("norn_link_customer_parent", "parent", "Customer", "Customer"),
    ("norn_link_line_item_sku", "sku", "LineItem", "Sku"),
    ("norn_link_invoice_payer", "payer", "Invoice", "Customer"),
)

FACT_TYPES: tuple[tuple[str, str, str, str], ...] = (
    ("Order", "Order", "total_amount", "audit_note"),
    ("Customer", "Customer", "email", "region"),
    ("Invoice", "Invoice", "balance_due", "billing_contact"),
    ("LineItem", "LineItem", "unit_price", "sku_code"),
)

MARKING_SETS: tuple[tuple[str, ...], ...] = (
    (),
    ("internal",),
    ("pii",),
    ("financial",),
    ("financial", "pii", "restricted"),
)


@dataclass(frozen=True)
class LogicalLink:
    world: str
    link_table: str
    source: str
    target: str
    link: str
    source_type: str
    target_type: str
    version: int
    created_commit: int | None
    creation_version: int | None
    markings: tuple[str, ...]


@dataclass(frozen=True)
class LogicalFact:
    world: str
    root_type: str
    object_type: str
    obj_id: str
    version: int
    commit_seq: int
    markings_by_prop: tuple[tuple[str, tuple[str, ...]], ...]
    snapshot: str
    hash_hex: str


def canonical_markings_json(markings: Iterable[str]) -> str:
    normalized = sorted({unicodedata.normalize("NFC", m) for m in markings})
    return json.dumps(normalized, separators=(",", ":"), ensure_ascii=False)


def _compress_snapshot(raw_utf8: bytes, zdict: bytes) -> bytes:
    comp = zlib.compressobj(level=3, wbits=-15, zdict=zdict)
    return comp.compress(raw_utf8) + comp.flush()


def _decompress_snapshot(blob: bytes, zdict: bytes) -> str:
    decomp = zlib.decompressobj(wbits=-15, zdict=zdict)
    out = decomp.decompress(blob) + decomp.flush()
    if not decomp.eof or decomp.unused_data:
        raise ValueError("corrupted or trailing bytes in compressed snapshot")
    return out.decode("utf-8")


def generate_dataset(
    num_links: int = 10_000,
    num_facts: int = 10_000,
    num_objects: int = 2_000,
) -> tuple[list[LogicalLink], list[LogicalFact]]:
    obj_ids = [
        f"urn:norn:obj:{i:08x}-7f3a-4b2c-9d1e-{i:012x}" for i in range(num_objects)
    ]
    links: list[LogicalLink] = []
    for idx in range(num_links):
        spec = LINK_SPECS[idx % len(LINK_SPECS)]
        src_idx = (idx * 7) % num_objects
        stride = 1 + (idx // num_objects)
        dst_idx = (src_idx + stride * 13 + (idx % 11)) % num_objects
        markings = MARKING_SETS[idx % len(MARKING_SETS)]
        links.append(
            LogicalLink(
                world="main",
                link_table=spec[0],
                source=obj_ids[src_idx],
                target=obj_ids[dst_idx],
                link=spec[1],
                source_type=spec[2],
                target_type=spec[3],
                version=1 + (idx % 3),
                created_commit=None if idx % 20 == 0 else 1 + idx,
                creation_version=None if idx % 20 == 0 else 1,
                markings=markings,
            )
        )

    facts: list[LogicalFact] = []
    versions_per_obj = max(1, num_facts // num_objects)
    for idx in range(num_facts):
        obj_idx = idx % num_objects
        rev = 1 + (idx // num_objects)
        root_type, obj_type, prop_a, prop_b = FACT_TYPES[obj_idx % len(FACT_TYPES)]
        m_a = MARKING_SETS[(obj_idx + rev) % len(MARKING_SETS)]
        m_b = MARKING_SETS[(obj_idx + rev + 2) % len(MARKING_SETS)]
        prop_slots: list[tuple[str, tuple[str, ...]]] = []
        if m_a:
            prop_slots.append((prop_a, m_a))
        if m_b and rev % 2 == 1:
            prop_slots.append((prop_b, m_b))
        status = "active" if rev < versions_per_obj else "settled"
        amount_minor = 10_000 + (idx * 37) % 90_000
        payload = (
            f'{{"amount_minor":{amount_minor},"currency":"USD",'
            f'"id":"{obj_ids[obj_idx]}","prop":"{prop_a}",'
            f'"rev":{rev},"status":"{status}","type":"{obj_type}"}}'
        )
        hash_hex = hashlib.sha256(payload.encode("utf-8")).hexdigest()
        facts.append(
            LogicalFact(
                world="main",
                root_type=root_type,
                object_type=obj_type,
                obj_id=obj_ids[obj_idx],
                version=rev,
                commit_seq=num_links + 1 + idx,
                markings_by_prop=tuple(prop_slots),
                snapshot=payload,
                hash_hex=hash_hex,
            )
        )
    return links, facts


def create_wide_db() -> sqlite3.Connection:
    conn = sqlite3.connect(":memory:")
    conn.execute("PRAGMA page_size = 4096")
    for stmt in WIDE_DDL:
        conn.execute(stmt)
    return conn


def insert_wide_batch(
    conn: sqlite3.Connection,
    links: Sequence[LogicalLink],
    facts: Sequence[LogicalFact],
) -> None:
    mark_cache: dict[tuple[str, ...], str] = {}

    def mark_str(markings: tuple[str, ...]) -> str:
        cached = mark_cache.get(markings)
        if cached is None:
            cached = canonical_markings_json(markings)
            mark_cache[markings] = cached
        return cached

    link_ver_rows = []
    link_cre_rows = []
    link_mark_ops: list[tuple[str, tuple[object, ...]]] = []
    for lk in links:
        link_ver_rows.append(
            (
                lk.world,
                lk.link_table,
                lk.source,
                lk.target,
                lk.link,
                lk.source_type,
                lk.target_type,
                lk.version,
            )
        )
        link_cre_rows.append(
            (
                lk.world,
                lk.link_table,
                lk.source,
                lk.target,
                lk.created_commit,
                lk.creation_version,
            )
        )
        if lk.markings:
            link_mark_ops.append(
                (
                    "put",
                    (
                        lk.world,
                        lk.link_table,
                        lk.source,
                        lk.target,
                        mark_str(lk.markings),
                    ),
                )
            )
        else:
            link_mark_ops.append(
                ("del", (lk.world, lk.link_table, lk.source, lk.target))
            )

    subjects: dict[tuple[str, str, str], int] = {
        (row[0], row[1], row[2]): row[3]
        for row in conn.execute(
            'SELECT "world", "object_type", "id", "subject" FROM "_norn_marking_subject"'
        )
    }
    next_subject = max(subjects.values(), default=0) + 1
    current_props: dict[tuple[str, str, int], set[str]] = {}
    for w, ot, subj, prop in conn.execute(
        'SELECT "world", "object_type", "subject", "property" FROM "_norn_marking_current"'
    ):
        current_props.setdefault((w, ot, subj), set()).add(prop)

    fact_val_rows = []
    ver_latest: dict[tuple[str, str, str], int] = {}
    new_subjects = []
    mark_ver_rows = []
    mark_cur_ops: list[tuple[str, tuple[object, ...]]] = []
    mark_snap_hist = []
    mark_snap_cur: dict[tuple[str, str, str], tuple[int, int]] = {}

    for ft in facts:
        fact_val_rows.append(
            (
                ft.world,
                ft.root_type,
                ft.object_type,
                ft.obj_id,
                ft.version,
                ft.commit_seq,
                ft.snapshot,
                ft.hash_hex,
            )
        )
        vkey = (ft.world, ft.root_type, ft.obj_id)
        if ft.version > ver_latest.get(vkey, 0):
            ver_latest[vkey] = ft.version

        nonempty_map: dict[str, str] = {}
        for prop, labels in ft.markings_by_prop:
            if labels:
                nonempty_map[unicodedata.normalize("NFC", prop)] = mark_str(labels)

        skey = (ft.world, ft.object_type, ft.obj_id)
        subject_id = subjects.get(skey)
        if subject_id is not None:
            prior_set = current_props.get((ft.world, ft.object_type, subject_id), set())
            for obsolete in prior_set - nonempty_map.keys():
                mark_cur_ops.append(("del", (ft.world, ft.object_type, subject_id, obsolete)))
            current_props[(ft.world, ft.object_type, subject_id)] = set(nonempty_map.keys())
        if nonempty_map:
            if subject_id is None:
                subject_id = next_subject
                next_subject += 1
                subjects[skey] = subject_id
                new_subjects.append((subject_id, ft.world, ft.object_type, ft.obj_id))
            current_props[(ft.world, ft.object_type, subject_id)] = set(nonempty_map.keys())
            for prop, encoded in nonempty_map.items():
                mark_ver_rows.append(
                    (ft.world, ft.object_type, subject_id, prop, ft.version, encoded)
                )
                mark_cur_ops.append(
                    ("put", (ft.world, ft.object_type, subject_id, prop, ft.version, encoded))
                )

        nonempty_count = len(nonempty_map)
        mark_snap_hist.append(
            (ft.world, ft.object_type, ft.obj_id, ft.version, 0, nonempty_count)
        )
        mark_snap_cur[skey] = (ft.version, nonempty_count)

    with conn:
        conn.executemany(
            'INSERT OR REPLACE INTO "_norn_link_version" VALUES (?,?,?,?,?,?,?,?)',
            link_ver_rows,
        )
        conn.executemany(
            'INSERT OR REPLACE INTO "_norn_link_creation" VALUES (?,?,?,?,?,?)',
            link_cre_rows,
        )
        for op, args in link_mark_ops:
            if op == "del":
                conn.execute(
                    'DELETE FROM "_norn_link_markings" WHERE "world"=? AND "link_table"=? AND "source"=? AND "target"=?',
                    args,
                )
            else:
                conn.execute(
                    'INSERT OR REPLACE INTO "_norn_link_markings" VALUES (?,?,?,?,?)',
                    args,
                )
        conn.executemany(
            'INSERT OR REPLACE INTO "_norn_fact_values" VALUES (?,?,?,?,?,?,?,?)',
            fact_val_rows,
        )
        conn.executemany(
            'INSERT INTO "_norn_version" VALUES (?,?,?,?) '
            'ON CONFLICT ("world","root_type","id") DO UPDATE SET "version"=MAX("version", excluded."version")',
            [(k[0], k[1], k[2], v) for k, v in ver_latest.items()],
        )
        conn.executemany(
            'INSERT INTO "_norn_marking_subject" VALUES (?,?,?,?)',
            new_subjects,
        )
        conn.executemany(
            'INSERT OR REPLACE INTO "_norn_marking_version" VALUES (?,?,?,?,?,?)',
            mark_ver_rows,
        )
        for op, args in mark_cur_ops:
            if op == "del":
                conn.execute(
                    'DELETE FROM "_norn_marking_current" WHERE "world"=? AND "object_type"=? AND "subject"=? AND "property"=?',
                    args,
                )
            else:
                conn.execute(
                    'INSERT OR REPLACE INTO "_norn_marking_current" VALUES (?,?,?,?,?,?)',
                    args,
                )
        conn.executemany(
            'INSERT OR REPLACE INTO "_norn_marking_snapshot" VALUES (?,?,?,?,?,?)',
            mark_snap_hist,
        )
        for (w, ot, oid), (ver, cnt) in mark_snap_cur.items():
            conn.execute(
                'DELETE FROM "_norn_marking_snapshot" WHERE "world"=? AND "object_type"=? AND "id"=? AND "is_current"=1',
                (w, ot, oid),
            )
            conn.execute(
                'INSERT INTO "_norn_marking_snapshot" VALUES (?,?,?,?,1,?)',
                (w, ot, oid, ver, cnt),
            )


class CompactStore:
    def __init__(self, conn: sqlite3.Connection | None = None) -> None:
        self.conn = conn if conn is not None else sqlite3.connect(":memory:")
        self.conn.execute("PRAGMA page_size = 4096")
        for stmt in COMPACT_DDL:
            self.conn.execute(stmt)
        self.conn.execute(
            'INSERT INTO "_v2_pack_dict" ("dict_id", "dict") VALUES (1, ?)',
            (PACK_DICT_BYTES,),
        )
        self._sym_to_id: dict[str, int] = {}
        self._mark_to_id: dict[str, int] = {}
        self._link_scope_to_id: dict[tuple[int, int], int] = {}
        self._link_kind_to_id: dict[tuple[int, int, int], int] = {}

    def intern_sym(self, value: str) -> int:
        existing = self._sym_to_id.get(value)
        if existing is not None:
            return existing
        canonical = unicodedata.normalize("NFC", value)
        existing = self._sym_to_id.get(canonical)
        if existing is not None:
            return existing
        new_id = len(self._sym_to_id)
        self._sym_to_id[canonical] = new_id
        self.conn.execute(
            'INSERT INTO "_v2_dict_sym" ("id", "sym") VALUES (?, ?)',
            (new_id, canonical),
        )
        return new_id

    def intern_marking_set(self, markings: Iterable[str]) -> int:
        canonical = canonical_markings_json(markings)
        existing = self._mark_to_id.get(canonical)
        if existing is not None:
            return existing
        new_id = len(self._mark_to_id)
        self._mark_to_id[canonical] = new_id
        self.conn.execute(
            'INSERT INTO "_v2_dict_marking_set" ("id", "markings") VALUES (?, ?)',
            (new_id, canonical),
        )
        return new_id

    def intern_link_scope(self, world: str, link_table: str) -> int:
        key = (self.intern_sym(world), self.intern_sym(link_table))
        existing = self._link_scope_to_id.get(key)
        if existing is not None:
            return existing
        new_id = len(self._link_scope_to_id)
        self._link_scope_to_id[key] = new_id
        self.conn.execute(
            'INSERT INTO "_v2_dict_link_scope" VALUES (?, ?, ?)',
            (new_id, key[0], key[1]),
        )
        return new_id

    def intern_link_kind(self, link: str, source_type: str, target_type: str) -> int:
        key = (
            self.intern_sym(link),
            self.intern_sym(source_type),
            self.intern_sym(target_type),
        )
        existing = self._link_kind_to_id.get(key)
        if existing is not None:
            return existing
        new_id = len(self._link_kind_to_id)
        self._link_kind_to_id[key] = new_id
        self.conn.execute(
            'INSERT INTO "_v2_dict_link_kind" VALUES (?, ?, ?, ?)',
            (new_id, key[0], key[1], key[2]),
        )
        return new_id

    def sym_snapshot(self) -> dict[str, int]:
        return dict(self._sym_to_id)

    def insert_batch(
        self,
        links: Sequence[LogicalLink],
        facts: Sequence[LogicalFact],
    ) -> None:
        mark_cache: dict[tuple[str, ...], int] = {}

        def mark_id(markings: tuple[str, ...]) -> int:
            cached = mark_cache.get(markings)
            if cached is None:
                cached = self.intern_marking_set(markings)
                mark_cache[markings] = cached
            return cached

        current_props: dict[tuple[int, int, int], set[int]] = {}
        for w_id, ot_id, obj_id, p_id in self.conn.execute(
            'SELECT "world_id", "object_type_id", "obj_id", "prop_id" FROM "_v2_marking_current"'
        ):
            current_props.setdefault((w_id, ot_id, obj_id), set()).add(p_id)

        with self.conn:
            link_rows = [
                (
                    self.intern_link_scope(lk.world, lk.link_table),
                    self.intern_sym(lk.source),
                    self.intern_sym(lk.target),
                    self.intern_link_kind(lk.link, lk.source_type, lk.target_type),
                    lk.version,
                    lk.created_commit,
                    lk.creation_version,
                    mark_id(lk.markings),
                )
                for lk in links
            ]
            fact_rows = []
            ver_latest: dict[tuple[int, int, int], int] = {}
            mv_rows = []
            mc_ops: list[tuple[str, tuple[object, ...]]] = []
            ms_hist = []
            ms_cur: dict[tuple[int, int, int], tuple[int, int]] = {}

            for ft in facts:
                w_id = self.intern_sym(ft.world)
                rt_id = self.intern_sym(ft.root_type)
                ot_id = self.intern_sym(ft.object_type)
                obj_id = self.intern_sym(ft.obj_id)
                fact_rows.append(
                    (
                        w_id,
                        rt_id,
                        obj_id,
                        ft.version,
                        ot_id,
                        ft.commit_seq,
                        bytes.fromhex(ft.hash_hex),
                        _compress_snapshot(ft.snapshot.encode("utf-8"), PACK_DICT_BYTES),
                    )
                )
                vkey = (w_id, rt_id, obj_id)
                if ft.version > ver_latest.get(vkey, 0):
                    ver_latest[vkey] = ft.version

                nonempty_map: dict[int, int] = {}
                for prop, labels in ft.markings_by_prop:
                    if labels:
                        nonempty_map[self.intern_sym(prop)] = mark_id(labels)

                skey = (w_id, ot_id, obj_id)
                prior_set = current_props.get(skey, set())
                for obsolete in prior_set - nonempty_map.keys():
                    mc_ops.append(("del", (w_id, ot_id, obj_id, obsolete)))
                current_props[skey] = set(nonempty_map.keys())
                for p_id, m_id in nonempty_map.items():
                    mv_rows.append((w_id, ot_id, obj_id, p_id, ft.version, m_id))
                    mc_ops.append(("put", (w_id, ot_id, obj_id, p_id, ft.version, m_id)))

                cnt = len(nonempty_map)
                ms_hist.append((w_id, ot_id, obj_id, ft.version, 0, cnt))
                ms_cur[skey] = (ft.version, cnt)

            self.conn.executemany(
                'INSERT OR REPLACE INTO "_v2_link" VALUES (?,?,?,?,?,?,?,?)',
                link_rows,
            )
            self.conn.executemany(
                'INSERT OR REPLACE INTO "_v2_fact_meta" VALUES (?,?,?,?,?,?,?,?)',
                fact_rows,
            )
            self.conn.executemany(
                'INSERT INTO "_v2_version" VALUES (?,?,?,?) '
                'ON CONFLICT ("world_id","root_type_id","obj_id") '
                'DO UPDATE SET "version"=MAX("version", excluded."version")',
                [(k[0], k[1], k[2], v) for k, v in ver_latest.items()],
            )
            self.conn.executemany(
                'INSERT OR REPLACE INTO "_v2_marking_version" VALUES (?,?,?,?,?,?)',
                mv_rows,
            )
            for op, args in mc_ops:
                if op == "del":
                    self.conn.execute(
                        'DELETE FROM "_v2_marking_current" WHERE "world_id"=? AND "object_type_id"=? AND "obj_id"=? AND "prop_id"=?',
                        args,
                    )
                else:
                    self.conn.execute(
                        'INSERT OR REPLACE INTO "_v2_marking_current" VALUES (?,?,?,?,?,?)',
                        args,
                    )
            self.conn.executemany(
                'INSERT OR REPLACE INTO "_v2_marking_snapshot" VALUES (?,?,?,?,?,?)',
                ms_hist,
            )
            for (w_id, ot_id, obj_id), (ver, cnt) in ms_cur.items():
                self.conn.execute(
                    'DELETE FROM "_v2_marking_snapshot" WHERE "world_id"=? AND "object_type_id"=? AND "obj_id"=? AND "is_current"=1',
                    (w_id, ot_id, obj_id),
                )
                self.conn.execute(
                    'INSERT INTO "_v2_marking_snapshot" VALUES (?,?,?,?,1,?)',
                    (w_id, ot_id, obj_id, ver, cnt),
                )


def _hash_full_state(
    links: list[tuple[object, ...]],
    versions: list[tuple[object, ...]],
    facts: list[tuple[object, ...]],
    markings_current: list[tuple[object, ...]],
    markings_version: list[tuple[object, ...]],
    marking_snapshots: list[tuple[object, ...]],
) -> tuple[str, bytes]:
    hasher = hashlib.sha256()
    raw_chunks: list[bytes] = []
    for tag, rows in (
        ("L", links),
        ("V", versions),
        ("F", facts),
        ("MC", markings_current),
        ("MV", markings_version),
        ("MS", marking_snapshots),
    ):
        rows.sort()
        for row in rows:
            line = (json.dumps([tag, *row], separators=(",", ":")) + "\n").encode("utf-8")
            hasher.update(line)
            raw_chunks.append(line)
    return hasher.hexdigest(), b"".join(raw_chunks)


def canonical_digest_wide(conn: sqlite3.Connection) -> tuple[str, bytes]:
    links = [
        tuple(row)
        for row in conn.execute(
            """
            SELECT lv.world, lv.link_table, lv.source, lv.target, lv.link,
                   lv.source_type, lv.target_type, lv.version,
                   lc.created_commit, lc.creation_version,
                   COALESCE(lm.markings, '[]')
            FROM "_norn_link_version" AS lv
            JOIN "_norn_link_creation" AS lc
              ON lc.world = lv.world AND lc.link_table = lv.link_table
             AND lc.source = lv.source AND lc.target = lv.target
            LEFT JOIN "_norn_link_markings" AS lm
              ON lm.world = lv.world AND lm.link_table = lv.link_table
             AND lm.source = lv.source AND lm.target = lv.target
            """
        )
    ]
    versions = [
        tuple(row)
        for row in conn.execute(
            'SELECT world, root_type, id, version FROM "_norn_version"'
        )
    ]
    facts = [
        tuple(row)
        for row in conn.execute(
            """
            SELECT world, root_type, object_type, id, version, commit_seq, hash, snapshot
            FROM "_norn_fact_values"
            """
        )
    ]
    markings_current = [
        tuple(row)
        for row in conn.execute(
            """
            SELECT mc.world, mc.object_type, ms.id, mc.property, mc.version, mc.markings
            FROM "_norn_marking_current" AS mc
            JOIN "_norn_marking_subject" AS ms
              ON ms.subject = mc.subject
            """
        )
    ]
    markings_version = [
        tuple(row)
        for row in conn.execute(
            """
            SELECT mv.world, mv.object_type, ms.id, mv.property, mv.version, mv.markings
            FROM "_norn_marking_version" AS mv
            JOIN "_norn_marking_subject" AS ms
              ON ms.subject = mv.subject
            """
        )
    ]
    marking_snapshots = [
        tuple(row)
        for row in conn.execute(
            """
            SELECT world, object_type, id, version, is_current, nonempty_slots
            FROM "_norn_marking_snapshot"
            """
        )
    ]
    return _hash_full_state(
        links, versions, facts, markings_current, markings_version, marking_snapshots
    )


def canonical_digest_compact(conn: sqlite3.Connection) -> tuple[str, bytes]:
    pack_row = conn.execute(
        'SELECT "dict" FROM "_v2_pack_dict" WHERE "dict_id" = 1'
    ).fetchone()
    if pack_row is None:
        raise ValueError("missing compact pack dictionary")
    pack_dict = bytes(pack_row[0])

    syms: dict[int, str] = {
        row_id: sym
        for row_id, sym in conn.execute('SELECT "id", "sym" FROM "_v2_dict_sym"')
    }
    marks: dict[int, str] = {
        row_id: m
        for row_id, m in conn.execute(
            'SELECT "id", "markings" FROM "_v2_dict_marking_set"'
        )
    }

    def require_sym(sym_id: int) -> str:
        if sym_id not in syms:
            raise ValueError(f"unknown compact symbol id: {sym_id}")
        return syms[sym_id]

    def require_mark(mark_id: int) -> str:
        if mark_id not in marks:
            raise ValueError(f"unknown compact marking_set_id: {mark_id}")
        return marks[mark_id]

    link_scopes: dict[int, tuple[str, str]] = {}
    for scope_id, w_id, lt_id in conn.execute(
        'SELECT "id", "world_id", "link_table_id" FROM "_v2_dict_link_scope"'
    ):
        link_scopes[scope_id] = (require_sym(w_id), require_sym(lt_id))

    link_kinds: dict[int, tuple[str, str, str]] = {}
    for kind_id, l_id, st_id, tt_id in conn.execute(
        'SELECT "id", "link_id", "source_type_id", "target_type_id" FROM "_v2_dict_link_kind"'
    ):
        link_kinds[kind_id] = (
            require_sym(l_id),
            require_sym(st_id),
            require_sym(tt_id),
        )

    links = []
    for scope_id, from_id, to_id, kind_id, ver, c_commit, c_ver, mark_id in conn.execute(
        'SELECT "scope_id", "from_id", "to_id", "kind_id", "version", "created_commit", "creation_version", "marking_set_id" FROM "_v2_link"'
    ):
        if scope_id not in link_scopes:
            raise ValueError(f"unknown compact link_scope_id: {scope_id}")
        if kind_id not in link_kinds:
            raise ValueError(f"unknown compact link_kind_id: {kind_id}")
        world, link_table = link_scopes[scope_id]
        link, source_type, target_type = link_kinds[kind_id]
        links.append(
            (
                world,
                link_table,
                require_sym(from_id),
                require_sym(to_id),
                link,
                source_type,
                target_type,
                ver,
                c_commit,
                c_ver,
                require_mark(mark_id),
            )
        )

    versions = [
        (require_sym(w_id), require_sym(rt_id), require_sym(obj_id), ver)
        for w_id, rt_id, obj_id, ver in conn.execute(
            'SELECT "world_id", "root_type_id", "obj_id", "version" FROM "_v2_version"'
        )
    ]

    facts = []
    for w_id, rt_id, obj_id, ver, ot_id, commit_seq, hash_blob, snap_blob in conn.execute(
        'SELECT "world_id", "root_type_id", "obj_id", "version", "object_type_id", "commit_seq", "hash", "snapshot" FROM "_v2_fact_meta"'
    ):
        snapshot = _decompress_snapshot(bytes(snap_blob), pack_dict)
        facts.append(
            (
                require_sym(w_id),
                require_sym(rt_id),
                require_sym(ot_id),
                require_sym(obj_id),
                ver,
                commit_seq,
                bytes(hash_blob).hex(),
                snapshot,
            )
        )

    markings_current = [
        (
            require_sym(w_id),
            require_sym(ot_id),
            require_sym(obj_id),
            require_sym(p_id),
            ver,
            require_mark(m_id),
        )
        for w_id, ot_id, obj_id, p_id, ver, m_id in conn.execute(
            'SELECT "world_id", "object_type_id", "obj_id", "prop_id", "version", "marking_set_id" FROM "_v2_marking_current"'
        )
    ]

    markings_version = [
        (
            require_sym(w_id),
            require_sym(ot_id),
            require_sym(obj_id),
            require_sym(p_id),
            ver,
            require_mark(m_id),
        )
        for w_id, ot_id, obj_id, p_id, ver, m_id in conn.execute(
            'SELECT "world_id", "object_type_id", "obj_id", "prop_id", "version", "marking_set_id" FROM "_v2_marking_version"'
        )
    ]

    marking_snapshots = [
        (
            require_sym(w_id),
            require_sym(ot_id),
            require_sym(obj_id),
            ver,
            is_cur,
            nonempty,
        )
        for w_id, ot_id, obj_id, ver, is_cur, nonempty in conn.execute(
            'SELECT "world_id", "object_type_id", "obj_id", "version", "is_current", "nonempty_slots" FROM "_v2_marking_snapshot"'
        )
    ]

    return _hash_full_state(
        links, versions, facts, markings_current, markings_version, marking_snapshots
    )


def sqlite_accounting(conn: sqlite3.Connection) -> tuple[int, dict[str, int]]:
    conn.execute("VACUUM")
    page_count = int(conn.execute("PRAGMA page_count").fetchone()[0])
    page_size = int(conn.execute("PRAGMA page_size").fetchone()[0])
    total_bytes = page_count * page_size
    by_rel: dict[str, int] = {
        name: int(nbytes)
        for name, nbytes in conn.execute(
            "SELECT name, SUM(pgsize) FROM dbstat GROUP BY name"
        )
    }
    return total_bytes, by_rel


@dataclass(frozen=True)
class BenchmarkResult:
    num_links: int
    num_facts: int
    links_wide_bytes: int
    links_compact_bytes: int
    facts_wide_bytes: int
    facts_compact_bytes: int
    shared_dict_bytes: int
    total_wide_bytes: int
    total_compact_bytes: int
    zlib6_reference_bytes: int
    wide_digest: str
    compact_digest: str
    elapsed_sec: float

    @property
    def link_raw_ratio(self) -> float:
        return self.links_wide_bytes / self.links_compact_bytes

    @property
    def link_dict_inclusive_ratio(self) -> float:
        return self.links_wide_bytes / (self.links_compact_bytes + self.shared_dict_bytes)

    @property
    def fact_raw_ratio(self) -> float:
        return self.facts_wide_bytes / self.facts_compact_bytes

    @property
    def fact_dict_inclusive_ratio(self) -> float:
        return self.facts_wide_bytes / (self.facts_compact_bytes + self.shared_dict_bytes)

    @property
    def total_ratio(self) -> float:
        return self.total_wide_bytes / self.total_compact_bytes


def run_benchmark(
    num_links: int = 10_000,
    num_facts: int = 10_000,
    num_objects: int = 2_000,
) -> BenchmarkResult:
    t0 = time.perf_counter()
    links, facts = generate_dataset(num_links, num_facts, num_objects)

    wide_db = create_wide_db()
    insert_wide_batch(wide_db, links, facts)
    total_wide_bytes, wide_rel = sqlite_accounting(wide_db)
    wide_digest, canonical_stream = canonical_digest_wide(wide_db)
    wide_db.close()

    compact_store = CompactStore()
    compact_store.insert_batch(links, facts)
    total_compact_bytes, compact_rel = sqlite_accounting(compact_store.conn)
    compact_digest, _ = canonical_digest_compact(compact_store.conn)
    compact_store.conn.close()

    links_wide_bytes = sum(
        b for name, b in wide_rel.items() if name in WIDE_LINK_RELATIONS
    )
    facts_wide_bytes = sum(
        b
        for name, b in wide_rel.items()
        if name not in WIDE_LINK_RELATIONS and name != "sqlite_schema"
    )
    links_compact_bytes = sum(
        b for name, b in compact_rel.items() if name in COMPACT_LINK_RELATIONS
    )
    facts_compact_bytes = sum(
        b for name, b in compact_rel.items() if name in COMPACT_FACT_RELATIONS
    )
    shared_dict_bytes = sum(
        b
        for name, b in compact_rel.items()
        if name not in COMPACT_LINK_RELATIONS
        and name not in COMPACT_FACT_RELATIONS
        and name != "sqlite_schema"
    )

    zlib6_reference_bytes = len(zlib.compress(canonical_stream, level=6))
    elapsed = time.perf_counter() - t0
    return BenchmarkResult(
        num_links=num_links,
        num_facts=num_facts,
        links_wide_bytes=links_wide_bytes,
        links_compact_bytes=links_compact_bytes,
        facts_wide_bytes=facts_wide_bytes,
        facts_compact_bytes=facts_compact_bytes,
        shared_dict_bytes=shared_dict_bytes,
        total_wide_bytes=total_wide_bytes,
        total_compact_bytes=total_compact_bytes,
        zlib6_reference_bytes=zlib6_reference_bytes,
        wide_digest=wide_digest,
        compact_digest=compact_digest,
        elapsed_sec=elapsed,
    )


def format_report(res: BenchmarkResult) -> str:
    links_incl = res.links_compact_bytes + res.shared_dict_bytes
    facts_incl = res.facts_compact_bytes + res.shared_dict_bytes
    lines = [
        "=== Wave 9H vNext SQLite Schema Prototype Benchmark ===",
        "Scope       : SQLite vNext schema prototype (core binary codec in crates/norn-cell/src/compact_layout.rs)",
        "Index note  : key/frontier/reverse/marking index parity; lexical text ORDER BY requires dict join + sort",
        f"Dataset     : {res.num_links:,} links + {res.num_facts:,} facts (elapsed {res.elapsed_sec:.3f}s)",
        f"Links raw   : wide={res.links_wide_bytes:,} B ({res.links_wide_bytes / res.num_links:.1f} B/link) | "
        f"compact={res.links_compact_bytes:,} B ({res.links_compact_bytes / res.num_links:.1f} B/link) | "
        f"reduction={res.link_raw_ratio:.2f}x",
        f"Links+dict  : compact+shared_dict={links_incl:,} B ({links_incl / res.num_links:.1f} B/link) | "
        f"reduction={res.link_dict_inclusive_ratio:.2f}x",
        f"Facts raw   : wide={res.facts_wide_bytes:,} B ({res.facts_wide_bytes / res.num_facts:.1f} B/fact) | "
        f"compact={res.facts_compact_bytes:,} B ({res.facts_compact_bytes / res.num_facts:.1f} B/fact) | "
        f"reduction={res.fact_raw_ratio:.2f}x",
        f"Facts+dict  : compact+shared_dict={facts_incl:,} B ({facts_incl / res.num_facts:.1f} B/fact) | "
        f"reduction={res.fact_dict_inclusive_ratio:.2f}x",
        f"Shared dict : {res.shared_dict_bytes:,} B (_v2_dict_sym + _v2_dict_marking_set + unique indexes)",
        f"Combined DB : wide={res.total_wide_bytes:,} B | compact={res.total_compact_bytes:,} B | "
        f"reduction={res.total_ratio:.2f}x",
        f"Zlib-6 ref  : {res.zlib6_reference_bytes:,} B (canonical JSONL zlib-6 reference, "
        f"wide={res.total_wide_bytes / res.zlib6_reference_bytes:.2f}x, "
        f"compact={res.total_compact_bytes / res.zlib6_reference_bytes:.2f}x)",
        f"Wide SHA256 : {res.wide_digest}",
        f"Cmp  SHA256 : {res.compact_digest}",
        f"Parity      : {'IDENTICAL' if res.wide_digest == res.compact_digest else 'MISMATCH'}",
    ]
    return "\n".join(lines)


if __name__ == "__main__":
    result = run_benchmark()
    print(format_report(result))
    if result.wide_digest != result.compact_digest:
        raise SystemExit(1)
