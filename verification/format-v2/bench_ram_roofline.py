"""Roofline RAM/heap benchmark for Wave 9-RAM SharedModelPool and PackedRow."""

from __future__ import annotations

import gc
import hashlib
import json
import struct
import tracemalloc
import unicodedata
from dataclasses import dataclass
from decimal import Decimal
from operator import itemgetter
from typing import Any


MALLOC_HEADER_BYTES = 8
MALLOC_ALIGN = 16
MALLOC_MIN_CHUNK = 32

RUST_STRING_INLINE_BYTES = 24
RUST_RUNTIME_VALUE_BYTES = 32
RUST_BTREEMAP_INLINE_BYTES = 24
RUST_BTREE_B = 6
RUST_BTREE_CAP = 2 * RUST_BTREE_B - 1
RUST_BTREE_LEAF_BYTES = 16 + RUST_BTREE_CAP * (RUST_STRING_INLINE_BYTES + RUST_RUNTIME_VALUE_BYTES)
RUST_BTREE_INTERNAL_BYTES = RUST_BTREE_LEAF_BYTES + (RUST_BTREE_CAP + 1) * 8

RUST_INTERNER_REV_LEAF_BYTES = 16 + RUST_BTREE_CAP * (RUST_STRING_INLINE_BYTES + 8)
RUST_INTERNER_REV_INTERNAL_BYTES = RUST_INTERNER_REV_LEAF_BYTES + (RUST_BTREE_CAP + 1) * 8

RUST_PACKED_ENTRY_BYTES = 16
RUST_PACKED_VALUE_BYTES = 16
RUST_PACKED_ROW_INLINE_BYTES = 96
RUST_MODEL_LEASE_BYTES = 64
RUST_ARC_HEADER_BYTES = 16

HEADER_STRUCT = struct.Struct("<IH")
HEADER_SIZE = HEADER_STRUCT.size
ENTRY_STRUCT = struct.Struct("<IQ")
ENTRY_STRIDE = ENTRY_STRUCT.size

TAG_SHIFT = 61
PAYLOAD_MASK = 0x1FFF_FFFF_FFFF_FFFF
SPAN_LEN_BITS = 31
MAX_INLINE_OFFSET = 0x3FFF_FFFF
MAX_INLINE_LEN = 0x7FFF_FFFF
INLINE_INT_MIN = -(1 << 60)
INLINE_INT_MAX = (1 << 60) - 1

TAG_NULL = 0
TAG_BOOL = 1
TAG_INLINE_INT = 2
TAG_TEXT_SPAN = 3
TAG_DECIMAL_SPAN = 4
TAG_OVERFLOW = 5

INTERNER_SEED_DOMAIN = b"norn.cell.packed-row.interner.seed/1\x00"
INTERNER_STEP_DOMAIN = b"norn.cell.packed-row.interner.step/1\x00"
MODEL_HASH_DOMAIN = b"norn.cell.compiled-model/1\x00"


