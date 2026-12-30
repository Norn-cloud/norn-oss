#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct LogicalLink {
    pub(crate) from_obj: usize,
    pub(crate) link_type: usize,
    pub(crate) to_obj: usize,
    pub(crate) flags: u8,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct CompactLink {
    pub(crate) from_obj: u32,
    pub(crate) link_type: u32,
    pub(crate) to_obj: u32,
    pub(crate) flags: u8,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct LogicalFactMeta {
    pub(crate) obj_id: usize,
    pub(crate) type_id: usize,
    pub(crate) prop_id: usize,
    pub(crate) rev: u64,
    pub(crate) marking_set_id: usize,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct CompactFactMeta {
    pub(crate) obj_id: u32,
    pub(crate) type_id: u32,
    pub(crate) prop_id: u32,
    pub(crate) rev: u64,
    pub(crate) marking_set_id: u32,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, PartialEq, Eq, Default))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct DictTable {
    pub(crate) entries: Vec<usize>,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn dict_bijective(entries: Seq<usize>) -> bool {
        entries.len() <= u32::MAX as int
            && forall |i: int, j: int|
                0 <= i < entries.len() && 0 <= j < entries.len()
                && #[trigger] entries[i] == #[trigger] entries[j]
                ==> i == j
    }

    pub(crate) closed spec fn extends_dict(earlier: Seq<usize>, later: Seq<usize>) -> bool {
        earlier.len() <= later.len()
            && forall |i: int| 0 <= i < earlier.len() ==> #[trigger] later[i] == earlier[i]
    }

    pub(crate) closed spec fn dict_lookup_spec(entries: Seq<usize>, id: u32) -> Option<usize> {
        if (id as int) < entries.len() {
            Some(entries[id as int])
        } else {
            None
        }
    }

    pub(crate) closed spec fn dict_contains_sym(entries: Seq<usize>, sym: usize) -> bool {
        exists |i: int| 0 <= i < entries.len() && #[trigger] entries[i] == sym
    }

    pub(crate) closed spec fn dict_id_of_spec(entries: Seq<usize>, sym: usize, id: u32) -> bool {
        (id as int) < entries.len() && entries[id as int] == sym
    }

    pub(crate) closed spec fn decode_link_spec(
        entries: Seq<usize>,
        compact: CompactLink,
    ) -> Option<LogicalLink> {
        match (
            dict_lookup_spec(entries, compact.from_obj),
            dict_lookup_spec(entries, compact.link_type),
            dict_lookup_spec(entries, compact.to_obj),
        ) {
            (Some(from_obj), Some(link_type), Some(to_obj)) => Some(LogicalLink {
                from_obj,
                link_type,
                to_obj,
                flags: compact.flags,
            }),
            _ => None,
        }
    }

    pub(crate) closed spec fn decode_fact_spec(
        entries: Seq<usize>,
        compact: CompactFactMeta,
    ) -> Option<LogicalFactMeta> {
        match (
            dict_lookup_spec(entries, compact.obj_id),
            dict_lookup_spec(entries, compact.type_id),
            dict_lookup_spec(entries, compact.prop_id),
            dict_lookup_spec(entries, compact.marking_set_id),
        ) {
            (Some(obj_id), Some(type_id), Some(prop_id), Some(marking_set_id)) => {
                Some(LogicalFactMeta {
                    obj_id,
                    type_id,
                    prop_id,
                    rev: compact.rev,
                    marking_set_id,
                })
            }
            _ => None,
        }
    }

    pub(crate) closed spec fn link_batch_represents(
        entries: Seq<usize>,
        encoded: Seq<CompactLink>,
        logical: Seq<LogicalLink>,
    ) -> bool {
        encoded.len() == logical.len()
            && forall |i: int| 0 <= i < logical.len()
                ==> decode_link_spec(entries, #[trigger] encoded[i]) == Some(logical[i])
    }

    pub(crate) closed spec fn fact_batch_represents(
        entries: Seq<usize>,
        encoded: Seq<CompactFactMeta>,
        logical: Seq<LogicalFactMeta>,
    ) -> bool {
        encoded.len() == logical.len()
            && forall |i: int| 0 <= i < logical.len()
                ==> decode_fact_spec(entries, #[trigger] encoded[i]) == Some(logical[i])
    }

    pub(crate) proof fn lemma_dict_bijection_iff(entries: Seq<usize>, id1: u32, id2: u32)
        requires
            dict_bijective(entries),
            (id1 as int) < entries.len(),
            (id2 as int) < entries.len(),
        ensures
            (id1 == id2) <==> (dict_lookup_spec(entries, id1) == dict_lookup_spec(entries, id2)),
            (id1 == id2) <==> (entries[id1 as int] == entries[id2 as int]),
    {
        if entries[id1 as int] == entries[id2 as int] {
            assert(id1 as int == id2 as int);
        }
    }

    pub(crate) proof fn lemma_extends_dict_transitive(
        d1: Seq<usize>,
        d2: Seq<usize>,
        d3: Seq<usize>,
    )
        requires
            extends_dict(d1, d2),
            extends_dict(d2, d3),
        ensures
            extends_dict(d1, d3),
    {
        assert forall |i: int| 0 <= i < d1.len() implies #[trigger] d3[i] == d1[i] by {
            assert(d3[i] == d2[i]);
            assert(d2[i] == d1[i]);
        }
    }

    pub(crate) proof fn lemma_extends_dict_preserves_lookup_and_decode(
        earlier: Seq<usize>,
        later: Seq<usize>,
        id: u32,
        link: CompactLink,
        fact: CompactFactMeta,
    )
        requires
            extends_dict(earlier, later),
        ensures
            (id as int) < earlier.len()
                ==> dict_lookup_spec(later, id) == dict_lookup_spec(earlier, id),
            decode_link_spec(earlier, link).is_some()
                ==> decode_link_spec(later, link) == decode_link_spec(earlier, link),
            decode_fact_spec(earlier, fact).is_some()
                ==> decode_fact_spec(later, fact) == decode_fact_spec(earlier, fact),
    {
        if (id as int) < earlier.len() {
            assert(later[id as int] == earlier[id as int]);
        }
        if decode_link_spec(earlier, link).is_some() {
            assert(later[link.from_obj as int] == earlier[link.from_obj as int]);
            assert(later[link.link_type as int] == earlier[link.link_type as int]);
            assert(later[link.to_obj as int] == earlier[link.to_obj as int]);
        }
        if decode_fact_spec(earlier, fact).is_some() {
            assert(later[fact.obj_id as int] == earlier[fact.obj_id as int]);
            assert(later[fact.type_id as int] == earlier[fact.type_id as int]);
            assert(later[fact.prop_id as int] == earlier[fact.prop_id as int]);
            assert(later[fact.marking_set_id as int] == earlier[fact.marking_set_id as int]);
        }
    }

    pub(crate) proof fn lemma_decode_link_injective(
        entries: Seq<usize>,
        a: CompactLink,
        b: CompactLink,
        la: LogicalLink,
        lb: LogicalLink,
    )
        requires
            dict_bijective(entries),
            decode_link_spec(entries, a) == Some(la),
            decode_link_spec(entries, b) == Some(lb),
        ensures
            (a == b) <==> (la == lb),
    {
        if la == lb {
            assert(entries[a.from_obj as int] == entries[b.from_obj as int]);
            assert(entries[a.link_type as int] == entries[b.link_type as int]);
            assert(entries[a.to_obj as int] == entries[b.to_obj as int]);
            assert(a.from_obj == b.from_obj);
            assert(a.link_type == b.link_type);
            assert(a.to_obj == b.to_obj);
            assert(a.flags == b.flags);
        }
    }

    pub(crate) proof fn lemma_decode_fact_injective(
        entries: Seq<usize>,
        a: CompactFactMeta,
        b: CompactFactMeta,
        fa: LogicalFactMeta,
        fb: LogicalFactMeta,
    )
        requires
            dict_bijective(entries),
            decode_fact_spec(entries, a) == Some(fa),
            decode_fact_spec(entries, b) == Some(fb),
        ensures
            (a == b) <==> (fa == fb),
    {
        if fa == fb {
            assert(entries[a.obj_id as int] == entries[b.obj_id as int]);
            assert(entries[a.type_id as int] == entries[b.type_id as int]);
            assert(entries[a.prop_id as int] == entries[b.prop_id as int]);
            assert(entries[a.marking_set_id as int] == entries[b.marking_set_id as int]);
            assert(a.obj_id == b.obj_id);
            assert(a.type_id == b.type_id);
            assert(a.prop_id == b.prop_id);
            assert(a.rev == b.rev);
            assert(a.marking_set_id == b.marking_set_id);
        }
    }

    pub(crate) proof fn lemma_oob_link_fails_closed(entries: Seq<usize>, compact: CompactLink)
        requires
            (compact.from_obj as int) >= entries.len()
                || (compact.link_type as int) >= entries.len()
                || (compact.to_obj as int) >= entries.len(),
        ensures
            decode_link_spec(entries, compact).is_none(),
    {}

    pub(crate) proof fn lemma_oob_fact_fails_closed(entries: Seq<usize>, compact: CompactFactMeta)
        requires
            (compact.obj_id as int) >= entries.len()
                || (compact.type_id as int) >= entries.len()
                || (compact.prop_id as int) >= entries.len()
                || (compact.marking_set_id as int) >= entries.len(),
        ensures
            decode_fact_spec(entries, compact).is_none(),
    {}

    pub(crate) proof fn lemma_batch_extension_preserves_semantics(
        earlier: Seq<usize>,
        later: Seq<usize>,
        enc_links: Seq<CompactLink>,
        log_links: Seq<LogicalLink>,
        enc_facts: Seq<CompactFactMeta>,
        log_facts: Seq<LogicalFactMeta>,
    )
        requires
            extends_dict(earlier, later),
        ensures
            link_batch_represents(earlier, enc_links, log_links)
                ==> link_batch_represents(later, enc_links, log_links),
            fact_batch_represents(earlier, enc_facts, log_facts)
                ==> fact_batch_represents(later, enc_facts, log_facts),
    {
        if link_batch_represents(earlier, enc_links, log_links) {
            assert forall |i: int| 0 <= i < log_links.len() implies
                decode_link_spec(later, #[trigger] enc_links[i]) == Some(log_links[i])
            by {
                let c = enc_links[i];
                assert(decode_link_spec(earlier, c) == Some(log_links[i]));
                assert(later[c.from_obj as int] == earlier[c.from_obj as int]);
                assert(later[c.link_type as int] == earlier[c.link_type as int]);
                assert(later[c.to_obj as int] == earlier[c.to_obj as int]);
            }
        }
        if fact_batch_represents(earlier, enc_facts, log_facts) {
            assert forall |i: int| 0 <= i < log_facts.len() implies
                decode_fact_spec(later, #[trigger] enc_facts[i]) == Some(log_facts[i])
            by {
                let f = enc_facts[i];
                assert(decode_fact_spec(earlier, f) == Some(log_facts[i]));
                assert(later[f.obj_id as int] == earlier[f.obj_id as int]);
                assert(later[f.type_id as int] == earlier[f.type_id as int]);
                assert(later[f.prop_id as int] == earlier[f.prop_id as int]);
                assert(later[f.marking_set_id as int] == earlier[f.marking_set_id as int]);
            }
        }
    }

    pub(crate) proof fn lemma_link_batch_roundtrip_and_uniqueness(
        entries: Seq<usize>,
        enc_a: Seq<CompactLink>,
        enc_b: Seq<CompactLink>,
        log_a: Seq<LogicalLink>,
        log_b: Seq<LogicalLink>,
    )
        requires
            dict_bijective(entries),
            link_batch_represents(entries, enc_a, log_a),
            link_batch_represents(entries, enc_b, log_b),
        ensures
            enc_a =~= enc_b ==> log_a =~= log_b,
            log_a =~= log_b ==> enc_a =~= enc_b,
    {
        if enc_a =~= enc_b {
            assert forall |i: int| 0 <= i < log_a.len() implies #[trigger] log_a[i] == log_b[i] by {
                assert(decode_link_spec(entries, enc_a[i]) == Some(log_a[i]));
                assert(decode_link_spec(entries, enc_b[i]) == Some(log_b[i]));
            }
        }
        if log_a =~= log_b {
            assert forall |i: int| 0 <= i < enc_a.len() implies #[trigger] enc_a[i] == enc_b[i] by {
                lemma_decode_link_injective(entries, enc_a[i], enc_b[i], log_a[i], log_b[i]);
            }
        }
    }

    pub(crate) proof fn lemma_fact_batch_roundtrip_and_uniqueness(
        entries: Seq<usize>,
        enc_a: Seq<CompactFactMeta>,
        enc_b: Seq<CompactFactMeta>,
        log_a: Seq<LogicalFactMeta>,
        log_b: Seq<LogicalFactMeta>,
    )
        requires
            dict_bijective(entries),
            fact_batch_represents(entries, enc_a, log_a),
            fact_batch_represents(entries, enc_b, log_b),
        ensures
            enc_a =~= enc_b ==> log_a =~= log_b,
            log_a =~= log_b ==> enc_a =~= enc_b,
    {
        if enc_a =~= enc_b {
            assert forall |i: int| 0 <= i < log_a.len() implies #[trigger] log_a[i] == log_b[i] by {
                assert(decode_fact_spec(entries, enc_a[i]) == Some(log_a[i]));
                assert(decode_fact_spec(entries, enc_b[i]) == Some(log_b[i]));
            }
        }
        if log_a =~= log_b {
            assert forall |i: int| 0 <= i < enc_a.len() implies #[trigger] enc_a[i] == enc_b[i] by {
                lemma_decode_fact_injective(entries, enc_a[i], enc_b[i], log_a[i], log_b[i]);
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl DictTable {
    #[must_use]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result.entries@.len() == 0,
        dict_bijective(result.entries@),
    ))]
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    #[must_use]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result as int == self.entries@.len(),
    ))]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result == (self.entries@.len() == 0),
    ))]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result == dict_lookup_spec(self.entries@, id),
    ))]
    pub(crate) fn lookup(&self, id: u32) -> Option<usize> {
        #[cfg(verus_keep_ghost)]
        proof! {
            if id as int > usize::MAX as int {
                assert(self.entries@.len() <= usize::MAX as int);
            }
        }
        let index = usize::try_from(id).ok()?;
        Some(*self.entries.get(index)?)
    }

    #[must_use]
    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires
            dict_bijective(self.entries@),
        ensures
            result matches Some(id) ==> dict_id_of_spec(self.entries@, sym, id),
            result.is_some() <==> dict_contains_sym(self.entries@, sym),
    ))]
    pub(crate) fn find_id(&self, sym: usize) -> Option<u32> {
        let mut index: usize = 0_usize;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                dict_bijective(self.entries@),
                index <= self.entries@.len(),
                forall |i: int| 0 <= i < index as int ==> #[trigger] self.entries@[i] != sym,
            decreases self.entries.len() - index,
        ))]
        while index < self.entries.len() {
            let entry = self.entries.get(index)?;
            if *entry == sym {
                let id = u32::try_from(index).ok()?;
                #[cfg(verus_keep_ghost)]
                proof! {
                    assert(self.entries@[index as int] == sym);
                    assert(dict_contains_sym(self.entries@, sym));
                }
                return Some(id);
            }
            index = index.saturating_add(1_usize);
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            if dict_contains_sym(self.entries@, sym) {
                let witness = choose |i: int| 0 <= i < self.entries@.len()
                    && self.entries@[i] == sym;
                assert(witness < index as int);
                assert(self.entries@[witness] != sym);
            }
        }
        None
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires
            dict_bijective(old(self).entries@),
        ensures
            dict_bijective(final(self).entries@),
            extends_dict(old(self).entries@, final(self).entries@),
            final(self).entries@.len() <= old(self).entries@.len() + 1,
            result.is_none() <==> (!dict_contains_sym(old(self).entries@, sym)
                && old(self).entries@.len() == u32::MAX as int),
            match result {
                Some(id) => dict_id_of_spec(final(self).entries@, sym, id)
                    && (dict_contains_sym(old(self).entries@, sym)
                        ==> final(self).entries@ == old(self).entries@),
                None => final(self).entries@ == old(self).entries@,
            },
    ))]
    pub(crate) fn intern(&mut self, sym: usize) -> Option<u32> {
        if let Some(existing) = self.find_id(sym) {
            return Some(existing);
        }
        let next_id = u32::try_from(self.entries.len()).ok()?;
        if next_id == u32::MAX {
            return None;
        }
        self.entries.push(sym);
        #[cfg(verus_keep_ghost)]
        proof! {
            let old_len: int = old(self).entries@.len() as int;
            assert(self.entries@.len() == old_len + 1);
            assert(self.entries@[old_len] == sym);
            assert forall |i: int, j: int|
                0 <= i < self.entries@.len() && 0 <= j < self.entries@.len()
                && #[trigger] self.entries@[i] == #[trigger] self.entries@[j]
                implies i == j
            by {
                if i < old_len && j < old_len {
                    assert(old(self).entries@[i] == old(self).entries@[j]);
                } else if i == old_len && j < old_len {
                    assert(old(self).entries@[j] == sym);
                    assert(dict_contains_sym(old(self).entries@, sym));
                } else if j == old_len && i < old_len {
                    assert(old(self).entries@[i] == sym);
                    assert(dict_contains_sym(old(self).entries@, sym));
                }
            }
        }
        Some(next_id)
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        dict_bijective(old(dict).entries@),
    ensures
        dict_bijective(final(dict).entries@),
        extends_dict(old(dict).entries@, final(dict).entries@),
        final(dict).entries@.len() <= old(dict).entries@.len() + 3,
        result matches Some(compact) ==> decode_link_spec(final(dict).entries@, compact) == Some(link),
        result.is_none() ==> final(dict).entries@.len() == u32::MAX as int,
        old(dict).entries@.len() + 3 <= u32::MAX as int ==> result.is_some(),
))]
pub(crate) fn encode_link(dict: &mut DictTable, link: LogicalLink) -> Option<CompactLink> {
    let from_obj = dict.intern(link.from_obj)?;
    let link_type = dict.intern(link.link_type)?;
    let to_obj = dict.intern(link.to_obj)?;
    let compact = CompactLink {
        from_obj,
        link_type,
        to_obj,
        flags: link.flags,
    };
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(dict_lookup_spec(dict.entries@, from_obj) == Some(link.from_obj));
        assert(dict_lookup_spec(dict.entries@, link_type) == Some(link.link_type));
        assert(dict_lookup_spec(dict.entries@, to_obj) == Some(link.to_obj));
    }
    Some(compact)
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == decode_link_spec(dict.entries@, compact),
))]
pub(crate) fn decode_link(dict: &DictTable, compact: CompactLink) -> Option<LogicalLink> {
    let from_obj = dict.lookup(compact.from_obj)?;
    let link_type = dict.lookup(compact.link_type)?;
    let to_obj = dict.lookup(compact.to_obj)?;
    Some(LogicalLink {
        from_obj,
        link_type,
        to_obj,
        flags: compact.flags,
    })
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        dict_bijective(old(dict).entries@),
    ensures
        dict_bijective(final(dict).entries@),
        extends_dict(old(dict).entries@, final(dict).entries@),
        final(dict).entries@.len() <= old(dict).entries@.len() + 4,
        result matches Some(compact) ==> decode_fact_spec(final(dict).entries@, compact) == Some(fact),
        result.is_none() ==> final(dict).entries@.len() == u32::MAX as int,
        old(dict).entries@.len() + 4 <= u32::MAX as int ==> result.is_some(),
))]
pub(crate) fn encode_fact_meta(
    dict: &mut DictTable,
    fact: LogicalFactMeta,
) -> Option<CompactFactMeta> {
    let obj_id = dict.intern(fact.obj_id)?;
    let type_id = dict.intern(fact.type_id)?;
    let prop_id = dict.intern(fact.prop_id)?;
    let marking_set_id = dict.intern(fact.marking_set_id)?;
    let compact = CompactFactMeta {
        obj_id,
        type_id,
        prop_id,
        rev: fact.rev,
        marking_set_id,
    };
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(dict_lookup_spec(dict.entries@, obj_id) == Some(fact.obj_id));
        assert(dict_lookup_spec(dict.entries@, type_id) == Some(fact.type_id));
        assert(dict_lookup_spec(dict.entries@, prop_id) == Some(fact.prop_id));
        assert(dict_lookup_spec(dict.entries@, marking_set_id) == Some(fact.marking_set_id));
    }
    Some(compact)
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == decode_fact_spec(dict.entries@, compact),
))]
pub(crate) fn decode_fact_meta(
    dict: &DictTable,
    compact: CompactFactMeta,
) -> Option<LogicalFactMeta> {
    let obj_id = dict.lookup(compact.obj_id)?;
    let type_id = dict.lookup(compact.type_id)?;
    let prop_id = dict.lookup(compact.prop_id)?;
    let marking_set_id = dict.lookup(compact.marking_set_id)?;
    Some(LogicalFactMeta {
        obj_id,
        type_id,
        prop_id,
        rev: compact.rev,
        marking_set_id,
    })
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        dict_bijective(old(dict).entries@),
    ensures
        dict_bijective(final(dict).entries@),
        extends_dict(old(dict).entries@, final(dict).entries@),
        final(dict).entries@.len() <= old(dict).entries@.len() + 3 * links@.len(),
        result matches Some(encoded) ==> link_batch_represents(final(dict).entries@, encoded@, links@),
        result.is_none() ==> final(dict).entries@.len() == u32::MAX as int,
        old(dict).entries@.len() + 3 * links@.len() <= u32::MAX as int ==> result.is_some(),
))]
pub(crate) fn encode_link_batch(
    dict: &mut DictTable,
    links: &[LogicalLink],
) -> Option<Vec<CompactLink>> {
    let mut encoded = Vec::with_capacity(links.len());
    let mut index: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            dict_bijective(old(dict).entries@),
            dict_bijective(dict.entries@),
            extends_dict(old(dict).entries@, dict.entries@),
            dict.entries@.len() <= old(dict).entries@.len() + 3 * (index as int),
            index <= links@.len(),
            encoded@.len() == index as int,
            forall |i: int| 0 <= i < index as int
                ==> decode_link_spec(dict.entries@, #[trigger] encoded@[i]) == Some(links@[i]),
        decreases links.len() - index,
    ))]
    while index < links.len() {
        let link = links.get(index)?;
        let compact = encode_link(dict, *link)?;
        encoded.push(compact);
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall |i: int| 0 <= i < index as int implies
                decode_link_spec(dict.entries@, #[trigger] encoded@[i]) == Some(links@[i])
            by {
                let item = encoded@[i];
                assert(dict_lookup_spec(dict.entries@, item.from_obj) == Some(links@[i].from_obj));
                assert(dict_lookup_spec(dict.entries@, item.link_type) == Some(links@[i].link_type));
                assert(dict_lookup_spec(dict.entries@, item.to_obj) == Some(links@[i].to_obj));
            }
            assert(encoded@[index as int] == compact);
        }
        index = index.saturating_add(1_usize);
    }
    Some(encoded)
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result matches Some(decoded) ==> link_batch_represents(dict.entries@, encoded@, decoded@),
    result.is_none() <==> exists |i: int| 0 <= i < encoded@.len()
        && decode_link_spec(dict.entries@, #[trigger] encoded@[i]).is_none(),
))]
pub(crate) fn decode_link_batch(
    dict: &DictTable,
    encoded: &[CompactLink],
) -> Option<Vec<LogicalLink>> {
    let mut decoded = Vec::with_capacity(encoded.len());
    let mut index: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= encoded@.len(),
            decoded@.len() == index as int,
            forall |i: int| 0 <= i < index as int
                ==> decode_link_spec(dict.entries@, #[trigger] encoded@[i]) == Some(decoded@[i]),
        decreases encoded.len() - index,
    ))]
    while index < encoded.len() {
        let compact = encoded.get(index)?;
        let Some(link) = decode_link(dict, *compact) else {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(decode_link_spec(dict.entries@, encoded@[index as int]).is_none());
            }
            return None;
        };
        decoded.push(link);
        index = index.saturating_add(1_usize);
    }
    Some(decoded)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        dict_bijective(old(dict).entries@),
    ensures
        dict_bijective(final(dict).entries@),
        extends_dict(old(dict).entries@, final(dict).entries@),
        final(dict).entries@.len() <= old(dict).entries@.len() + 4 * facts@.len(),
        result matches Some(encoded) ==> fact_batch_represents(final(dict).entries@, encoded@, facts@),
        result.is_none() ==> final(dict).entries@.len() == u32::MAX as int,
        old(dict).entries@.len() + 4 * facts@.len() <= u32::MAX as int ==> result.is_some(),
))]
pub(crate) fn encode_fact_batch(
    dict: &mut DictTable,
    facts: &[LogicalFactMeta],
) -> Option<Vec<CompactFactMeta>> {
    let mut encoded = Vec::with_capacity(facts.len());
    let mut index: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            dict_bijective(old(dict).entries@),
            dict_bijective(dict.entries@),
            extends_dict(old(dict).entries@, dict.entries@),
            dict.entries@.len() <= old(dict).entries@.len() + 4 * (index as int),
            index <= facts@.len(),
            encoded@.len() == index as int,
            forall |i: int| 0 <= i < index as int
                ==> decode_fact_spec(dict.entries@, #[trigger] encoded@[i]) == Some(facts@[i]),
        decreases facts.len() - index,
    ))]
    while index < facts.len() {
        let fact = facts.get(index)?;
        let compact = encode_fact_meta(dict, *fact)?;
        encoded.push(compact);
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall |i: int| 0 <= i < index as int implies
                decode_fact_spec(dict.entries@, #[trigger] encoded@[i]) == Some(facts@[i])
            by {
                let item = encoded@[i];
                assert(dict_lookup_spec(dict.entries@, item.obj_id) == Some(facts@[i].obj_id));
                assert(dict_lookup_spec(dict.entries@, item.type_id) == Some(facts@[i].type_id));
                assert(dict_lookup_spec(dict.entries@, item.prop_id) == Some(facts@[i].prop_id));
                assert(
                    dict_lookup_spec(dict.entries@, item.marking_set_id)
                        == Some(facts@[i].marking_set_id)
                );
            }
            assert(encoded@[index as int] == compact);
        }
        index = index.saturating_add(1_usize);
    }
    Some(encoded)
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result matches Some(decoded) ==> fact_batch_represents(dict.entries@, encoded@, decoded@),
    result.is_none() <==> exists |i: int| 0 <= i < encoded@.len()
        && decode_fact_spec(dict.entries@, #[trigger] encoded@[i]).is_none(),
))]
pub(crate) fn decode_fact_batch(
    dict: &DictTable,
    encoded: &[CompactFactMeta],
) -> Option<Vec<LogicalFactMeta>> {
    let mut decoded = Vec::with_capacity(encoded.len());
    let mut index: usize = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= encoded@.len(),
            decoded@.len() == index as int,
            forall |i: int| 0 <= i < index as int
                ==> decode_fact_spec(dict.entries@, #[trigger] encoded@[i]) == Some(decoded@[i]),
        decreases encoded.len() - index,
    ))]
    while index < encoded.len() {
        let compact = encoded.get(index)?;
        let Some(fact) = decode_fact_meta(dict, *compact) else {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(decode_fact_spec(dict.entries@, encoded@[index as int]).is_none());
            }
            return None;
        };
        decoded.push(fact);
        index = index.saturating_add(1_usize);
    }
    Some(decoded)
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result,
))]
pub(crate) fn witness_compact_roundtrip_succeeds() -> bool {
    let mut dict = DictTable::new();
    let link = LogicalLink {
        from_obj: 10_usize,
        link_type: 20_usize,
        to_obj: 30_usize,
        flags: 1_u8,
    };
    let fact = LogicalFactMeta {
        obj_id: 10_usize,
        type_id: 40_usize,
        prop_id: 50_usize,
        rev: 7_u64,
        marking_set_id: 60_usize,
    };
    let Some(encoded_link) = encode_link(&mut dict, link) else {
        return false;
    };
    let Some(decoded_link) = decode_link(&dict, encoded_link) else {
        return false;
    };
    let Some(encoded_fact) = encode_fact_meta(&mut dict, fact) else {
        return false;
    };
    let Some(decoded_fact) = decode_fact_meta(&dict, encoded_fact) else {
        return false;
    };
    let oob = CompactLink {
        from_obj: u32::MAX,
        link_type: 0_u32,
        to_obj: 0_u32,
        flags: 0_u8,
    };
    decoded_link.from_obj == link.from_obj
        && decoded_link.link_type == link.link_type
        && decoded_link.to_obj == link.to_obj
        && decoded_link.flags == link.flags
        && decoded_fact.obj_id == fact.obj_id
        && decoded_fact.type_id == fact.type_id
        && decoded_fact.prop_id == fact.prop_id
        && decoded_fact.rev == fact.rev
        && decoded_fact.marking_set_id == fact.marking_set_id
        && decode_link(&dict, oob).is_none()
}
