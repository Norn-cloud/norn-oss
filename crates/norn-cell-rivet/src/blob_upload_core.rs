#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn byte_prefix(bytes: Seq<u8>, prefix: Seq<u8>) -> bool {
        bytes.len() >= prefix.len()
            && forall |i: int| 0 <= i < prefix.len() ==> #[trigger] bytes[i] == prefix[i]
    }

    pub(crate) closed spec fn ascii_tmp_suffix(bytes: Seq<u8>) -> bool {
        let len = bytes.len();
        len >= 4
            && bytes[len - 4] == b'.'
            && (bytes[len - 3] == b't' || bytes[len - 3] == b'T')
            && (bytes[len - 2] == b'm' || bytes[len - 2] == b'M')
            && (bytes[len - 1] == b'p' || bytes[len - 1] == b'P')
    }

    pub(crate) closed spec fn reserved_temp_bytes(bytes: Seq<u8>) -> bool {
        (byte_prefix(bytes, vstd::utf8::encode_utf8(".norn-upload-"@))
            || byte_prefix(bytes, vstd::utf8::encode_utf8(".norn-blob-"@)))
            && ascii_tmp_suffix(bytes)
    }

    pub(crate) closed spec fn reserved_temp(name: Seq<char>) -> bool {
        reserved_temp_bytes(vstd::utf8::encode_utf8(name))
    }

    pub(crate) closed spec fn key_segment_admissible(name: Seq<char>) -> bool {
        !reserved_temp(name)
    }

    proof fn reserved_temp_and_admitted_key_are_disjoint(name: Seq<char>)
        ensures !(reserved_temp(name) && key_segment_admissible(name)),
    {}

    proof fn upload_and_blob_temps_are_never_admitted_as_keys(name: Seq<char>)
        requires
            (byte_prefix(vstd::utf8::encode_utf8(name), vstd::utf8::encode_utf8(".norn-upload-"@))
                || byte_prefix(vstd::utf8::encode_utf8(name), vstd::utf8::encode_utf8(".norn-blob-"@))),
            ascii_tmp_suffix(vstd::utf8::encode_utf8(name)),
        ensures
            reserved_temp(name),
            !key_segment_admissible(name),
    {}

    pub(crate) closed spec fn chunk_writable(poisoned: bool, has_handle: bool, chunk_len: usize) -> bool {
        !poisoned && has_handle && chunk_len > 0
    }

    proof fn poisoned_or_closed_upload_refuses_writes(poisoned: bool, has_handle: bool, chunk_len: usize)
        requires poisoned || !has_handle || chunk_len == 0,
        ensures !chunk_writable(poisoned, has_handle, chunk_len),
    {}

    pub(crate) closed spec fn upload_syncable(poisoned: bool, has_handle: bool) -> bool {
        !poisoned && has_handle
    }

    pub(crate) closed spec fn temp_publishable(poisoned: bool, target_exists: bool) -> bool {
        !poisoned && !target_exists
    }

    proof fn poisoned_upload_never_syncs_or_publishes(has_handle: bool, target_exists: bool)
        ensures
            !upload_syncable(true, has_handle),
            !temp_publishable(true, target_exists),
    {}

    proof fn existing_target_is_never_overwritten(poisoned: bool)
        ensures !temp_publishable(poisoned, true),
    {}

    pub(crate) closed spec fn temp_removable(armed: bool) -> bool {
        armed
    }

    proof fn disarmed_temp_is_never_deleted()
        ensures !temp_removable(false),
    {}

    pub(crate) closed spec fn created_rollbackable(created: bool) -> bool {
        created
    }

    proof fn cas_overwrite_is_never_rolled_back()
        ensures !created_rollbackable(false),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == byte_prefix(bytes@, prefix@),
))]
fn starts_with_bytes(bytes: &[u8], prefix: &[u8]) -> bool {
    if bytes.len() < prefix.len() {
        return false;
    }
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= prefix@.len(),
            bytes@.len() >= prefix@.len(),
            forall |i: int| 0 <= i < index as int ==> #[trigger] bytes@[i] == prefix@[i],
        decreases prefix.len() - index,
    ))]
    while index < prefix.len() {
        let (Some(actual), Some(expected)) = (bytes.get(index), prefix.get(index)) else {
            return false;
        };
        if *actual != *expected {
            #[cfg(verus_keep_ghost)]
            proof! {
                let witness = index as int;
                assert(0 <= witness < prefix@.len());
                assert(bytes@[witness] != prefix@[witness]);
                assert(!byte_prefix(bytes@, prefix@));
            }
            return false;
        }
        index = index.saturating_add(1);
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == ascii_tmp_suffix(bytes@),
))]
fn ends_with_ascii_tmp(bytes: &[u8]) -> bool {
    let len = bytes.len();
    if len < 4 {
        return false;
    }
    let base = len.saturating_sub(4);
    let Some(b0) = bytes.get(base) else {
        return false;
    };
    let Some(b1) = bytes.get(base.saturating_add(1)) else {
        return false;
    };
    let Some(b2) = bytes.get(base.saturating_add(2)) else {
        return false;
    };
    let Some(b3) = bytes.get(base.saturating_add(3)) else {
        return false;
    };
    *b0 == b'.'
        && (*b1 == b't' || *b1 == b'T')
        && (*b2 == b'm' || *b2 == b'M')
        && (*b3 == b'p' || *b3 == b'P')
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == reserved_temp(name@),
))]
pub(crate) fn is_reserved_temp_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (starts_with_bytes(bytes, ".norn-upload-".as_bytes())
        || starts_with_bytes(bytes, ".norn-blob-".as_bytes()))
        && ends_with_ascii_tmp(bytes)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == chunk_writable(poisoned, has_handle, chunk_len),
))]
pub(crate) fn may_write_chunk(poisoned: bool, has_handle: bool, chunk_len: usize) -> bool {
    !poisoned && has_handle && chunk_len > 0
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == upload_syncable(poisoned, has_handle),
))]
pub(crate) fn may_sync_upload(poisoned: bool, has_handle: bool) -> bool {
    !poisoned && has_handle
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == temp_publishable(poisoned, target_exists),
))]
pub(crate) fn may_publish_temp(poisoned: bool, target_exists: bool) -> bool {
    !poisoned && !target_exists
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == temp_removable(armed),
))]
pub(crate) fn may_remove_temp(armed: bool) -> bool {
    armed
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == created_rollbackable(created),
))]
pub(crate) fn may_rollback_created(created: bool) -> bool {
    created
}
