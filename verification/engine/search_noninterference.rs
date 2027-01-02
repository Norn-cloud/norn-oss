#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[path = "../../crates/norn-cell/src/search/revision_core.rs"]
mod revision_core;
#[path = "../../crates/norn-cell/src/search/visibility_core.rs"]
mod visibility_core;

use revision_core::{LiveDocRef, live, newer, winner};
use visibility_core::{
    Access, DocumentBinding, better_spelling, nearer_meaning, permitted_binding, scan_settled,
};
use vstd::prelude::*;

verus! {
    pub(crate) struct Doc {
        pub(crate) key: nat,
        pub(crate) at: LiveDocRef,
        pub(crate) fields: Seq<(nat, Seq<nat>)>,
    }

    pub(crate) struct World {
        pub(crate) docs: Seq<Doc>,
        pub(crate) tombstones: spec_fn(nat) -> Option<u64>,
        pub(crate) bindings: spec_fn(nat) -> Option<DocumentBinding>,
        pub(crate) bounds: spec_fn(nat) -> int,
    }

    pub(crate) struct Caller {
        pub(crate) reads: spec_fn(nat) -> bool,
        pub(crate) fields: spec_fn(nat) -> Option<spec_fn(nat) -> bool>,
    }

    pub(crate) struct Row {
        pub(crate) key: nat,
        pub(crate) version: u64,
        pub(crate) text: Seq<nat>,
    }

    pub(crate) type Weight = spec_fn(Seq<Row>, Row) -> int;

    pub(crate) struct Query {
        pub(crate) terms: Seq<nat>,
        pub(crate) filter: Option<(nat, spec_fn(Seq<nat>) -> bool)>,
        pub(crate) fieldwise: bool,
        pub(crate) top_k: nat,
        pub(crate) weigh: Weight,
    }

    pub(crate) struct Hit {
        pub(crate) key: nat,
        pub(crate) score: int,
        pub(crate) version: u64,
    }

    pub(crate) struct Response {
        pub(crate) hits: Seq<Hit>,
        pub(crate) total: nat,
    }

    pub(crate) struct View {
        pub(crate) version: u64,
        pub(crate) fields: Seq<(nat, Seq<nat>)>,
    }

    spec fn permits(caller: Caller, key: nat, field: nat) -> bool {
        match (caller.fields)(key) {
            Some(shown) => shown(field),
            None => true,
        }
    }

    spec fn location(at: LiveDocRef) -> DocumentBinding {
        DocumentBinding { segment_idx: at.segment_idx, doc_id: at.doc_id, version: at.version }
    }

    spec fn current(world: World, key: nat, doc: Doc) -> bool {
        &&& world.docs.contains(doc) && doc.key == key
        &&& live(doc.at, (world.tombstones)(key))
        &&& forall |i: int| 0 <= i < world.docs.len() && (#[trigger] world.docs[i]).key == key
            && live(world.docs[i].at, (world.tombstones)(key)) ==> !newer(world.docs[i].at, doc.at)
        &&& (world.bindings)(key) == Some(location(doc.at))
    }

    spec fn shown(caller: Caller, key: nat, fields: Seq<(nat, Seq<nat>)>) -> Seq<(nat, Seq<nat>)> {
        fields.filter(|field: (nat, Seq<nat>)| permits(caller, key, field.0))
    }

    spec fn seen(world: World, caller: Caller, key: nat) -> Option<View> {
        if (caller.reads)(key) && exists |doc: Doc| #[trigger] current(world, key, doc) {
            let doc = choose |doc: Doc| #[trigger] current(world, key, doc);
            Some(View { version: doc.at.version, fields: shown(caller, key, doc.fields) })
        } else {
            None
        }
    }

    spec fn agree(left: World, right: World, caller: Caller) -> bool {
        forall |key: nat| #[trigger] seen(left, caller, key) == seen(right, caller, key)
    }

    spec fn distinct_places(world: World) -> bool {
        forall |i: int, j: int| 0 <= i < j < world.docs.len()
            && (#[trigger] world.docs[i]).key == (#[trigger] world.docs[j]).key
            ==> world.docs[i].at != world.docs[j].at
    }

    spec fn covers(world: World, keys: Seq<nat>) -> bool {
        keys.no_duplicates()
            && forall |i: int| 0 <= i < world.docs.len() ==> keys.contains((#[trigger] world.docs[i]).key)
    }

    spec fn words(fields: Seq<(nat, Seq<nat>)>) -> Seq<nat>
        decreases fields.len(),
    {
        if fields.len() == 0 {
            Seq::empty()
        } else {
            words(fields.drop_last()) + fields.last().1
        }
    }

    spec fn field_named(name: nat) -> spec_fn((nat, Seq<nat>)) -> bool {
        |field: (nat, Seq<nat>)| field.0 == name
    }

    spec fn column(fields: Seq<(nat, Seq<nat>)>, name: nat) -> Seq<nat> {
        words(fields.filter(field_named(name)))
    }

    spec fn selected(query: Query, fields: Seq<(nat, Seq<nat>)>) -> bool {
        match query.filter {
            Some((name, holds)) => holds(column(fields, name)),
            None => true,
        }
    }

    spec fn filter_shown(caller: Caller, query: Query, key: nat) -> bool {
        match query.filter {
            Some((name, _)) => permits(caller, key, name),
            None => true,
        }
    }

    spec fn access(caller: Caller, key: nat) -> Access {
        if !(caller.reads)(key) {
            Access::Denied
        } else if (caller.fields)(key).is_some() {
            Access::Limited
        } else {
            Access::Full
        }
    }

    spec fn history(world: World, key: nat) -> Seq<LiveDocRef> {
        world.docs.filter(|doc: Doc| doc.key == key).map_values(|doc: Doc| doc.at)
    }

    spec fn stored(world: World, key: nat, at: LiveDocRef) -> Doc {
        choose |doc: Doc| #[trigger] world.docs.contains(doc) && doc.key == key && doc.at == at
    }

    spec fn engine_row(world: World, caller: Caller, query: Query, key: nat) -> Option<Row>
    {
        match winner(history(world, key), (world.tombstones)(key)) {
            Some(at) => {
                let doc = stored(world, key, at);
                if permitted_binding(
                    access(caller, key), filter_shown(caller, query, key), query.fieldwise,
                    (world.bindings)(key), location(at),
                ) && selected(query, doc.fields) {
                    Some(Row {
                        key,
                        version: at.version,
                        text: words(if query.fieldwise { shown(caller, key, doc.fields) } else { doc.fields }),
                    })
                } else {
                    None
                }
            },
            None => None,
        }
    }

    spec fn visible_row(world: World, caller: Caller, query: Query, key: nat) -> Option<Row> {
        match seen(world, caller, key) {
            Some(view) => if (query.fieldwise || (caller.fields)(key).is_none())
                && filter_shown(caller, query, key) && selected(query, view.fields)
            {
                Some(Row { key, version: view.version, text: words(view.fields) })
            } else {
                None
            },
            None => None,
        }
    }

    spec fn collect(rows: spec_fn(nat) -> Option<Row>, keys: Seq<nat>) -> Seq<Row>
        decreases keys.len(),
    {
        if keys.len() == 0 {
            Seq::empty()
        } else {
            match rows(keys.last()) {
                Some(row) => collect(rows, keys.drop_last()).push(row),
                None => collect(rows, keys.drop_last()),
            }
        }
    }

    spec fn engine_corpus(world: World, caller: Caller, query: Query, keys: Seq<nat>) -> Seq<Row> {
        collect(|key: nat| engine_row(world, caller, query, key), keys)
    }

    spec fn visible_corpus(world: World, caller: Caller, query: Query, keys: Seq<nat>) -> Seq<Row> {
        collect(|key: nat| visible_row(world, caller, query, key), keys)
    }

    spec fn matches(query: Query, row: Row) -> bool {
        exists |i: int| 0 <= i < query.terms.len() && row.text.contains(#[trigger] query.terms[i])
    }

    spec fn matching(query: Query, corpus: Seq<Row>) -> Seq<Row> {
        corpus.filter(|row: Row| matches(query, row))
    }

    spec fn ahead(score: spec_fn(Row) -> int, left: Row, right: Row) -> bool {
        score(left) > score(right) || (score(left) == score(right) && left.key < right.key)
    }

    spec fn place(score: spec_fn(Row) -> int, rows: Seq<Row>, row: Row) -> Seq<Row>
        decreases rows.len(),
    {
        if rows.len() > 0 && ahead(score, row, rows.last()) {
            place(score, rows.drop_last(), row).push(rows.last())
        } else {
            rows.push(row)
        }
    }

    spec fn arranged(score: spec_fn(Row) -> int, rows: Seq<Row>) -> Seq<Row>
        decreases rows.len(),
    {
        if rows.len() == 0 {
            Seq::empty()
        } else {
            place(score, arranged(score, rows.drop_last()), rows.last())
        }
    }

    spec fn clip(rows: Seq<Row>, limit: nat) -> Seq<Row> {
        if rows.len() > limit { rows.take(limit as int) } else { rows }
    }

    spec fn lowest(score: spec_fn(Row) -> int, top: Seq<Row>) -> Option<int> {
        if top.len() == 0 { None } else { Some(score(top.last())) }
    }

    spec fn scan(
        score: spec_fn(Row) -> int, bound: spec_fn(Row) -> int, limit: nat,
        candidates: Seq<Row>, top: Seq<Row>,
    ) -> Seq<Row>
        decreases candidates.len(),
    {
        if candidates.len() == 0
            || scan_settled(limit, top.len(), bound(candidates[0]), lowest(score, top))
        {
            top
        } else {
            scan(score, bound, limit, candidates.drop_first(), clip(place(score, top, candidates[0]), limit))
        }
    }

    spec fn scorer(query: Query, corpus: Seq<Row>) -> spec_fn(Row) -> int {
        |row: Row| (query.weigh)(corpus, row)
    }

    spec fn bounder(world: World) -> spec_fn(Row) -> int {
        |row: Row| (world.bounds)(row.key)
    }

    spec fn hits(query: Query, corpus: Seq<Row>, top: Seq<Row>) -> Seq<Hit> {
        top.map_values(|row: Row| Hit {
            key: row.key,
            score: scorer(query, corpus)(row),
            version: row.version,
        })
    }

    spec fn search(world: World, caller: Caller, query: Query, keys: Seq<nat>) -> Response {
        let corpus = engine_corpus(world, caller, query, keys);
        let found = matching(query, corpus);
        let candidates = arranged(bounder(world), found);
        let top = scan(scorer(query, corpus), bounder(world), query.top_k, candidates, Seq::empty());
        Response { hits: hits(query, corpus, top), total: found.len() }
    }

    spec fn reference(world: World, caller: Caller, query: Query, keys: Seq<nat>) -> Response {
        let corpus = visible_corpus(world, caller, query, keys);
        let found = matching(query, corpus);
        let top = clip(arranged(scorer(query, corpus), found), query.top_k);
        Response { hits: hits(query, corpus, top), total: found.len() }
    }

    spec fn bounded(world: World, caller: Caller, query: Query, keys: Seq<nat>) -> bool {
        let corpus = engine_corpus(world, caller, query, keys);
        forall |i: int| 0 <= i < corpus.len() && matches(query, #[trigger] corpus[i])
            ==> (query.weigh)(corpus, corpus[i]) <= (world.bounds)(corpus[i].key)
    }

    spec fn best_first(left: Hit, right: Hit) -> bool {
        left.score > right.score || (left.score == right.score && left.key < right.key)
    }

    spec fn hit_of(query: Query, corpus: Seq<Row>, row: Row) -> Hit {
        Hit { key: row.key, score: (query.weigh)(corpus, row), version: row.version }
    }

    spec fn backed(query: Query, corpus: Seq<Row>, found: Seq<Row>, hit: Hit) -> bool {
        exists |r: int| 0 <= r < found.len() && hit_of(query, corpus, #[trigger] found[r]) == hit
    }

    spec fn optimal(world: World, caller: Caller, query: Query, keys: Seq<nat>, response: Response) -> bool {
        let corpus = visible_corpus(world, caller, query, keys);
        let found = matching(query, corpus);
        &&& response.total == found.len()
        &&& response.hits.len() == if found.len() < query.top_k { found.len() } else { query.top_k }
        &&& forall |i: int, j: int| 0 <= i < j < response.hits.len()
            ==> best_first(#[trigger] response.hits[i], #[trigger] response.hits[j])
        &&& forall |i: int| 0 <= i < response.hits.len()
            ==> backed(query, corpus, found, #[trigger] response.hits[i])
        &&& forall |r: int, i: int| 0 <= r < found.len() && 0 <= i < response.hits.len()
            && (forall |j: int| 0 <= j < response.hits.len()
                ==> (#[trigger] response.hits[j]).key != found[r].key)
            ==> best_first(#[trigger] response.hits[i], hit_of(query, corpus, #[trigger] found[r]))
    }

    spec fn only_withheld(world: World, caller: Caller, query: Query, key: nat) -> bool {
        forall |doc: Doc, f: int, t: int| #[trigger] current(world, key, doc)
            && 0 <= f < doc.fields.len() && permits(caller, key, doc.fields[f].0)
            && 0 <= t < query.terms.len()
            ==> !(#[trigger] doc.fields[f]).1.contains(#[trigger] query.terms[t])
    }

    #[verifier::verify]
    proof fn noninterference(left: World, right: World, caller: Caller, query: Query, keys: Seq<nat>)
        requires
            distinct_places(left),
            distinct_places(right),
            covers(left, keys),
            covers(right, keys),
            bounded(left, caller, query, keys),
            bounded(right, caller, query, keys),
            agree(left, right, caller),
        ensures search(left, caller, query, keys) == search(right, caller, query, keys),
    {
        proof fn agree_on_keys(a: World, b: World, c: Caller, q: Query, ks: Seq<nat>)
            requires agree(a, b, c),
            ensures visible_corpus(a, c, q, ks) == visible_corpus(b, c, q, ks),
            decreases ks.len(),
        {
            if ks.len() > 0 {
                agree_on_keys(a, b, c, q, ks.drop_last());
                assert(seen(a, c, ks.last()) == seen(b, c, ks.last()));
                assert(visible_row(a, c, q, ks.last()) == visible_row(b, c, q, ks.last()));
            }
        }
        early_stop_is_exact(left, caller, query, keys);
        early_stop_is_exact(right, caller, query, keys);
        agree_on_keys(left, right, caller, query, keys);
        assert(reference(left, caller, query, keys) == reference(right, caller, query, keys));
    }

    #[verifier::verify]
    proof fn row_equivalent(w: World, c: Caller, q: Query, k: nat)
        requires distinct_places(w),
        ensures engine_row(w, c, q, k) == visible_row(w, c, q, k),
    {
        proof fn winning(w: World, k: nat)
            ensures
                winner(history(w, k), (w.tombstones)(k)) matches Some(at) ==> {
                    let d = stored(w, k, at);
                    &&& w.docs.contains(d) && d.key == k && d.at == at
                    &&& (w.bindings)(k) == Some(location(at)) ==> current(w, k, d)
                },
                forall |d: Doc| #[trigger] current(w, k, d)
                    ==> winner(history(w, k), (w.tombstones)(k)) == Some(d.at),
        {
            let h = history(w, k);
            let pred = |d: Doc| d.key == k;
            let docs = w.docs.filter(pred);
            let tomb = (w.tombstones)(k);
            let win = winner(h, tomb);
            revision_core::latest_live_is_maximum(h, tomb);
            assert forall |i: int| 0 <= i < w.docs.len() && (#[trigger] w.docs[i]).key == k
                && live(w.docs[i].at, tomb) implies win.is_some() && !newer(w.docs[i].at, win.unwrap()) by {
                w.docs.lemma_filter_contains(pred, i);
                let j = docs.lemma_contains_to_index(w.docs[i]);
                assert(h[j] == w.docs[i].at);
            }
            if let Some(at) = win {
                let j = h.lemma_contains_to_index(at);
                w.docs.lemma_filter_pred(pred, j);
                assert(docs.contains(docs[j]));
                w.docs.lemma_filter_contains_rev(pred, docs[j]);
                assert(docs[j].at == at);
                assert(exists |d: Doc| #[trigger] w.docs.contains(d) && d.key == k && d.at == at);
                let d = stored(w, k, at);
                assert(w.docs.contains(d) && d.key == k && d.at == at);
                assert((w.bindings)(k) == Some(location(at)) ==> current(w, k, d));
            }
            assert forall |d: Doc| #[trigger] current(w, k, d) implies win == Some(d.at) by {
                let i = w.docs.lemma_contains_to_index(d);
                assert(win.is_some() && !newer(w.docs[i].at, win.unwrap()));
                let best = stored(w, k, win.unwrap());
                let j = w.docs.lemma_contains_to_index(best);
                assert(!newer(w.docs[j].at, d.at));
                assert(best.at == d.at);
            }
        }

        proof fn full_projection(c: Caller, k: nat, fs: Seq<(nat, Seq<nat>)>)
            requires (c.fields)(k).is_none(),
            ensures shown(c, k, fs) == fs,
            decreases fs.len(),
        {
            reveal(Seq::filter);
            if fs.len() > 0 {
                full_projection(c, k, fs.drop_last());
                assert(fs.drop_last().push(fs.last()) =~= fs);
            }
        }

        proof fn projected_column(c: Caller, k: nat, fs: Seq<(nat, Seq<nat>)>, name: nat)
            requires permits(c, k, name),
            ensures shown(c, k, fs).filter(field_named(name))
                == fs.filter(field_named(name)),
            decreases fs.len(),
        {
            reveal(Seq::filter);
            if fs.len() > 0 {
                let p = fs.drop_last();
                let f = fs.last();
                let pred = field_named(name);
                projected_column(c, k, p, name);
                assert(p.push(f) =~= fs);
                assert(shown(c, k, fs) == if permits(c, k, f.0) { shown(c, k, p).push(f) } else { shown(c, k, p) });
                if permits(c, k, f.0) {
                    shown(c, k, p).lemma_filter_push(f, pred);
                } else {
                    assert(f.0 != name);
                    assert(!pred(f));
                }
                p.lemma_filter_push(f, pred);
            }
        }

        winning(w, k);
        let win = winner(history(w, k), (w.tombstones)(k));
        if (c.reads)(k) && exists |d: Doc| #[trigger] current(w, k, d) {
            let d = choose |d: Doc| #[trigger] current(w, k, d);
            assert(win == Some(d.at));
            let e = stored(w, k, d.at);
            let i = w.docs.lemma_contains_to_index(d);
            let j = w.docs.lemma_contains_to_index(e);
            assert(w.docs[i].at == w.docs[j].at);
            if i < j { assert(w.docs[i].at != w.docs[j].at); }
            if j < i { assert(w.docs[j].at != w.docs[i].at); }
            assert(d == e);
            let fs = shown(c, k, d.fields);
            assert(seen(w, c, k) == Some(View { version: d.at.version, fields: fs }));
            if (c.fields)(k).is_none() { full_projection(c, k, d.fields); }
            if let Some((name, holds)) = q.filter {
                if filter_shown(c, q, k) {
                    projected_column(c, k, d.fields, name);
                    assert(holds(column(fs, name)) == holds(column(d.fields, name)));
                }
            }
            assert(filter_shown(c, q, k) ==> selected(q, fs) == selected(q, d.fields));
            assert(visibility_core::binding_matches((w.bindings)(k), location(d.at)));
        } else {
            assert(seen(w, c, k).is_none());
            if let Some(at) = win {
                if permitted_binding(access(c, k), filter_shown(c, q, k), q.fieldwise, (w.bindings)(k), location(at)) {
                    assert((c.reads)(k) && (w.bindings)(k) == Some(location(at)));
                    assert(current(w, k, stored(w, k, at)));
                    assert(false);
                }
            }
        }
    }

    #[verifier::verify]
    proof fn early_stop_is_exact(world: World, caller: Caller, query: Query, keys: Seq<nat>)
        requires
            distinct_places(world),
            covers(world, keys),
            bounded(world, caller, query, keys),
        ensures
            search(world, caller, query, keys) == reference(world, caller, query, keys),
            optimal(world, caller, query, keys, search(world, caller, query, keys)),
    {
        proof fn corpus_equivalent(w: World, c: Caller, q: Query, keys: Seq<nat>)
            requires distinct_places(w), keys.no_duplicates(),
            ensures
                engine_corpus(w, c, q, keys) == visible_corpus(w, c, q, keys),
                distinct_keys(matching(q, engine_corpus(w, c, q, keys))),
                forall |i: int| 0 <= i < matching(q, engine_corpus(w, c, q, keys)).len()
                    ==> keys.contains((#[trigger] matching(q, engine_corpus(w, c, q, keys))[i]).key),
            decreases keys.len(),
        {
            let corpus = engine_corpus(w, c, q, keys);
            let found = matching(q, corpus);
            let pred = |r: Row| matches(q, r);
            if keys.len() == 0 {
                corpus.lemma_filter_len(pred);
            } else {
                let ks = keys.drop_last();
                let k = keys.last();
                assert(ks.no_duplicates());
                assert(!ks.contains(k)) by {
                    if ks.contains(k) {
                        let i = ks.lemma_contains_to_index(k);
                        assert(keys[i] != keys[keys.len()-1]);
                    }
                }
                corpus_equivalent(w, c, q, ks);
                row_equivalent(w, c, q, k);
                let prev = engine_corpus(w, c, q, ks);
                let old = matching(q, prev);
                if let Some(row) = engine_row(w, c, q, k) {
                    assert(row.key == k);
                    prev.lemma_filter_push(row, pred);
                    assert(found == if matches(q, row) { old.push(row) } else { old });
                } else { assert(found == old); }
                assert forall |i: int| 0 <= i < found.len() implies keys.contains((#[trigger] found[i]).key) by {
                    if i < old.len() {
                        let j = ks.lemma_contains_to_index(old[i].key);
                        assert(keys[j] == found[i].key);
                    } else { assert(keys[keys.len()-1] == found[i].key); }
                }
                assert forall |i: int, j: int| 0 <= i < j < found.len() implies
                    (#[trigger] found[i]).key != (#[trigger] found[j]).key by {
                    assert(i < old.len() && old[i] == found[i]);
                    if j < old.len() { assert(old[i].key != old[j].key); }
                    else { assert(ks.contains(old[i].key) && found[j].key == k); }
                }
            }
        }

        spec fn distinct_keys(rows: Seq<Row>) -> bool {
            forall |i: int, j: int| 0 <= i < j < rows.len()
                ==> (#[trigger] rows[i]).key != (#[trigger] rows[j]).key
        }
        spec fn ordered(s: spec_fn(Row) -> int, rows: Seq<Row>) -> bool {
            &&& distinct_keys(rows)
            &&& forall |i: int, j: int| 0 <= i < j < rows.len()
                ==> ahead(s, #[trigger] rows[i], #[trigger] rows[j])
        }
        spec fn fresh(rows: Seq<Row>, x: Row) -> bool {
            forall |i: int| 0 <= i < rows.len() ==> (#[trigger] rows[i]).key != x.key
        }
        spec fn dominates(s: spec_fn(Row) -> int, rows: Seq<Row>, x: Row) -> bool {
            forall |i: int| 0 <= i < rows.len() ==> ahead(s, #[trigger] rows[i], x)
        }
        proof fn append(s: spec_fn(Row) -> int, rows: Seq<Row>, x: Row)
            requires ordered(s, rows), fresh(rows, x), dominates(s, rows, x),
            ensures ordered(s, rows.push(x)),
        {
            let out = rows.push(x);
            assert forall |i: int, j: int| 0 <= i < j < out.len() implies
                (#[trigger] out[i]).key != (#[trigger] out[j]).key && ahead(s, out[i], out[j]) by {
                assert(i < rows.len() && out[i] == rows[i]);
                if j < rows.len() { assert(out[j] == rows[j]); }
                else { assert(out[j] == x); }
            }
        }

        proof fn insert(s: spec_fn(Row) -> int, rows: Seq<Row>, x: Row)
            requires ordered(s, rows), fresh(rows, x),
            ensures
                ordered(s, place(s, rows, x)), place(s, rows, x).len() == rows.len()+1,
                forall |r: Row| #[trigger] place(s, rows, x).contains(r) <==> (rows.contains(r) || r == x),
            decreases rows.len(),
        {
            let out = place(s, rows, x);
            let last = if rows.len() > 0 { rows.last() } else { x };
            if rows.len() > 0 && ahead(s, x, last) {
                let p = rows.drop_last();
                assert(p.push(last) =~= rows);
                assert(ordered(s, p) && fresh(p, x));
                insert(s, p, x);
                let q = place(s, p, x);
                assert forall |i: int| 0 <= i < q.len() implies (#[trigger] q[i]).key != last.key
                    && ahead(s, q[i], last) by {
                    assert(q.contains(q[i]));
                    if q[i] != x {
                        let j = p.lemma_contains_to_index(q[i]);
                        assert(rows[j] == q[i] && last == rows[rows.len()-1]);
                        assert(ahead(s, rows[j], rows[rows.len()-1]));
                    } else { assert(rows[rows.len()-1].key != x.key); }
                }
                append(s, q, last);
                assert forall |r: Row| #[trigger] out.contains(r) <==> (rows.contains(r) || r == x) by {
                    vstd::seq_lib::lemma_seq_contains_after_push(p, last, r);
                    vstd::seq_lib::lemma_seq_contains_after_push(q, last, r);
                    assert(q.contains(r) == (p.contains(r) || r == x));
                }
            } else {
                assert forall |i: int| 0 <= i < rows.len() implies ahead(s, #[trigger] rows[i], x) by {
                    assert(last == rows[rows.len()-1] && last.key != x.key);
                    assert(ahead(s, last, x));
                    if i < rows.len()-1 { assert(ahead(s, rows[i], last)); }
                }
                append(s, rows, x);
                assert forall |r: Row| #[trigger] out.contains(r) <==> (rows.contains(r) || r == x) by {
                    vstd::seq_lib::lemma_seq_contains_after_push(rows, x, r);
                }
            }
        }

        proof fn sort(s: spec_fn(Row) -> int, rows: Seq<Row>)
            requires distinct_keys(rows),
            ensures
                ordered(s, arranged(s, rows)), arranged(s, rows).len() == rows.len(),
                forall |x: Row| #[trigger] arranged(s, rows).contains(x) <==> rows.contains(x),
            decreases rows.len(),
        {
            if rows.len() > 0 {
                let p = rows.drop_last();
                let x = rows.last();
                let q = arranged(s, p);
                assert(p.push(x) =~= rows);
                assert(distinct_keys(p));
                sort(s, p);
                assert forall |i: int| 0 <= i < q.len() implies (#[trigger] q[i]).key != x.key by {
                    assert(q.contains(q[i]));
                    let j = p.lemma_contains_to_index(q[i]);
                    assert(rows[j].key != rows[rows.len()-1].key);
                }
                insert(s, q, x);
                assert forall |r: Row| #[trigger] arranged(s, rows).contains(r) <==> rows.contains(r) by {
                    vstd::seq_lib::lemma_seq_contains_after_push(p, x, r);
                    assert(place(s, q, x).contains(r) == (q.contains(r) || r == x));
                    assert(q.contains(r) == p.contains(r));
                }
            } else { assert(arranged(s, rows) =~= rows); }
        }

        proof fn cut(s: spec_fn(Row) -> int, rows: Seq<Row>, lim: nat)
            requires ordered(s, rows),
            ensures
                ordered(s, clip(rows, lim)),
                clip(rows, lim).len() == if rows.len() < lim { rows.len() } else { lim },
                forall |i: int| 0 <= i < clip(rows, lim).len() ==> #[trigger] clip(rows, lim)[i] == rows[i],
                forall |x: Row| #[trigger] rows.contains(x) && !clip(rows, lim).contains(x)
                    ==> dominates(s, clip(rows, lim), x),
        {
            let top = clip(rows, lim);
            assert forall |x: Row| #[trigger] rows.contains(x) && !top.contains(x) implies dominates(s, top, x) by {
                let j = rows.lemma_contains_to_index(x);
                if j < top.len() {
                    assert(top[j] == x);
                    assert(top.contains(x));
                }
                assert forall |i: int| 0 <= i < top.len() implies ahead(s, #[trigger] top[i], x) by {
                    assert(ahead(s, rows[i], rows[j]));
                }
            }
        }

        spec fn separates(a: Seq<Row>, b: Seq<Row>) -> bool {
            forall |i: int, j: int| 0 <= i < a.len() && 0 <= j < b.len()
                ==> (#[trigger] a[i]).key != (#[trigger] b[j]).key
        }
        spec fn certified(s: spec_fn(Row) -> int, b: spec_fn(Row) -> int, xs: Seq<Row>) -> bool {
            ordered(b, xs) && forall |i: int| 0 <= i < xs.len() ==> s(#[trigger] xs[i]) <= b(xs[i])
        }
        spec fn finished(s: spec_fn(Row) -> int, lim: nat, xs: Seq<Row>, top: Seq<Row>, out: Seq<Row>) -> bool {
            &&& ordered(s, out)
            &&& out.len() == if top.len()+xs.len() < lim { top.len()+xs.len() } else { lim }
            &&& forall |x: Row| #[trigger] out.contains(x) ==> top.contains(x) || xs.contains(x)
            &&& forall |x: Row| !#[trigger] out.contains(x) && (top.contains(x) || xs.contains(x))
                ==> dominates(s, out, x)
            &&& forall |x: Row| top.len() == lim && #[trigger] dominates(s, top, x)
                ==> dominates(s, out, x)
        }

        proof fn scanning(s: spec_fn(Row) -> int, b: spec_fn(Row) -> int, lim: nat, xs: Seq<Row>, top: Seq<Row>)
            requires ordered(s, top), top.len() <= lim, certified(s, b, xs), separates(top, xs),
            ensures finished(s, lim, xs, top, scan(s, b, lim, xs, top)),
            decreases xs.len(),
        {
            let out = scan(s, b, lim, xs, top);
            if xs.len() == 0 || scan_settled(lim, top.len(), b(xs[0]), lowest(s, top)) {
                assert(out == top);
                assert forall |x: Row| !#[trigger] out.contains(x) && (top.contains(x) || xs.contains(x))
                    implies dominates(s, out, x) by {
                    let j = xs.lemma_contains_to_index(x);
                    assert(s(x) <= b(xs[j]));
                    if j > 0 { assert(ahead(b, xs[0], xs[j])); }
                    assert forall |i: int| 0 <= i < top.len() implies ahead(s, #[trigger] top[i], x) by {
                        assert(lim > 0 && b(xs[0]) < s(top.last()));
                        if i < top.len()-1 { assert(ahead(s, top[i], top[top.len()-1])); }
                    }
                }
                return;
            }
            let head = xs[0];
            let rest = xs.drop_first();
            let all = place(s, top, head);
            let keep = clip(all, lim);
            assert(fresh(top, head));
            insert(s, top, head);
            cut(s, all, lim);
            assert forall |i: int| 0 <= i < rest.len() implies #[trigger] rest[i] == xs[i+1] by {}
            assert(certified(s, b, rest));
            assert forall |i: int, j: int| 0 <= i < keep.len() && 0 <= j < rest.len() implies
                (#[trigger] keep[i]).key != (#[trigger] rest[j]).key by {
                assert(all[i] == keep[i]);
                assert(all.contains(keep[i]));
                if keep[i] == head { assert(xs[0].key != xs[j+1].key); }
                else {
                    let k = top.lemma_contains_to_index(keep[i]);
                    assert(top[k].key != xs[j+1].key);
                }
            }
            scanning(s, b, lim, rest, keep);
            assert(out == scan(s, b, lim, rest, keep));
            assert(finished(s, lim, rest, keep, out));
            assert forall |x: Row| #[trigger] out.contains(x) implies top.contains(x) || xs.contains(x) by {
                if keep.contains(x) {
                    let i = keep.lemma_contains_to_index(x);
                    assert(all[i] == x);
                    assert(all.contains(x));
                    if x == head { assert(xs[0] == x); }
                } else {
                    let j = rest.lemma_contains_to_index(x);
                    assert(xs[j+1] == x);
                }
            }
            assert forall |x: Row| !#[trigger] out.contains(x) && (top.contains(x) || xs.contains(x))
                implies dominates(s, out, x) by {
                if !keep.contains(x) && !rest.contains(x) {
                    if xs.contains(x) {
                        let j = xs.lemma_contains_to_index(x);
                        if j > 0 {
                            assert(rest[j-1] == x);
                            assert(rest.contains(x));
                        }
                    }
                    assert(all.contains(x));
                    assert(keep.len() == lim && dominates(s, keep, x));
                    assert(dominates(s, out, x));
                }
            }
            assert forall |x: Row| top.len() == lim && #[trigger] dominates(s, top, x)
                implies dominates(s, out, x) by {
                assert(keep.len() == lim && all.len() == lim+1);
                assert forall |i: int| 0 <= i < keep.len() implies ahead(s, #[trigger] keep[i], x) by {
                    assert(all[i] == keep[i]);
                    assert(all.contains(keep[i]));
                    if top.contains(keep[i]) {
                        let j = top.lemma_contains_to_index(keep[i]);
                        assert(ahead(s, top[j], x));
                    } else {
                        assert(keep[i] == head);
                        let last = all[lim as int];
                        assert(ahead(s, all[i], last));
                        assert(all.contains(last) && last != head);
                        let j = top.lemma_contains_to_index(last);
                        assert(ahead(s, top[j], x));
                    }
                }
                assert(dominates(s, keep, x));
            }
        }

        proof fn same_prefix(s: spec_fn(Row) -> int, out: Seq<Row>, full: Seq<Row>, n: nat)
            requires
                n <= out.len() <= full.len(), ordered(s, out), ordered(s, full),
                forall |x: Row| #[trigger] out.contains(x) ==> full.contains(x),
                forall |x: Row| #[trigger] full.contains(x) && !out.contains(x) ==> dominates(s, out, x),
            ensures forall |i: int| 0 <= i < n ==> #[trigger] out[i] == full[i],
            decreases n,
        {
            if n > 0 {
                let i = n-1;
                same_prefix(s, out, full, i as nat);
                let x = out[i];
                let y = full[i];
                assert(out.contains(x) && full.contains(y));
                let j = full.lemma_contains_to_index(x);
                if j < i { assert(out[j] == x && ahead(s, out[j], out[i])); }
                if j > i {
                    assert(ahead(s, full[i], full[j]));
                    if out.contains(y) {
                        let k = out.lemma_contains_to_index(y);
                        if k < i { assert(full[k] == y && ahead(s, full[k], full[i])); }
                        if k > i { assert(ahead(s, out[i], out[k])); }
                    } else {
                        assert(dominates(s, out, y));
                        assert(ahead(s, x, y));
                    }
                    assert(false);
                }
            }
        }

        corpus_equivalent(world, caller, query, keys);
        let corpus = engine_corpus(world, caller, query, keys);
        let found = matching(query, corpus);
        let s = scorer(query, corpus);
        let b = bounder(world);
        let lim = query.top_k;
        let xs = arranged(b, found);
        let full = arranged(s, found);
        sort(b, found);
        sort(s, found);
        assert forall |i: int| 0 <= i < xs.len() implies s(#[trigger] xs[i]) <= b(xs[i]) by {
            let x = xs[i];
            assert(xs[i] == x);
            assert(xs.contains(x));
            assert(found.contains(x));
            let j = found.lemma_contains_to_index(x);
            let pred = |r: Row| matches(query, r);
            corpus.lemma_filter_pred(pred, j);
            corpus.lemma_filter_contains_rev(pred, x);
            let k = corpus.lemma_contains_to_index(x);
            assert(matches(query, corpus[k]));
            assert((query.weigh)(corpus, corpus[k]) <= (world.bounds)(corpus[k].key));
        }
        let empty = Seq::<Row>::empty();
        scanning(s, b, lim, xs, empty);
        let out = scan(s, b, lim, xs, empty);
        assert forall |x: Row| #[trigger] out.contains(x) implies full.contains(x) by {
            assert(xs.contains(x));
            assert(found.contains(x));
        }
        assert forall |x: Row| #[trigger] full.contains(x) && !out.contains(x) implies dominates(s, out, x) by {
            assert(found.contains(x));
            assert(xs.contains(x));
        }
        same_prefix(s, out, full, out.len());
        cut(s, full, lim);
        assert(out =~= clip(full, lim));
        assert(search(world, caller, query, keys) == reference(world, caller, query, keys));
        let hs = hits(query, corpus, out);
        assert forall |i: int, j: int| 0 <= i < j < hs.len() implies best_first(#[trigger] hs[i], #[trigger] hs[j]) by {
            assert(ahead(s, out[i], out[j]));
        }
        assert forall |i: int| 0 <= i < hs.len() implies backed(query, corpus, found, #[trigger] hs[i]) by {
            assert(out.contains(out[i]));
            assert(full.contains(out[i]));
            assert(found.contains(out[i]));
            let r = found.lemma_contains_to_index(out[i]);
            assert(hit_of(query, corpus, found[r]) == hs[i]);
        }
        assert forall |r: int, i: int| 0 <= r < found.len() && 0 <= i < hs.len()
            && (forall |j: int| 0 <= j < hs.len() ==> (#[trigger] hs[j]).key != found[r].key)
            implies best_first(#[trigger] hs[i], hit_of(query, corpus, #[trigger] found[r])) by {
            let x = found[r];
            if out.contains(x) {
                let j = out.lemma_contains_to_index(x);
                assert(hs[j].key == x.key);
                assert(false);
            }
            assert(found[r] == x);
            assert(found.contains(x));
            assert(full.contains(x));
            assert(dominates(s, out, x));
            assert(ahead(s, out[i], x));
        }
    }

    spec fn sweep(
        score: spec_fn(Row) -> int, bound: spec_fn(Row) -> int, limit: nat, rows: Seq<Row>,
    ) -> Seq<Row>
        decreases rows.len(),
    {
        if rows.len() == 0 {
            Seq::empty()
        } else {
            let row = rows.last();
            let top = sweep(score, bound, limit, rows.drop_last());
            if scan_settled(limit, top.len(), bound(row), lowest(score, top)) {
                top
            } else {
                clip(place(score, top, row), limit)
            }
        }
    }

    spec fn skipping_search(world: World, caller: Caller, query: Query, keys: Seq<nat>) -> Response {
        let corpus = engine_corpus(world, caller, query, keys);
        let found = matching(query, corpus);
        let top = sweep(scorer(query, corpus), bounder(world), query.top_k, found);
        Response { hits: hits(query, corpus, top), total: found.len() }
    }

    #[verifier::verify]
    proof fn sweep_is_exact(s: spec_fn(Row) -> int, b: spec_fn(Row) -> int, lim: nat, rows: Seq<Row>)
        requires forall |i: int| 0 <= i < rows.len() ==> s(#[trigger] rows[i]) <= b(rows[i]),
        ensures sweep(s, b, lim, rows) == clip(arranged(s, rows), lim),
        decreases rows.len(),
    {
        spec fn behind(s: spec_fn(Row) -> int, rows: Seq<Row>, x: Row) -> bool {
            forall |i: int| 0 <= i < rows.len() ==> !ahead(s, x, #[trigger] rows[i])
        }
        spec fn ranked(s: spec_fn(Row) -> int, rows: Seq<Row>) -> bool {
            forall |i: int, j: int| 0 <= i < j < rows.len()
                ==> !ahead(s, #[trigger] rows[j], #[trigger] rows[i])
        }

        proof fn placed_behind(s: spec_fn(Row) -> int, rows: Seq<Row>, x: Row, y: Row)
            requires behind(s, rows, y), !ahead(s, y, x),
            ensures behind(s, place(s, rows, x), y),
            decreases rows.len(),
        {
            if rows.len() > 0 && ahead(s, x, rows.last()) {
                let p = rows.drop_last();
                assert forall |i: int| 0 <= i < p.len() implies !ahead(s, y, #[trigger] p[i]) by {
                    assert(p[i] == rows[i]);
                }
                placed_behind(s, p, x, y);
                assert(!ahead(s, y, rows[rows.len() - 1]));
            }
        }

        proof fn placed(s: spec_fn(Row) -> int, rows: Seq<Row>, x: Row)
            requires ranked(s, rows),
            ensures ranked(s, place(s, rows, x)), place(s, rows, x).len() == rows.len() + 1,
            decreases rows.len(),
        {
            let out = place(s, rows, x);
            if rows.len() > 0 && ahead(s, x, rows.last()) {
                let p = rows.drop_last();
                let last = rows[rows.len() - 1];
                assert(ranked(s, p));
                placed(s, p, x);
                assert forall |i: int| 0 <= i < p.len() implies !ahead(s, last, #[trigger] p[i]) by {
                    assert(p[i] == rows[i]);
                }
                placed_behind(s, p, x, last);
                let q = place(s, p, x);
                assert(out == q.push(last));
                assert forall |i: int, j: int| 0 <= i < j < out.len() implies
                    !ahead(s, #[trigger] out[j], #[trigger] out[i]) by {
                    assert(out[i] == q[i]);
                    if j < q.len() { assert(out[j] == q[j]); } else { assert(out[j] == last); }
                }
            } else {
                assert forall |i: int, j: int| 0 <= i < j < out.len() implies
                    !ahead(s, #[trigger] out[j], #[trigger] out[i]) by {
                    assert(out[i] == rows[i]);
                    if j < rows.len() {
                        assert(out[j] == rows[j]);
                    } else {
                        assert(out[j] == x && !ahead(s, x, rows.last()));
                        if i < rows.len() - 1 { assert(!ahead(s, rows[rows.len() - 1], rows[i])); }
                    }
                }
            }
        }

        proof fn arranging(s: spec_fn(Row) -> int, rows: Seq<Row>)
            ensures ranked(s, arranged(s, rows)),
            decreases rows.len(),
        {
            if rows.len() > 0 {
                arranging(s, rows.drop_last());
                placed(s, arranged(s, rows.drop_last()), rows.last());
            }
        }

        proof fn clipped_place(s: spec_fn(Row) -> int, rows: Seq<Row>, x: Row, lim: nat)
            requires ranked(s, rows),
            ensures clip(place(s, clip(rows, lim), x), lim) == clip(place(s, rows, x), lim),
            decreases rows.len(),
        {
            if lim == 0 {
                assert(clip(place(s, clip(rows, lim), x), lim) =~= clip(place(s, rows, x), lim));
                return;
            }
            if rows.len() <= lim { return; }
            let top = clip(rows, lim);
            let last = rows[rows.len() - 1];
            let p = rows.drop_last();
            assert(top =~= clip(p, lim));
            assert(ranked(s, p));
            placed(s, rows, x);
            if ahead(s, x, last) {
                clipped_place(s, p, x, lim);
                placed(s, p, x);
                assert(place(s, rows, x) == place(s, p, x).push(last));
                assert(clip(place(s, rows, x), lim) =~= clip(place(s, p, x), lim));
            } else {
                let least = rows[lim - 1];
                assert(top.last() == least);
                assert(!ahead(s, last, least));
                assert(!ahead(s, x, least));
                assert(place(s, top, x) == top.push(x));
                assert(clip(top.push(x), lim) =~= top);
                assert(clip(rows.push(x), lim) =~= top);
            }
        }

        if rows.len() == 0 {
            assert(sweep(s, b, lim, rows) =~= clip(arranged(s, rows), lim));
            return;
        }
        let p = rows.drop_last();
        let x = rows[rows.len() - 1];
        let all = arranged(s, p);
        let top = clip(all, lim);
        assert forall |i: int| 0 <= i < p.len() implies s(#[trigger] p[i]) <= b(p[i]) by {
            assert(p[i] == rows[i]);
        }
        sweep_is_exact(s, b, lim, p);
        arranging(s, p);
        clipped_place(s, all, x, lim);
        if scan_settled(lim, top.len(), b(x), lowest(s, top)) {
            if lim == 0 {
                assert(top =~= clip(place(s, top, x), lim));
            } else {
                assert(top.len() == lim);
                assert(s(x) <= b(x) && b(x) < s(top.last()));
                assert(place(s, top, x) == top.push(x));
                assert(top =~= clip(top.push(x), lim));
            }
        }
    }

    #[verifier::verify]
    proof fn skipping_is_exact(world: World, caller: Caller, query: Query, keys: Seq<nat>)
        requires
            distinct_places(world),
            covers(world, keys),
            bounded(world, caller, query, keys),
        ensures skipping_search(world, caller, query, keys) == search(world, caller, query, keys),
    {
        let corpus = engine_corpus(world, caller, query, keys);
        let found = matching(query, corpus);
        let pred = |r: Row| matches(query, r);
        let s = scorer(query, corpus);
        let b = bounder(world);
        assert forall |i: int| 0 <= i < found.len() implies s(#[trigger] found[i]) <= b(found[i]) by {
            corpus.lemma_filter_pred(pred, i);
            assert(found.contains(found[i]));
            corpus.lemma_filter_contains_rev(pred, found[i]);
            let k = corpus.lemma_contains_to_index(found[i]);
            assert(matches(query, corpus[k]));
            assert((query.weigh)(corpus, corpus[k]) <= (world.bounds)(corpus[k].key));
        }
        sweep_is_exact(s, b, query.top_k, found);
        early_stop_is_exact(world, caller, query, keys);
        proof fn same_rows(w: World, c: Caller, q: Query, ks: Seq<nat>)
            requires distinct_places(w),
            ensures engine_corpus(w, c, q, ks) == visible_corpus(w, c, q, ks),
            decreases ks.len(),
        {
            if ks.len() > 0 {
                same_rows(w, c, q, ks.drop_last());
                row_equivalent(w, c, q, ks.last());
            }
        }
        same_rows(world, caller, query, keys);
    }

    spec fn probe(term: nat) -> Query {
        Query {
            terms: seq![term],
            filter: None,
            fieldwise: false,
            top_k: 0,
            weigh: |corpus: Seq<Row>, row: Row| 0,
        }
    }

    spec fn readable_with(world: World, caller: Caller, keys: Seq<nat>, term: nat) -> nat {
        matching(probe(term), engine_corpus(world, caller, probe(term), keys)).len()
    }

    spec fn spelled(edits: spec_fn(nat) -> nat, count: spec_fn(nat) -> nat, term: nat) -> (nat, nat) {
        (edits(term), count(term))
    }

    spec fn corrected(
        edits: spec_fn(nat) -> nat, limit: nat, count: spec_fn(nat) -> nat, dictionary: Seq<nat>,
    ) -> Option<nat>
        decreases dictionary.len(),
    {
        if dictionary.len() == 0 {
            None
        } else {
            let term = dictionary.last();
            let best = corrected(edits, limit, count, dictionary.drop_last());
            if edits(term) <= limit && better_spelling(
                spelled(edits, count, term),
                match best { Some(kept) => Some(spelled(edits, count, kept)), None => None },
                match best { Some(kept) => term < kept, None => false },
            ) {
                Some(term)
            } else {
                best
            }
        }
    }

    spec fn readable_counts(world: World, caller: Caller, keys: Seq<nat>) -> spec_fn(nat) -> nat {
        |term: nat| readable_with(world, caller, keys, term)
    }

    spec fn read_as(
        world: World, caller: Caller, keys: Seq<nat>, edits: spec_fn(nat) -> nat, limit: nat, dictionary: Seq<nat>,
    ) -> Option<nat>
    {
        corrected(edits, limit, readable_counts(world, caller, keys), dictionary)
    }

    spec fn lists_readable_words(world: World, caller: Caller, keys: Seq<nat>, dictionary: Seq<nat>) -> bool {
        forall |term: nat| #[trigger] readable_with(world, caller, keys, term) > 0 ==> dictionary.contains(term)
    }

    #[verifier::verify]
    proof fn hidden_words_never_change_a_correction(
        left: World, right: World, caller: Caller, keys: Seq<nat>,
        edits: spec_fn(nat) -> nat, limit: nat, left_words: Seq<nat>, right_words: Seq<nat>,
    )
        requires
            distinct_places(left),
            distinct_places(right),
            agree(left, right, caller),
            lists_readable_words(left, caller, keys, left_words),
            lists_readable_words(right, caller, keys, right_words),
        ensures
            read_as(left, caller, keys, edits, limit, left_words)
                == read_as(right, caller, keys, edits, limit, right_words),
    {
        proof fn same_rows(a: World, b: World, c: Caller, q: Query, ks: Seq<nat>)
            requires distinct_places(a), distinct_places(b), agree(a, b, c),
            ensures engine_corpus(a, c, q, ks) == engine_corpus(b, c, q, ks),
            decreases ks.len(),
        {
            if ks.len() > 0 {
                same_rows(a, b, c, q, ks.drop_last());
                row_equivalent(a, c, q, ks.last());
                row_equivalent(b, c, q, ks.last());
                assert(seen(a, c, ks.last()) == seen(b, c, ks.last()));
            }
        }
        spec fn fits(edits: spec_fn(nat) -> nat, limit: nat, count: spec_fn(nat) -> nat, term: nat) -> bool {
            edits(term) <= limit && count(term) > 0
        }
        spec fn beats(edits: spec_fn(nat) -> nat, count: spec_fn(nat) -> nat, a: nat, b: nat) -> bool {
            better_spelling(spelled(edits, count, a), Some(spelled(edits, count, b)), a < b)
        }
        proof fn nearest(edits: spec_fn(nat) -> nat, limit: nat, count: spec_fn(nat) -> nat, words: Seq<nat>)
            ensures match corrected(edits, limit, count, words) {
                None => forall |i: int| 0 <= i < words.len() ==> !fits(edits, limit, count, #[trigger] words[i]),
                Some(best) => words.contains(best) && fits(edits, limit, count, best)
                    && forall |i: int| 0 <= i < words.len() && fits(edits, limit, count, #[trigger] words[i])
                        && words[i] != best ==> beats(edits, count, best, words[i]),
            },
            decreases words.len(),
        {
            if words.len() > 0 {
                let rest = words.drop_last();
                nearest(edits, limit, count, rest);
                assert forall |i: int| 0 <= i < rest.len() implies #[trigger] words[i] == rest[i] by {}
                assert(words[words.len() - 1] == words.last());
                if let Some(kept) = corrected(edits, limit, count, rest) {
                    let at = choose |i: int| 0 <= i < rest.len() && rest[i] == kept;
                    assert(words[at] == kept);
                }
            }
        }
        let a = readable_counts(left, caller, keys);
        let b = readable_counts(right, caller, keys);
        assert forall |term: nat| #[trigger] readable_with(left, caller, keys, term)
            == readable_with(right, caller, keys, term) by {
            same_rows(left, right, caller, probe(term), keys);
        }
        nearest(edits, limit, a, left_words);
        nearest(edits, limit, b, right_words);
        if let Some(best) = corrected(edits, limit, a, left_words) {
            assert(readable_with(left, caller, keys, best) == readable_with(right, caller, keys, best));
            let i = choose |i: int| 0 <= i < right_words.len() && right_words[i] == best;
            assert(right_words[i] == best && fits(edits, limit, b, right_words[i]));
        }
        if let Some(best) = corrected(edits, limit, b, right_words) {
            assert(readable_with(left, caller, keys, best) == readable_with(right, caller, keys, best));
            let i = choose |i: int| 0 <= i < left_words.len() && left_words[i] == best;
            assert(left_words[i] == best && fits(edits, limit, a, left_words[i]));
        }
    }

    pub(crate) type Closeness = spec_fn(nat, View) -> Option<int>;

    spec fn whole_view(world: World, caller: Caller, key: nat) -> Option<View> {
        if (caller.fields)(key).is_none() { seen(world, caller, key) } else { None }
    }

    spec fn ready(world: World, caller: Caller, made: spec_fn(nat) -> bool) -> bool {
        forall |key: nat| #[trigger] whole_view(world, caller, key).is_some() ==> made(key)
    }

    spec fn offered(
        world: World, caller: Caller, close: Closeness, floor: int, found: Seq<nat>, key: nat,
    ) -> Option<int> {
        match whole_view(world, caller, key) {
            Some(view) => match close(key, view) {
                Some(score) => if nearer_meaning(score, floor, None, true) && !found.contains(key) {
                    Some(score)
                } else {
                    None
                },
                None => None,
            },
            None => None,
        }
    }

    spec fn goes_ahead(
        world: World, caller: Caller, close: Closeness, floor: int, found: Seq<nat>, a: nat, b: nat,
    ) -> bool {
        match (
            offered(world, caller, close, floor, found, a),
            offered(world, caller, close, floor, found, b),
        ) {
            (Some(one), Some(other)) => nearer_meaning(one, floor, Some(other), a < b),
            _ => false,
        }
    }

    spec fn is_related(
        world: World, caller: Caller, close: Closeness, floor: int, most: nat, found: Seq<nat>, key: nat,
    ) -> bool {
        offered(world, caller, close, floor, found, key).is_some()
            && !exists |ahead: Seq<nat>| #[trigger] ahead.no_duplicates() && ahead.len() == most
                && forall |i: int| 0 <= i < ahead.len()
                    ==> goes_ahead(world, caller, close, floor, found, #[trigger] ahead[i], key)
    }

    spec fn listed(
        world: World, caller: Caller, close: Closeness, floor: int, most: nat, found: Seq<nat>,
    ) -> spec_fn(nat) -> Option<(int, u64)> {
        |key: nat| if is_related(world, caller, close, floor, most, found, key) {
            Some((
                offered(world, caller, close, floor, found, key).unwrap(),
                whole_view(world, caller, key).unwrap().version,
            ))
        } else {
            None
        }
    }

    spec fn related(
        world: World, caller: Caller, close: Closeness, made: spec_fn(nat) -> bool,
        floor: int, most: nat, found: Seq<nat>,
    ) -> Option<spec_fn(nat) -> Option<(int, u64)>>
    {
        if ready(world, caller, made) {
            Some(listed(world, caller, close, floor, most, found))
        } else {
            None
        }
    }

    #[verifier::verify]
    proof fn hidden_records_never_change_related_ones(
        left: World, right: World, caller: Caller, close: Closeness,
        left_made: spec_fn(nat) -> bool, right_made: spec_fn(nat) -> bool,
        floor: int, most: nat, found: Seq<nat>,
    )
        requires
            agree(left, right, caller),
            ready(left, caller, left_made),
            ready(right, caller, right_made),
        ensures
            related(left, caller, close, left_made, floor, most, found)
                == related(right, caller, close, right_made, floor, most, found),
    {
        assert forall |key: nat| #[trigger] whole_view(left, caller, key)
            == whole_view(right, caller, key) by {
            assert(seen(left, caller, key) == seen(right, caller, key));
        }
        assert forall |key: nat| #[trigger] offered(left, caller, close, floor, found, key)
            == offered(right, caller, close, floor, found, key) by {
            assert(whole_view(left, caller, key) == whole_view(right, caller, key));
        }
        assert forall |a: nat, b: nat| #[trigger] goes_ahead(left, caller, close, floor, found, a, b)
            == goes_ahead(right, caller, close, floor, found, a, b) by {
            assert(offered(left, caller, close, floor, found, a)
                == offered(right, caller, close, floor, found, a));
            assert(offered(left, caller, close, floor, found, b)
                == offered(right, caller, close, floor, found, b));
        }
        proof fn one_way(
            a: World, b: World, caller: Caller, close: Closeness,
            floor: int, most: nat, found: Seq<nat>, key: nat,
        )
            requires
                offered(a, caller, close, floor, found, key)
                    == offered(b, caller, close, floor, found, key),
                forall |x: nat, y: nat| #[trigger] goes_ahead(a, caller, close, floor, found, x, y)
                    == goes_ahead(b, caller, close, floor, found, x, y),
                forall |x: nat, y: nat| #[trigger] goes_ahead(b, caller, close, floor, found, x, y)
                    == goes_ahead(a, caller, close, floor, found, x, y),
                is_related(a, caller, close, floor, most, found, key),
            ensures is_related(b, caller, close, floor, most, found, key),
        {
            if exists |ahead: Seq<nat>| #[trigger] ahead.no_duplicates() && ahead.len() == most
                && forall |i: int| 0 <= i < ahead.len()
                    ==> goes_ahead(b, caller, close, floor, found, #[trigger] ahead[i], key)
            {
                let ahead = choose |ahead: Seq<nat>| #[trigger] ahead.no_duplicates() && ahead.len() == most
                    && forall |i: int| 0 <= i < ahead.len()
                        ==> goes_ahead(b, caller, close, floor, found, #[trigger] ahead[i], key);
                assert forall |i: int| 0 <= i < ahead.len() implies
                    goes_ahead(a, caller, close, floor, found, #[trigger] ahead[i], key) by {
                    assert(goes_ahead(b, caller, close, floor, found, ahead[i], key));
                }
                assert(ahead.no_duplicates());
            }
        }
        let one = listed(left, caller, close, floor, most, found);
        let other = listed(right, caller, close, floor, most, found);
        assert forall |key: nat| #[trigger] one(key) == other(key) by {
            assert(whole_view(left, caller, key) == whole_view(right, caller, key));
            assert(offered(left, caller, close, floor, found, key)
                == offered(right, caller, close, floor, found, key));
            assert forall |x: nat, y: nat| #[trigger] goes_ahead(right, caller, close, floor, found, x, y)
                == goes_ahead(left, caller, close, floor, found, x, y) by {
                assert(goes_ahead(left, caller, close, floor, found, x, y)
                    == goes_ahead(right, caller, close, floor, found, x, y));
            }
            if is_related(left, caller, close, floor, most, found, key) {
                one_way(left, right, caller, close, floor, most, found, key);
            }
            if is_related(right, caller, close, floor, most, found, key) {
                one_way(right, left, caller, close, floor, most, found, key);
            }
        }
        assert(one =~= other);
    }

    #[verifier::verify]
    proof fn withheld_match_is_absent(
        world: World, caller: Caller, query: Query, keys: Seq<nat>, key: nat,
    )
        requires only_withheld(world, caller, query, key),
        ensures
            forall |i: int| 0 <= i < search(world, caller, query, keys).hits.len()
                ==> (#[trigger] search(world, caller, query, keys).hits[i]).key != key,
            forall |i: int| 0 <= i < matching(query, engine_corpus(world, caller, query, keys)).len()
                ==> (#[trigger] matching(query, engine_corpus(world, caller, query, keys))[i]).key != key,
    {
        proof fn winning(w: World, k: nat)
            ensures
                winner(history(w, k), (w.tombstones)(k)) matches Some(at) ==> {
                    let d = stored(w, k, at);
                    &&& w.docs.contains(d) && d.key == k && d.at == at
                    &&& (w.bindings)(k) == Some(location(at)) ==> current(w, k, d)
                },
                forall |d: Doc| #[trigger] current(w, k, d)
                    ==> winner(history(w, k), (w.tombstones)(k)) == Some(d.at),
        {
            let h = history(w, k);
            let pred = |d: Doc| d.key == k;
            let docs = w.docs.filter(pred);
            let tomb = (w.tombstones)(k);
            let win = winner(h, tomb);
            revision_core::latest_live_is_maximum(h, tomb);
            assert forall |i: int| 0 <= i < w.docs.len() && (#[trigger] w.docs[i]).key == k
                && live(w.docs[i].at, tomb) implies win.is_some() && !newer(w.docs[i].at, win.unwrap()) by {
                w.docs.lemma_filter_contains(pred, i);
                let j = docs.lemma_contains_to_index(w.docs[i]);
                assert(h[j] == w.docs[i].at);
            }
            if let Some(at) = win {
                let j = h.lemma_contains_to_index(at);
                w.docs.lemma_filter_pred(pred, j);
                assert(docs.contains(docs[j]));
                w.docs.lemma_filter_contains_rev(pred, docs[j]);
                assert(docs[j].at == at);
                assert(exists |d: Doc| #[trigger] w.docs.contains(d) && d.key == k && d.at == at);
                let d = stored(w, k, at);
                assert(w.docs.contains(d) && d.key == k && d.at == at);
                assert((w.bindings)(k) == Some(location(at)) ==> current(w, k, d));
            }
            assert forall |d: Doc| #[trigger] current(w, k, d) implies win == Some(d.at) by {
                let i = w.docs.lemma_contains_to_index(d);
                assert(win.is_some() && !newer(w.docs[i].at, win.unwrap()));
                let best = stored(w, k, win.unwrap());
                let j = w.docs.lemma_contains_to_index(best);
                assert(!newer(w.docs[j].at, d.at));
                assert(best.at == d.at);
            }
        }

        proof fn no_word(fs: Seq<(nat, Seq<nat>)>, term: nat)
            requires forall |i: int| 0 <= i < fs.len() ==> !(#[trigger] fs[i]).1.contains(term),
            ensures !words(fs).contains(term),
            decreases fs.len(),
        {
            if fs.len() > 0 {
                let p = fs.drop_last();
                assert forall |i: int| 0 <= i < p.len() implies !(#[trigger] p[i]).1.contains(term) by {
                    assert(p[i] == fs[i]);
                }
                no_word(p, term);
                assert(!fs[fs.len()-1].1.contains(term));
                if words(fs).contains(term) {
                    let i = words(fs).lemma_contains_to_index(term);
                    if i < words(p).len() {
                        assert(words(p)[i] == term && words(p).contains(term));
                    } else {
                        assert(fs.last().1[i-words(p).len()] == term && fs.last().1.contains(term));
                    }
                }
            }
        }

        proof fn from_corpus(w: World, c: Caller, q: Query, ks: Seq<nat>, r: Row)
            requires engine_corpus(w, c, q, ks).contains(r),
            ensures engine_row(w, c, q, r.key) == Some(r),
            decreases ks.len(),
        {
            if ks.len() == 0 { assert(false); return; }
            let p = ks.drop_last();
            let rows = engine_corpus(w, c, q, p);
            if let Some(last) = engine_row(w, c, q, ks.last()) {
                assert(last.key == ks.last());
                vstd::seq_lib::lemma_seq_contains_after_push(rows, last, r);
                if r == last { return; }
            }
            from_corpus(w, c, q, p, r);
        }

        spec fn absent(rows: Seq<Row>, k: nat) -> bool {
            forall |i: int| 0 <= i < rows.len() ==> (#[trigger] rows[i]).key != k
        }
        proof fn placing(s: spec_fn(Row) -> int, rows: Seq<Row>, x: Row, k: nat)
            requires absent(rows, k), x.key != k,
            ensures absent(place(s, rows, x), k),
            decreases rows.len(),
        {
            if rows.len() > 0 && ahead(s, x, rows.last()) {
                assert(rows[rows.len()-1].key != k);
                assert(absent(rows.drop_last(), k));
                placing(s, rows.drop_last(), x, k);
                let p = place(s, rows.drop_last(), x);
                assert(absent(p.push(rows.last()), k));
            } else { assert(absent(rows.push(x), k)); }
        }
        proof fn sorting(s: spec_fn(Row) -> int, rows: Seq<Row>, k: nat)
            requires absent(rows, k),
            ensures absent(arranged(s, rows), k),
            decreases rows.len(),
        {
            if rows.len() > 0 {
                assert(rows[rows.len()-1].key != k);
                assert(absent(rows.drop_last(), k));
                sorting(s, rows.drop_last(), k);
                placing(s, arranged(s, rows.drop_last()), rows.last(), k);
            }
        }
        proof fn scanning(s: spec_fn(Row) -> int, b: spec_fn(Row) -> int, lim: nat, xs: Seq<Row>, top: Seq<Row>, k: nat)
            requires absent(xs, k), absent(top, k),
            ensures absent(scan(s, b, lim, xs, top), k),
            decreases xs.len(),
        {
            if xs.len() > 0 && !scan_settled(lim, top.len(), b(xs[0]), lowest(s, top)) {
                placing(s, top, xs[0], k);
                let next = clip(place(s, top, xs[0]), lim);
                assert(absent(next, k));
                assert forall |i: int| 0 <= i < xs.drop_first().len() implies
                    (#[trigger] xs.drop_first()[i]).key != k by {
                    assert(xs[i+1].key != k);
                }
                scanning(s, b, lim, xs.drop_first(), next, k);
            }
        }
        let corpus = engine_corpus(world, caller, query, keys);
        let found = matching(query, corpus);
        let pred = |r: Row| matches(query, r);
        winning(world, key);
        assert forall |i: int| 0 <= i < found.len() implies (#[trigger] found[i]).key != key by {
            let r = found[i];
            if r.key == key {
                corpus.lemma_filter_pred(pred, i);
                assert(found.contains(r));
                corpus.lemma_filter_contains_rev(pred, r);
                from_corpus(world, caller, query, keys, r);
                assert(engine_row(world, caller, query, key) == Some(r));
                let win = winner(history(world, key), (world.tombstones)(key));
                assert(win.is_some());
                let at = win.unwrap();
                let d = stored(world, key, at);
                assert((world.bindings)(key) == Some(location(at)));
                assert(current(world, key, d));
                let fs = if query.fieldwise { shown(caller, key, d.fields) } else { d.fields };
                assert(r.text == words(fs));
                let t = choose |t: int| 0 <= t < query.terms.len() && r.text.contains(#[trigger] query.terms[t]);
                let term = query.terms[t];
                assert forall |f: int| 0 <= f < fs.len() implies !(#[trigger] fs[f]).1.contains(term) by {
                    if query.fieldwise {
                        let show = |field: (nat, Seq<nat>)| permits(caller, key, field.0);
                        d.fields.lemma_filter_pred(show, f);
                        assert(fs.contains(fs[f]));
                        d.fields.lemma_filter_contains_rev(show, fs[f]);
                        let j = d.fields.lemma_contains_to_index(fs[f]);
                        assert(permits(caller, key, d.fields[j].0));
                        assert(!d.fields[j].1.contains(query.terms[t]));
                    } else {
                        assert((caller.fields)(key).is_none());
                        assert(permits(caller, key, d.fields[f].0));
                        assert(!d.fields[f].1.contains(query.terms[t]));
                    }
                }
                no_word(fs, term);
                assert(false);
            }
        }
        let b = bounder(world);
        let s = scorer(query, corpus);
        let xs = arranged(b, found);
        sorting(b, found, key);
        scanning(s, b, query.top_k, xs, Seq::empty(), key);
        let top = scan(s, b, query.top_k, xs, Seq::empty());
        assert forall |i: int| 0 <= i < hits(query, corpus, top).len() implies
            (#[trigger] hits(query, corpus, top)[i]).key != key by {
            assert(top[i].key != key);
        }
    }

    spec fn entry(key: nat, version: u64, doc_id: u32, fields: Seq<(nat, Seq<nat>)>) -> Doc {
        Doc { key, at: LiveDocRef { version, commit_seq: 1, segment_idx: 0, doc_id }, fields }
    }

    spec fn example(secret: nat, slack: int) -> World {
        World {
            docs: seq![
                entry(0, 1, 0, seq![(0, seq![7]), (1, seq![secret])]),
                entry(1, 2, 1, seq![(0, seq![7, 7])]),
                entry(1, 1, 2, seq![(0, seq![7, 7, 7])]),
                entry(2, 1, 3, seq![(0, seq![7, 7, 7, secret])]),
                entry(3, 1, 4, seq![(0, seq![7, 7, 7])]),
            ],
            tombstones: |key: nat| if key == 3 { Some(1u64) } else { None },
            bindings: |key: nat| if key == 0 {
                Some(DocumentBinding { segment_idx: 0, doc_id: 0, version: 1 })
            } else if key == 1 {
                Some(DocumentBinding { segment_idx: 0, doc_id: 1, version: 2 })
            } else if key == 2 {
                Some(DocumentBinding { segment_idx: 0, doc_id: 3, version: 1 })
            } else if key == 3 {
                Some(DocumentBinding { segment_idx: 0, doc_id: 4, version: 1 })
            } else {
                None
            },
            bounds: |key: nat| if key == 1 { 2 + slack } else { 1 + slack },
        }
    }

    spec fn reader() -> Caller {
        Caller {
            reads: |key: nat| key != 2,
            fields: |key: nat| if key == 0 { Some(|field: nat| field == 0) } else { None },
        }
    }

    spec fn occurrences(text: Seq<nat>, term: nat) -> nat {
        text.filter(|word: nat| word == term).len()
    }

    spec fn asks(term: nat) -> Query {
        Query {
            terms: seq![term],
            filter: None,
            fieldwise: true,
            top_k: 1,
            weigh: |corpus: Seq<Row>, row: Row| occurrences(row.text, term) as int,
        }
    }

    spec fn all_keys() -> Seq<nat> {
        seq![0, 1, 2, 3]
    }

    spec fn best() -> Response {
        Response { hits: seq![Hit { key: 1, score: 2, version: 2 }], total: 2 }
    }

    #[verifier::verify]
    proof fn hidden_change_witness()
        ensures
            example(8, 0) != example(9, 3),
            distinct_places(example(8, 0)) && distinct_places(example(9, 3)),
            covers(example(8, 0), all_keys()) && covers(example(9, 3), all_keys()),
            bounded(example(8, 0), reader(), asks(7), all_keys()),
            bounded(example(9, 3), reader(), asks(7), all_keys()),
            agree(example(8, 0), example(9, 3), reader()),
            search(example(8, 0), reader(), asks(7), all_keys()) == best(),
            search(example(9, 3), reader(), asks(7), all_keys()) == best(),
    {
        proof fn identity(w: World, i: int)
            requires distinct_places(w), 0 <= i < w.docs.len(),
            ensures stored(w, w.docs[i].key, w.docs[i].at) == w.docs[i],
        {
            let d = w.docs[i];
            assert(w.docs.contains(d));
            assert(exists |e: Doc| #[trigger] w.docs.contains(e) && e.key == d.key && e.at == d.at);
            let e = stored(w, d.key, d.at);
            let j = w.docs.lemma_contains_to_index(e);
            if i < j { assert(w.docs[i].at != w.docs[j].at); }
            if j < i { assert(w.docs[j].at != w.docs[i].at); }
            assert(i == j);
        }

        proof fn example_rows(secret: nat, slack: int, term: nat)
            ensures
                distinct_places(example(secret, slack)),
                covers(example(secret, slack), all_keys()),
                engine_corpus(example(secret, slack), reader(), asks(term), all_keys()) == seq![
                    Row { key: 0, version: 1, text: seq![7] },
                    Row { key: 1, version: 2, text: seq![7, 7] },
                ],
        {
            let w = example(secret, slack);
            let ks = all_keys();
            let ds = w.docs;
            let c = reader();
            let q = asks(term);
            assert forall |i: int| 0 <= i < ds.len() implies (#[trigger] ds[i]).at.doc_id == i
                && ks.contains(ds[i].key) by {
                assert(i == 0 || i == 1 || i == 2 || i == 3 || i == 4);
                assert(ks[0] == 0 && ks[1] == 1 && ks[2] == 2 && ks[3] == 3);
            }
            assert forall |i: int| 0 <= i < ks.len() implies #[trigger] ks[i] == i by {
                assert(i == 0 || i == 1 || i == 2 || i == 3);
            }
            assert(ks.no_duplicates() && distinct_places(w));
            identity(w, 0);
            identity(w, 1);
            reveal_with_fuel(Seq::<Doc>::filter, 6);
            assert(history(w, 0) =~= seq![ds[0].at]);
            assert(history(w, 1) =~= seq![ds[1].at, ds[2].at]);
            assert(history(w, 3) =~= seq![ds[4].at]);
            reveal_with_fuel(winner, 3);
            assert(winner(history(w, 0), None) == Some(ds[0].at));
            assert(winner(history(w, 1), None) == Some(ds[1].at));
            assert(winner(history(w, 3), Some(1u64)) == None);
            reveal_with_fuel(Seq::<(nat, Seq<nat>)>::filter, 3);
            reveal_with_fuel(words, 3);
            assert(shown(c, 0, ds[0].fields) =~= seq![(0nat, seq![7nat])]);
            assert(shown(c, 1, ds[1].fields) =~= ds[1].fields);
            assert(words(shown(c, 0, ds[0].fields)) =~= seq![7nat]);
            assert(words(shown(c, 1, ds[1].fields)) =~= seq![7nat, 7nat]);
            let a = Row { key: 0, version: 1, text: seq![7] };
            let b = Row { key: 1, version: 2, text: seq![7, 7] };
            assert(engine_row(w, c, q, 0) == Some(a));
            assert(engine_row(w, c, q, 1) == Some(b));
            assert(engine_row(w, c, q, 2).is_none());
            assert(engine_row(w, c, q, 3).is_none());
            reveal_with_fuel(collect, 5);
            assert(engine_corpus(w, c, q, ks) =~= seq![a, b]);
        }

        proof fn observation(secret: nat, slack: int, k: nat)
            ensures seen(example(secret, slack), reader(), k) == if k == 0 {
                Some(View { version: 1, fields: seq![(0, seq![7])] })
            } else if k == 1 {
                Some(View { version: 2, fields: seq![(0, seq![7, 7])] })
            } else { None },
        {
            let w = example(secret, slack);
            let ds = w.docs;
            let c = reader();
            assert forall |d: Doc| #[trigger] current(w, k, d) implies
                (k == 0 && d == ds[0]) || (k == 1 && d == ds[1]) || (k == 2 && d == ds[3]) by {
                let i = ds.lemma_contains_to_index(d);
                assert(i == 0 || i == 1 || i == 2 || i == 3 || i == 4);
                if i == 2 { assert((w.bindings)(k) != Some(location(d.at))); }
                if i == 4 { assert(!live(d.at, (w.tombstones)(k))); }
            }
            if k <= 1 {
                let d = ds[k as int];
                assert(k == 0 || k == 1);
                assert(ds.contains(d));
                assert forall |i: int| 0 <= i < ds.len() && (#[trigger] ds[i]).key == k
                    && live(ds[i].at, (w.tombstones)(k)) implies !newer(ds[i].at, d.at) by {
                    assert(i == 0 || i == 1 || i == 2 || i == 3 || i == 4);
                }
                assert(current(w, k, d));
                assert(exists |doc: Doc| #[trigger] current(w, k, doc));
                let chosen = choose |doc: Doc| #[trigger] current(w, k, doc);
                assert(chosen == d);
                reveal_with_fuel(Seq::<(nat, Seq<nat>)>::filter, 3);
                if k == 0 {
                    assert(shown(c, k, d.fields) =~= seq![(0nat, seq![7nat])]);
                } else {
                    assert(shown(c, k, d.fields) =~= seq![(0nat, seq![7nat, 7nat])]);
                }
            }
        }
        proof fn response(secret: nat, slack: int)
            requires slack >= 0,
            ensures
                distinct_places(example(secret, slack)), covers(example(secret, slack), all_keys()),
                bounded(example(secret, slack), reader(), asks(7), all_keys()),
                search(example(secret, slack), reader(), asks(7), all_keys()) == best(),
        {
            example_rows(secret, slack, 7);
            let w = example(secret, slack);
            let c = reader();
            let q = asks(7);
            let ks = all_keys();
            let corpus = engine_corpus(w, c, q, ks);
            let a = corpus[0];
            let b = corpus[1];
            let s = scorer(q, corpus);
            reveal_with_fuel(Seq::<nat>::filter, 3);
            assert(s(a) == 1 && s(b) == 2);
            assert forall |i: int| 0 <= i < corpus.len() implies
                (q.weigh)(corpus, #[trigger] corpus[i]) <= (w.bounds)(corpus[i].key) by {
                assert(i == 0 || i == 1);
            }
            assert(q.terms[0] == a.text[0] && q.terms[0] == b.text[0]);
            assert(matches(q, a) && matches(q, b));
            reveal_with_fuel(Seq::<Row>::filter, 3);
            assert(matching(q, corpus) =~= corpus);
            reveal_with_fuel(arranged, 3);
            reveal_with_fuel(place, 3);
            let xs = arranged(bounder(w), corpus);
            assert(xs =~= seq![b, a]);
            assert(clip(place(s, Seq::empty(), b), 1) =~= seq![b]);
            assert(clip(place(s, seq![b], a), 1) =~= seq![b]);
            reveal_with_fuel(scan, 3);
            assert(scan(s, bounder(w), 1, xs, Seq::empty()) =~= seq![b]);
            assert(hits(q, corpus, seq![b]) =~= best().hits);
        }
        response(8, 0);
        response(9, 3);
        assert((example(8, 0).bounds)(0) != (example(9, 3).bounds)(0));
        assert forall |k: nat| #[trigger] seen(example(8, 0), reader(), k) == seen(example(9, 3), reader(), k) by {
            observation(8, 0, k);
            observation(9, 3, k);
        }
    }

    spec fn tied() -> World {
        World {
            docs: seq![entry(0, 1, 0, seq![(0, seq![7, 7])]), entry(1, 1, 1, seq![(0, seq![7, 7])]),
                entry(2, 1, 2, seq![(0, seq![7])])],
            tombstones: |key: nat| None,
            bindings: |key: nat| if key < 3 {
                Some(DocumentBinding { segment_idx: 0, doc_id: key as u32, version: 1 })
            } else {
                None
            },
            bounds: |key: nat| if key == 1 { 3 } else if key == 0 { 2 } else { 1 },
        }
    }

    spec fn everyone() -> Caller {
        Caller { reads: |key: nat| true, fields: |key: nat| None }
    }

    #[verifier::verify]
    proof fn tied_bound_witness()
        ensures
            distinct_places(tied()) && covers(tied(), seq![0, 1, 2]),
            bounded(tied(), everyone(), asks(7), seq![0, 1, 2]),
            !scan_settled(1, 1, 2, Some(2)),
            scan_settled(1, 1, 1, Some(2)),
            search(tied(), everyone(), asks(7), seq![0, 1, 2])
                == (Response { hits: seq![Hit { key: 0, score: 2, version: 1 }], total: 3 }),
    {
        proof fn identity(w: World, i: int)
            requires distinct_places(w), 0 <= i < w.docs.len(),
            ensures stored(w, w.docs[i].key, w.docs[i].at) == w.docs[i],
        {
            let d = w.docs[i];
            assert(w.docs.contains(d));
            assert(exists |e: Doc| #[trigger] w.docs.contains(e) && e.key == d.key && e.at == d.at);
            let e = stored(w, d.key, d.at);
            let j = w.docs.lemma_contains_to_index(e);
            if i < j { assert(w.docs[i].at != w.docs[j].at); }
            if j < i { assert(w.docs[j].at != w.docs[i].at); }
            assert(i == j);
        }

        spec fn rows() -> Seq<Row> {
            seq![
                Row { key: 0, version: 1, text: seq![7, 7] },
                Row { key: 1, version: 1, text: seq![7, 7] },
                Row { key: 2, version: 1, text: seq![7] },
            ]
        }

        proof fn placement()
            ensures distinct_places(tied()), covers(tied(), seq![0, 1, 2]),
        {
            let docs = tied().docs;
            let ks = seq![0nat, 1nat, 2nat];
            assert forall |i: int| 0 <= i < ks.len() implies #[trigger] ks[i] == i by {
                assert(i == 0 || i == 1 || i == 2);
            }
            assert forall |i: int| 0 <= i < docs.len() implies (#[trigger] docs[i]).key == i
                && ks.contains(docs[i].key) by {
                assert(i == 0 || i == 1 || i == 2);
                assert(ks[i] == docs[i].key);
            }
        }

        proof fn one_row(k: nat)
            requires k < 3, distinct_places(tied()),
            ensures engine_row(tied(), everyone(), asks(7), k) == Some(rows()[k as int]),
        {
            let w = tied();
            let c = everyone();
            let d = w.docs[k as int];
            assert(k == 0 || k == 1 || k == 2);
            identity(w, k as int);
            assert(history(w, k) =~= seq![d.at]) by {
                reveal_with_fuel(Seq::<Doc>::filter, 4);
            }
            assert(winner(history(w, k), None) == Some(d.at)) by {
                reveal_with_fuel(winner, 2);
            }
            assert(shown(c, k, d.fields) =~= d.fields) by {
                reveal_with_fuel(Seq::<(nat, Seq<nat>)>::filter, 2);
            }
            assert(words(d.fields) =~= d.fields[0].1) by {
                reveal_with_fuel(words, 2);
            }
        }

        proof fn corpus()
            requires distinct_places(tied()),
            ensures engine_corpus(tied(), everyone(), asks(7), seq![0, 1, 2]) == rows(),
        {
            one_row(0);
            one_row(1);
            one_row(2);
            reveal_with_fuel(collect, 4);
            assert(engine_corpus(tied(), everyone(), asks(7), seq![0, 1, 2]) =~= rows());
        }

        proof fn weights()
            ensures
                forall |i: int| 0 <= i < 3 ==> scorer(asks(7), rows())(#[trigger] rows()[i]) == if i == 2 { 1int } else { 2int },
                matching(asks(7), rows()) == rows(),
        {
            let q = asks(7);
            assert forall |i: int| 0 <= i < 3 implies
                scorer(q, rows())(#[trigger] rows()[i]) == if i == 2 { 1int } else { 2int } by {
                assert(i == 0 || i == 1 || i == 2);
                reveal_with_fuel(Seq::<nat>::filter, 3);
            }
            assert forall |i: int| 0 <= i < 3 implies matches(q, #[trigger] rows()[i]) by {
                assert(i == 0 || i == 1 || i == 2);
                assert(rows()[i].text[0] == q.terms[0]);
            }
            assert(matching(q, rows()) =~= rows()) by {
                reveal_with_fuel(Seq::<Row>::filter, 4);
            }
        }

        proof fn ranking(s: spec_fn(Row) -> int, bound: spec_fn(Row) -> int, a: Row, b: Row, d: Row)
            requires
                a.key == 0, b.key == 1, d.key == 2,
                s(a) == 2, s(b) == 2, s(d) == 1,
                bound(a) == 2, bound(b) == 3, bound(d) == 1,
            ensures scan(s, bound, 1, arranged(bound, seq![a, b, d]), Seq::empty()) == seq![a],
        {
            let none = Seq::<Row>::empty();
            assert(arranged(bound, seq![a, b, d]) =~= seq![b, a, d]) by {
                assert(seq![a, b, d].drop_last() =~= seq![a, b]);
                assert(seq![a, b].drop_last() =~= seq![a]);
                assert(seq![a].drop_last() =~= none);
                assert(arranged(bound, none) =~= none);
                assert(place(bound, none, a) =~= seq![a]);
                assert(arranged(bound, seq![a]) =~= seq![a]);
                assert(place(bound, none, b) =~= seq![b]);
                assert(place(bound, seq![a], b) =~= seq![b, a]);
                assert(arranged(bound, seq![a, b]) =~= seq![b, a]);
                assert(place(bound, seq![b, a], d) =~= seq![b, a, d]);
            }
            assert(seq![b, a, d].drop_first() =~= seq![a, d]);
            assert(seq![a, d].drop_first() =~= seq![d]);
            assert(clip(place(s, none, b), 1) =~= seq![b]);
            assert(seq![b].drop_last() =~= none);
            assert(place(s, none, a) =~= seq![a]);
            assert(clip(place(s, seq![b], a), 1) =~= seq![a]);
            assert(scan(s, bound, 1, seq![d], seq![a]) == seq![a]);
            assert(scan(s, bound, 1, seq![a, d], seq![b]) == seq![a]);
            assert(scan(s, bound, 1, seq![b, a, d], none) == seq![a]);
        }

        placement();
        corpus();
        weights();
        let q = asks(7);
        let s = scorer(q, rows());
        let bound = bounder(tied());
        let (a, b, d) = (rows()[0], rows()[1], rows()[2]);
        assert(s(a) == 2 && s(b) == 2 && s(d) == 1);
        assert forall |i: int| 0 <= i < 3 implies
            (q.weigh)(rows(), #[trigger] rows()[i]) <= (tied().bounds)(rows()[i].key) by {
            assert(i == 0 || i == 1 || i == 2);
            assert(s(rows()[i]) == (q.weigh)(rows(), rows()[i]));
        }
        ranking(s, bound, a, b, d);
        assert(rows() =~= seq![a, b, d]);
        assert(hits(q, rows(), seq![a]) =~= seq![Hit { key: 0, score: 2, version: 1 }]);
    }

    #[verifier::verify]
    proof fn withheld_term_witness()
        ensures
            words(example(8, 0).docs[0].fields).contains(8),
            only_withheld(example(8, 0), reader(), asks(8), 0),
            search(example(8, 0), reader(), asks(8), all_keys())
                == (Response { hits: Seq::empty(), total: 0 }),
            search(example(8, 0), reader(), asks(7), all_keys()) == best(),
    {
        proof fn identity(w: World, i: int)
            requires distinct_places(w), 0 <= i < w.docs.len(),
            ensures stored(w, w.docs[i].key, w.docs[i].at) == w.docs[i],
        {
            let d = w.docs[i];
            assert(w.docs.contains(d));
            assert(exists |e: Doc| #[trigger] w.docs.contains(e) && e.key == d.key && e.at == d.at);
            let e = stored(w, d.key, d.at);
            let j = w.docs.lemma_contains_to_index(e);
            if i < j { assert(w.docs[i].at != w.docs[j].at); }
            if j < i { assert(w.docs[j].at != w.docs[i].at); }
            assert(i == j);
        }

        proof fn example_rows(secret: nat, slack: int, term: nat)
            ensures
                distinct_places(example(secret, slack)),
                covers(example(secret, slack), all_keys()),
                engine_corpus(example(secret, slack), reader(), asks(term), all_keys()) == seq![
                    Row { key: 0, version: 1, text: seq![7] },
                    Row { key: 1, version: 2, text: seq![7, 7] },
                ],
        {
            let w = example(secret, slack);
            let ks = all_keys();
            let ds = w.docs;
            let c = reader();
            let q = asks(term);
            assert forall |i: int| 0 <= i < ds.len() implies (#[trigger] ds[i]).at.doc_id == i
                && ks.contains(ds[i].key) by {
                assert(i == 0 || i == 1 || i == 2 || i == 3 || i == 4);
                assert(ks[0] == 0 && ks[1] == 1 && ks[2] == 2 && ks[3] == 3);
            }
            assert forall |i: int| 0 <= i < ks.len() implies #[trigger] ks[i] == i by {
                assert(i == 0 || i == 1 || i == 2 || i == 3);
            }
            assert(ks.no_duplicates() && distinct_places(w));
            identity(w, 0);
            identity(w, 1);
            reveal_with_fuel(Seq::<Doc>::filter, 6);
            assert(history(w, 0) =~= seq![ds[0].at]);
            assert(history(w, 1) =~= seq![ds[1].at, ds[2].at]);
            assert(history(w, 3) =~= seq![ds[4].at]);
            reveal_with_fuel(winner, 3);
            assert(winner(history(w, 0), None) == Some(ds[0].at));
            assert(winner(history(w, 1), None) == Some(ds[1].at));
            assert(winner(history(w, 3), Some(1u64)) == None);
            reveal_with_fuel(Seq::<(nat, Seq<nat>)>::filter, 3);
            reveal_with_fuel(words, 3);
            assert(shown(c, 0, ds[0].fields) =~= seq![(0nat, seq![7nat])]);
            assert(shown(c, 1, ds[1].fields) =~= ds[1].fields);
            assert(words(shown(c, 0, ds[0].fields)) =~= seq![7nat]);
            assert(words(shown(c, 1, ds[1].fields)) =~= seq![7nat, 7nat]);
            let a = Row { key: 0, version: 1, text: seq![7] };
            let b = Row { key: 1, version: 2, text: seq![7, 7] };
            assert(engine_row(w, c, q, 0) == Some(a));
            assert(engine_row(w, c, q, 1) == Some(b));
            assert(engine_row(w, c, q, 2).is_none());
            assert(engine_row(w, c, q, 3).is_none());
            reveal_with_fuel(collect, 5);
            assert(engine_corpus(w, c, q, ks) =~= seq![a, b]);
        }

        hidden_change_witness();
        example_rows(8, 0, 8);
        let w = example(8, 0);
        let ds = w.docs;
        let c = reader();
        let q = asks(8);
        let corpus = engine_corpus(w, c, q, all_keys());
        reveal_with_fuel(words, 3);
        assert(words(ds[0].fields) =~= seq![7nat, 8nat]);
        assert(words(ds[0].fields)[1] == 8);
        assert forall |doc: Doc, f: int, t: int| #[trigger] current(w, 0, doc)
            && 0 <= f < doc.fields.len() && permits(c, 0, doc.fields[f].0) && 0 <= t < q.terms.len()
            implies !(#[trigger] doc.fields[f]).1.contains(#[trigger] q.terms[t]) by {
            let i = ds.lemma_contains_to_index(doc);
            assert(i == 0 || i == 1 || i == 2 || i == 3 || i == 4);
            assert(i == 0);
            assert(f == 0 || f == 1);
            assert(f == 0 && t == 0);
            assert(doc.fields[f].1[0] == 7);
        }
        assert forall |i: int| 0 <= i < corpus.len() implies !matches(q, #[trigger] corpus[i]) by {
            assert(i == 0 || i == 1);
            if matches(q, corpus[i]) {
                let t = choose |t: int| 0 <= t < q.terms.len() && corpus[i].text.contains(#[trigger] q.terms[t]);
                let j = corpus[i].text.lemma_contains_to_index(q.terms[t]);
                assert(t == 0 && (j == 0 || j == 1));
                assert(corpus[i].text[j] == 7);
            }
        }
        corpus.lemma_all_neg_filter_empty(|r: Row| matches(q, r));
        assert(matching(q, corpus).len() == 0);
        assert(search(w, c, q, all_keys()).hits =~= Seq::<Hit>::empty());
    }
}
