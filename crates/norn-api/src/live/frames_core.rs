#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Packing {
    Plain,
    Whole,
    Split,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) struct StoredBlock {
        pub(crate) last: bool,
        pub(crate) text: Seq<u8>,
        pub(crate) rest: Seq<u8>,
    }

    pub(crate) closed spec fn read_stored_block(bytes: Seq<u8>) -> Option<StoredBlock> {
        let length = bytes[1] + 256 * bytes[2];
        let complement = bytes[3] + 256 * bytes[4];
        if bytes.len() < 5 || (bytes[0] / 2) % 4 != 0 || length + complement != 65_535
            || bytes.len() < 5 + length
        {
            None
        } else {
            Some(StoredBlock {
                last: bytes[0] % 2 == 1,
                text: bytes.subrange(5, 5 + length),
                rest: bytes.subrange(5 + length, bytes.len() as int),
            })
        }
    }

    spec fn opens(head: Seq<u8>, length: int) -> bool {
        &&& head.len() == 5
        &&& head[0] == 0
        &&& head[1] + 256 * head[2] == length
        &&& head[1] + 256 * head[2] + head[3] + 256 * head[4] == 65_535
    }

    proof fn heads_read_back()
        ensures
            forall|head: Seq<u8>, text: Seq<u8>, rest: Seq<u8>|
                opens(head, text.len() as int) ==> #[trigger] read_stored_block(head + text + rest)
                    == Some(StoredBlock { last: false, text, rest }),
    {
        assert forall|head: Seq<u8>, text: Seq<u8>, rest: Seq<u8>|
            opens(head, text.len() as int) implies #[trigger] read_stored_block(head + text + rest)
                == Some(StoredBlock { last: false, text, rest }) by {
            let bytes = head + text + rest;
            assert(bytes.subrange(5, 5 + text.len() as int) =~= text);
            assert(bytes.subrange(5 + text.len() as int, bytes.len() as int) =~= rest);
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r is None <==> len > 65_535,
    r matches Some(head) ==> forall|text: Seq<u8>, rest: Seq<u8>| text.len() == len
        ==> #[trigger] read_stored_block(head@ + text + rest)
            == Some(StoredBlock { last: false, text, rest }),
))]
pub(crate) fn stored_head(len: u32) -> Option<[u8; 5]> {
    let complement = 65_535_u32.checked_sub(len)?;
    let low = u8::try_from(len % 256).ok()?;
    let high = u8::try_from(len / 256).ok()?;
    let not_low = u8::try_from(complement % 256).ok()?;
    let not_high = u8::try_from(complement / 256).ok()?;
    let head = Some([0, low, high, not_low, not_high]);
    #[cfg(verus_keep_ghost)]
    proof! {
        heads_read_back();
    }
    head
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    marked ==> r is Plain,
    r is Plain ==> marked || head + tail < 256,
    r is Whole ==> tail < 1_024 || head > 65_535,
    r is Split ==> head <= 65_535,
))]
pub(crate) const fn packing(marked: bool, head: usize, tail: usize) -> Packing {
    if marked || head.saturating_add(tail) < 256 {
        Packing::Plain
    } else if tail < 1_024 || head > 65_535 {
        Packing::Whole
    } else {
        Packing::Split
    }
}
