#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::arithmetic::power2::pow2;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Span {
    pub(crate) offset: usize,
    pub(crate) width: u32,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Domain {
    Bool,
    Int { lo: i64, hi: i64 },
    Enum { values: Vec<String> },
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Slot {
    pub(crate) span: Span,
    pub(crate) domain: Domain,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Frame {
    pub(crate) claim: Span,
    pub(crate) clock: Span,
    pub(crate) max_clock: u32,
    pub(crate) slots: Vec<Slot>,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Shape {
    pub(crate) max_clock: u32,
    pub(crate) domains: Vec<Domain>,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Raw<'a> {
    Bool(bool),
    Int(i64),
    Enum(&'a str),
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Image<'a> {
    pub(crate) claim: u64,
    pub(crate) clock: u32,
    pub(crate) values: Vec<Raw<'a>>,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) struct FrameView {
        pub(crate) claim: Span,
        pub(crate) clock: Span,
        pub(crate) max_clock: u32,
        pub(crate) slots: Seq<Slot>,
    }

    pub(crate) closed spec fn frame_view(frame: Frame) -> FrameView {
        FrameView {
            claim: frame.claim,
            clock: frame.clock,
            max_clock: frame.max_clock,
            slots: frame.slots@,
        }
    }

    pub(crate) closed spec fn layout(frames: Seq<Frame>) -> Seq<FrameView> {
        Seq::new(frames.len(), |o: int| frame_view(frames[o]))
    }

    pub enum Value {
        Flag(bool),
        Number(int),
        Name(Seq<char>),
    }

    pub(crate) struct Object {
        pub(crate) claim: nat,
        pub(crate) clock: nat,
        pub(crate) fields: Seq<Value>,
    }

    pub(crate) type State = Seq<Option<Object>>;

    pub(crate) struct Assignment {
        pub(crate) object: int,
        pub(crate) field: int,
        pub(crate) rhs: spec_fn(State) -> Option<Value>,
    }

    pub(crate) type Successors = spec_fn(Seq<u64>) -> Seq<Seq<u64>>;

    pub(crate) closed spec fn bit(words: Seq<u64>, at: int) -> nat {
        ((words[at / 64] as nat / pow2((at % 64) as nat)) % 2) as nat
    }

    pub(crate) closed spec fn bits(words: Seq<u64>, offset: int, width: nat) -> nat
        decreases width,
    {
        if width == 0 {
            0
        } else {
            let last = (width - 1) as nat;
            (bits(words, offset, last) + bit(words, offset + last) * pow2(last)) as nat
        }
    }

    pub(crate) closed spec fn field(words: Seq<u64>, span: Span) -> nat {
        bits(words, span.offset as int, span.width as nat)
    }

    pub(crate) closed spec fn within(span: Span, len: nat) -> bool {
        span.width <= 64 && span.offset + span.width <= 64 * len
    }

    pub(crate) closed spec fn covers(span: Span, at: int) -> bool {
        span.offset <= at && at < span.offset + span.width
    }

    pub(crate) closed spec fn admits(domain: Domain, value: Value) -> bool {
        match (domain, value) {
            (Domain::Bool, Value::Flag(_)) => true,
            (Domain::Int { lo, hi }, Value::Number(n)) => lo <= n && n <= hi,
            (Domain::Enum { values }, Value::Name(text)) =>
                exists |i: int| 0 <= i < values@.len() && #[trigger] values@[i]@ == text,
            _ => false,
        }
    }

    pub(crate) closed spec fn value_at(domain: Domain, code: nat) -> Option<Value> {
        match domain {
            Domain::Bool => if code <= 1 { Some(Value::Flag(code == 1)) } else { None },
            Domain::Int { lo, hi } => if lo + code <= hi { Some(Value::Number(lo + code)) } else { None },
            Domain::Enum { values } => if code < values@.len() {
                Some(Value::Name(values@[code as int]@))
            } else {
                None
            },
        }
    }

    pub(crate) closed spec fn is_cell(frames: Seq<FrameView>, o: int, f: int) -> bool {
        0 <= o < frames.len() && -2 <= f < frames[o].slots.len()
    }

    pub(crate) closed spec fn span_at(frames: Seq<FrameView>, o: int, f: int) -> Span {
        if f == -2 {
            frames[o].claim
        } else if f == -1 {
            frames[o].clock
        } else {
            frames[o].slots[f].span
        }
    }

    pub(crate) closed spec fn names_distinct(domain: Domain) -> bool {
        match domain {
            Domain::Enum { values } => forall |i: int, j: int| 0 <= i < j < values@.len()
                ==> #[trigger] values@[i]@ != #[trigger] values@[j]@,
            _ => true,
        }
    }

    pub(crate) closed spec fn slot_sound(slot: Slot) -> bool {
        &&& names_distinct(slot.domain)
        &&& forall |code: nat| (#[trigger] value_at(slot.domain, code)).is_some()
            ==> code < pow2(slot.span.width as nat)
    }

    pub(crate) closed spec fn room(shapes: Seq<Shape>) -> nat
        decreases shapes.len(),
    {
        if shapes.len() == 0 {
            0
        } else {
            room(shapes.drop_last()) + 34 + 64 * shapes.last().domains@.len()
        }
    }

    pub(crate) closed spec fn plannable(shapes: Seq<Shape>) -> bool {
        &&& room(shapes) + 63 <= usize::MAX
        &&& forall |o: int, f: int| 0 <= o < shapes.len() && 0 <= f < shapes[o].domains@.len()
            ==> names_distinct(#[trigger] shapes[o].domains@[f])
    }

    pub(crate) closed spec fn planned(shapes: Seq<Shape>, frames: Seq<FrameView>) -> bool {
        &&& frames.len() == shapes.len()
        &&& forall |o: int| 0 <= o < frames.len() ==>
            (#[trigger] frames[o]).max_clock == shapes[o].max_clock
                && frames[o].slots.len() == shapes[o].domains@.len()
        &&& forall |o: int, f: int| 0 <= o < frames.len() && 0 <= f < frames[o].slots.len()
            ==> (#[trigger] frames[o].slots[f]).domain == shapes[o].domains@[f]
    }

    pub(crate) closed spec fn layout_ok(frames: Seq<FrameView>, len: nat) -> bool {
        &&& forall |o: int, f: int| #[trigger] is_cell(frames, o, f) ==> within(span_at(frames, o, f), len)
        &&& forall |o: int, f: int, p: int, g: int, at: int|
            #[trigger] is_cell(frames, o, f) && #[trigger] is_cell(frames, p, g) && (o != p || f != g)
                && #[trigger] covers(span_at(frames, o, f), at)
                ==> !covers(span_at(frames, p, g), at)
        &&& forall |o: int| 0 <= o < frames.len() ==>
            (#[trigger] frames[o]).claim.width == 2
                && (frames[o].max_clock as nat) < pow2(frames[o].clock.width as nat)
        &&& forall |o: int, f: int| 0 <= o < frames.len() && 0 <= f < frames[o].slots.len()
            ==> slot_sound(#[trigger] frames[o].slots[f])
    }

    pub(crate) closed spec fn object_typed(frames: Seq<FrameView>, s: State, o: int) -> bool {
        0 <= o < frames.len() && o < s.len() && match s[o] {
            None => true,
            Some(object) => {
                &&& 1 <= object.claim <= 3
                &&& object.clock <= frames[o].max_clock
                &&& object.fields.len() == frames[o].slots.len()
                &&& forall |f: int| 0 <= f < object.fields.len()
                    ==> admits(frames[o].slots[f].domain, #[trigger] object.fields[f])
            },
        }
    }

    pub(crate) closed spec fn typed(frames: Seq<FrameView>, s: State) -> bool {
        s.len() == frames.len()
            && forall |o: int| 0 <= o < s.len() ==> #[trigger] object_typed(frames, s, o)
    }

    pub(crate) closed spec fn object_stored(frames: Seq<FrameView>, words: Seq<u64>, s: State, o: int) -> bool {
        match s[o] {
            None => forall |f: int| #[trigger] is_cell(frames, o, f) ==> field(words, span_at(frames, o, f)) == 0,
            Some(object) => {
                &&& 1 <= object.claim && field(words, frames[o].claim) == object.claim
                &&& object.clock <= frames[o].max_clock && field(words, frames[o].clock) == object.clock
                &&& object.fields.len() == frames[o].slots.len()
                &&& forall |f: int| 0 <= f < object.fields.len() ==>
                    value_at(frames[o].slots[f].domain, field(words, frames[o].slots[f].span))
                        == Some(#[trigger] object.fields[f])
            },
        }
    }

    pub(crate) closed spec fn represents(frames: Seq<FrameView>, words: Seq<u64>, s: State) -> bool {
        &&& s.len() == frames.len()
        &&& forall |o: int| 0 <= o < s.len() ==> #[trigger] object_stored(frames, words, s, o)
        &&& forall |at: int| 0 <= at < 64 * words.len()
            && (forall |o: int, f: int| #[trigger] is_cell(frames, o, f) ==> !covers(span_at(frames, o, f), at))
            ==> #[trigger] bit(words, at) == 0
    }

    pub(crate) closed spec fn decode_object(frame: FrameView, words: Seq<u64>) -> Option<Option<Object>> {
        let claim = field(words, frame.claim);
        let clock = field(words, frame.clock);
        if claim == 0 {
            Some(None)
        } else if claim <= 3 && clock <= frame.max_clock
            && forall |f: int| 0 <= f < frame.slots.len() ==>
                value_at((#[trigger] frame.slots[f]).domain, field(words, frame.slots[f].span)).is_some()
        {
            Some(Some(Object {
                claim,
                clock,
                fields: Seq::new(frame.slots.len(), |f: int|
                    value_at(frame.slots[f].domain, field(words, frame.slots[f].span)).unwrap()),
            }))
        } else {
            None
        }
    }

    pub(crate) closed spec fn decode(frames: Seq<FrameView>, words: Seq<u64>) -> Option<State> {
        if forall |o: int| 0 <= o < frames.len() ==> decode_object(#[trigger] frames[o], words).is_some() {
            Some(Seq::new(frames.len(), |o: int| decode_object(frames[o], words).unwrap()))
        } else {
            None
        }
    }

    pub(crate) closed spec fn raw_value(raw: Raw) -> Value {
        match raw {
            Raw::Bool(flag) => Value::Flag(flag),
            Raw::Int(number) => Value::Number(number as int),
            Raw::Enum(text) => Value::Name(text@),
        }
    }

    pub(crate) closed spec fn image_object(image: Image) -> Object {
        Object {
            claim: image.claim as nat,
            clock: image.clock as nat,
            fields: Seq::new(image.values@.len(), |f: int| raw_value(image.values@[f])),
        }
    }

    pub(crate) closed spec fn images(objects: Seq<Option<Image>>) -> State {
        Seq::new(objects.len(), |o: int| match objects[o] {
            Some(image) => Some(image_object(image)),
            None => None,
        })
    }

    pub(crate) closed spec fn targets(write: Assignment, o: int, f: int) -> bool {
        write.object == o && write.field == f
    }

    pub(crate) closed spec fn separate(writes: Seq<Assignment>) -> bool {
        forall |i: int, j: int| 0 <= i < j < writes.len()
            ==> !targets(#[trigger] writes[i], (#[trigger] writes[j]).object, writes[j].field)
    }

    pub(crate) closed spec fn writes_into(frames: Seq<FrameView>, s: State, write: Assignment, value: Value) -> bool {
        &&& 0 <= write.object < s.len() && write.object < frames.len()
        &&& s[write.object].is_some()
        &&& 0 <= write.field < s[write.object].unwrap().fields.len()
        &&& write.field < frames[write.object].slots.len()
        &&& admits(frames[write.object].slots[write.field].domain, value)
    }

    pub(crate) closed spec fn field_after(s: State, writes: Seq<Assignment>, o: int, f: int, old: Value) -> Value {
        if exists |i: int| 0 <= i < writes.len() && targets(#[trigger] writes[i], o, f) {
            let i = choose |i: int| 0 <= i < writes.len() && targets(#[trigger] writes[i], o, f);
            (writes[i].rhs)(s).unwrap()
        } else {
            old
        }
    }

    pub(crate) closed spec fn ref_step(frames: Seq<FrameView>, s: State, writes: Seq<Assignment>) -> Option<State> {
        if forall |i: int| 0 <= i < writes.len() ==>
            ((#[trigger] writes[i]).rhs)(s).is_some()
                && writes_into(frames, s, writes[i], (writes[i].rhs)(s).unwrap())
        {
            Some(Seq::new(s.len(), |o: int| match s[o] {
                None => None,
                Some(object) => Some(Object {
                    claim: object.claim,
                    clock: object.clock,
                    fields: Seq::new(object.fields.len(), |f: int|
                        field_after(s, writes, o, f, object.fields[f])),
                }),
            }))
        } else {
            None
        }
    }

    pub(crate) closed spec fn evaluate(s: State, writes: Seq<Assignment>) -> Option<Seq<Value>>
        decreases writes.len(),
    {
        if writes.len() == 0 {
            Some(Seq::empty())
        } else {
            match ((writes[0].rhs)(s), evaluate(s, writes.drop_first())) {
                (Some(value), Some(rest)) => Some(seq![value] + rest),
                _ => None,
            }
        }
    }

    pub(crate) closed spec fn store_field(s: State, write: Assignment, value: Value) -> State {
        let object = s[write.object].unwrap();
        s.update(write.object, Some(Object {
            claim: object.claim,
            clock: object.clock,
            fields: object.fields.update(write.field, value),
        }))
    }

    pub(crate) closed spec fn assign(
        frames: Seq<FrameView>, s: State, writes: Seq<Assignment>, values: Seq<Value>,
    ) -> Option<State>
        decreases writes.len(),
    {
        if writes.len() == 0 {
            Some(s)
        } else if values.len() > 0 && writes_into(frames, s, writes[0], values[0]) {
            assign(frames, store_field(s, writes[0], values[0]), writes.drop_first(), values.drop_first())
        } else {
            None
        }
    }

    pub(crate) closed spec fn packed_step(
        frames: Seq<FrameView>, words: Seq<u64>, writes: Seq<Assignment>,
    ) -> Option<State> {
        match decode(frames, words) {
            Some(s) => match evaluate(s, writes) {
                Some(values) => assign(frames, s, writes, values),
                None => None,
            },
            None => None,
        }
    }

    pub(crate) closed spec fn absorb(
        seen: Seq<Seq<u64>>, found: Seq<Seq<u64>>, limit: nat,
    ) -> Option<Seq<Seq<u64>>>
        decreases found.len(),
    {
        if found.len() == 0 {
            Some(seen)
        } else if seen.contains(found[0]) {
            absorb(seen, found.drop_first(), limit)
        } else if seen.len() >= limit {
            None
        } else {
            absorb(seen.push(found[0]), found.drop_first(), limit)
        }
    }

    pub(crate) closed spec fn explore(
        next: Successors, seen: Seq<Seq<u64>>, node: nat, limit: nat,
    ) -> Option<Seq<Seq<u64>>>
        decreases limit - node,
    {
        if node >= seen.len() {
            Some(seen)
        } else if node >= limit {
            None
        } else {
            match absorb(seen, next(seen[node as int]), limit) {
                Some(grown) => explore(next, grown, node + 1, limit),
                None => None,
            }
        }
    }

    pub(crate) closed spec fn search(next: Successors, start: Seq<u64>, limit: nat) -> Option<Seq<Seq<u64>>> {
        match absorb(Seq::empty(), seq![start], limit) {
            Some(seen) => explore(next, seen, 0, limit),
            None => None,
        }
    }

    pub(crate) closed spec fn is_path(next: Successors, start: Seq<u64>, path: Seq<Seq<u64>>) -> bool {
        &&& path.len() > 0 && path[0] == start
        &&& forall |i: int| 0 <= i && i + 1 < path.len() ==> next(#[trigger] path[i]).contains(path[i + 1])
    }

    pub(crate) closed spec fn reachable(next: Successors, start: Seq<u64>, words: Seq<u64>) -> bool {
        exists |path: Seq<Seq<u64>>| #[trigger] is_path(next, start, path) && path.last() == words
    }

    pub(crate) closed spec fn more_than(next: Successors, start: Seq<u64>, limit: nat) -> bool {
        exists |some: Seq<Seq<u64>>| #[trigger] some.no_duplicates() && some.len() == limit + 1
            && forall |i: int| 0 <= i < some.len() ==> reachable(next, start, #[trigger] some[i])
    }

    #[verifier::verify]
    pub(crate) proof fn round_trip(frames: Seq<FrameView>, len: nat, s: State)
        requires layout_ok(frames, len), typed(frames, s),
        ensures
            exists |words: Seq<u64>| words.len() == len && #[trigger] represents(frames, words, s),
            forall |words: Seq<u64>| words.len() == len && #[trigger] represents(frames, words, s)
                ==> decode(frames, words) == Some(s),
            forall |t: State, v: Seq<u64>, w: Seq<u64>|
                v.len() == len && w.len() == len
                    && #[trigger] represents(frames, v, s) && #[trigger] represents(frames, w, t)
                ==> ((s == t) <==> (v == w)),
    {
        spec fn digit(x: nat, i: nat) -> nat {
            ((x / pow2(i)) % 2) as nat
        }

        proof fn extend(x: nat, b: nat, k: nat)
            requires x < pow2(k), b < 2,
            ensures
                x + b * pow2(k) < pow2(k + 1),
                digit(x + b * pow2(k), k) == b,
                forall |i: nat| i < k ==> #[trigger] digit(x + b * pow2(k), i) == digit(x, i),
        {
            use vstd::arithmetic::div_mod::*;
            use vstd::arithmetic::power2::*;
            lemma_pow2_unfold(k + 1);
            lemma_pow2_pos(k);
            let z = x + b * pow2(k);
            vstd::arithmetic::mul::lemma_mul_basics(pow2(k) as int);
            if b == 0 {
                assert(z == x);
            } else {
                assert(b == 1 && z == x + pow2(k));
            }
            lemma_fundamental_div_mod_converse(z as int, pow2(k) as int, b as int, x as int);
            assert forall |i: nat| i < k implies #[trigger] digit(z, i) == digit(x, i) by {
                let scale = pow2(i);
                let h = (k - i - 1) as nat;
                lemma_pow2_adds(i, h + 1);
                lemma_pow2_unfold(h + 1);
                lemma_pow2_pos(i);
                lemma_fundamental_div_mod(x as int, scale as int);
                lemma_mod_bound(x as int, scale as int);
                let q = x / scale;
                let r = x % scale;
                let m = pow2(h);
                let factor = pow2(k);
                assert(z == (q + 2 * b * m) * scale + r) by (nonlinear_arith)
                    requires z == x + b * factor, factor == scale * (2 * m), x == scale * q + r;
                lemma_fundamental_div_mod_converse(z as int, scale as int, (q + 2 * b * m) as int, r as int);
                assert(2 * b * m == 2 * (b * m)) by (nonlinear_arith);
            }
        }

        proof fn reconstruct(w: Seq<u64>, off: int, k: nat, x: nat)
            requires
                x < pow2(k),
                forall |i: nat| i < k ==> #[trigger] bit(w, off + i) == digit(x, i),
            ensures bits(w, off, k) == x,
            decreases k,
        {
            use vstd::arithmetic::div_mod::*;
            use vstd::arithmetic::power2::*;
            if k == 0 {
                vstd::arithmetic::power2::lemma2_to64();
            } else {
                let j = (k - 1) as nat;
                let a = pow2(j);
                lemma_pow2_pos(j);
                lemma_pow2_unfold(k);
                lemma_mod_breakdown(x as int, a as int, 2);
                lemma_small_mod(x, pow2(k));
                lemma_mod_bound(x as int, a as int);
                let low = (x % a) as nat;
                let b = digit(x, j);
                vstd::arithmetic::mul::lemma_mul_is_commutative(a as int, b as int);
                assert(x == low + b * a);
                extend(low, b, j);
                assert forall |i: nat| i < j implies #[trigger] bit(w, off + i) == digit(low, i) by {
                    assert(digit(x, i) == digit(low, i));
                }
                reconstruct(w, off, j, low);
                assert(bit(w, off + j) == b);
            }
        }

        proof fn extract(w: Seq<u64>, off: int, k: nat)
            ensures
                bits(w, off, k) < pow2(k),
                forall |i: nat| i < k ==> #[trigger] bit(w, off + i) == digit(bits(w, off, k), i),
            decreases k,
        {
            if k == 0 {
                vstd::arithmetic::power2::lemma2_to64();
            } else {
                let j = (k - 1) as nat;
                extract(w, off, j);
                extend(bits(w, off, j), bit(w, off + j), j);
                assert forall |i: nat| i < k implies #[trigger] bit(w, off + i) == digit(bits(w, off, k), i) by {
                    if i < j { assert(digit(bits(w, off, k), i) == digit(bits(w, off, j), i)); }
                }
            }
        }

        spec fn code(fs: Seq<FrameView>, state: State, o: int, f: int) -> nat {
            match state[o] {
                None => 0,
                Some(obj) => if f == -2 { obj.claim } else if f == -1 { obj.clock } else {
                    choose |x: nat| #[trigger] value_at(fs[o].slots[f].domain, x) == Some(obj.fields[f])
                },
            }
        }

        proof fn coding(d: Domain, v: Value)
            requires names_distinct(d), admits(d, v),
            ensures
                exists |x: nat| #[trigger] value_at(d, x) == Some(v),
                forall |x: nat, y: nat| #[trigger] value_at(d, x) == Some(v)
                    && #[trigger] value_at(d, y) == Some(v) ==> x == y,
        {
            match (d, v) {
                (Domain::Bool, Value::Flag(b)) => {
                    assert(value_at(d, if b { 1 } else { 0 }) == Some(v));
                },
                (Domain::Int { lo, hi }, Value::Number(n)) => {
                    assert(value_at(d, (n - lo) as nat) == Some(v));
                },
                (Domain::Enum { values }, Value::Name(text)) => {
                    let i = choose |i: int| 0 <= i < values@.len() && #[trigger] values@[i]@ == text;
                    assert(value_at(d, i as nat) == Some(v));
                    assert forall |x: nat, y: nat| #[trigger] value_at(d, x) == Some(v)
                        && #[trigger] value_at(d, y) == Some(v) implies x == y by {
                        assert(values@[x as int]@ == values@[y as int]@);
                        if x < y { assert(values@[x as int]@ != values@[y as int]@); }
                        if y < x { assert(values@[y as int]@ != values@[x as int]@); }
                    }
                },
                _ => { assert(false); },
            }
        }

        spec fn stream(fs: Seq<FrameView>, state: State, at: int) -> nat {
            if exists |o: int, f: int| #[trigger] is_cell(fs, o, f) && covers(span_at(fs, o, f), at) {
                let (o, f) = choose |o: int, f: int| #[trigger] is_cell(fs, o, f)
                    && covers(span_at(fs, o, f), at);
                digit(code(fs, state, o, f), (at - span_at(fs, o, f).offset) as nat)
            } else { 0 }
        }

        spec fn block(fs: Seq<FrameView>, state: State, off: int, k: nat) -> nat
            decreases k,
        {
            if k == 0 { 0 } else {
                let j = (k - 1) as nat;
                block(fs, state, off, j) + stream(fs, state, off + j) * pow2(j)
            }
        }

        proof fn assemble(fs: Seq<FrameView>, state: State, off: int, k: nat)
            ensures
                block(fs, state, off, k) < pow2(k),
                forall |i: nat| i < k ==> #[trigger] digit(block(fs, state, off, k), i) == stream(fs, state, off + i),
            decreases k,
        {
            if k == 0 {
                vstd::arithmetic::power2::lemma2_to64();
            } else {
                let j = (k - 1) as nat;
                assemble(fs, state, off, j);
                assert(stream(fs, state, off + j) < 2);
                extend(block(fs, state, off, j), stream(fs, state, off + j), j);
                assert forall |i: nat| i < k implies #[trigger] digit(block(fs, state, off, k), i)
                    == stream(fs, state, off + i) by {
                    if i < j { assert(digit(block(fs, state, off, j), i) == stream(fs, state, off + i)); }
                }
            }
        }

        proof fn cell(fs: Seq<FrameView>, state: State, len: nat, o: int, f: int)
            requires layout_ok(fs, len), typed(fs, state), is_cell(fs, o, f),
            ensures
                code(fs, state, o, f) < pow2(span_at(fs, o, f).width as nat),
                state[o].is_some() && f >= 0 ==> value_at(fs[o].slots[f].domain, code(fs, state, o, f))
                    == Some(state[o].unwrap().fields[f]),
                forall |w: Seq<u64>| #[trigger] object_stored(fs, w, state, o)
                    ==> field(w, span_at(fs, o, f)) == code(fs, state, o, f),
        {
            assert(object_typed(fs, state, o));
            vstd::arithmetic::power2::lemma_pow2_pos(span_at(fs, o, f).width as nat);
            if let Some(obj) = state[o] {
                if f == -2 {
                    vstd::arithmetic::power2::lemma2_to64();
                } else if f >= 0 {
                    let slot = fs[o].slots[f];
                    assert(slot_sound(slot));
                    coding(slot.domain, obj.fields[f]);
                    assert(value_at(slot.domain, code(fs, state, o, f)) == Some(obj.fields[f]));
                    assert forall |w: Seq<u64>| #[trigger] object_stored(fs, w, state, o)
                        implies field(w, span_at(fs, o, f)) == code(fs, state, o, f) by {
                        assert(value_at(slot.domain, field(w, slot.span)) == Some(obj.fields[f]));
                    }
                }
            }
        }

        proof fn build_words(frames: Seq<FrameView>, len: nat, s: State) -> (w: Seq<u64>)
            requires layout_ok(frames, len), typed(frames, s),
            ensures w.len() == len && represents(frames, w, s),
        {
            let w = Seq::new(len, |j: int| block(frames, s, 64 * j, 64) as u64);
            vstd::bits::lemma_unsigned_int_max_is_pow2_minus_1();
            assert forall |at: int| 0 <= at < 64 * len implies #[trigger] bit(w, at) == stream(frames, s, at) by {
                let j = at / 64;
                let i = (at % 64) as nat;
                assemble(frames, s, 64 * j, 64);
                assert(w[j] == block(frames, s, 64 * j, 64));
                assert(digit(block(frames, s, 64 * j, 64), i) == stream(frames, s, at));
            }
            assert forall |o: int, f: int| #[trigger] is_cell(frames, o, f) implies
                field(w, span_at(frames, o, f)) == code(frames, s, o, f) by {
                let sp = span_at(frames, o, f);
                cell(frames, s, len, o, f);
                assert(within(sp, len));
                assert forall |i: nat| i < sp.width implies #[trigger] bit(w, sp.offset + i)
                    == digit(code(frames, s, o, f), i) by {
                    let at = sp.offset + i;
                    assert(covers(sp, at));
                    assert(exists |p: int, g: int| #[trigger] is_cell(frames, p, g) && covers(span_at(frames, p, g), at));
                    let (p, g) = choose |p: int, g: int| #[trigger] is_cell(frames, p, g) && covers(span_at(frames, p, g), at);
                    assert(p == o && g == f);
                    assert(bit(w, at) == stream(frames, s, at));
                }
                reconstruct(w, sp.offset as int, sp.width as nat, code(frames, s, o, f));
            }
            assert forall |o: int| 0 <= o < s.len() implies #[trigger] object_stored(frames, w, s, o) by {
                assert(object_typed(frames, s, o));
                assert(is_cell(frames, o, -2) && is_cell(frames, o, -1));
                if let Some(obj) = s[o] {
                    assert forall |f: int| 0 <= f < obj.fields.len() implies
                        value_at(frames[o].slots[f].domain, field(w, frames[o].slots[f].span))
                            == Some(#[trigger] obj.fields[f]) by {
                        assert(is_cell(frames, o, f));
                        assert(field(w, span_at(frames, o, f)) == code(frames, s, o, f));
                        cell(frames, s, len, o, f);
                    }
                }
            }
            assert forall |at: int| 0 <= at < 64*len
                && (forall |o: int, f: int| #[trigger] is_cell(frames, o, f) ==> !covers(span_at(frames, o, f), at))
                implies #[trigger] bit(w, at) == 0 by {
                assert(stream(frames, s, at) == 0);
            }
            w
        }

        proof fn decode_represented(frames: Seq<FrameView>, len: nat, s: State)
            requires layout_ok(frames, len), typed(frames, s),
            ensures
                forall |v: Seq<u64>| v.len() == len && #[trigger] represents(frames, v, s)
                    ==> decode(frames, v) == Some(s),
        {
            assert forall |v: Seq<u64>| v.len() == len && #[trigger] represents(frames, v, s)
                implies decode(frames, v) == Some(s) by {
                assert forall |o: int| 0 <= o < frames.len() implies decode_object(#[trigger] frames[o], v) == Some(s[o]) by {
                    assert(object_stored(frames, v, s, o));
                    assert(object_typed(frames, s, o));
                    assert(is_cell(frames, o, -2));
                    if let Some(obj) = s[o] {
                        let slots = frames[o].slots;
                        assert forall |f: int| 0 <= f < slots.len() implies
                            value_at((#[trigger] slots[f]).domain, field(v, slots[f].span)).is_some() by {
                            assert(value_at(slots[f].domain, field(v, slots[f].span)) == Some(obj.fields[f]));
                        }
                        assert(Seq::new(slots.len(), |f: int|
                            value_at(slots[f].domain, field(v, slots[f].span)).unwrap()) =~= obj.fields);
                    }
                }
                assert(decode(frames, v).is_some());
                assert(decode(frames, v).unwrap() =~= s);
            }
        }

        proof fn unique_encoding(frames: Seq<FrameView>, len: nat, s: State, w: Seq<u64>)
            requires layout_ok(frames, len), typed(frames, s), w.len() == len, represents(frames, w, s),
            ensures
                forall |v: Seq<u64>| v.len() == len && #[trigger] represents(frames, v, s) ==> v == w,
        {
            vstd::bits::lemma_unsigned_int_max_is_pow2_minus_1();
            assert forall |v: Seq<u64>| v.len() == len && #[trigger] represents(frames, v, s) implies v == w by {
                assert forall |at: int| 0 <= at < 64 * len implies #[trigger] bit(v, at) == bit(w, at) by {
                    if exists |o: int, f: int| #[trigger] is_cell(frames, o, f) && covers(span_at(frames, o, f), at) {
                        let (o, f) = choose |o: int, f: int| #[trigger] is_cell(frames, o, f) && covers(span_at(frames, o, f), at);
                        let sp = span_at(frames, o, f);
                        cell(frames, s, len, o, f);
                        assert(object_stored(frames, v, s, o));
                        assert(object_stored(frames, w, s, o));
                        assert(field(v, sp) == code(frames, s, o, f));
                        assert(field(w, sp) == code(frames, s, o, f));
                        assert(field(v, sp) == field(w, sp));
                        extract(v, sp.offset as int, sp.width as nat);
                        extract(w, sp.offset as int, sp.width as nat);
                        let i = (at - sp.offset) as nat;
                        assert(bit(v, sp.offset + i) == bit(w, sp.offset + i));
                    }
                }
                assert forall |j: int| 0 <= j < len implies #[trigger] v[j] == w[j] by {
                    assert forall |i: nat| i < 64 implies #[trigger] bit(v, 64*j + i) == digit(w[j] as nat, i) by {
                        assert(bit(v, 64*j + i) == bit(w, 64*j + i));
                    }
                    reconstruct(v, 64*j, 64, w[j] as nat);
                    reconstruct(v, 64*j, 64, v[j] as nat);
                }
                assert(v =~= w);
            }
        }

        proof fn same_represented_state(frames: Seq<FrameView>, len: nat, s: State)
            requires layout_ok(frames, len), typed(frames, s),
            ensures
                forall |t: State, a: Seq<u64>, b: Seq<u64>| a.len() == len && b.len() == len
                    && #[trigger] represents(frames, a, s) && #[trigger] represents(frames, b, t)
                    && a == b ==> s == t,
        {
            assert forall |t: State, a: Seq<u64>, b: Seq<u64>| a.len() == len && b.len() == len
                && #[trigger] represents(frames, a, s) && #[trigger] represents(frames, b, t)
                && a == b implies s == t by {
                assert forall |o: int| 0 <= o < t.len() implies #[trigger] t[o] == s[o] by {
                    assert(object_stored(frames, b, t, o) && object_stored(frames, a, s, o));
                    assert(is_cell(frames, o, -2));
                    if let Some(obj) = t[o] {
                        assert(s[o].is_some());
                        let other = s[o].unwrap();
                        assert forall |i: int| 0 <= i < obj.fields.len() implies #[trigger] obj.fields[i] == other.fields[i] by {
                            let slot = frames[o].slots[i];
                            assert(value_at(slot.domain, field(a, slot.span)) == Some(other.fields[i]));
                            assert(value_at(slot.domain, field(b, slot.span)) == Some(obj.fields[i]));
                        }
                        assert(obj.fields =~= other.fields);
                    }
                }
                assert(t =~= s);
            }
        }

        let w = build_words(frames, len, s);
        decode_represented(frames, len, s);
        unique_encoding(frames, len, s, w);
        same_represented_state(frames, len, s);
    }

    #[verifier::verify]
    pub(crate) proof fn unknown_value_is_refused(frames: Seq<FrameView>, words: Seq<u64>, s: State)
        requires layout_ok(frames, words.len()),
        ensures
            !typed(frames, s) ==> !represents(frames, words, s),
            decode(frames, words).is_none() ==> forall |t: State| !#[trigger] represents(frames, words, t),
            forall |t: State| decode(frames, words) == Some(t) ==> #[trigger] typed(frames, t),
    {
        proof fn valid(d: Domain, x: nat)
            requires value_at(d, x).is_some(),
            ensures admits(d, value_at(d, x).unwrap()),
        {
            if let Domain::Enum { values } = d {
                assert(value_at(d, x) == Some(Value::Name(values@[x as int]@)));
            }
        }
        proof fn stored(fs: Seq<FrameView>, w: Seq<u64>, t: State, o: int)
            requires layout_ok(fs, w.len()), represents(fs, w, t), 0 <= o < t.len(),
            ensures object_typed(fs, t, o), decode_object(fs[o], w).is_some(),
        {
            assert(object_stored(fs, w, t, o));
            assert(is_cell(fs, o, -2));
            if let Some(obj) = t[o] {
                let sp = fs[o].claim;
                assert(sp.width == 2);
                reveal_with_fuel(bits, 3);
                vstd::arithmetic::power2::lemma2_to64();
                assert(bit(w, sp.offset as int) <= 1 && bit(w, sp.offset + 1) <= 1);
                assert(bit(w, sp.offset as int) * 1 <= 1 && bit(w, sp.offset + 1) * 2 <= 2);
                assert(field(w, sp) <= 3);
                let slots = fs[o].slots;
                assert forall |f: int| 0 <= f < slots.len() implies
                    value_at((#[trigger] slots[f]).domain, field(w, slots[f].span)) == Some(obj.fields[f]) by {
                    assert(value_at(slots[f].domain, field(w, slots[f].span)) == Some(obj.fields[f]));
                }
                assert forall |f: int| 0 <= f < obj.fields.len() implies
                    admits(slots[f].domain, #[trigger] obj.fields[f]) by {
                    valid(slots[f].domain, field(w, slots[f].span));
                }
            }
        }
        if represents(frames, words, s) {
            assert forall |o: int| 0 <= o < s.len() implies #[trigger] object_typed(frames, s, o) by {
                stored(frames, words, s, o);
            }
        }
        assert forall |t: State| #[trigger] represents(frames, words, t) implies decode(frames, words).is_some() by {
            assert forall |o: int| 0 <= o < frames.len() implies decode_object(#[trigger] frames[o], words).is_some() by {
                stored(frames, words, t, o);
            }
        }
        if let Some(t) = decode(frames, words) {
            assert forall |o: int| 0 <= o < t.len() implies #[trigger] object_typed(frames, t, o) by {
                assert(decode_object(frames[o], words) == Some(t[o]));
                if let Some(obj) = t[o] {
                    let slots = frames[o].slots;
                    assert forall |f: int| 0 <= f < obj.fields.len() implies
                        admits(slots[f].domain, #[trigger] obj.fields[f]) by {
                        valid(slots[f].domain, field(words, slots[f].span));
                    }
                }
            }
            assert(typed(frames, t));
        }
    }

    #[verifier::verify]
    pub(crate) proof fn simultaneous_step(
        frames: Seq<FrameView>, words: Seq<u64>, s: State, writes: Seq<Assignment>,
    )
        requires
            layout_ok(frames, words.len()),
            represents(frames, words, s),
            separate(writes),
        ensures
            packed_step(frames, words, writes) == ref_step(frames, s, writes),
            ref_step(frames, s, writes) matches Some(t) ==> {
                &&& typed(frames, t)
                &&& exists |out: Seq<u64>| out.len() == words.len() && #[trigger] represents(frames, out, t)
                &&& forall |out: Seq<u64>| out.len() == words.len() && #[trigger] represents(frames, out, t)
                    ==> decode(frames, out) == packed_step(frames, words, writes)
            },
    {
        spec fn ready(fs: Seq<FrameView>, src: State, ws: Seq<Assignment>) -> bool {
            forall |i: int| 0 <= i < ws.len() ==> ((#[trigger] ws[i]).rhs)(src).is_some()
                && writes_into(fs, src, ws[i], (ws[i].rhs)(src).unwrap())
        }
        spec fn aligned(a: State, b: State) -> bool {
            &&& a.len() == b.len()
            &&& forall |o: int| 0 <= o < a.len() ==> {
                &&& (#[trigger] a[o]).is_some() == b[o].is_some()
                &&& a[o].is_some() ==> {
                    &&& a[o].unwrap().claim == b[o].unwrap().claim
                    &&& a[o].unwrap().clock == b[o].unwrap().clock
                    &&& a[o].unwrap().fields.len() == b[o].unwrap().fields.len()
                }
            }
        }
        spec fn run(fs: Seq<FrameView>, src: State, cur: State, ws: Seq<Assignment>) -> Option<State> {
            match evaluate(src, ws) {
                Some(vs) => assign(fs, cur, ws, vs),
                None => None,
            }
        }
        proof fn execute(fs: Seq<FrameView>, src: State, cur: State, ws: Seq<Assignment>)
            requires separate(ws), aligned(src, cur), typed(fs, cur),
            ensures
                run(fs, src, cur, ws).is_some() == ready(fs, src, ws),
                run(fs, src, cur, ws) matches Some(out) ==> {
                    &&& typed(fs, out) && aligned(cur, out)
                    &&& forall |o: int, f: int| 0 <= o < cur.len() && cur[o].is_some()
                        && 0 <= f < cur[o].unwrap().fields.len() ==>
                        #[trigger] out[o].unwrap().fields[f] == field_after(src, ws, o, f, cur[o].unwrap().fields[f])
                },
            decreases ws.len(),
        {
            if ws.len() == 0 { return; }
            let head = ws[0];
            let tail = ws.drop_first();
            let o = head.object;
            let f = head.field;
            assert forall |i: int| 0 <= i < tail.len() implies #[trigger] tail[i] == ws[i+1] by {}
            assert forall |i: int, j: int| 0 <= i < j < tail.len() implies
                !targets(#[trigger] tail[i], (#[trigger] tail[j]).object, tail[j].field) by {
                assert(!targets(ws[i+1], ws[j+1].object, ws[j+1].field));
            }
            assert(ready(fs, src, ws) == ((head.rhs)(src).is_some()
                && writes_into(fs, src, head, (head.rhs)(src).unwrap()) && ready(fs, src, tail))) by {
                if ready(fs, src, ws) {
                    assert forall |i: int| 0 <= i < tail.len() implies ((#[trigger] tail[i]).rhs)(src).is_some()
                        && writes_into(fs, src, tail[i], (tail[i].rhs)(src).unwrap()) by {
                        assert(tail[i] == ws[i+1]);
                    }
                } else if ready(fs, src, tail) {
                    assert forall |i: int| 1 <= i < ws.len() implies ((#[trigger] ws[i]).rhs)(src).is_some()
                        && writes_into(fs, src, ws[i], (ws[i].rhs)(src).unwrap()) by {
                        assert(ws[i] == tail[i-1]);
                    }
                }
            }
            if (head.rhs)(src).is_none() {
                return;
            }
            let value = (head.rhs)(src).unwrap();
            if !writes_into(fs, cur, head, value) {
                assert(!writes_into(fs, src, head, value));
                if let Some(rest) = evaluate(src, tail) {
                    assert((seq![value] + rest)[0] == value);
                }
                return;
            }
            assert(writes_into(fs, src, head, value));
            let after = store_field(cur, head, value);
            assert(object_typed(fs, cur, o));
            assert forall |p: int| 0 <= p < after.len() implies #[trigger] object_typed(fs, after, p) by {
                assert(object_typed(fs, cur, p));
                if p == o {
                    let fields = after[p].unwrap().fields;
                    assert forall |g: int| 0 <= g < fields.len() implies
                        admits(fs[p].slots[g].domain, #[trigger] fields[g]) by {
                        if g != f { assert(fields[g] == cur[p].unwrap().fields[g]); }
                    }
                }
            }
            assert(aligned(src, after));
            execute(fs, src, after, tail);
            if let Some(rest) = evaluate(src, tail) {
                let all = seq![value] + rest;
                assert(all[0] == value && all.drop_first() =~= rest);
                assert(assign(fs, cur, ws, all) == assign(fs, after, tail, rest));
            }
            assert(run(fs, src, cur, ws) == run(fs, src, after, tail));
            if let Some(out) = run(fs, src, after, tail) {
                assert forall |p: int| 0 <= p < cur.len() implies
                    (#[trigger] cur[p]).is_some() == out[p].is_some()
                    && (cur[p].is_some() ==> cur[p].unwrap().claim == out[p].unwrap().claim
                        && cur[p].unwrap().clock == out[p].unwrap().clock
                        && cur[p].unwrap().fields.len() == out[p].unwrap().fields.len()) by {
                    assert(after[p].is_some() == out[p].is_some());
                }
                assert(aligned(cur, out));
                assert forall |p: int, g: int| 0 <= p < cur.len() && cur[p].is_some()
                    && 0 <= g < cur[p].unwrap().fields.len() implies
                    #[trigger] out[p].unwrap().fields[g] == field_after(src, ws, p, g, cur[p].unwrap().fields[g]) by {
                    let old = cur[p].unwrap().fields[g];
                    let mid = after[p].unwrap().fields[g];
                    assert(out[p].unwrap().fields[g] == field_after(src, tail, p, g, mid));
                    if exists |i: int| 0 <= i < tail.len() && targets(#[trigger] tail[i], p, g) {
                        let j = choose |i: int| 0 <= i < tail.len() && targets(#[trigger] tail[i], p, g);
                        assert(targets(ws[j+1], p, g));
                        assert(exists |i: int| 0 <= i < ws.len() && targets(#[trigger] ws[i], p, g));
                        let k = choose |i: int| 0 <= i < ws.len() && targets(#[trigger] ws[i], p, g);
                        if k < j+1 { assert(!targets(ws[k], ws[j+1].object, ws[j+1].field)); }
                        if k > j+1 { assert(!targets(ws[j+1], ws[k].object, ws[k].field)); }
                        assert(k == j+1);
                    } else if exists |i: int| 0 <= i < ws.len() && targets(#[trigger] ws[i], p, g) {
                        let k = choose |i: int| 0 <= i < ws.len() && targets(#[trigger] ws[i], p, g);
                        if k > 0 { assert(targets(tail[k-1], p, g)); }
                        assert(k == 0 && mid == value);
                    } else {
                        assert(!targets(ws[0], p, g));
                        assert(mid == old);
                    }
                }
            }
        }
        unknown_value_is_refused(frames, words, s);
        round_trip(frames, words.len(), s);
        assert(decode(frames, words) == Some(s));
        execute(frames, s, s, writes);
        let ans = run(frames, s, s, writes);
        assert(packed_step(frames, words, writes) == ans);
        if let Some(t) = ans {
            assert(ref_step(frames, s, writes).is_some());
            let r = ref_step(frames, s, writes).unwrap();
            assert forall |o: int| 0 <= o < s.len() implies #[trigger] t[o] == r[o] by {
                if s[o].is_some() {
                    assert(t[o].unwrap().fields =~= r[o].unwrap().fields);
                }
            }
            assert(t =~= r);
            round_trip(frames, words.len(), t);
        }
    }

    #[verifier::verify]
    pub(crate) proof fn budget_is_exact(next: Successors, start: Seq<u64>, limit: nat)
        ensures
            search(next, start, limit).is_none() <==> more_than(next, start, limit),
            search(next, start, limit) matches Some(seen) ==> {
                &&& seen.no_duplicates() && seen.len() <= limit
                &&& forall |words: Seq<u64>| #[trigger] seen.contains(words) <==> reachable(next, start, words)
            },
    {
        spec fn good(next: Successors, start: Seq<u64>, seen: Seq<Seq<u64>>, limit: nat) -> bool {
            &&& seen.no_duplicates() && seen.len() <= limit
            &&& forall |i: int| 0 <= i < seen.len() ==> reachable(next, start, #[trigger] seen[i])
        }
        proof fn extend_path(next: Successors, start: Seq<u64>, a: Seq<u64>, b: Seq<u64>)
            requires reachable(next, start, a), next(a).contains(b),
            ensures reachable(next, start, b),
        {
            let p = choose |p: Seq<Seq<u64>>| #[trigger] is_path(next, start, p) && p.last() == a;
            let q = p.push(b);
            assert forall |i: int| 0 <= i && i + 1 < q.len() implies next(#[trigger] q[i]).contains(q[i + 1]) by {
                if i+1 == p.len() { assert(q[i] == a && q[i+1] == b); }
                else { assert(next(p[i]).contains(p[i+1])); }
            }
            assert(is_path(next, start, q) && q.last() == b);
        }
        proof fn batch(next: Successors, start: Seq<u64>, seen: Seq<Seq<u64>>, found: Seq<Seq<u64>>, limit: nat)
            requires
                good(next, start, seen, limit),
                forall |i: int| 0 <= i < found.len() ==> reachable(next, start, #[trigger] found[i]),
            ensures
                match absorb(seen, found, limit) {
                    None => more_than(next, start, limit),
                    Some(out) => {
                        &&& good(next, start, out, limit) && out.len() >= seen.len()
                        &&& forall |i: int| 0 <= i < seen.len() ==> #[trigger] out[i] == seen[i]
                        &&& forall |i: int| 0 <= i < found.len() ==> out.contains(#[trigger] found[i])
                    },
                },
            decreases found.len(),
        {
            if found.len() == 0 {
                assert(absorb(seen, found, limit) == Some(seen));
                return;
            }
            let x = found[0];
            let added = if seen.contains(x) { seen } else { seen.push(x) };
            if !seen.contains(x) {
                assert forall |i: int, j: int| 0 <= i < added.len() && 0 <= j < added.len() && i != j
                    implies #[trigger] added[i] != #[trigger] added[j] by {
                    if i < seen.len() { assert(seen[i] != x); }
                    if j < seen.len() { assert(seen[j] != x); }
                }
                assert(added.no_duplicates());
                assert forall |i: int| 0 <= i < added.len() implies reachable(next, start, #[trigger] added[i]) by {
                    if i < seen.len() { assert(added[i] == seen[i]); }
                }
                if seen.len() >= limit {
                    assert(more_than(next, start, limit));
                    return;
                }
            }
            let tail = found.drop_first();
            assert forall |i: int| 0 <= i < tail.len() implies reachable(next, start, #[trigger] tail[i]) by {
                assert(tail[i] == found[i+1]);
            }
            batch(next, start, added, tail, limit);
            assert(absorb(seen, found, limit) == absorb(added, tail, limit));
            if let Some(out) = absorb(added, tail, limit) {
                assert(added.contains(x)) by { assert(!seen.contains(x) ==> added[seen.len() as int] == x); }
                let k = added.lemma_contains_to_index(x);
                assert(out[k] == x);
                assert forall |i: int| 0 <= i < found.len() implies out.contains(#[trigger] found[i]) by {
                    if i > 0 { assert(out.contains(tail[i-1])); }
                }
            }
        }
        spec fn closed_prefix(next: Successors, seen: Seq<Seq<u64>>, n: nat) -> bool {
            forall |i: int, j: int| 0 <= i < n && 0 <= j < next(seen[i]).len()
                ==> seen.contains(#[trigger] next(seen[i])[j])
        }
        proof fn follow(next: Successors, start: Seq<u64>, seen: Seq<Seq<u64>>, p: Seq<Seq<u64>>)
            requires is_path(next, start, p), seen.contains(start), closed_prefix(next, seen, seen.len()),
            ensures seen.contains(p.last()),
            decreases p.len(),
        {
            if p.len() > 1 {
                let prefix = p.drop_last();
                assert forall |i: int| 0 <= i && i+1 < prefix.len() implies
                    next(#[trigger] prefix[i]).contains(prefix[i+1]) by {
                    assert(next(p[i]).contains(p[i+1]));
                }
                follow(next, start, seen, prefix);
                let i = seen.lemma_contains_to_index(prefix.last());
                assert(next(p[p.len()-2]).contains(p[p.len()-1]));
                let j = next(seen[i]).lemma_contains_to_index(p.last());
                assert(seen.contains(next(seen[i])[j]));
            }
        }
        proof fn visit(next: Successors, start: Seq<u64>, seen: Seq<Seq<u64>>, n: nat, limit: nat)
            requires good(next, start, seen, limit), n <= seen.len(), seen.contains(start), closed_prefix(next, seen, n),
            ensures match explore(next, seen, n, limit) {
                None => more_than(next, start, limit),
                Some(out) => good(next, start, out, limit) && out.contains(start) && closed_prefix(next, out, out.len()),
            },
            decreases limit - n,
        {
            if n == seen.len() { return; }
            let x = seen[n as int];
            let found = next(x);
            assert forall |j: int| 0 <= j < found.len() implies reachable(next, start, #[trigger] found[j]) by {
                assert(found.contains(found[j]));
                extend_path(next, start, x, found[j]);
            }
            batch(next, start, seen, found, limit);
            if let Some(grown) = absorb(seen, found, limit) {
                assert forall |a: Seq<u64>| #[trigger] seen.contains(a) implies grown.contains(a) by {
                    let k = seen.lemma_contains_to_index(a);
                    assert(grown[k] == a);
                }
                assert forall |i: int, j: int| 0 <= i < n+1 && 0 <= j < next(grown[i]).len()
                    implies grown.contains(#[trigger] next(grown[i])[j]) by {
                    assert(grown[i] == seen[i]);
                    if i < n { assert(seen.contains(next(seen[i])[j])); }
                    else { assert(grown.contains(found[j])); }
                }
                visit(next, start, grown, n+1, limit);
            }
        }
        let empty = Seq::<Seq<u64>>::empty();
        let initial = seq![start];
        assert(is_path(next, start, initial));
        assert(reachable(next, start, start));
        batch(next, start, empty, initial, limit);
        if let Some(seed) = absorb(empty, initial, limit) {
            visit(next, start, seed, 0, limit);
            if let Some(out) = search(next, start, limit) {
                assert forall |x: Seq<u64>| #[trigger] out.contains(x) <==> reachable(next, start, x) by {
                    if out.contains(x) {
                        let i = out.lemma_contains_to_index(x);
                        assert(reachable(next, start, out[i]));
                    }
                    if reachable(next, start, x) {
                        let p = choose |p: Seq<Seq<u64>>| #[trigger] is_path(next, start, p) && p.last() == x;
                        follow(next, start, out, p);
                    }
                }
                if more_than(next, start, limit) {
                    let some = choose |some: Seq<Seq<u64>>| #[trigger] some.no_duplicates() && some.len() == limit+1
                        && forall |i: int| 0 <= i < some.len() ==> reachable(next, start, #[trigger] some[i]);
                    some.unique_seq_to_set();
                    out.unique_seq_to_set();
                    some.to_set_ensures();
                    out.to_set_ensures();
                    assert forall |x: Seq<u64>| #[trigger] some.to_set().contains(x) implies out.to_set().contains(x) by {
                        let i = some.lemma_contains_to_index(x);
                        assert(reachable(next, start, some[i]));
                        assert(out.contains(x));
                    }
                    vstd::set_lib::lemma_len_subset(some.to_set(), out.to_set());
                }
            }
        }
    }

    pub(crate) closed spec fn wide_frames() -> Seq<FrameView> {
        let domain = Domain::Int { lo: i64::MIN, hi: i64::MAX };
        seq![FrameView {
            claim: Span { offset: 0, width: 2 },
            clock: Span { offset: 2, width: 0 },
            max_clock: 0,
            slots: seq![
                Slot { span: Span { offset: 2, width: 64 }, domain },
                Slot { span: Span { offset: 66, width: 64 }, domain },
            ],
        }]
    }

    pub(crate) closed spec fn pair(a: int, b: int) -> State {
        seq![Some(Object { claim: 1, clock: 0, fields: seq![Value::Number(a), Value::Number(b)] })]
    }

    pub(crate) closed spec fn copy_of(field: int, from: int) -> Assignment {
        Assignment {
            object: 0,
            field,
            rhs: |s: State| if s.len() == 1 && s[0].is_some() && 0 <= from < s[0].unwrap().fields.len() {
                Some(s[0].unwrap().fields[from])
            } else {
                None
            },
        }
    }

    pub(crate) closed spec fn ring(size: u64) -> Successors {
        |words: Seq<u64>| if words.len() == 1 && words[0] < size {
            seq![seq![((words[0] + 1) % size as int) as u64], words]
        } else {
            Seq::empty()
        }
    }

    #[verifier::verify]
    pub(crate) proof fn wide_field_witness()
        ensures
            layout_ok(wide_frames(), 3),
            typed(wide_frames(), pair(i64::MIN as int, i64::MAX as int)),
            exists |words: Seq<u64>| words.len() == 3
                && #[trigger] represents(wide_frames(), words, pair(i64::MIN as int, i64::MAX as int))
                && decode(wide_frames(), words) == Some(pair(i64::MIN as int, i64::MAX as int)),
    {
        let frames = wide_frames();
        let s = pair(i64::MIN as int, i64::MAX as int);
        vstd::bits::lemma_unsigned_int_max_is_pow2_minus_1();
        vstd::arithmetic::power2::lemma2_to64();
        assert forall |o: int, f: int| #[trigger] is_cell(frames, o, f) implies within(span_at(frames, o, f), 3) by {
            assert(o == 0 && (f == -2 || f == -1 || f == 0 || f == 1));
        }
        assert forall |o: int, f: int, p: int, g: int, at: int|
            #[trigger] is_cell(frames, o, f) && #[trigger] is_cell(frames, p, g) && (o != p || f != g)
            && #[trigger] covers(span_at(frames, o, f), at) implies !covers(span_at(frames, p, g), at) by {
            assert(o == 0 && p == 0);
            assert(f == -2 || f == 0 || f == 1);
            assert(g == -2 || g == -1 || g == 0 || g == 1);
        }
        assert forall |o: int, f: int| 0 <= o < frames.len() && 0 <= f < frames[o].slots.len()
            implies slot_sound(#[trigger] frames[o].slots[f]) by {
            assert(f == 0 || f == 1);
            let slot = frames[o].slots[f];
            assert forall |x: nat| (#[trigger] value_at(slot.domain, x)).is_some()
                implies x < pow2(slot.span.width as nat) by {
                assert(x <= u64::MAX);
            }
        }
        assert(layout_ok(frames, 3));
        assert forall |f: int| 0 <= f < 2 implies
            admits(frames[0].slots[f].domain, #[trigger] s[0].unwrap().fields[f]) by {
            assert(f == 0 || f == 1);
        }
        assert(object_typed(frames, s, 0));
        round_trip(frames, 3, s);
        let w = choose |w: Seq<u64>| w.len() == 3 && #[trigger] represents(frames, w, s);
        assert(decode(frames, w) == Some(s));
    }

    #[verifier::verify]
    pub(crate) proof fn swap_witness()
        ensures
            separate(seq![copy_of(0, 1), copy_of(1, 0)]),
            exists |words: Seq<u64>| words.len() == 3
                && #[trigger] represents(wide_frames(), words, pair(i64::MIN as int, i64::MAX as int))
                && packed_step(wide_frames(), words, seq![copy_of(0, 1), copy_of(1, 0)])
                    == Some(pair(i64::MAX as int, i64::MIN as int)),
    {
        wide_field_witness();
        let frames = wide_frames();
        let s = pair(i64::MIN as int, i64::MAX as int);
        let t = pair(i64::MAX as int, i64::MIN as int);
        let w = choose |w: Seq<u64>| w.len() == 3 && #[trigger] represents(frames, w, s)
            && decode(frames, w) == Some(s);
        let ws = seq![copy_of(0, 1), copy_of(1, 0)];
        assert forall |i: int, j: int| 0 <= i < j < ws.len() implies
            !targets(#[trigger] ws[i], (#[trigger] ws[j]).object, ws[j].field) by {
            assert(i == 0 && j == 1);
        }
        simultaneous_step(frames, w, s, ws);
        assert forall |i: int| 0 <= i < ws.len() implies ((#[trigger] ws[i]).rhs)(s).is_some()
            && writes_into(frames, s, ws[i], (ws[i].rhs)(s).unwrap()) by {
            assert(i == 0 || i == 1);
        }
        let r = ref_step(frames, s, ws).unwrap();
        assert forall |i: int| 0 <= i < 2 implies #[trigger] r[0].unwrap().fields[i] == t[0].unwrap().fields[i] by {
            assert(i == 0 || i == 1);
            assert(targets(ws[i], 0, i));
            assert(exists |j: int| 0 <= j < ws.len() && targets(#[trigger] ws[j], 0, i));
            let j = choose |j: int| 0 <= j < ws.len() && targets(#[trigger] ws[j], 0, i);
            assert(j == 0 || j == 1);
            assert(j == i);
        }
        assert(r[0].unwrap().fields =~= t[0].unwrap().fields);
        assert(r =~= t);
        assert(packed_step(frames, w, ws) == Some(t));
    }

    #[verifier::verify]
    pub(crate) proof fn ring_witness()
        ensures
            search(ring(3), seq![0u64], 2).is_none(),
            search(ring(3), seq![0u64], 3) == Some(seq![seq![0u64], seq![1u64], seq![2u64]]),
            search(ring(3), seq![0u64], 4) == search(ring(3), seq![0u64], 3),
    {
        let a = seq![0u64];
        let b = seq![1u64];
        let c = seq![2u64];
        let next = ring(3);
        let one = seq![a];
        let two = seq![a, b];
        let all = seq![a, b, c];
        assert(next(a) =~= seq![b, a]);
        assert(next(b) =~= seq![c, b]);
        assert(next(c) =~= seq![a, c]);
        assert(!one.contains(b) && !two.contains(c)) by {
            assert forall |i: int| 0 <= i < two.len() implies #[trigger] two[i] != c by {
                assert(i == 0 || i == 1);
                assert(a[0] != c[0] && b[0] != c[0]);
            }
            assert(a[0] != b[0]);
        }
        assert(two.contains(a) && all.contains(a) && all.contains(b) && all.contains(c)) by {
            assert(two[0] == a && all[0] == a && all[1] == b && all[2] == c);
        }
        assert(one.push(b) =~= two && two.push(c) =~= all);
        reveal_with_fuel(absorb, 3);
        assert forall |limit: nat| 2 <= limit <= 4 implies #[trigger] search(next, a, limit)
            == (if limit == 2 { None } else { Some(all) }) by {
            assert(absorb(Seq::empty(), one, limit) == Some(one));
            assert(absorb(one, next(a), limit) == Some(two));
            if limit == 2 {
                assert(absorb(two, next(b), limit).is_none());
                assert(explore(next, two, 1, limit).is_none());
            } else {
                assert(absorb(two, next(b), limit) == Some(all));
                assert(absorb(all, next(c), limit) == Some(all));
                assert(explore(next, all, 3, limit) == Some(all));
                assert(explore(next, all, 2, limit) == Some(all));
                assert(explore(next, two, 1, limit) == Some(all));
            }
            assert(explore(next, one, 0, limit) == explore(next, two, 1, limit));
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result <= 64,
    (span as nat) < pow2(result as nat),
))]
const fn bits_for_span(span: u64) -> u32 {
    #[cfg(verus_keep_ghost)]
    proof! {
        vstd::std_specs::bits::axiom_u64_leading_zeros(span);
        let k = (64 - vstd::std_specs::bits::u64_leading_zeros(span)) as u64;
        if k < 64 {
            assert(span >> k == 0);
            vstd::bits::lemma_u64_shr_is_div(span, k);
            vstd::arithmetic::power2::lemma_pow2_pos(k as nat);
            vstd::arithmetic::div_mod::lemma_small_div_converse(span as int, pow2(k as nat) as int);
        } else {
            vstd::bits::lemma_unsigned_int_max_is_pow2_minus_1();
        }
    }
    64_u32.saturating_sub(span.leading_zeros())
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures result@ == items@.reverse()))]
fn reversed<T>(items: Vec<T>) -> Vec<T> {
    let mut remaining = items;
    let mut result = Vec::with_capacity(remaining.len());
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            remaining@.len() + result@.len() == items@.len(),
            forall |i: int| 0 <= i < remaining@.len() ==> #[trigger] remaining@[i] == items@[i],
            forall |i: int| 0 <= i < result@.len() ==> #[trigger] result@[i] == items@[items@.len()-1-i],
        decreases remaining.len(),
    ))]
    while !remaining.is_empty() {
        let Some(item) = remaining.pop() else {
            return result;
        };
        result.push(item);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(result@ =~= items@.reverse());
    }
    result
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == forall |i: int, j: int| 0 <= i && i < j && j < values@.len()
        ==> #[trigger] values@[i]@ != #[trigger] values@[j]@,
))]
fn all_distinct(values: &[String]) -> bool {
    let mut left: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            left <= values.len(),
            forall |i: int, j: int| 0 <= i < left && i < j < values.len()
                ==> #[trigger] values@[i]@ != #[trigger] values@[j]@,
        decreases values.len() - left,
    ))]
    while left < values.len() {
        let mut right = left.saturating_add(1);
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                left < values.len(), left < right, right <= values.len(),
                forall |i: int, j: int| 0 <= i < left && i < j < values.len()
                    ==> #[trigger] values@[i]@ != #[trigger] values@[j]@,
                forall |j: int| left < j < right ==> values@[left as int]@ != #[trigger] values@[j]@,
            decreases values.len() - right,
        ))]
        while right < values.len() {
            let (Some(a), Some(b)) = (values.get(left), values.get(right)) else {
                return false;
            };
            if a.as_str() == b.as_str() {
                return false;
            }
            right = right.saturating_add(1);
        }
        left = left.saturating_add(1);
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    match result {
        Some(span) => span.offset == cursor && span.width == width && cursor + width <= usize::MAX,
        None => cursor + width > usize::MAX,
    },
))]
fn span_at_cursor(cursor: usize, width: u32) -> Option<Span> {
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(u32::MAX <= usize::MAX);
    }
    let size = usize::try_from(width).ok()?;
    if size > usize::MAX.saturating_sub(cursor) {
        return None;
    }
    Some(Span {
        offset: cursor,
        width,
    })
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires span.offset + span.width <= usize::MAX,
    ensures result == span.offset + span.width,
))]
fn end_of(span: Span) -> usize {
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(u32::MAX <= usize::MAX);
    }
    let Ok(size) = usize::try_from(span.width) else {
        return usize::MAX;
    };
    span.offset.saturating_add(size)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    match result {
        Some(slot) => slot_sound(slot) && slot.domain == domain && slot.span.offset == cursor
            && slot.span.width <= 64 && cursor + slot.span.width <= usize::MAX,
        None => names_distinct(domain) ==> cursor + 64 > usize::MAX,
    },
))]
fn plan_slot(domain: Domain, cursor: usize) -> Option<Slot> {
    let width = match &domain {
        Domain::Bool => 1_u32,
        Domain::Int { lo, hi } => {
            if *lo > *hi {
                0_u32
            } else {
                let distance = i128::from(*hi).checked_sub(i128::from(*lo))?;
                bits_for_span(u64::try_from(distance).ok()?)
            }
        }
        Domain::Enum { values } => {
            if !all_distinct(values) {
                return None;
            }
            bits_for_span(u64::try_from(values.len().saturating_sub(1)).ok()?)
        }
    };
    let span = span_at_cursor(cursor, width)?;
    #[cfg(verus_keep_ghost)]
    proof! {
        vstd::arithmetic::power2::lemma2_to64();
        assert forall |code: nat| (#[trigger] value_at(domain, code)).is_some()
            implies code < pow2(span.width as nat) by {
            match domain {
                Domain::Bool => { assert(code <= 1); },
                Domain::Int { lo, hi } => { assert(code <= hi - lo); },
                Domain::Enum { values } => { assert(code < values@.len()); },
            }
        }
    }
    Some(Slot { span, domain })
}

#[expect(
    clippy::too_many_lines,
    reason = "inline Verus loop invariants and proof steps exceed the line limit"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    match result {
        Some((frames, len)) => layout_ok(layout(frames@), len as nat) && planned(shapes@, layout(frames@)) && len >= 1,
        None => !plannable(shapes@),
    },
))]
pub(crate) fn plan(shapes: Vec<Shape>) -> Option<(Vec<Frame>, usize)> {
    #[cfg(verus_keep_ghost)]
    verus! {
        spec fn prefix(fs: Seq<FrameView>, shapes: Seq<Shape>, end: int) -> bool {
            &&& fs.len() <= shapes.len()
            &&& forall |o: int| #![trigger fs[o]] 0 <= o < fs.len() ==> {
                let frame = fs[o];
                &&& frame.max_clock == shapes[o].max_clock
                &&& frame.slots.len() == shapes[o].domains@.len()
                &&& frame.claim.width == 2 && frame.max_clock < pow2(frame.clock.width as nat)
            }
            &&& forall |o: int, f: int| 0 <= o < fs.len() && 0 <= f < fs[o].slots.len() ==>
                slot_sound(#[trigger] fs[o].slots[f]) && fs[o].slots[f].domain == shapes[o].domains@[f]
            &&& forall |o: int, f: int| #[trigger] is_cell(fs, o, f) ==> {
                let sp = span_at(fs, o, f);
                sp.width <= 64 && sp.offset + sp.width <= end
            }
            &&& forall |o: int, f: int, p: int, g: int| #[trigger] is_cell(fs, o, f)
                && #[trigger] is_cell(fs, p, g) && (o < p || (o == p && f < g))
                ==> span_at(fs, o, f).offset + span_at(fs, o, f).width <= span_at(fs, p, g).offset
        }

        proof fn capacity(shapes: Seq<Shape>, i: int)
            requires 0 <= i < shapes.len(),
            ensures
                room(shapes.take(i+1)) == room(shapes.take(i)) + 34 + 64 * shapes[i].domains@.len(),
                room(shapes.take(i+1)) <= room(shapes),
            decreases shapes.len() - i,
        {
            let a = shapes.take(i+1);
            assert(a.drop_last() =~= shapes.take(i));
            assert(a.last() == shapes[i]);
            if i+1 == shapes.len() {
                assert(a =~= shapes);
            } else {
                capacity(shapes, i+1);
            }
        }
    }
    let mut cursor: usize = 0;
    let mut frames = Vec::with_capacity(shapes.len());
    let mut remaining = reversed(shapes);
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(shapes@.take(0).len() == 0);
    }
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            remaining@.len() + frames@.len() == shapes@.len(),
            forall |i: int| 0 <= i < remaining@.len()
                ==> #[trigger] remaining@[i] == shapes@[shapes@.len()-1-i],
            prefix(layout(frames@), shapes@, cursor as int),
            cursor <= room(shapes@.take(frames@.len() as int)),
        decreases remaining.len(),
    ))]
    while !remaining.is_empty() {
        #[cfg(verus_keep_ghost)]
        proof! {
            capacity(shapes@, frames@.len() as int);
            assert(remaining@.last() == shapes@[frames@.len() as int]);
        }
        let Shape { max_clock, domains } = remaining.pop()?;
        let claim = span_at_cursor(cursor, 2)?;
        cursor = end_of(claim);
        let width = bits_for_span(u64::from(max_clock));
        let clock = span_at_cursor(cursor, if width > 32 { 32 } else { width })?;
        #[cfg(verus_keep_ghost)]
        proof! {
            vstd::bits::lemma_unsigned_int_max_is_pow2_minus_1();
            assert(max_clock < pow2(clock.width as nat));
        }
        cursor = end_of(clock);
        let mut slots = Vec::with_capacity(domains.len());
        let mut pending = reversed(domains);
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                frames@.len() < shapes@.len(),
                domains@ == shapes@[frames@.len() as int].domains@,
                slots@.len() + pending@.len() == domains@.len(),
                forall |i: int| 0 <= i < pending@.len()
                    ==> #[trigger] pending@[i] == domains@[domains@.len()-1-i],
                cursor <= room(shapes@.take(frames@.len() as int)) + 34 + 64 * slots@.len(),
                room(shapes@.take(frames@.len() as int)) + 34 + 64 * domains@.len() <= room(shapes@),
                clock.offset + clock.width <= cursor,
                forall |i: int| #![trigger slots@[i]] 0 <= i < slots@.len() ==> {
                    let slot = slots@[i];
                    &&& slot_sound(slot) && slot.domain == domains@[i]
                    &&& clock.offset + clock.width <= slot.span.offset
                    &&& slot.span.width <= 64 && slot.span.offset + slot.span.width <= cursor
                },
                forall |i: int, j: int| 0 <= i < j < slots@.len()
                    ==> (#[trigger] slots@[i]).span.offset + slots@[i].span.width <= (#[trigger] slots@[j]).span.offset,
            decreases pending.len(),
        ))]
        while !pending.is_empty() {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(pending@.last() == domains@[slots@.len() as int]);
                assert(plannable(shapes@) ==> names_distinct(shapes@[frames@.len() as int].domains@[slots@.len() as int]));
            }
            let slot = plan_slot(pending.pop()?, cursor)?;
            cursor = end_of(slot.span);
            slots.push(slot);
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            let fs = layout(frames@);
            let frame = Frame { claim, clock, max_clock, slots };
            let out = fs.push(frame_view(frame));
            assert(layout(frames@.push(frame)) =~= out) by {
                assert forall |i: int| 0 <= i < out.len() implies
                    #[trigger] layout(frames@.push(frame))[i] == out[i] by {
                    if i < fs.len() { assert(frames@.push(frame)[i] == frames@[i]); }
                    else { assert(i == fs.len()); }
                }
            }
            assert(prefix(fs, shapes@, claim.offset as int));
            assert forall |o: int, f: int| #[trigger] is_cell(out, o, f) implies {
                let sp = span_at(out, o, f);
                sp.width <= 64 && sp.offset + sp.width <= cursor
            } by {
                if o < fs.len() {
                    assert(is_cell(fs, o, f));
                    assert(span_at(out, o, f) == span_at(fs, o, f));
                } else if f >= 0 { assert(span_at(out, o, f) == slots@[f].span); }
            }
            assert forall |o: int, f: int, p: int, g: int| #[trigger] is_cell(out, o, f)
                && #[trigger] is_cell(out, p, g) && (o < p || (o == p && f < g)) implies
                span_at(out, o, f).offset + span_at(out, o, f).width <= span_at(out, p, g).offset by {
                if o < fs.len() { assert(is_cell(fs, o, f)); }
                if p < fs.len() { assert(is_cell(fs, p, g)); }
                else if g >= 0 { assert(span_at(out, p, g) == slots@[g].span); }
                if o == fs.len() && f >= 0 { assert(span_at(out, o, f) == slots@[f].span); }
            }
            assert forall |o: int, f: int| 0 <= o < out.len() && 0 <= f < out[o].slots.len() implies
                slot_sound(#[trigger] out[o].slots[f]) && out[o].slots[f].domain == shapes@[o].domains@[f] by {
                if o < fs.len() { assert(out[o].slots[f] == fs[o].slots[f]); }
                else { assert(out[o].slots[f] == slots@[f]); }
            }
            assert(prefix(out, shapes@, cursor as int));
        }
        frames.push(Frame {
            claim,
            clock,
            max_clock,
            slots,
        });
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(shapes@.take(frames@.len() as int) =~= shapes@);
    }
    if cursor > usize::MAX.saturating_sub(63) {
        return None;
    }
    let len = cursor.saturating_add(63) >> 6_usize;
    #[cfg(verus_keep_ghost)]
    proof! {
        vstd::bits::lemma_usize_shr_is_div((cursor + 63) as usize, 6);
        vstd::arithmetic::power2::lemma2_to64();
        assert(len == (cursor + 63) / 64);
        assert(cursor <= 64 * len);
        let fs = layout(frames@);
        assert forall |o: int, f: int, p: int, g: int, at: int|
            #[trigger] is_cell(fs, o, f) && #[trigger] is_cell(fs, p, g) && (o != p || f != g)
            && #[trigger] covers(span_at(fs, o, f), at) implies !covers(span_at(fs, p, g), at) by {
            if o < p || (o == p && f < g) {
                assert(span_at(fs, o, f).offset + span_at(fs, o, f).width <= span_at(fs, p, g).offset);
            } else {
                assert(span_at(fs, p, g).offset + span_at(fs, p, g).width <= span_at(fs, o, f).offset);
            }
        }
    }
    Some((frames, if len == 0 { 1 } else { len }))
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires within(span, words@.len()),
    ensures result as nat == field(words@, span),
))]
pub(crate) fn read_bits(words: &[u64], span: Span) -> u64 {
    if span.width == 0 {
        return 0;
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        vstd::bits::lemma_usize_shr_is_div(span.offset, 6);
        vstd::bits::lemma_usize_low_bits_mask_is_mod(span.offset, 6);
        vstd::arithmetic::power2::lemma2_to64();
        assert((span.offset >> 6usize) == span.offset / 64);
        assert((span.offset & 63usize) == span.offset % 64);
    }
    let word = span.offset >> 6_usize;
    let Ok(shift) = u32::try_from(span.offset & 63) else {
        return 0;
    };
    let mask = u64::MAX >> 64_u32.saturating_sub(span.width);

    let Some(first) = words.get(word) else {
        return 0;
    };
    let low = *first >> shift;
    let high = if shift.saturating_add(span.width) <= 64 {
        0_u64
    } else {
        let Some(second) = words.get(word.saturating_add(1)) else {
            return 0;
        };
        *second << 64_u32.saturating_sub(shift)
    };
    let result = (low | high) & mask;
    #[cfg(verus_keep_ghost)]
    proof! {
        proof fn digit_at(x: u64, i: u64)
            requires i < 64,
            ensures ((x >> i) & 1u64) == (x as nat / pow2(i as nat)) % 2,
        {
            vstd::bits::lemma_u64_shr_is_div(x, i);
            assert(((x >> i) & 1u64) == (x >> i) % 2u64) by (bit_vector);
        }

        proof fn combine(w: Seq<u64>, off: int, n: nat, x: u64)
            requires
                n <= 64,
                forall |i: nat| i < n ==> #[trigger] bit(w, off+i) == ((x >> (i as u64)) & 1u64),
            ensures bits(w, off, n) == (x as nat) % pow2(n),
            decreases n,
        {
            if n == 0 {
                vstd::arithmetic::power2::lemma2_to64();
            } else {
                let j = (n-1) as nat;
                combine(w, off, j, x);
                digit_at(x, j as u64);
                assert(bit(w, off+j) == (x as nat / pow2(j)) % 2);
                vstd::arithmetic::power2::lemma_pow2_pos(j);
                vstd::arithmetic::power2::lemma_pow2_unfold(n);
                vstd::arithmetic::div_mod::lemma_mod_breakdown(x as int, pow2(j) as int, 2);
                vstd::arithmetic::mul::lemma_mul_is_commutative(pow2(j) as int, bit(w, off+j) as int);
            }
        }

        let a = *first;
        let s = shift;
        let k = span.width;
        let w = words@;
        assert forall |i: nat| i < k implies #[trigger] bit(w, span.offset+i)
            == ((result >> (i as u64)) & 1u64) by {
            let at = span.offset + i;
            let j = i as u64;
            let b = if s+k > 64 { w[word+1] } else { 0u64 };
            if s+i < 64 {
                assert(at / 64 == word && at % 64 == s+i);
                digit_at(a, (s+i) as u64);
                assert(((result >> j) & 1u64) == ((a >> add(s as u64, j)) & 1u64)) by (bit_vector)
                    requires s < 64u32, 0u32 < k <= 64u32, j < k as u64, add(s as u64, j) < 64u64,
                        result == (((a >> s) | high) & (0xffffffffffffffffu64 >> sub(64u32, k))),
                        high == 0u64 || high == b << sub(64u32, s);
            } else {
                assert(at / 64 == word+1 && at % 64 == s+i-64);
                digit_at(b, (s+i-64) as u64);
                assert(((result >> j) & 1u64) == ((b >> sub(add(s as u64, j), 64u64)) & 1u64)) by (bit_vector)
                    requires s < 64u32, 0u32 < k <= 64u32, j < k as u64, add(s as u64, j) >= 64u64,
                        result == (((a >> s) | (b << sub(64u32, s))) & (0xffffffffffffffffu64 >> sub(64u32, k)));
            }
        }
        combine(w, span.offset as int, k as nat, result);
        if k < 64 {
            assert(result >> (k as u64) == 0u64) by (bit_vector)
                requires 0u32 < k < 64u32, result == ((low | high) & (0xffffffffffffffffu64 >> sub(64u32, k)));
            vstd::bits::lemma_u64_shr_is_div(result, k as u64);
            vstd::arithmetic::power2::lemma_pow2_pos(k as nat);
            vstd::arithmetic::div_mod::lemma_small_div_converse(result as int, pow2(k as nat) as int);
        } else {
            vstd::bits::lemma_unsigned_int_max_is_pow2_minus_1();
        }
        vstd::arithmetic::div_mod::lemma_small_mod(result as nat, pow2(k as nat));
    }
    result
}

