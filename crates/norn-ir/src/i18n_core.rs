#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
#[cfg_attr(verus_keep_ghost, verus_verify)]
const FNV_PRIME: u64 = 0x0100_0000_01b3;

#[cfg(verus_keep_ghost)]
verus! {
    spec fn fnv1a_byte_spec(hash: u64, byte: u8) -> u64 {
        let xored: u64 = hash ^ (byte as u64);
        (((xored as nat) * (FNV_PRIME as nat)) % 0x1_0000_0000_0000_0000nat) as u64
    }

    spec fn fnv1a_bytes_spec(hash: u64, bytes: Seq<u8>) -> u64
        decreases bytes.len(),
    {
        if bytes.len() == 0 {
            hash
        } else {
            fnv1a_byte_spec(
                fnv1a_bytes_spec(hash, bytes.drop_last()),
                bytes.last(),
            )
        }
    }

    spec fn has_nul(bytes: Seq<u8>) -> bool {
        exists |i: int| 0 <= i < bytes.len() && #[trigger] bytes[i] == 0u8
    }

    spec fn context_or_empty(context: Option<Seq<u8>>) -> Seq<u8> {
        match context {
            Some(bytes) => bytes,
            None => Seq::empty(),
        }
    }

    spec fn message_hash_spec(source: Seq<u8>, context: Option<Seq<u8>>) -> Option<u64> {
        let ctx = context_or_empty(context);
        if has_nul(source) || has_nul(ctx) {
            None
        } else {
            let after_ctx = fnv1a_bytes_spec(FNV_OFFSET, ctx);
            let after_sep = fnv1a_byte_spec(after_ctx, 0u8);
            Some(fnv1a_bytes_spec(after_sep, source))
        }
    }

    spec fn hex_nibble_spec(nibble: u64) -> u8 {
        if nibble == 0u64 { b'0' }
        else if nibble == 1u64 { b'1' }
        else if nibble == 2u64 { b'2' }
        else if nibble == 3u64 { b'3' }
        else if nibble == 4u64 { b'4' }
        else if nibble == 5u64 { b'5' }
        else if nibble == 6u64 { b'6' }
        else if nibble == 7u64 { b'7' }
        else if nibble == 8u64 { b'8' }
        else if nibble == 9u64 { b'9' }
        else if nibble == 10u64 { b'a' }
        else if nibble == 11u64 { b'b' }
        else if nibble == 12u64 { b'c' }
        else if nibble == 13u64 { b'd' }
        else if nibble == 14u64 { b'e' }
        else { b'f' }
    }

    spec fn nibble_at(hash: u64, index: int) -> u64 {
        (hash >> (((15 - index) * 4) as u64)) & 0x0fu64
    }

    spec fn format_message_id_spec(hash: u64) -> Seq<u8> {
        Seq::new(17, |i: int| {
            if i == 0 {
                b'm'
            } else {
                hex_nibble_spec(nibble_at(hash, i - 1))
            }
        })
    }

    proof fn lemma_mul_mod_2_64_injective(x: u64, y: u64)
        requires
            (((x as nat) * (FNV_PRIME as nat)) % 0x1_0000_0000_0000_0000nat)
                == (((y as nat) * (FNV_PRIME as nat)) % 0x1_0000_0000_0000_0000nat),
        ensures
            x == y,
    {
        let m: int = 0x1_0000_0000_0000_0000int;
        let p: int = FNV_PRIME as int;
        let inv: int = 0xce96_5057_aff6_957bint;
        let k: int = 887_285_111_055int;
        let px: int = (x as int) * p;
        let py: int = (y as int) * p;
        let qx: int = px / m;
        let qy: int = py / m;
        let rx: int = px % m;
        let ry: int = py % m;
        assert(rx == ry);
        assert(px == qx * m + rx && py == qy * m + ry) by (nonlinear_arith)
            requires qx == px / m, qy == py / m, rx == px % m, ry == py % m, m > 0;
        assert(p * inv == k * m + 1) by (nonlinear_arith)
            requires p == 0x0100_0000_01b3int, inv == 0xce96_5057_aff6_957bint, k == 887_285_111_055int, m == 0x1_0000_0000_0000_0000int;
        let diff: int = (x as int) - (y as int);
        assert((px - py) * inv == ((qx - qy) * inv) * m) by (nonlinear_arith)
            requires px == qx * m + rx, py == qy * m + ry, rx == ry;
        assert((px - py) * inv == diff * (k * m + 1)) by (nonlinear_arith)
            requires px == (x as int) * p, py == (y as int) * p, diff == (x as int) - (y as int), p * inv == k * m + 1;
        assert(diff == (((qx - qy) * inv) - diff * k) * m) by (nonlinear_arith)
            requires
                (px - py) * inv == ((qx - qy) * inv) * m,
                (px - py) * inv == diff * (k * m + 1);
        assert(-m < diff && diff < m);
        assert(diff == 0) by (nonlinear_arith)
            requires
                diff == (((qx - qy) * inv) - diff * k) * m,
                -m < diff && diff < m,
                m > 0;
    }

    proof fn fnv1a_byte_injective(h1: u64, h2: u64, byte: u8)
        requires fnv1a_byte_spec(h1, byte) == fnv1a_byte_spec(h2, byte),
        ensures h1 == h2,
    {
        let x: u64 = h1 ^ (byte as u64);
        let y: u64 = h2 ^ (byte as u64);
        lemma_mul_mod_2_64_injective(x, y);
        assert(((h1 ^ (byte as u64)) == (h2 ^ (byte as u64))) ==> (h1 == h2)) by (bit_vector);
    }

    proof fn fnv1a_bytes_injective(h1: u64, h2: u64, bytes: Seq<u8>)
        requires fnv1a_bytes_spec(h1, bytes) == fnv1a_bytes_spec(h2, bytes),
        ensures h1 == h2,
        decreases bytes.len(),
    {
        if bytes.len() > 0 {
            fnv1a_byte_injective(
                fnv1a_bytes_spec(h1, bytes.drop_last()),
                fnv1a_bytes_spec(h2, bytes.drop_last()),
                bytes.last(),
            );
            fnv1a_bytes_injective(h1, h2, bytes.drop_last());
        }
    }

    proof fn empty_context_equals_none(source: Seq<u8>)
        ensures message_hash_spec(source, Some(Seq::empty())) == message_hash_spec(source, None),
    {}

    proof fn nul_byte_rejects_message_id(source: Seq<u8>, context: Option<Seq<u8>>)
        ensures
            (message_hash_spec(source, context) is None)
                <==> (has_nul(source) || has_nul(context_or_empty(context))),
    {}

    proof fn distinct_context_prefix_separates_all_messages(
        source: Seq<u8>,
        c1: Option<Seq<u8>>,
        c2: Option<Seq<u8>>,
    )
        requires
            !has_nul(source),
            !has_nul(context_or_empty(c1)),
            !has_nul(context_or_empty(c2)),
            fnv1a_bytes_spec(FNV_OFFSET, context_or_empty(c1))
                != fnv1a_bytes_spec(FNV_OFFSET, context_or_empty(c2)),
        ensures
            message_hash_spec(source, c1) != message_hash_spec(source, c2),
    {
        let a1 = fnv1a_bytes_spec(FNV_OFFSET, context_or_empty(c1));
        let a2 = fnv1a_bytes_spec(FNV_OFFSET, context_or_empty(c2));
        if message_hash_spec(source, c1) == message_hash_spec(source, c2) {
            let s1 = fnv1a_byte_spec(a1, 0u8);
            let s2 = fnv1a_byte_spec(a2, 0u8);
            fnv1a_bytes_injective(s1, s2, source);
            fnv1a_byte_injective(a1, a2, 0u8);
        }
    }

    proof fn context_literal_differs_from_none(source: Seq<u8>)
        requires !has_nul(source),
        ensures
            message_hash_spec(source, Some(seq![b'c', b'o', b'n', b't', b'e', b'x', b't']))
                != message_hash_spec(source, None),
    {
        let ctx: Seq<u8> = seq![b'c', b'o', b'n', b't', b'e', b'x', b't'];
        assert(!has_nul(ctx));
        assert(!has_nul(Seq::<u8>::empty()));
        let h0 = FNV_OFFSET;
        let h1 = fnv1a_byte_spec(h0, b'c');
        let h2 = fnv1a_byte_spec(h1, b'o');
        let h3 = fnv1a_byte_spec(h2, b'n');
        let h4 = fnv1a_byte_spec(h3, b't');
        let h5 = fnv1a_byte_spec(h4, b'e');
        let h6 = fnv1a_byte_spec(h5, b'x');
        let h7 = fnv1a_byte_spec(h6, b't');
        assert(h0 ^ (b'c' as u64) == 0xcbf2_9ce4_8422_2346u64) by (bit_vector)
            requires h0 == 0xcbf2_9ce4_8422_2325u64;
        assert(h1 == 0xaf63_de4c_8601_eff2u64) by (nonlinear_arith)
            requires h1 == (((0xcbf2_9ce4_8422_2346nat) * (0x0100_0000_01b3nat)) % 0x1_0000_0000_0000_0000nat) as u64;
        assert(h1 ^ (b'o' as u64) == 0xaf63_de4c_8601_ef9du64) by (bit_vector)
            requires h1 == 0xaf63_de4c_8601_eff2u64;
        assert(h2 == 0x08a2_5907_b54a_27c7u64) by (nonlinear_arith)
            requires h2 == (((0xaf63_de4c_8601_ef9dnat) * (0x0100_0000_01b3nat)) % 0x1_0000_0000_0000_0000nat) as u64;
        assert(h2 ^ (b'n' as u64) == 0x08a2_5907_b54a_27a9u64) by (bit_vector)
            requires h2 == 0x08a2_5907_b54a_27c7u64;
        assert(h3 == 0xf604_f119_0d01_642bu64) by (nonlinear_arith)
            requires h3 == (((0x08a2_5907_b54a_27a9nat) * (0x0100_0000_01b3nat)) % 0x1_0000_0000_0000_0000nat) as u64;
        assert(h3 ^ (b't' as u64) == 0xf604_f119_0d01_645fu64) by (bit_vector)
            requires h3 == 0xf604_f119_0d01_642bu64;
        assert(h4 == 0x0bca_0c91_195d_8d6du64) by (nonlinear_arith)
            requires h4 == (((0xf604_f119_0d01_645fnat) * (0x0100_0000_01b3nat)) % 0x1_0000_0000_0000_0000nat) as u64;
        assert(h4 ^ (b'e' as u64) == 0x0bca_0c91_195d_8d08u64) by (bit_vector)
            requires h4 == 0x0bca_0c91_195d_8d6du64;
        assert(h5 == 0x65e0_628e_19f6_a498u64) by (nonlinear_arith)
            requires h5 == (((0x0bca_0c91_195d_8d08nat) * (0x0100_0000_01b3nat)) % 0x1_0000_0000_0000_0000nat) as u64;
        assert(h5 ^ (b'x' as u64) == 0x65e0_628e_19f6_a4e0u64) by (bit_vector)
            requires h5 == 0x65e0_628e_19f6_a498u64;
        assert(h6 == 0x12ec_5776_1e1a_28a0u64) by (nonlinear_arith)
            requires h6 == (((0x65e0_628e_19f6_a4e0nat) * (0x0100_0000_01b3nat)) % 0x1_0000_0000_0000_0000nat) as u64;
        assert(h6 ^ (b't' as u64) == 0x12ec_5776_1e1a_28d4u64) by (bit_vector)
            requires h6 == 0x12ec_5776_1e1a_28a0u64;
        assert(h7 == 0x41c1_71b5_2673_603cu64) by (nonlinear_arith)
            requires h7 == (((0x12ec_5776_1e1a_28d4nat) * (0x0100_0000_01b3nat)) % 0x1_0000_0000_0000_0000nat) as u64;
        let p0 = seq![b'c'];
        let p1 = seq![b'c', b'o'];
        let p2 = seq![b'c', b'o', b'n'];
        let p3 = seq![b'c', b'o', b'n', b't'];
        let p4 = seq![b'c', b'o', b'n', b't', b'e'];
        let p5 = seq![b'c', b'o', b'n', b't', b'e', b'x'];
        assert(p0.drop_last() =~= Seq::<u8>::empty());
        assert(p1.drop_last() =~= p0);
        assert(p2.drop_last() =~= p1);
        assert(p3.drop_last() =~= p2);
        assert(p4.drop_last() =~= p3);
        assert(p5.drop_last() =~= p4);
        assert(ctx.drop_last() =~= p5);
        assert(fnv1a_bytes_spec(h0, Seq::<u8>::empty()) == h0);
        assert(fnv1a_bytes_spec(h0, p0) == h1);
        assert(fnv1a_bytes_spec(h0, p1) == h2);
        assert(fnv1a_bytes_spec(h0, p2) == h3);
        assert(fnv1a_bytes_spec(h0, p3) == h4);
        assert(fnv1a_bytes_spec(h0, p4) == h5);
        assert(fnv1a_bytes_spec(h0, p5) == h6);
        assert(fnv1a_bytes_spec(h0, ctx) == h7);
        distinct_context_prefix_separates_all_messages(source, Some(ctx), None);
    }

    proof fn lemma_hex_nibble_injective(a: u64, b: u64)
        requires a < 16u64, b < 16u64, hex_nibble_spec(a) == hex_nibble_spec(b),
        ensures a == b,
    {}

    proof fn format_message_id_injective(h1: u64, h2: u64)
        requires format_message_id_spec(h1) == format_message_id_spec(h2),
        ensures h1 == h2,
    {
        let s1 = format_message_id_spec(h1);
        let s2 = format_message_id_spec(h2);
        assert forall |k: int| 0 <= k < 16 implies nibble_at(h1, k) == nibble_at(h2, k) by {
            assert(s1[k + 1] == s2[k + 1]);
            assert(s1[k + 1] == hex_nibble_spec(nibble_at(h1, k)));
            assert(s2[k + 1] == hex_nibble_spec(nibble_at(h2, k)));
            assert(nibble_at(h1, k) < 16u64 && nibble_at(h2, k) < 16u64) by {
                let shift: u64 = ((15 - k) * 4) as u64;
                assert(((h1 >> shift) & 0x0fu64) < 16u64 && ((h2 >> shift) & 0x0fu64) < 16u64)
                    by (bit_vector);
            };
            lemma_hex_nibble_injective(nibble_at(h1, k), nibble_at(h2, k));
        };
        assert(
            nibble_at(h1, 0) == nibble_at(h2, 0)
                && nibble_at(h1, 1) == nibble_at(h2, 1)
                && nibble_at(h1, 2) == nibble_at(h2, 2)
                && nibble_at(h1, 3) == nibble_at(h2, 3)
                && nibble_at(h1, 4) == nibble_at(h2, 4)
                && nibble_at(h1, 5) == nibble_at(h2, 5)
                && nibble_at(h1, 6) == nibble_at(h2, 6)
                && nibble_at(h1, 7) == nibble_at(h2, 7)
                && nibble_at(h1, 8) == nibble_at(h2, 8)
                && nibble_at(h1, 9) == nibble_at(h2, 9)
                && nibble_at(h1, 10) == nibble_at(h2, 10)
                && nibble_at(h1, 11) == nibble_at(h2, 11)
                && nibble_at(h1, 12) == nibble_at(h2, 12)
                && nibble_at(h1, 13) == nibble_at(h2, 13)
                && nibble_at(h1, 14) == nibble_at(h2, 14)
                && nibble_at(h1, 15) == nibble_at(h2, 15)
        );
        assert(
            ((h1 >> 60u64) & 0x0fu64) == ((h2 >> 60u64) & 0x0fu64)
                && ((h1 >> 56u64) & 0x0fu64) == ((h2 >> 56u64) & 0x0fu64)
                && ((h1 >> 52u64) & 0x0fu64) == ((h2 >> 52u64) & 0x0fu64)
                && ((h1 >> 48u64) & 0x0fu64) == ((h2 >> 48u64) & 0x0fu64)
                && ((h1 >> 44u64) & 0x0fu64) == ((h2 >> 44u64) & 0x0fu64)
                && ((h1 >> 40u64) & 0x0fu64) == ((h2 >> 40u64) & 0x0fu64)
                && ((h1 >> 36u64) & 0x0fu64) == ((h2 >> 36u64) & 0x0fu64)
                && ((h1 >> 32u64) & 0x0fu64) == ((h2 >> 32u64) & 0x0fu64)
                && ((h1 >> 28u64) & 0x0fu64) == ((h2 >> 28u64) & 0x0fu64)
                && ((h1 >> 24u64) & 0x0fu64) == ((h2 >> 24u64) & 0x0fu64)
                && ((h1 >> 20u64) & 0x0fu64) == ((h2 >> 20u64) & 0x0fu64)
                && ((h1 >> 16u64) & 0x0fu64) == ((h2 >> 16u64) & 0x0fu64)
                && ((h1 >> 12u64) & 0x0fu64) == ((h2 >> 12u64) & 0x0fu64)
                && ((h1 >> 8u64) & 0x0fu64) == ((h2 >> 8u64) & 0x0fu64)
                && ((h1 >> 4u64) & 0x0fu64) == ((h2 >> 4u64) & 0x0fu64)
                && ((h1 >> 0u64) & 0x0fu64) == ((h2 >> 0u64) & 0x0fu64)
                ==> h1 == h2
        ) by (bit_vector);
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == fnv1a_byte_spec(hash, byte)))]
fn fnv1a_step(hash: u64, byte: u8) -> u64 {
    let xored = hash ^ u64::from(byte);
    xored.wrapping_mul(FNV_PRIME)
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == has_nul(bytes@)))]
fn contains_nul(bytes: &[u8]) -> bool {
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= bytes@.len(),
            forall |i: int| 0 <= i < index as int ==> #[trigger] bytes@[i] != 0u8,
        decreases bytes.len() - index,
    ))]
    while index < bytes.len() {
        let Some(byte) = bytes.get(index) else {
            return false;
        };
        if *byte == 0_u8 {
            return true;
        }
        index = index.saturating_add(1);
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == fnv1a_bytes_spec(init, bytes@)))]
fn fnv1a_fold(init: u64, bytes: &[u8]) -> u64 {
    let mut hash = init;
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= bytes@.len(),
            hash == fnv1a_bytes_spec(init, bytes@.subrange(0, index as int)),
        decreases bytes.len() - index,
    ))]
    while index < bytes.len() {
        let Some(byte) = bytes.get(index) else {
            return hash;
        };
        #[cfg(verus_keep_ghost)]
        proof! {
            let next_prefix = bytes@.subrange(0, (index as int) + 1);
            assert(next_prefix.drop_last() =~= bytes@.subrange(0, index as int));
            assert(next_prefix.last() == *byte);
        }
        hash = fnv1a_step(hash, *byte);
        index = index.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(bytes@.subrange(0, bytes@.len() as int) =~= bytes@);
    }
    hash
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == message_hash_spec(
        source@,
        match context {
            Some(c) => Some(c@),
            None => None,
        },
    ),
))]
pub(crate) fn message_id_hash(source: &[u8], context: Option<&[u8]>) -> Option<u64> {
    if contains_nul(source) {
        return None;
    }
    let ctx: &[u8] = match context {
        Some(bytes) => bytes,
        None => &[],
    };
    if contains_nul(ctx) {
        return None;
    }
    let after_ctx = fnv1a_fold(FNV_OFFSET, ctx);
    let after_sep = fnv1a_step(after_ctx, 0_u8);
    Some(fnv1a_fold(after_sep, source))
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires nibble < 16u64,
    ensures
        r == hex_nibble_spec(nibble),
        r < 128u8,
))]
const fn hex_nibble(nibble: u64) -> u8 {
    match nibble {
        0_u64 => b'0',
        1_u64 => b'1',
        2_u64 => b'2',
        3_u64 => b'3',
        4_u64 => b'4',
        5_u64 => b'5',
        6_u64 => b'6',
        7_u64 => b'7',
        8_u64 => b'8',
        9_u64 => b'9',
        10_u64 => b'a',
        11_u64 => b'b',
        12_u64 => b'c',
        13_u64 => b'd',
        14_u64 => b'e',
        _ => b'f',
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r@ == format_message_id_spec(hash),
    r@.len() == 17,
    forall |i: int| 0 <= i < 17 ==> #[trigger] r@[i] < 128u8,
))]
pub(crate) fn format_message_id_bytes(hash: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(17);
    out.push(b'm');
    let mut index: u64 = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= 16u64,
            out@.len() == (index as int) + 1,
            out@[0] == b'm',
            forall |i: int| 0 <= i < out@.len() ==> #[trigger] out@[i] == format_message_id_spec(hash)[i],
            forall |i: int| 0 <= i < out@.len() ==> #[trigger] out@[i] < 128u8,
        decreases 16u64 - index,
    ))]
    while index < 16_u64 {
        let shift = 15_u64.saturating_sub(index).saturating_mul(4_u64);
        let nibble = (hash >> shift) & 0x0f_u64;
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(shift as int == (15 - (index as int)) * 4);
            assert(nibble == nibble_at(hash, index as int));
            assert(((hash >> shift) & 0x0fu64) < 16u64) by (bit_vector);
        }
        out.push(hex_nibble(nibble));
        index = index.saturating_add(1_u64);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(out@ =~= format_message_id_spec(hash));
    }
    out
}
