#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]
#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn size_bytes(size: u32) -> Seq<u8> {
        seq![(size >> 24) as u8, (size >> 16) as u8, (size >> 8) as u8, size as u8]
    }

    pub(crate) closed spec fn bound(parts: Seq<Seq<u8>>) -> Seq<u8>
        decreases parts.len()
    {
        if parts.len() == 0 {
            Seq::empty()
        } else {
            size_bytes(parts[0].len() as u32) + parts[0] + bound(parts.drop_first())
        }
    }

    pub(crate) closed spec fn fits(parts: Seq<Seq<u8>>) -> bool {
        forall|i: int| 0 <= i < parts.len() ==> (#[trigger] parts[i]).len() <= u32::MAX
    }

    pub(crate) closed spec fn contents(parts: Seq<&[u8]>) -> Seq<Seq<u8>> {
        Seq::new(parts.len(), |i: int| parts[i]@)
    }

    proof fn size_bytes_differ(a: u32, b: u32)
        requires size_bytes(a) =~= size_bytes(b),
        ensures a == b,
    {
        let (left, right) = (size_bytes(a), size_bytes(b));
        assert(left[0] == right[0] && left[1] == right[1] && left[2] == right[2] && left[3] == right[3]);
        assert(a == b) by (bit_vector)
            requires
                (a >> 24) as u8 == (b >> 24) as u8,
                (a >> 16) as u8 == (b >> 16) as u8,
                (a >> 8) as u8 == (b >> 8) as u8,
                a as u8 == b as u8;
    }

    proof fn different_places_bind_differently(a: Seq<Seq<u8>>, b: Seq<Seq<u8>>)
        requires fits(a), fits(b), bound(a) =~= bound(b),
        ensures a =~= b,
        decreases a.len(),
    {
        if a.len() == 0 || b.len() == 0 {
            if a.len() > 0 {
                assert(bound(a).len() >= 4);
            }
            if b.len() > 0 {
                assert(bound(b).len() >= 4);
            }
        } else {
            let (left, right) = (bound(a), bound(b));
            let (first, other) = (a[0].len() as u32, b[0].len() as u32);
            assert(left.subrange(0, 4) =~= size_bytes(first));
            assert(right.subrange(0, 4) =~= size_bytes(other));
            size_bytes_differ(first, other);
            assert(a[0].len() == b[0].len());
            let end = 4 + a[0].len() as int;
            assert(left.subrange(4, end) =~= a[0]);
            assert(right.subrange(4, end) =~= b[0]);
            assert(left.subrange(end, left.len() as int) =~= bound(a.drop_first()));
            assert(right.subrange(end, right.len() as int) =~= bound(b.drop_first()));
            assert forall|i: int| 0 <= i < a.drop_first().len()
                implies (#[trigger] a.drop_first()[i]).len() <= u32::MAX by {
                assert(a.drop_first()[i] == a[i + 1]);
            }
            assert forall|i: int| 0 <= i < b.drop_first().len()
                implies (#[trigger] b.drop_first()[i]).len() <= u32::MAX by {
                assert(b.drop_first()[i] == b[i + 1]);
            }
            different_places_bind_differently(a.drop_first(), b.drop_first());
            assert(a =~= seq![a[0]] + a.drop_first());
            assert(b =~= seq![b[0]] + b.drop_first());
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == #[verifier::truncate] (size as u8)))]
fn last_byte(size: u32) -> u8 {
    let byte = size & 0xff;
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(byte <= 255 && byte as u8 == size as u8) by (bit_vector)
            requires byte == size & 0xff;
    }
    u8::try_from(byte).unwrap_or_default()
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r matches Some(bytes) ==> fits(contents(parts@)) && bytes@ == bound(contents(parts@)),
    r is None ==> !fits(contents(parts@)),
))]
pub(crate) fn bind(parts: &[&[u8]]) -> Option<Vec<u8>> {
    let mut bytes: Vec<u8> = Vec::new();
    let mut at: usize = 0;
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(contents(parts@).skip(0) =~= contents(parts@));
        assert(bytes@ + bound(contents(parts@)) =~= bound(contents(parts@)));
    }
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            at <= parts@.len(),
            forall|i: int| 0 <= i < at ==> (#[trigger] contents(parts@)[i]).len() <= u32::MAX,
            bytes@ + bound(contents(parts@).skip(at as int)) == bound(contents(parts@)),
        decreases parts@.len() - at,
    ))]
    while at < parts.len() {
        let part = parts.get(at)?;
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(contents(parts@)[at as int] == part@);
        }
        let size = u32::try_from(part.len()).ok()?;
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost before = bytes@;
        }
        bytes.push(last_byte(size >> 24_u32));
        bytes.push(last_byte(size >> 16_u32));
        bytes.push(last_byte(size >> 8_u32));
        bytes.push(last_byte(size));
        bytes.extend_from_slice(part);
        #[cfg(verus_keep_ghost)]
        proof! {
            let rest = contents(parts@).skip(at as int);
            assert(rest[0] == part@);
            assert(rest.drop_first() =~= contents(parts@).skip(at + 1));
            assert(bytes@ =~= before + size_bytes(size) + part@);
            assert(bytes@ + bound(rest.drop_first()) =~= before + bound(rest));
        }
        at = at.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(contents(parts@).skip(at as int).len() == 0);
        assert(bytes@ + Seq::<u8>::empty() =~= bytes@);
    }
    Some(bytes)
}