#[expect(
    clippy::too_many_lines,
    reason = "inline Verus bit-level proof steps exceed the line limit"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        within(span, words@.len()),
        (code as nat) < pow2(span.width as nat),
    ensures
        result@.len() == words@.len(),
        field(result@, span) == code as nat,
        forall |at: int| 0 <= at < 64 * words@.len() && !covers(span, at)
            ==> #[trigger] bit(result@, at) == bit(words@, at),
))]
fn write_bits(words: Vec<u64>, span: Span, code: u64) -> Vec<u64> {
    if span.width == 0 {
        #[cfg(verus_keep_ghost)]
        proof! {
            vstd::arithmetic::power2::lemma2_to64();
        }
        return words;
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        vstd::bits::lemma_usize_shr_is_div(span.offset, 6);
        vstd::bits::lemma_usize_low_bits_mask_is_mod(span.offset, 6);
        vstd::arithmetic::power2::lemma2_to64();
        assert((span.offset >> 6usize) == span.offset / 64);
        assert((span.offset & 63usize) == span.offset % 64);
    }
    let word = span.offset >> 6_usize;
    let Ok(shift) = u32::try_from(span.offset & 63) else {
        return words;
    };
    let mask = u64::MAX >> 64_u32.saturating_sub(span.width);

    #[cfg(verus_keep_ghost)]
    proof! {
        proof fn digit_at(x: u64, i: u64)
            requires i < 64,
            ensures ((x >> i) & 1u64) == (x as nat / pow2(i as nat)) % 2,
        {
            vstd::bits::lemma_u64_shr_is_div(x, i);
            assert(((x >> i) & 1u64) == (x >> i) % 2u64) by (bit_vector);
        }

        proof fn combine(w: Seq<u64>, off: int, n: nat, x: u64)
            requires
                n <= 64,
                forall |i: nat| i < n ==> #[trigger] bit(w, off+i) == ((x >> (i as u64)) & 1u64),
            ensures bits(w, off, n) == (x as nat) % pow2(n),
            decreases n,
        {
            if n == 0 {
                vstd::arithmetic::power2::lemma2_to64();
            } else {
                let j = (n-1) as nat;
                combine(w, off, j, x);
                digit_at(x, j as u64);
                assert(bit(w, off+j) == (x as nat / pow2(j)) % 2);
                vstd::arithmetic::power2::lemma_pow2_pos(j);
                vstd::arithmetic::power2::lemma_pow2_unfold(n);
                vstd::arithmetic::div_mod::lemma_mod_breakdown(x as int, pow2(j) as int, 2);
                vstd::arithmetic::mul::lemma_mul_is_commutative(pow2(j) as int, bit(w, off+j) as int);
            }
        }

        let w = words@;
        let s = shift;
        let k = span.width;
        let x = code;
        let a = w[word as int];
        let b = if s+k > 64 { w[word+1] } else { 0u64 };
        let lo = (a & !(mask << s)) | (x << s);
        let hi = if s+k > 64 {
            (b & !(mask >> ((64-s) as u32))) | (x >> ((64-s) as u32))
        } else { b };
        let tmp = w.update(word as int, lo);
        let out = if s+k > 64 { tmp.update(word+1, hi) } else { tmp };
        if k < 64 {
            vstd::bits::lemma_u64_shr_is_div(x, k as u64);
            vstd::arithmetic::div_mod::lemma_fundamental_div_mod_converse(x as int, pow2(k as nat) as int, 0, x as int);
        }
        assert forall |at: int| 0 <= at < 64*w.len() implies #[trigger] bit(out, at) ==
            if covers(span, at) { ((x >> ((at-span.offset) as u64)) & 1u64) as nat } else { bit(w, at) } by {
            let j = (at % 64) as u64;
            if at / 64 == word {
                digit_at(lo, j);
                digit_at(a, j);
                assert(((lo >> j) & 1u64) == if s as u64 <= j < add(s as u64, k as u64) {
                    (x >> sub(j, s as u64)) & 1u64
                } else { (a >> j) & 1u64 }) by (bit_vector)
                    requires j < 64u64, s < 64u32, 0u32 < k <= 64u32,
                        k == 64u32 || (x >> (k as u64)) == 0u64,
                        mask == (0xffffffffffffffffu64 >> sub(64u32, k)),
                        lo == ((a & !(mask << s)) | (x << s));
            } else if at / 64 == word+1 && s+k > 64 {
                digit_at(hi, j);
                digit_at(b, j);
                assert(((hi >> j) & 1u64) == if add(j, 64u64) < add(s as u64, k as u64) {
                    (x >> sub(add(j, 64u64), s as u64)) & 1u64
                } else { (b >> j) & 1u64 }) by (bit_vector)
                    requires j < 64u64, 0u32 < s < 64u32, 0u32 < k <= 64u32,
                        k == 64u32 || (x >> (k as u64)) == 0u64,
                        mask == (0xffffffffffffffffu64 >> sub(64u32, k)),
                        hi == ((b & !(mask >> sub(64u32, s))) | (x >> sub(64u32, s)));
            } else {
                assert(!covers(span, at) && out[at/64] == w[at/64]);
            }
        }
        assert forall |i: nat| i < k implies #[trigger] bit(out, span.offset+i)
            == ((x >> (i as u64)) & 1u64) by {
            assert(covers(span, span.offset+i));
        }
        combine(out, span.offset as int, k as nat, code);
        vstd::arithmetic::div_mod::lemma_small_mod(code as nat, pow2(k as nat));
        assert(field(out, span) == code);
    }
    let mut words = words;
    if let Some(low) = words.get_mut(word) {
        *low = (*low & !(mask << shift)) | (code << shift);
    }
    if shift.saturating_add(span.width) > 64 {
        let high_shift = 64_u32.saturating_sub(shift);
        if let Some(high) = words.get_mut(word.saturating_add(1)) {
            *high = (*high & !(mask >> high_shift)) | (code >> high_shift);
        }
    }
    words
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    match result {
        Some(code) => value_at(*domain, code as nat) == Some(raw_value(value)),
        None => !admits(*domain, raw_value(value)),
    },
))]
fn encode_value(domain: &Domain, value: Raw<'_>) -> Option<u64> {
    match (domain, value) {
        (Domain::Bool, Raw::Bool(false)) => Some(0),
        (Domain::Bool, Raw::Bool(true)) => Some(1),
        (Domain::Int { lo, hi }, Raw::Int(number)) => {
            if number < *lo || number > *hi {
                return None;
            }
            let distance = i128::from(number).checked_sub(i128::from(*lo))?;
            u64::try_from(distance).ok()
        }
        (Domain::Enum { values }, Raw::Enum(text)) => {
            let mut index: usize = 0;
            #[cfg_attr(verus_keep_ghost, verus_spec(
                invariant
                    index <= values.len(),
                    *domain == (Domain::Enum { values: *values }),
                    value == Raw::Enum(text),
                    forall |i: int| 0 <= i && i < index as int ==> #[trigger] values@[i]@ != text@,
                decreases values.len() - index,
            ))]
            while index < values.len() {
                if values.get(index)?.as_str() == text {
                    return u64::try_from(index).ok();
                }
                index = index.saturating_add(1);
            }
            None
        }
        _ => None,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    match result {
        Some(raw) => value_at(*domain, code as nat) == Some(raw_value(raw)),
        None => value_at(*domain, code as nat).is_none(),
    },
))]
fn decode_value(domain: &Domain, code: u64) -> Option<Raw<'_>> {
    #[cfg(verus_keep_ghost)]
    proof! {
        if let Domain::Enum { values } = domain {
            assert(values@.len() == values.len());
            if code > usize::MAX { assert(value_at(*domain, code as nat).is_none()); }
        }
    }
    match domain {
        Domain::Bool => match code {
            0 => Some(Raw::Bool(false)),
            1 => Some(Raw::Bool(true)),
            _ => None,
        },
        Domain::Int { lo, hi } => {
            let number = i128::from(*lo).checked_add(i128::from(code))?;
            if number > i128::from(*hi) {
                return None;
            }
            Some(Raw::Int(i64::try_from(number).ok()?))
        }
        Domain::Enum { values } => {
            let index = usize::try_from(code).ok()?;
            Some(Raw::Enum(values.get(index)?.as_str()))
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "inline Verus loop invariants and proof steps exceed the line limit"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        frames@.len() == objects@.len(),
        layout_ok(layout(frames@), words@.len()),
        forall |i: int| 0 <= i < words@.len() ==> #[trigger] words@[i] == 0,
    ensures
        match result {
            Ok(out) => out@.len() == words@.len()
                && typed(layout(frames@), images(objects@))
                && represents(layout(frames@), out@, images(objects@)),
            Err(at) => (at as int) < frames@.len()
                && !object_typed(layout(frames@), images(objects@), at as int)
                && !typed(layout(frames@), images(objects@)),
        },
))]
pub(crate) fn pack(
    frames: &[Frame],
    objects: &[Option<Image<'_>>],
    words: Vec<u64>,
) -> Result<Vec<u64>, usize> {
    #[cfg(verus_keep_ghost)]
    verus! {
        spec fn correct(fs: Seq<FrameView>, state: State, w: Seq<u64>, o: int, f: int) -> bool {
            let x = field(w, span_at(fs, o, f));
            match state[o] {
                None => x == 0,
                Some(obj) => if f == -2 { x == obj.claim } else if f == -1 { x == obj.clock }
                    else { value_at(fs[o].slots[f].domain, x) == Some(obj.fields[f]) },
            }
        }

        spec fn progress(fs: Seq<FrameView>, state: State, w: Seq<u64>, o: int, f: int) -> bool {
            &&& forall |p: int, g: int| #[trigger] is_cell(fs, p, g) && p < state.len()
                && (p < o || (p == o && g < f) || state[p].is_none()) ==> correct(fs, state, w, p, g)
            &&& forall |at: int| 0 <= at < 64*w.len()
                && (forall |p: int, g: int| #[trigger] is_cell(fs, p, g) ==> !covers(span_at(fs, p, g), at))
                ==> #[trigger] bit(w, at) == 0
        }

        proof fn unchanged(a: Seq<u64>, b: Seq<u64>, off: int, n: nat)
            requires forall |at: int| off <= at < off+n ==> #[trigger] bit(a, at) == bit(b, at),
            ensures bits(a, off, n) == bits(b, off, n),
            decreases n,
        {
            if n > 0 {
                unchanged(a, b, off, (n-1) as nat);
                assert(bit(a, off+(n-1)) == bit(b, off+(n-1)));
            }
        }

        proof fn zeros(w: Seq<u64>, off: int, n: nat)
            requires forall |at: int| off <= at < off+n ==> #[trigger] bit(w, at) == 0,
            ensures bits(w, off, n) == 0,
            decreases n,
        {
            if n > 0 {
                zeros(w, off, (n-1) as nat);
                assert(bit(w, off+(n-1)) == 0);
                vstd::arithmetic::mul::lemma_mul_basics(pow2((n - 1) as nat) as int);
            }
        }

        proof fn advance(fs: Seq<FrameView>, state: State, a: Seq<u64>, b: Seq<u64>, o: int, f: int)
            requires
                layout_ok(fs, a.len()), a.len() == b.len(), is_cell(fs, o, f),
                0 <= o < state.len(), state[o].is_some(),
                progress(fs, state, a, o, f), correct(fs, state, b, o, f),
                forall |at: int| 0 <= at < 64*a.len() && !covers(span_at(fs, o, f), at)
                    ==> #[trigger] bit(b, at) == bit(a, at),
            ensures progress(fs, state, b, o, f+1),
        {
            assert forall |p: int, g: int| #[trigger] is_cell(fs, p, g) && p < state.len()
                && (p < o || (p == o && g < f+1) || state[p].is_none()) implies correct(fs, state, b, p, g) by {
                if p != o || g != f {
                    let sp = span_at(fs, p, g);
                    assert(within(sp, a.len()));
                    assert(correct(fs, state, a, p, g));
                    assert forall |at: int| sp.offset <= at < sp.offset+sp.width
                        implies #[trigger] bit(b, at) == bit(a, at) by {
                        assert(covers(span_at(fs, p, g), at));
                        assert(!covers(span_at(fs, o, f), at));
                    }
                    unchanged(b, a, sp.offset as int, sp.width as nat);
                }
            }
            assert forall |at: int| 0 <= at < 64*b.len()
                && (forall |p: int, g: int| #[trigger] is_cell(fs, p, g) ==> !covers(span_at(fs, p, g), at))
                implies #[trigger] bit(b, at) == 0 by {
                assert(!covers(span_at(fs, o, f), at));
                assert(bit(a, at) == 0);
            }
        }
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        vstd::arithmetic::power2::lemma2_to64();
        assert forall |at: int| 0 <= at < 64*words@.len() implies #[trigger] bit(words@, at) == 0 by {
            assert(words@[at/64] == 0);
            vstd::arithmetic::power2::lemma_pow2_pos((at%64) as nat);
            vstd::arithmetic::div_mod::lemma_div_basics_1(pow2((at%64) as nat) as int);
        }
        assert forall |o: int, f: int| #[trigger] is_cell(layout(frames@), o, f)
            implies field(words@, span_at(layout(frames@), o, f)) == 0 by {
            let sp = span_at(layout(frames@), o, f);
            assert(within(sp, words@.len()));
            zeros(words@, sp.offset as int, sp.width as nat);
        }
        assert(progress(layout(frames@), images(objects@), words@, 0, -2));
    }
    let mut out = words;
    let mut at: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            at <= frames.len(), frames.len() == objects.len(),
            out@.len() == words@.len(), layout_ok(layout(frames@), out@.len()),
            progress(layout(frames@), images(objects@), out@, at as int, -2),
            forall |o: int| 0 <= o < at ==> #[trigger] object_typed(layout(frames@), images(objects@), o),
        decreases frames.len() - at,
    ))]
    while at < frames.len() && at < objects.len() {
        let (Some(frame), Some(object)) = (frames.get(at), objects.get(at)) else {
            return Err(at);
        };
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(layout(frames@)[at as int] == frame_view(*frame));
        }
        if let Some(image) = object {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(images(objects@)[at as int] == Some(image_object(*image)));
            }
            if image.claim == 0
                || image.claim > 3
                || image.clock > frame.max_clock
                || image.values.len() != frame.slots.len()
            {
                #[cfg(verus_keep_ghost)]
                proof! {
                    assert(!object_typed(layout(frames@), images(objects@), at as int));
                    assert(!typed(layout(frames@), images(objects@)));
                }
                return Err(at);
            }
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(is_cell(layout(frames@), at as int, -2) && is_cell(layout(frames@), at as int, -1));
                vstd::arithmetic::power2::lemma2_to64();
            }
            let claimed = write_bits(out, frame.claim, image.claim);
            let timed = write_bits(claimed, frame.clock, u64::from(image.clock));
            #[cfg(verus_keep_ghost)]
            proof! {
                advance(layout(frames@), images(objects@), out@, claimed@, at as int, -2);
                advance(layout(frames@), images(objects@), claimed@, timed@, at as int, -1);
            }
            out = timed;
            let mut index: usize = 0;
            #[cfg_attr(verus_keep_ghost, verus_spec(
                invariant
                    index <= frame.slots.len(), frame.slots.len() == image.values.len(),
                    at < frames.len(), at < objects.len(), *frame == frames@[at as int],
                    layout(frames@)[at as int] == frame_view(*frame),
                    objects@[at as int] == Some(*image),
                    1 <= image.claim <= 3, image.clock <= frame.max_clock,
                    out@.len() == words@.len(), layout_ok(layout(frames@), out@.len()),
                    progress(layout(frames@), images(objects@), out@, at as int, index as int),
                    forall |i: int| 0 <= i < index ==>
                        admits(frame.slots@[i].domain, raw_value(#[trigger] image.values@[i])),
                decreases frame.slots.len() - index,
            ))]
            while index < frame.slots.len() {
                let (Some(slot), Some(value)) = (frame.slots.get(index), image.values.get(index))
                else {
                    return Err(at);
                };
                #[cfg(verus_keep_ghost)]
                proof! {
                    assert(layout(frames@)[at as int].slots[index as int] == *slot);
                }
                let Some(code) = encode_value(&slot.domain, *value) else {
                    #[cfg(verus_keep_ghost)]
                    proof! {
                        assert(image_object(*image).fields[index as int] == raw_value(*value));
                        assert(!object_typed(layout(frames@), images(objects@), at as int));
                        assert(!typed(layout(frames@), images(objects@)));
                    }
                    return Err(at);
                };
                #[cfg(verus_keep_ghost)]
                proof! {
                    assert(is_cell(layout(frames@), at as int, index as int));
                    assert(slot_sound(*slot));
                    if let Domain::Enum { values } = &slot.domain {
                        assert(code < values@.len());
                        assert(value_at(slot.domain, code as nat) == Some(Value::Name(values@[code as int]@)));
                    }
                    assert(admits(slot.domain, raw_value(*value)));
                }
                let next = write_bits(out, slot.span, code);
                #[cfg(verus_keep_ghost)]
                proof! {
                    advance(layout(frames@), images(objects@), out@, next@, at as int, index as int);
                }
                out = next;
                index = index.saturating_add(1);
            }
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            let state = images(objects@);
            if let Some(img) = objects@[at as int] {
                assert forall |i: int| 0 <= i < image_object(img).fields.len() implies
                    admits(frame.slots@[i].domain, #[trigger] image_object(img).fields[i]) by {
                    assert(image_object(img).fields[i] == raw_value(img.values@[i]));
                }
            }
            assert(object_typed(layout(frames@), state, at as int));
            assert(progress(layout(frames@), state, out@, at+1, -2));
        }
        at = at.saturating_add(1);
    }
    if frames.len() == objects.len() {
        #[cfg(verus_keep_ghost)]
        proof! {
            let state = images(objects@);
            assert forall |o: int| 0 <= o < state.len() implies #[trigger] object_stored(layout(frames@), out@, state, o) by {
                assert(object_typed(layout(frames@), state, o));
                assert(is_cell(layout(frames@), o, -2) && is_cell(layout(frames@), o, -1));
                if let Some(obj) = state[o] {
                    assert forall |i: int| 0 <= i < obj.fields.len() implies
                        value_at(frames@[o].slots@[i].domain, field(out@, frames@[o].slots@[i].span))
                            == Some(#[trigger] obj.fields[i]) by {
                        assert(is_cell(layout(frames@), o, i));
                        assert(correct(layout(frames@), state, out@, o, i));
                    }
                }
            }
        }
        Ok(out)
    } else {
        Err(at)
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires layout_ok(layout(frames@), words@.len()),
    ensures
        match result {
            Some(objects) => decode(layout(frames@), words@) == Some(images(objects@)),
            None => decode(layout(frames@), words@).is_none(),
        },
))]
pub(crate) fn unpack<'a>(frames: &'a [Frame], words: &[u64]) -> Option<Vec<Option<Image<'a>>>> {
    let mut objects = Vec::with_capacity(frames.len());
    let mut at: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            at <= frames.len(), objects@.len() == at, layout_ok(layout(frames@), words@.len()),
            forall |o: int| 0 <= o < at ==> decode_object(#[trigger] layout(frames@)[o], words@)
                == Some(images(objects@)[o]),
        decreases frames.len() - at,
    ))]
    while at < frames.len() {
        let frame = frames.get(at)?;
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(is_cell(layout(frames@), at as int, -2) && is_cell(layout(frames@), at as int, -1));
            assert(layout(frames@)[at as int] == frame_view(*frame));
            assert(decode(layout(frames@), words@).is_some() ==> decode_object(frame_view(*frame), words@).is_some());
        }
        let claim = read_bits(words, frame.claim);
        if claim == 0 {
            objects.push(None);
        } else {
            let clock = u32::try_from(read_bits(words, frame.clock)).ok()?;
            if claim > 3 || clock > frame.max_clock {
                return None;
            }
            let mut values = Vec::with_capacity(frame.slots.len());
            let mut index: usize = 0;
            #[cfg_attr(verus_keep_ghost, verus_spec(
                invariant
                    index <= frame.slots.len(), index == values@.len(),
                    layout_ok(layout(frames@), words@.len()), at < frames.len(), *frame == frames@[at as int],
                    layout(frames@)[at as int] == frame_view(*frame),
                    0 < claim <= 3, claim == field(words@, frame.claim),
                    clock <= frame.max_clock, clock == field(words@, frame.clock),
                    forall |i: int| 0 <= i < index ==>
                        value_at(frame.slots@[i].domain, field(words@, frame.slots@[i].span))
                            == Some(raw_value(#[trigger] values@[i])),
                decreases frame.slots.len() - index,
            ))]
            while index < frame.slots.len() {
                let slot = frame.slots.get(index)?;
                #[cfg(verus_keep_ghost)]
                proof! {
                    assert(is_cell(layout(frames@), at as int, index as int));
                    assert(layout(frames@)[at as int].slots[index as int] == *slot);
                    if decode(layout(frames@), words@).is_some() {
                        assert(decode_object(layout(frames@)[at as int], words@).is_some());
                        assert(value_at(slot.domain, field(words@, slot.span)).is_some());
                    }
                }
                values.push(decode_value(&slot.domain, read_bits(words, slot.span))?);
                index = index.saturating_add(1);
            }
            #[cfg(verus_keep_ghost)]
            proof! {
                let slots = frame.slots@;
                assert forall |f: int| 0 <= f < slots.len() implies
                    value_at((#[trigger] slots[f]).domain, field(words@, slots[f].span)).is_some() by {
                    assert(value_at(slots[f].domain, field(words@, slots[f].span)) == Some(raw_value(values@[f])));
                }
                let img = Image { claim, clock, values };
                assert(image_object(img).fields =~= Seq::new(slots.len(), |f: int|
                    value_at(slots[f].domain, field(words@, slots[f].span)).unwrap()));
                assert(decode_object(frame_view(*frame), words@) == Some(Some(image_object(img))));
            }
            objects.push(Some(Image {
                claim,
                clock,
                values,
            }));
        }
        at = at.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(decode(layout(frames@), words@).is_some());
        assert(decode(layout(frames@), words@).unwrap() =~= images(objects@));
    }
    Some(objects)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures result == (left@ == right@)))]