def malloc_chunk_bytes(payload_bytes: int) -> int:
    """Compute 64-bit glibc/ptmalloc2 chunk footprint for a heap allocation."""
    if payload_bytes <= 0:
        return 0
    raw = payload_bytes + MALLOC_HEADER_BYTES
    aligned = ((raw + MALLOC_ALIGN - 1) // MALLOC_ALIGN) * MALLOC_ALIGN
    return max(MALLOC_MIN_CHUNK, aligned)


def rust_string_heap_bytes(text: str) -> int:
    """Compute 64-bit heap chunk bytes for a Rust String."""
    raw_len = len(text) if text.isascii() else len(text.encode("utf-8"))
    if raw_len == 0:
        return 0
    return malloc_chunk_bytes(raw_len)


def btree_b6_nodes(entry_count: int) -> tuple[int, int]:
    """Analytical minimum-node (internal_nodes, leaf_nodes) estimate for a Rust B=6 BTreeMap."""
    if entry_count <= 0:
        return 0, 0
    if entry_count <= RUST_BTREE_CAP:
        return 0, 1
    leaves = (entry_count + RUST_BTREE_CAP + 1) // (RUST_BTREE_CAP + 1)
    return 1, leaves


def _format_decimal_canonical(value: Decimal) -> str:
    text = str(value)
    if "E" in text or "e" in text:
        text = format(value.normalize(), "f")
    if "." in text and text.endswith("0"):
        text = text.rstrip("0").rstrip(".")
    return text


def _canonical_tag(obj: Any) -> list[Any]:
    vtype = type(obj)
    if vtype is str:
        return ["s", obj]
    if vtype is int:
        return ["i", obj]
    if vtype is bool:
        return ["b", obj]
    if obj is None:
        return ["n"]
    if vtype is Decimal:
        return ["d", _format_decimal_canonical(obj)]
    if vtype is dict:
        items = [
            (k if k.isascii() else unicodedata.normalize("NFC", k), v)
            for k, v in obj.items()
        ]
        items.sort(key=itemgetter(0))
        return ["o", [[k, _canonical_tag(v)] for k, v in items]]
    if vtype is list or vtype is tuple:
        return ["l", [_canonical_tag(item) for item in obj]]
    raise TypeError(f"Unsupported canonical value type: {vtype!r}")


def canonical_json_bytes(obj: Any) -> bytes:
    """Produce unambiguous type-tagged canonical JSON bytes preserving Decimal/str/bool/int types."""
    return json.dumps(
        _canonical_tag(obj),
        ensure_ascii=False,
        separators=(",", ":"),
    ).encode("utf-8")


def plain_json_bytes(obj: Any) -> bytes:
    """Serialize a plain JSON domain-pack IR model deterministically."""
    return json.dumps(
        obj,
        sort_keys=True,
        ensure_ascii=False,
        separators=(",", ":"),
    ).encode("utf-8")


def sha256_digest(data: bytes) -> bytes:
    """Compute raw 32-byte SHA-256 digest."""
    return hashlib.sha256(data).digest()


def sha256_hex(data: bytes) -> str:
    """Compute hex SHA-256 digest."""
    return hashlib.sha256(data).hexdigest()


def build_compiled_pack_model(pack_index: int) -> dict[str, Any]:
    """Build an unpadded compiled domain-pack IR model matching registry/packs structure."""
    object_types = {}
    for type_idx in range(4):
        entity_name = f"Pack{pack_index}Entity{type_idx:02d}"
        props = {
            f"prop_{type_idx:02d}_{p:02d}": (
                ("text", "decimal", "integer", "boolean")[p % 4],
                (p % 3) == 0,
                p < 2,
            )
            for p in range(6)
        }
        object_types[entity_name] = {
            "key": f"id_{type_idx:02d}",
            "properties": props,
            "lifecycle": ("draft", "submitted", "approved", "settled"),
        }
    actions = [
        {
            "id": f"pack_{pack_index}_action_{a:02d}",
            "target": f"Pack{pack_index}Entity{a % 4:02d}",
            "inputs": (f"in_{a}_0", f"in_{a}_1", f"in_{a}_2"),
            "writes": (f"prop_{a % 4:02d}_00", f"prop_{a % 4:02d}_01"),
        }
        for a in range(6)
    ]
    laws = [
        {
            "id": f"pack_{pack_index}_law_{l:02d}",
            "target": f"Pack{pack_index}Entity{l % 4:02d}",
            "expr": f"prop_{l % 4:02d}_01 >= 0 && status != 'void'",
            "severity": "error",
        }
        for l in range(8)
    ]
    permissions = [
        {
            "id": f"pack_{pack_index}_perm_{p:02d}",
            "role": ("operator", "reviewer", "auditor")[p % 3],
            "resource": f"Pack{pack_index}Entity{p % 4:02d}",
            "effect": "allow",
        }
        for p in range(6)
    ]
    return {
        "pack_id": f"domain-pack-{pack_index:02d}",
        "version": "2.0.0",
        "object_types": object_types,
        "actions": actions,
        "laws": laws,
        "permissions": permissions,
    }


def estimate_rust_model_bytes(model: dict[str, Any]) -> tuple[int, int]:
    """Analytical 64-bit Rust heap estimate for a compiled domain-pack model tree."""
    raw_bytes = len(plain_json_bytes(model))
    num_types = len(model["object_types"])
    num_props = sum(len(t["properties"]) for t in model["object_types"].values())
    num_actions = len(model["actions"])
    num_laws = len(model["laws"])
    num_perms = len(model["permissions"])
    allocs = 6 + num_types * 6 + num_props * 4 + num_actions * 5 + num_laws * 4 + num_perms * 4
    struct_bytes = (
        malloc_chunk_bytes(raw_bytes)
        + num_types * 256
        + num_props * 144
        + num_actions * 224
        + num_laws * 192
        + num_perms * 160
    )
    return struct_bytes, allocs


class ModelLease:
    """Sealed RAII lease referencing a content-addressed pooled model."""

    __slots__ = ("_pool", "_slot_index", "_digest", "_model", "_released")

    def __init__(
        self,
        pool: SharedModelPool,
        slot_index: int,
        digest: bytes,
        model: dict[str, Any],
    ) -> None:
        self._pool = pool
        self._slot_index = slot_index
        self._digest = digest
        self._model = model
        self._released = False

    @property
    def digest(self) -> bytes:
        return self._digest

    @property
    def slot_index(self) -> int:
        return self._slot_index

    @property
    def model(self) -> dict[str, Any]:
        return self._model

    def release(self) -> None:
        if not self._released:
            self._released = True
            self._pool._release_slot(self._slot_index)


class SharedModelPool:
    """Content-addressed, ref-counted model pool mirroring model_pool.rs."""

    __slots__ = ("_max_entries", "_slots", "_by_digest", "_tick", "hits", "misses", "evictions")

    def __init__(self, max_entries: int) -> None:
        self._max_entries = max_entries
        self._slots: list[list[Any]] = []
        self._by_digest: dict[bytes, int] = {}
        self._tick = 0
        self.hits = 0
        self.misses = 0
        self.evictions = 0

    def acquire(self, canonical_bytes: bytes, builder: Any) -> ModelLease:
        digest = hashlib.sha256(MODEL_HASH_DOMAIN + canonical_bytes).digest()
        self._tick += 1
        existing = self._by_digest.get(digest)
        if existing is not None:
            slot = self._slots[existing]
            slot[2] += 1
            slot[3] = self._tick
            self.hits += 1
            return ModelLease(self, existing, digest, slot[1])
        if len(self._slots) < self._max_entries:
            model = builder(canonical_bytes)
            slot_idx = len(self._slots)
            self._slots.append([digest, model, 1, self._tick])
            self._by_digest[digest] = slot_idx
            self.misses += 1
            return ModelLease(self, slot_idx, digest, model)
        best_idx = None
        best_tick = 0
        for idx, slot in enumerate(self._slots):
            if slot[2] == 0 and (best_idx is None or slot[3] < best_tick):
                best_idx = idx
                best_tick = slot[3]
        if best_idx is None:
            raise RuntimeError("PoolFullPinned")
        model = builder(canonical_bytes)
        old_digest = self._slots[best_idx][0]
        del self._by_digest[old_digest]
        self._slots[best_idx] = [digest, model, 1, self._tick]
        self._by_digest[digest] = best_idx
        self.misses += 1
        self.evictions += 1
        return ModelLease(self, best_idx, digest, model)

    def _release_slot(self, slot_index: int) -> None:
        slot = self._slots[slot_index]
        if slot[2] <= 0:
            raise RuntimeError("RefCountUnderflow")
        slot[2] -= 1

    def loaded_count(self) -> int:
        return len(self._slots)

    def active_leases(self) -> int:
        return sum(slot[2] for slot in self._slots)


class PropertyInterner:
    """NFC-normalizing property interner with running SHA-256 prefix chain."""

    __slots__ = ("_prefix_digests", "_names", "_ids")

    def __init__(self, namespace: str) -> None:
        ns_bytes = namespace.encode("utf-8")
        seed = hashlib.sha256(
            INTERNER_SEED_DOMAIN + struct.pack("<Q", len(ns_bytes)) + ns_bytes
        ).digest()
        self._prefix_digests: list[bytes] = [seed]
        self._names: list[str] = []
        self._ids: dict[str, int] = {}

    @property
    def watermark(self) -> int:
        return len(self._names)

    @property
    def current_prefix_digest(self) -> bytes:
        return self._prefix_digests[-1]

    def prefix_digest_at(self, watermark: int) -> bytes | None:
        if 0 <= watermark < len(self._prefix_digests):
            return self._prefix_digests[watermark]
        return None

    def intern(self, name: str) -> int:
        existing = self._ids.get(name)
        if existing is not None:
            return existing
        normalized = name if name.isascii() else unicodedata.normalize("NFC", name)
        existing_norm = self._ids.get(normalized)
        if existing_norm is not None:
            return existing_norm
        prop_id = len(self._names)
        norm_bytes = normalized.encode("utf-8")
        step = hashlib.sha256(
            INTERNER_STEP_DOMAIN
            + self._prefix_digests[-1]
            + struct.pack("<I", len(norm_bytes))
            + norm_bytes
        ).digest()
        self._prefix_digests.append(step)
        self._names.append(normalized)
        self._ids[normalized] = prop_id
        return prop_id

    def lookup_id(self, name: str) -> int | None:
        existing = self._ids.get(name)
        if existing is not None:
            return existing
        if name.isascii():
            return None
        return self._ids.get(unicodedata.normalize("NFC", name))

    def resolve_name(self, prop_id: int) -> str:
        return self._names[prop_id]

    def rust_heap_bytes_and_allocs(self) -> tuple[int, int]:
        n = len(self._names)
        names_vec = malloc_chunk_bytes(n * RUST_STRING_INLINE_BYTES)
        digests_vec = malloc_chunk_bytes((n + 1) * 32)
        rev_internal, rev_leaves = btree_b6_nodes(n)
        rev_nodes_bytes = (
            rev_internal * malloc_chunk_bytes(RUST_INTERNER_REV_INTERNAL_BYTES)
            + rev_leaves * malloc_chunk_bytes(RUST_INTERNER_REV_LEAF_BYTES)
        )
        total = names_vec + digests_vec + rev_nodes_bytes
        allocs = 2 + rev_internal + rev_leaves
        for name in self._names:
            sb = rust_string_heap_bytes(name)
            total += sb * 2
            if sb > 0:
                allocs += 2
        return total, allocs


def _clone_nested(val: Any) -> Any:
    vtype = type(val)
    if vtype is dict:
        return {
            (k.encode("utf-8").decode("utf-8")): _clone_nested(v)
            for k, v in val.items()
        }
    if vtype is list:
        return [_clone_nested(item) for item in val]
    if vtype is str:
        return val.encode("utf-8").decode("utf-8")
    return val


def _estimate_nested_rust_bytes_and_allocs(val: Any) -> tuple[int, int]:
    vtype = type(val)
    if vtype is dict:
        rb, ra = estimate_rust_btreemap_row(val)
        return rb, ra
    if vtype is list:
        total = malloc_chunk_bytes(len(val) * RUST_RUNTIME_VALUE_BYTES)
        allocs = 1 if len(val) > 0 else 0
        for item in val:
            if type(item) is str:
                sb = rust_string_heap_bytes(item)
                total += sb
                if sb > 0:
                    allocs += 1
            elif type(item) is dict or type(item) is list:
                nb, na = _estimate_nested_rust_bytes_and_allocs(item)
                total += nb
                allocs += na
        return total, allocs
    return 0, 0


class PackedRow:
    """Single-blob packed row storing header + sorted <IQ entries + UTF-8 arena and optional overflow."""

    __slots__ = ("_prefix", "_blob", "_overflow")

    def __init__(
        self,
        prefix: bytes,
        blob: bytes,
        overflow: tuple[Any, ...] | None,
    ) -> None:
        self._prefix = prefix
        self._blob = blob
        self._overflow = overflow

    @classmethod
    def from_object(cls, interner: PropertyInterner, obj: dict[str, Any]) -> PackedRow:
        ids_map = interner._ids
        intern = interner.intern
        pairs: list[tuple[int, Any]] = []
        append = pairs.append
        prev_id = -1
        already_sorted = True
        for key, value in obj.items():
            prop_id = ids_map.get(key)
            if prop_id is None:
                prop_id = intern(key)
            if prop_id <= prev_id:
                already_sorted = False
            prev_id = prop_id
            append((prop_id, value))
        if not already_sorted:
            pairs.sort(key=itemgetter(0))
            last_id = -1
            for prop_id, _val in pairs:
                if prop_id == last_id:
                    raise ValueError(f"DuplicateNormalizedKey:{interner.resolve_name(prop_id)}")
                last_id = prop_id
        return cls._build_sorted(interner.watermark, interner.current_prefix_digest, pairs)

    @classmethod
    def _build_sorted(
        cls,
        watermark: int,
        prefix: bytes,
        pairs: list[tuple[int, Any]],
    ) -> PackedRow:
        count = len(pairs)
        slab_end = HEADER_SIZE + count * ENTRY_STRIDE
        buf = bytearray(slab_end)
        HEADER_STRUCT.pack_into(buf, 0, watermark, count)
        pack_into = ENTRY_STRUCT.pack_into
        arena_chunks: list[bytes] = []
        append_chunk = arena_chunks.append
        overflow: list[Any] | None = None
        byte_offset = 0
        pos = HEADER_SIZE
        for prop_id, value in pairs:
            if prop_id >= watermark:
                raise ValueError("UnknownPropertyId")
            vtype = type(value)
            if vtype is str:
                raw = value.encode("utf-8")
                length = len(raw)
                tag_val = (TAG_TEXT_SPAN << TAG_SHIFT) | (byte_offset << SPAN_LEN_BITS) | length
                pack_into(buf, pos, prop_id, tag_val)
                append_chunk(raw)
                byte_offset += length
            elif vtype is int:
                if INLINE_INT_MIN <= value <= INLINE_INT_MAX:
                    tag_val = (TAG_INLINE_INT << TAG_SHIFT) | (value - INLINE_INT_MIN)
                else:
                    if overflow is None:
                        overflow = []
                    ov_idx = len(overflow)
                    overflow.append(value)
                    tag_val = (TAG_OVERFLOW << TAG_SHIFT) | ov_idx
                pack_into(buf, pos, prop_id, tag_val)
            elif vtype is bool:
                pack_into(buf, pos, prop_id, (TAG_BOOL << TAG_SHIFT) | (1 if value else 0))
            elif value is None:
                pack_into(buf, pos, prop_id, TAG_NULL << TAG_SHIFT)
            elif vtype is Decimal:
                raw = _format_decimal_canonical(value).encode("ascii")
                length = len(raw)
                tag_val = (TAG_DECIMAL_SPAN << TAG_SHIFT) | (byte_offset << SPAN_LEN_BITS) | length
                pack_into(buf, pos, prop_id, tag_val)
                append_chunk(raw)
                byte_offset += length
            else:
                if overflow is None:
                    overflow = []
                ov_idx = len(overflow)
                overflow.append(_clone_nested(value))
                pack_into(buf, pos, prop_id, (TAG_OVERFLOW << TAG_SHIFT) | ov_idx)
            pos += ENTRY_STRIDE
        if arena_chunks:
            buf.extend(b"".join(arena_chunks))
        return cls(prefix, bytes(buf), tuple(overflow) if overflow is not None else None)

    def _header(self) -> tuple[int, int]:
        return HEADER_STRUCT.unpack_from(self._blob, 0)

    def _check_interner(self, interner: PropertyInterner) -> tuple[int, int]:
        watermark, count = HEADER_STRUCT.unpack_from(self._blob, 0)
        if interner.prefix_digest_at(watermark) != self._prefix:
            raise ValueError("InternerMismatch")
        return watermark, count

    def _decode_tag(self, val_tag: int, arena_base: int) -> Any:
        tag = val_tag >> TAG_SHIFT
        payload = val_tag & PAYLOAD_MASK
        if tag == TAG_TEXT_SPAN:
            start = arena_base + (payload >> SPAN_LEN_BITS)
            return self._blob[start : start + (payload & MAX_INLINE_LEN)].decode("utf-8")
        if tag == TAG_INLINE_INT:
            return payload + INLINE_INT_MIN
        if tag == TAG_BOOL:
            return payload != 0
        if tag == TAG_NULL:
            return None
        if tag == TAG_DECIMAL_SPAN:
            start = arena_base + (payload >> SPAN_LEN_BITS)
            return Decimal(self._blob[start : start + (payload & MAX_INLINE_LEN)].decode("ascii"))
        if tag == TAG_OVERFLOW and self._overflow is not None:
            return self._overflow[payload]
        raise ValueError(f"CorruptTag:{tag}")

    def get(self, interner: PropertyInterner, name: str) -> Any:
        _watermark, count = self._check_interner(interner)
        prop_id = interner.lookup_id(name)
        if prop_id is None:
            return None
        lo = 0
        hi = count
        unpack_from = ENTRY_STRUCT.unpack_from
        blob = self._blob
        arena_base = HEADER_SIZE + count * ENTRY_STRIDE
        while lo < hi:
            mid = lo + ((hi - lo) >> 1)
            cur_id, val_tag = unpack_from(blob, HEADER_SIZE + mid * ENTRY_STRIDE)
            if cur_id == prop_id:
                return self._decode_tag(val_tag, arena_base)
            if cur_id < prop_id:
                lo = mid + 1
            else:
                hi = mid
        return None

    def to_object(self, interner: PropertyInterner) -> dict[str, Any]:
        watermark, count = self._check_interner(interner)
        names = interner._names
        blob = self._blob
        overflow = self._overflow
        arena_base = HEADER_SIZE + count * ENTRY_STRIDE
        unpack_from = ENTRY_STRUCT.unpack_from
        out: dict[str, Any] = {}
        pos = HEADER_SIZE
        while pos < arena_base:
            prop_id, val_tag = unpack_from(blob, pos)
            if prop_id >= watermark:
                raise ValueError("UnknownPropertyId")
            tag = val_tag >> TAG_SHIFT
            payload = val_tag & PAYLOAD_MASK
            if tag == TAG_TEXT_SPAN:
                start = arena_base + (payload >> SPAN_LEN_BITS)
                out[names[prop_id]] = blob[start : start + (payload & MAX_INLINE_LEN)].decode("utf-8")
            elif tag == TAG_INLINE_INT:
                out[names[prop_id]] = payload + INLINE_INT_MIN
            elif tag == TAG_BOOL:
                out[names[prop_id]] = payload != 0
            elif tag == TAG_NULL:
                out[names[prop_id]] = None
            elif tag == TAG_DECIMAL_SPAN:
                start = arena_base + (payload >> SPAN_LEN_BITS)
                out[names[prop_id]] = Decimal(
                    blob[start : start + (payload & MAX_INLINE_LEN)].decode("ascii")
                )
            elif tag == TAG_OVERFLOW and overflow is not None:
                out[names[prop_id]] = overflow[payload]
            else:
                raise ValueError(f"CorruptTag:{tag}")
            pos += ENTRY_STRIDE
        return out

    def upsert(self, interner: PropertyInterner, name: str, value: Any) -> PackedRow:
        _watermark, count = self._check_interner(interner)
        prop_id = interner.intern(name)
        blob = self._blob
        arena_base = HEADER_SIZE + count * ENTRY_STRIDE
        unpack_from = ENTRY_STRUCT.unpack_from
        pairs: list[tuple[int, Any]] = []
        inserted = False
        pos = HEADER_SIZE
        while pos < arena_base:
            cur_id, val_tag = unpack_from(blob, pos)
            if not inserted and cur_id == prop_id:
                pairs.append((prop_id, value))
                inserted = True
            elif not inserted and cur_id > prop_id:
                pairs.append((prop_id, value))
                pairs.append((cur_id, self._decode_tag(val_tag, arena_base)))
                inserted = True
            else:
                pairs.append((cur_id, self._decode_tag(val_tag, arena_base)))
            pos += ENTRY_STRIDE
        if not inserted:
            pairs.append((prop_id, value))
        return self._build_sorted(interner.watermark, interner.current_prefix_digest, pairs)

    def remove(self, interner: PropertyInterner, name: str) -> PackedRow:
        watermark, count = self._check_interner(interner)
        prop_id = interner.lookup_id(name)
        if prop_id is None:
            return self
        blob = self._blob
        arena_base = HEADER_SIZE + count * ENTRY_STRIDE
        unpack_from = ENTRY_STRUCT.unpack_from
        pairs: list[tuple[int, Any]] = []
        pos = HEADER_SIZE
        while pos < arena_base:
            cur_id, val_tag = unpack_from(blob, pos)
            if cur_id != prop_id:
                pairs.append((cur_id, self._decode_tag(val_tag, arena_base)))
            pos += ENTRY_STRIDE
        return self._build_sorted(watermark, self._prefix, pairs)

    def rust_heap_bytes_and_allocs(self) -> tuple[int, int]:
        _watermark, n = self._header()
        arena_len = len(self._blob) - (HEADER_SIZE + n * ENTRY_STRIDE)
        slab_bytes = malloc_chunk_bytes(n * RUST_PACKED_ENTRY_BYTES)
        arena_bytes = malloc_chunk_bytes(arena_len) if arena_len > 0 else 0
        allocs = (1 if n > 0 else 0) + (1 if arena_bytes > 0 else 0)
        overflow_bytes = 0
        if self._overflow is not None:
            overflow_bytes += malloc_chunk_bytes(len(self._overflow) * RUST_PACKED_VALUE_BYTES)
            allocs += 1
            for item in self._overflow:
                if type(item) is dict or type(item) is list:
                    overflow_bytes += malloc_chunk_bytes(RUST_RUNTIME_VALUE_BYTES)
                    allocs += 1
                    nb, na = _estimate_nested_rust_bytes_and_allocs(item)
                    overflow_bytes += nb
                    allocs += na
        return RUST_PACKED_ROW_INLINE_BYTES + slab_bytes + arena_bytes + overflow_bytes, allocs


def estimate_rust_btreemap_row(obj: dict[str, Any]) -> tuple[int, int]:
    """Analytical 64-bit Rust BTreeMap<String, RuntimeValue> bytes and alloc count (B=6)."""
    n = len(obj)
    if n == 0:
        return RUST_BTREEMAP_INLINE_BYTES, 0
    internal_nodes, leaf_nodes = btree_b6_nodes(n)
    node_bytes = (
        internal_nodes * malloc_chunk_bytes(RUST_BTREE_INTERNAL_BYTES)
        + leaf_nodes * malloc_chunk_bytes(RUST_BTREE_LEAF_BYTES)
    )
    total_bytes = RUST_BTREEMAP_INLINE_BYTES + node_bytes
    total_allocs = internal_nodes + leaf_nodes
    for key, val in obj.items():
        klen = len(key) if key.isascii() else len(key.encode("utf-8"))
        if klen > 0:
            aligned = ((klen + 23) // 16) * 16
            total_bytes += 32 if aligned < 32 else aligned
            total_allocs += 1
        vtype = type(val)
        if vtype is str:
            vlen = len(val) if val.isascii() else len(val.encode("utf-8"))
            if vlen > 0:
                aligned = ((vlen + 23) // 16) * 16
                total_bytes += 32 if aligned < 32 else aligned
                total_allocs += 1
        elif vtype is dict or vtype is list:
            nb, na = _estimate_nested_rust_bytes_and_allocs(val)
            total_bytes += nb
            total_allocs += na
    return total_bytes, total_allocs


FIELD_NAMES = (
    "object_id",
    "workspace_id",
    "customer_name",
    "customer_email",
    "billing_region",
    "currency_code",
    "invoice_status",
    "cost_center_id",
    "payment_method",
    "created_at_iso",
    "updated_at_iso",
    "cafe\u0301_memo",
    "subtotal_amount",
    "tax_minor",
    "is_reconciled",
    "metadata",
)
FIELD_NAME_BYTES = tuple(name.encode("utf-8") for name in FIELD_NAMES)
REGIONS = ("us", "eu", "ap")
CURRENCIES = ("USD", "EUR", "GBP")
STATES = ("open", "paid", "settled")
RAILS = ("wire", "ach", "card")


def make_object_row(row_idx: int) -> dict[str, Any]:
    """Generate a realistic 16-field business object row with decimals, nulls, nested, and NFC text."""
    day = (row_idx % 28) + 1
    m3 = row_idx % 3
    fb = FIELD_NAME_BYTES
    meta = {"tier": "gold", "batch": row_idx} if (row_idx % 20) == 0 else None
    return {
        fb[0].decode(): f"inv-{row_idx:06d}",
        fb[1].decode(): f"ws-{row_idx % 100:03d}",
        fb[2].decode(): f"Caf\u00e9 M\u00fcnchen Unit {row_idx % 500}",
        fb[3].decode(): f"billing-{row_idx:06d}@acme.example",
        fb[4].decode(): f"region-{REGIONS[m3]}-{row_idx % 9}",
        fb[5].decode(): f"ISO-{CURRENCIES[m3]}",
        fb[6].decode(): f"state-{STATES[m3]}",
        fb[7].decode(): f"cc-{row_idx % 40:03d}",
        fb[8].decode(): f"rail-{RAILS[m3]}",
        fb[9].decode(): f"2026-12-{day:02d}T10:00:00Z",
        fb[10].decode(): f"2026-12-{day:02d}T12:30:00Z",
        fb[11].decode(): f"r\u00e9conciliation-batch-{row_idx:06d}",
        fb[12].decode(): Decimal(f"{1000 + row_idx}.{(row_idx * 37) % 100:02d}"),
        fb[13].decode(): 8_500 + (row_idx % 900),
        fb[14].decode(): (row_idx & 1) == 0,
        fb[15].decode(): meta,
    }


def _typed_dict_equal(left: dict[str, Any], right: dict[str, Any]) -> bool:
    if len(left) != len(right):
        return False
    for key, lval in left.items():
        if key not in right:
            return False
        rval = right[key]
        if type(lval) is not type(rval):
            return False
        if type(lval) is dict:
            if not _typed_dict_equal(lval, rval):
                return False
        elif lval != rval:
            return False
    return True


def _all_keys_get_equal(
    row: PackedRow,
    interner: PropertyInterner,
    expected: dict[str, Any],
) -> bool:
    for key, exp_val in expected.items():
        got = row.get(interner, key)
        if type(got) is not type(exp_val):
            return False
        if type(exp_val) is dict:
            if not _typed_dict_equal(got, exp_val):
                return False
        elif got != exp_val:
            return False
    return True


@dataclass(frozen=True)
class WorkloadAResult:
    """Measured Python tracemalloc + analytical Rust estimate for Workload A."""

    tenants: int
    packs: int
    baseline_tracemalloc_bytes: int
    pooled_tracemalloc_bytes: int
    tracemalloc_reduction_x: float
    baseline_rust_estimate_bytes: int
    pooled_rust_estimate_bytes: int
    rust_estimate_reduction_x: float
    baseline_model_allocs: int
    pooled_model_allocs: int
    verified_leases: int
    parity_verified: bool


@dataclass(frozen=True)
class WorkloadBResult:
    """Measured Python tracemalloc + analytical Rust estimate for Workload B."""

    rows: int
    fields_per_row: int
    baseline_tracemalloc_bytes: int
    packed_tracemalloc_bytes: int
    tracemalloc_reduction_x: float
    baseline_rust_estimate_bytes: int
    packed_rust_estimate_bytes: int
    rust_estimate_byte_reduction_x: float
    baseline_rust_estimate_allocs: int
    packed_rust_estimate_allocs: int
    rust_estimate_alloc_reduction_x: float
    verified_decode_rows: int
    verified_get_rows: int
    verified_insert_rows: int
    verified_update_rows: int
    verified_delete_rows: int
    parity_verified: bool


def run_workload_a(tenants: int = 1_000, packs: int = 5) -> WorkloadAResult:
    """Measure multi-tenant compiled model RAM: duplicated per-cell vs SharedModelPool."""
    canonical_blobs = [plain_json_bytes(build_compiled_pack_model(p)) for p in range(packs)]
    expected_pool_digests = [sha256_digest(MODEL_HASH_DOMAIN + blob) for blob in canonical_blobs]
    expected_content_hashes = [
        sha256_digest(canonical_json_bytes(json.loads(blob.decode("utf-8"))))
        for blob in canonical_blobs
    ]
    sample_rust_models = [
        estimate_rust_model_bytes(build_compiled_pack_model(p)) for p in range(packs)
    ]

    gc.collect()
    tracemalloc.start()
    base_start, _ = tracemalloc.get_traced_memory()
    duplicated = [build_compiled_pack_model(t % packs) for t in range(tenants)]
    base_end, _ = tracemalloc.get_traced_memory()
    tracemalloc.stop()
    baseline_tm = max(1, base_end - base_start)
    baseline_ok = all(
        duplicated[t]["pack_id"] == f"domain-pack-{t % packs:02d}" for t in range(tenants)
    )
    del duplicated
    gc.collect()

    tracemalloc.start()
    pool_start, _ = tracemalloc.get_traced_memory()
    pool = SharedModelPool(max_entries=16)
    leases = [
        pool.acquire(
            canonical_blobs[t % packs],
            lambda raw: json.loads(raw.decode("utf-8")),
        )
        for t in range(tenants)
    ]
    pool_end, _ = tracemalloc.get_traced_memory()
    tracemalloc.stop()
    pooled_tm = max(1, pool_end - pool_start)

    verified_leases = 0
    for t in range(tenants):
        pack_idx = t % packs
        lease = leases[t]
        content_hash = sha256_digest(canonical_json_bytes(lease.model))
        if (
            lease.digest == expected_pool_digests[pack_idx]
            and content_hash == expected_content_hashes[pack_idx]
        ):
            verified_leases += 1

    parity = (
        baseline_ok
        and verified_leases == tenants
        and pool.loaded_count() == packs
        and pool.active_leases() == tenants
        and pool.misses == packs
        and pool.hits == tenants - packs
    )
    for lease in leases:
        lease.release()
    parity = parity and pool.active_leases() == 0

    baseline_rust_bytes = sum(sample_rust_models[t % packs][0] for t in range(tenants))
    pooled_rust_bytes = (
        sum(sample_rust_models[p][0] + RUST_ARC_HEADER_BYTES for p in range(packs))
        + tenants * RUST_MODEL_LEASE_BYTES
    )
    return WorkloadAResult(
        tenants=tenants,
        packs=packs,
        baseline_tracemalloc_bytes=baseline_tm,
        pooled_tracemalloc_bytes=pooled_tm,
        tracemalloc_reduction_x=baseline_tm / pooled_tm,
        baseline_rust_estimate_bytes=baseline_rust_bytes,
        pooled_rust_estimate_bytes=pooled_rust_bytes,
        rust_estimate_reduction_x=baseline_rust_bytes / pooled_rust_bytes,
        baseline_model_allocs=tenants,
        pooled_model_allocs=packs,
        verified_leases=verified_leases,
        parity_verified=parity,
    )


def run_workload_b(rows: int = 10_000) -> WorkloadBResult:
    """Measure active object heap RAM with exhaustive 10,000-row per-step parity verification."""
    gc.collect()
    tracemalloc.start()
    base_start, _ = tracemalloc.get_traced_memory()
    baseline_rows = [make_object_row(i) for i in range(rows)]
    base_end, _ = tracemalloc.get_traced_memory()
    tracemalloc.stop()
    baseline_tm = max(1, base_end - base_start)

    baseline_rust_bytes = 0
    baseline_rust_allocs = 0
    for row in baseline_rows:
        rb, ra = estimate_rust_btreemap_row(row)
        baseline_rust_bytes += rb
        baseline_rust_allocs += ra

    gc.collect()
    tracemalloc.start()
    pack_start, _ = tracemalloc.get_traced_memory()
    interner = PropertyInterner("pack.billing/v2")
    packed_rows = [PackedRow.from_object(interner, row) for row in baseline_rows]
    pack_end, _ = tracemalloc.get_traced_memory()
    tracemalloc.stop()
    packed_tm = max(1, pack_end - pack_start)

    interner_bytes, interner_allocs = interner.rust_heap_bytes_and_allocs()
    packed_rust_bytes = interner_bytes
    packed_rust_allocs = interner_allocs
    for prow in packed_rows:
        pb, pa = prow.rust_heap_bytes_and_allocs()
        packed_rust_bytes += pb
        packed_rust_allocs += pa

    nfc_field_names = tuple(unicodedata.normalize("NFC", name) for name in FIELD_NAMES)
    verified_decode_rows = 0
    verified_get_rows = 0
    verified_insert_rows = 0
    verified_update_rows = 0
    verified_delete_rows = 0

    for idx in range(rows):
        prow = packed_rows[idx]
        expected = baseline_rows[idx]
        expected_nfc = {
            nfc_k: expected[raw_k] for raw_k, nfc_k in zip(FIELD_NAMES, nfc_field_names)
        }

        reconstructed = prow.to_object(interner)
        if _typed_dict_equal(reconstructed, expected_nfc) and sha256_digest(
            canonical_json_bytes(reconstructed)
        ) == sha256_digest(canonical_json_bytes(expected_nfc)):
            verified_decode_rows += 1

        if _all_keys_get_equal(prow, interner, expected) and _all_keys_get_equal(
            prow, interner, expected_nfc
        ):
            verified_get_rows += 1

        tag_val = f"checked-{idx}"
        inserted = prow.upsert(interner, "audit_tag", tag_val)
        expected_after_insert = dict(expected_nfc)
        expected_after_insert["audit_tag"] = tag_val
        inserted_obj = inserted.to_object(interner)
        if (
            _all_keys_get_equal(inserted, interner, expected_after_insert)
            and _typed_dict_equal(inserted_obj, expected_after_insert)
            and sha256_digest(canonical_json_bytes(inserted_obj))
            == sha256_digest(canonical_json_bytes(expected_after_insert))
        ):
            verified_insert_rows += 1

        updated = inserted.upsert(interner, "invoice_status", "archived")
        expected_after_update = dict(expected_after_insert)
        expected_after_update["invoice_status"] = "archived"
        updated_obj = updated.to_object(interner)
        if (
            _all_keys_get_equal(updated, interner, expected_after_update)
            and _typed_dict_equal(updated_obj, expected_after_update)
            and sha256_digest(canonical_json_bytes(updated_obj))
            == sha256_digest(canonical_json_bytes(expected_after_update))
        ):
            verified_update_rows += 1

        removed = updated.remove(interner, "cafe\u0301_memo")
        expected_after_delete = dict(expected_after_update)
        del expected_after_delete["caf\u00e9_memo"]
        removed_obj = removed.to_object(interner)
        if (
            removed.get(interner, "caf\u00e9_memo") is None
            and removed.get(interner, "cafe\u0301_memo") is None
            and _all_keys_get_equal(removed, interner, expected_after_delete)
            and _typed_dict_equal(removed_obj, expected_after_delete)
            and sha256_digest(canonical_json_bytes(removed_obj))
            == sha256_digest(canonical_json_bytes(expected_after_delete))
        ):
            verified_delete_rows += 1

    del baseline_rows
    all_ok = (
        verified_decode_rows == rows
        and verified_get_rows == rows
        and verified_insert_rows == rows
        and verified_update_rows == rows
        and verified_delete_rows == rows
    )
    return WorkloadBResult(
        rows=rows,
        fields_per_row=len(FIELD_NAMES),
        baseline_tracemalloc_bytes=baseline_tm,
        packed_tracemalloc_bytes=packed_tm,
        tracemalloc_reduction_x=baseline_tm / packed_tm,
        baseline_rust_estimate_bytes=baseline_rust_bytes,
        packed_rust_estimate_bytes=packed_rust_bytes,
        rust_estimate_byte_reduction_x=baseline_rust_bytes / packed_rust_bytes,
        baseline_rust_estimate_allocs=baseline_rust_allocs,
        packed_rust_estimate_allocs=packed_rust_allocs,
        rust_estimate_alloc_reduction_x=baseline_rust_allocs / packed_rust_allocs,
        verified_decode_rows=verified_decode_rows,
        verified_get_rows=verified_get_rows,
        verified_insert_rows=verified_insert_rows,
        verified_update_rows=verified_update_rows,
        verified_delete_rows=verified_delete_rows,
        parity_verified=all_ok,
    )


def format_report(wa: WorkloadAResult, wb: WorkloadBResult) -> str:
    """Format an honest Roofline Forensics report separating measured Python and analytical Rust."""
    lines = [
        "=== Wave 9-RAM Roofline Benchmark ===",
        "",
        f"[Workload A] Multi-Tenant Model Pool ({wa.tenants} tenants x {wa.packs} packs)",
        f"  Measured Python tracemalloc:                                     {wa.baseline_tracemalloc_bytes:,} B -> {wa.pooled_tracemalloc_bytes:,} B ({wa.tracemalloc_reduction_x:.2f}x reduction)",
        f"  Analytical 64-bit Rust estimate (real Rust RSS deferred to CI):  {wa.baseline_rust_estimate_bytes:,} B -> {wa.pooled_rust_estimate_bytes:,} B ({wa.rust_estimate_reduction_x:.2f}x reduction)",
        f"  Model Arc allocs:                                                {wa.baseline_model_allocs:,} -> {wa.pooled_model_allocs:,} ({wa.baseline_model_allocs / wa.pooled_model_allocs:.2f}x reduction)",
        f"  Exhaustive lease hash parity:                                    {wa.verified_leases:,}/{wa.tenants:,} ({wa.parity_verified})",
        "",
        f"[Workload B] Active Object Heap ({wb.rows:,} rows x {wb.fields_per_row} fields; decimals/nulls/nested/NFC)",
        f"  Measured Python tracemalloc (single-blob mirror, shared prefix): {wb.baseline_tracemalloc_bytes:,} B -> {wb.packed_tracemalloc_bytes:,} B ({wb.tracemalloc_reduction_x:.2f}x reduction)",
        f"  Analytical 64-bit Rust estimate (pending CI RSS benchmarks):     {wb.baseline_rust_estimate_bytes:,} B -> {wb.packed_rust_estimate_bytes:,} B ({wb.rust_estimate_byte_reduction_x:.2f}x reduction)",
        f"  Analytical Rust heap allocs (B=6 min-node + interner rev map):   {wb.baseline_rust_estimate_allocs:,} -> {wb.packed_rust_estimate_allocs:,} ({wb.rust_estimate_alloc_reduction_x:.2f}x reduction)",
        f"  Exhaustive initial decode + SHA-256 parity:                      {wb.verified_decode_rows:,}/{wb.rows:,}",
        f"  Exhaustive all-keys positive get() parity:                       {wb.verified_get_rows:,}/{wb.rows:,}",
        f"  Exhaustive post-insert all-keys get() + eq + SHA-256 parity:     {wb.verified_insert_rows:,}/{wb.rows:,}",
        f"  Exhaustive post-update all-keys get() + eq + SHA-256 parity:     {wb.verified_update_rows:,}/{wb.rows:,}",
        f"  Exhaustive post-delete all-keys get() + eq + SHA-256 parity:     {wb.verified_delete_rows:,}/{wb.rows:,} ({wb.parity_verified})",
    ]
    return "\n".join(lines)


def main() -> None:
    """Execute both workloads and print the measured Roofline report."""
    wa = run_workload_a()
    wb = run_workload_b()
    print(format_report(wa, wb))


if __name__ == "__main__":
    main()
