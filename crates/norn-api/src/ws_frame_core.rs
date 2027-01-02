#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct Head {
    pub fin: bool,
    pub opcode: u8,
    pub key: Option<[u8; 4]>,
    pub length: u64,
    pub size: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum HeadRead {
    Head(Head),
    Need(usize),
    Refused,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub closed spec fn known(opcode: int) -> bool {
        0 <= opcode <= 2 || 8 <= opcode <= 10
    }

    pub closed spec fn length_size(short: int) -> int {
        if short < 126 { 0 } else if short == 126 { 2 } else { 8 }
    }

    pub closed spec fn big_endian(bytes: Seq<u8>) -> int
        decreases bytes.len(),
    {
        if bytes.len() == 0 { 0 } else { big_endian(bytes.drop_last()) * 256 + bytes.last() }
    }

    pub closed spec fn size_of_head(bytes: Seq<u8>) -> int {
        2 + length_size(bytes[1] as int % 128) + if bytes[1] >= 128 { 4int } else { 0 }
    }

    pub closed spec fn most_needed(bytes: Seq<u8>) -> int {
        if bytes.len() < 2 { 2 } else { size_of_head(bytes) }
    }

    pub closed spec fn stated_length(bytes: Seq<u8>) -> int {
        let short = bytes[1] as int % 128;
        if short < 126 { short } else { big_endian(bytes.subrange(2, 2 + length_size(short))) }
    }

    pub closed spec fn first_allowed(first: int) -> bool {
        &&& (first / 16) % 8 == 0
        &&& known(first % 16)
        &&& (first % 16 >= 8 ==> first >= 128)
    }

    pub closed spec fn second_allowed(first: int, second: int, masked: bool) -> bool {
        &&& (second >= 128) == masked
        &&& (first % 16 >= 8 ==> second % 128 <= 125)
    }

    pub closed spec fn length_allowed(bytes: Seq<u8>) -> bool {
        let short = bytes[1] as int % 128;
        &&& (short == 126 ==> stated_length(bytes) >= 126)
        &&& (short == 127 ==> 65_536 <= stated_length(bytes) < 0x8000_0000_0000_0000)
    }

    pub closed spec fn refused(bytes: Seq<u8>, masked: bool) -> bool {
        ||| bytes.len() >= 1 && !first_allowed(bytes[0] as int)
        ||| bytes.len() >= 2 && !second_allowed(bytes[0] as int, bytes[1] as int, masked)
        ||| bytes.len() >= 2 && bytes.len() >= 2 + length_size(bytes[1] as int % 128)
            && !length_allowed(bytes)
    }

    pub closed spec fn states(bytes: Seq<u8>, head: Head) -> bool {
        &&& bytes.len() >= 2
        &&& head.size == size_of_head(bytes)
        &&& head.size <= bytes.len()
        &&& head.fin == (bytes[0] >= 128)
        &&& head.opcode == bytes[0] as int % 16
        &&& head.length == stated_length(bytes)
        &&& head.key is Some == (bytes[1] >= 128)
        &&& (head.key matches Some(key) ==> key@ =~= bytes.subrange(head.size - 4, head.size as int))
    }

    proof fn a_refusal_stands_whatever_follows(bytes: Seq<u8>, more: Seq<u8>, masked: bool)
        requires refused(bytes, masked),
        ensures refused(bytes + more, masked),
    {
        let all = bytes + more;
        if bytes.len() >= 2 && bytes.len() >= 2 + length_size(bytes[1] as int % 128) {
            let short = bytes[1] as int % 128;
            assert(all.subrange(2, 2 + length_size(short)) =~= bytes.subrange(2, 2 + length_size(short)));
        }
    }

    pub closed spec fn above(digits: nat) -> int
        decreases digits,
    {
        if digits == 0 { 1 } else { above((digits - 1) as nat) * 256 }
    }

    proof fn eight_digits_fit()
        ensures above(8) == 0x1_0000_0000_0000_0000,
    {
        reveal_with_fuel(above, 9);
    }

    proof fn another_digit(bytes: Seq<u8>, from: int, at: int)
        requires 0 <= from <= at < bytes.len(),
        ensures
            big_endian(bytes.subrange(from, at + 1))
                == big_endian(bytes.subrange(from, at)) * 256 + bytes[at],
            above((at + 1 - from) as nat) == above((at - from) as nat) * 256,
    {
        assert(bytes.subrange(from, at + 1).drop_last() =~= bytes.subrange(from, at));
    }

    proof fn fewer_digits_are_less(fewer: nat, more: nat)
        requires fewer <= more,
        ensures 0 < above(fewer) <= above(more),
        decreases more,
    {
        if fewer < more {
            fewer_digits_are_less(fewer, (more - 1) as nat);
        } else if more > 0 {
            fewer_digits_are_less((more - 1) as nat, (more - 1) as nat);
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => requires
    from + digits <= bytes.len(),
    digits <= 8,
ensures
    r == big_endian(bytes@.subrange(from as int, from + digits)),
))]
fn number(bytes: &[u8], from: usize, digits: usize) -> u64 {
    let mut value = 0_u64;
    let mut at = from;
    let end = from.saturating_add(digits);
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            from <= at <= end,
            end == from + digits,
            end <= bytes.len(),
            digits <= 8,
            value == big_endian(bytes@.subrange(from as int, at as int)),
            value < above((at - from) as nat),
        ensures
            at == end,
        decreases end - at,
    ))]
    while at < end {
        let Some(byte) = bytes.get(at) else {
            break;
        };
        #[cfg(verus_keep_ghost)]
        proof! {
            another_digit(bytes@, from as int, at as int);
            fewer_digits_are_less((at + 1 - from) as nat, 8);
            eight_digits_fit();
        }
        value = value.saturating_mul(256).saturating_add(u64::from(*byte));
        at = at.saturating_add(1);
    }
    value
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r is Refused <==> refused(bytes@, masked),
    r matches HeadRead::Need(size) ==> bytes.len() < size <= most_needed(bytes@),
    r matches HeadRead::Head(head) ==> states(bytes@, head),
))]
pub(crate) fn read_head(bytes: &[u8], masked: bool) -> HeadRead {
    let Some(first) = bytes.first() else {
        return HeadRead::Need(2);
    };
    let (flags, opcode) = (*first / 16, *first % 16);
    let control = opcode >= 8;
    if flags % 8 != 0 || (opcode > 2 && !control) || opcode > 10 || (control && flags < 8) {
        return HeadRead::Refused;
    }
    let Some(second) = bytes.get(1) else {
        return HeadRead::Need(2);
    };
    let short = *second % 128;
    if (*second >= 128) != masked || (control && short > 125) {
        return HeadRead::Refused;
    }
    let digits = match short {
        126 => 2,
        127 => 8,
        _ => 0,
    };
    let stated = 2_usize.saturating_add(digits);
    if bytes.len() < stated {
        return HeadRead::Need(stated);
    }
    let length = if digits == 0 {
        u64::from(short)
    } else {
        number(bytes, 2, digits)
    };
    if (digits == 2 && length < 126)
        || (digits == 8 && length < 65_536)
        || (digits == 8 && length >= 0x8000_0000_0000_0000)
    {
        return HeadRead::Refused;
    }
    let size = if masked {
        stated.saturating_add(4)
    } else {
        stated
    };
    if bytes.len() < size {
        return HeadRead::Need(size);
    }
    let key = if masked {
        let places = (
            bytes.get(stated),
            bytes.get(stated.saturating_add(1)),
            bytes.get(stated.saturating_add(2)),
            bytes.get(stated.saturating_add(3)),
        );
        let (Some(one), Some(two), Some(three), Some(four)) = places else {
            return HeadRead::Need(size);
        };
        Some([*one, *two, *three, *four])
    } else {
        None
    };
    HeadRead::Head(Head {
        fin: flags >= 8,
        opcode,
        key,
        length,
        size,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct Written {
    bytes: [u8; 10],
    size: usize,
}

#[cfg(verus_keep_ghost)]
verus! {
    impl Written {
        pub closed spec fn text(self) -> Seq<u8> {
            self.bytes@.take(self.size as int)
        }

        #[verifier::type_invariant]
        spec fn fits(self) -> bool {
            self.size <= 10
        }
    }

    pub closed spec fn sendable(fin: bool, opcode: u8, length: u64) -> bool {
        &&& known(opcode as int)
        &&& length < 0x8000_0000_0000_0000
        &&& (opcode >= 8 ==> fin && length <= 125)
    }

    proof fn two_digits(bytes: Seq<u8>)
        ensures bytes.len() == 2 ==> big_endian(bytes) == bytes[0] * 256 + bytes[1],
    {
        reveal_with_fuel(big_endian, 3);
    }

    proof fn eight_digits(bytes: Seq<u8>)
        ensures bytes.len() == 8 ==> big_endian(bytes) == ((((((bytes[0] * 256 + bytes[1]) * 256 + bytes[2]) * 256
            + bytes[3]) * 256 + bytes[4]) * 256 + bytes[5]) * 256 + bytes[6]) * 256 + bytes[7],
    {
        reveal_with_fuel(big_endian, 9);
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r.0 == value / 256,
    r.1 == value % 256,
))]
fn last_digit(value: u64) -> (u64, u8) {
    (value / 256, u8::try_from(value % 256).unwrap_or(0))
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r is Some <==> sendable(fin, opcode, length),
    r matches Some(written) ==> !refused(written.text(), false)
        && states(written.text(), Head {
            fin, opcode, key: None, length, size: written.text().len() as usize,
        }),
))]
#[must_use]
pub fn write_head(fin: bool, opcode: u8, length: u64) -> Option<Written> {
    let control = opcode >= 8;
    if (opcode > 2 && !control)
        || opcode > 10
        || length >= 0x8000_0000_0000_0000
        || (control && (!fin || length > 125))
    {
        return None;
    }
    let first = if fin {
        opcode.saturating_add(128)
    } else {
        opcode
    };
    let (rest, one) = last_digit(length);
    let (rest, two) = last_digit(rest);
    let (rest, three) = last_digit(rest);
    let (rest, four) = last_digit(rest);
    let (rest, five) = last_digit(rest);
    let (rest, six) = last_digit(rest);
    let (rest, seven) = last_digit(rest);
    let (_, eight) = last_digit(rest);
    let written = if length <= 125 {
        Written {
            bytes: [first, one, 0, 0, 0, 0, 0, 0, 0, 0],
            size: 2,
        }
    } else if length < 65_536 {
        Written {
            bytes: [first, 126, two, one, 0, 0, 0, 0, 0, 0],
            size: 4,
        }
    } else {
        Written {
            bytes: [first, 127, eight, seven, six, five, four, three, two, one],
            size: 10,
        }
    };
    #[cfg(verus_keep_ghost)]
    proof! {
        let text = written.text();
        if length > 125 && length < 65_536 {
            two_digits(text.subrange(2, 4));
        } else if length >= 65_536 {
            eight_digits(text.subrange(2, 10));
        }
    }
    Some(written)
}

#[cfg(verus_keep_ghost)]
verus! {
    fn a_written_head_reads_back(fin: bool, opcode: u8, length: u64) -> (r: Option<Head>)
        ensures
            r is Some <==> sendable(fin, opcode, length),
            r matches Some(head) ==> head.fin == fin && head.opcode == opcode
                && head.length == length && head.key is None,
    {
        let written = write_head(fin, opcode, length)?;
        match read_head(written.bytes(), false) {
            HeadRead::Head(head) => Some(head),
            HeadRead::Need(_) | HeadRead::Refused => None,
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Written {
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r@ == self.text()))]
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        #[cfg(verus_keep_ghost)]
        proof! {
            use_type_invariant(self);
        }
        self.bytes.split_at(self.size).0
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r is None <==> held + more > limit,
    r matches Some(total) ==> total == held + more,
))]
pub(crate) fn gathered(held: usize, more: u64, limit: usize) -> Option<usize> {
    let more = usize::try_from(more).ok()?;
    let total = held.checked_add(more)?;
    if total <= limit { Some(total) } else { None }
}