fn same_words(left: &[u64], right: &[u64]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut index: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= left.len(),
            left.len() == right.len(),
            forall |i: int| 0 <= i && i < index as int ==> left@[i] == right@[i],
        decreases left.len() - index,
    ))]
    while index < left.len() {
        let (Some(a), Some(b)) = (left.get(index), right.get(index)) else {
            return false;
        };
        if *a != *b {
            return false;
        }
        index = index.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(left@ =~= right@);
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires stored@ == words@ ==> stored_hash == hash,
    ensures result == (stored@ == words@),
))]
pub(crate) fn same_state(stored_hash: u64, hash: u64, stored: &[u64], words: &[u64]) -> bool {
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(stored_hash != hash ==> stored@ != words@);
    }
    if stored_hash != hash {
        return false;
    }
    same_words(stored, words)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result.is_some() == (held < limit),
    result matches Some(slot) ==> slot == held,
    forall |seen: Seq<Seq<u64>>, found: Seq<Seq<u64>>|
        seen.len() == held && found.len() > 0 && !seen.contains(found[0]) ==>
        #[trigger] absorb(seen, found, limit as nat) == match result {
            Some(_) => absorb(seen.push(found[0]), found.drop_first(), limit as nat),
            None => None,
        },
))]
pub(crate) const fn reserve_state(held: usize, limit: usize) -> Option<usize> {
    if held >= limit { None } else { Some(held) }
}
