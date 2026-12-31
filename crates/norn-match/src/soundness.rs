#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {

pub enum Scalar {
    Bit(bool),
    Integer(int),
    Units(int),
    Variant(Seq<u8>),
    Text(Seq<u8>),
    Absent,
}

pub struct Cell {
    pub depth: nat,
    pub value: Scalar,
}

pub enum Pattern {
    Wild(nat),
    Literal(Cell),
    Members(nat, Set<Scalar>),
    Interval(nat, int, int),
}

pub struct Arm {
    pub pats: Seq<Pattern>,
    pub guarded: bool,
}

pub enum Policy { First, Unique, Collect }

pub type Region = Seq<Set<Cell>>;

pub struct Table {
    pub columns: Region,
    pub arms: Seq<Arm>,
    pub policy: Policy,
}

pub struct Row {
    pub values: Seq<Cell>,
    pub guards: Set<int>,
}

pub enum Node {
    Leaf(Option<int>),
    Guard(int, int),
    Test(int, Map<int, int>),
    Collect(Seq<(int, bool)>),
}

pub struct Tree {
    pub encoders: Seq<Map<Cell, int>>,
    pub nodes: Seq<Node>,
    pub root: int,
    pub collect: bool,
}

pub open spec fn holds(p: Pattern, x: Cell) -> bool {
    match p {
        Pattern::Wild(d) => x.depth >= d,
        Pattern::Literal(y) => x == y,
        Pattern::Members(d, s) => x.depth == d && s.contains(x.value),
        Pattern::Interval(d, lo, hi) => x.depth == d && match x.value {
            Scalar::Integer(n) => lo <= n <= hi,
            Scalar::Units(n) => lo <= n <= hi,
            _ => false,
        },
    }
}

pub open spec fn inside(b: Region, r: Row) -> bool {
    r.values.len() == b.len()
    && forall|c: int| 0 <= c < b.len() ==> b[c].contains(r.values[c])
}

pub open spec fn fits(a: Arm, r: Row) -> bool {
    a.pats.len() == r.values.len()
    && forall|c: int| 0 <= c < a.pats.len() ==> holds(a.pats[c], r.values[c])
}

pub open spec fn matches_arm(t: Table, r: Row, i: int) -> bool {
    0 <= i < t.arms.len() && fits(t.arms[i], r)
    && (!t.arms[i].guarded || r.guards.contains(i))
}

pub open spec fn first(ids: Seq<int>) -> Option<int> {
    if ids.len() == 0 { None } else { Some(ids[0]) }
}

pub open spec fn source_hits(t: Table, r: Row) -> Seq<int> {
    Seq::new(t.arms.len(), |i: int| i).filter(|i: int| matches_arm(t, r, i))
}

pub open spec fn eval_table_spec(table: Table, row: Row) -> Option<int> {
    first(source_hits(table, row))
}

pub open spec fn target(g: Tree, c: int, edges: Map<int, int>, x: Cell) -> Option<int> {
    if 0 <= c < g.encoders.len() && g.encoders[c].dom().contains(x)
        && edges.dom().contains(g.encoders[c][x]) {
        Some(edges[g.encoders[c][x]])
    } else { None }
}

pub open spec fn walk(g: Tree, id: int, r: Row, fuel: nat) -> Option<Seq<int>>
    decreases fuel,
{
    if fuel == 0 || id < 0 || id >= g.nodes.len() { None }
    else {
        match g.nodes[id] {
            Node::Leaf(a) => if g.collect { None } else {
                Some(match a { Some(i) => seq![i], None => Seq::empty() })
            },
            Node::Guard(i, next) => if g.collect { None }
                else if r.guards.contains(i) { Some(seq![i]) }
                else { walk(g, next, r, (fuel - 1) as nat) },
            Node::Test(c, edges) => if 0 <= c < r.values.len() {
                match target(g, c, edges, r.values[c]) {
                    Some(next) => walk(g, next, r, (fuel - 1) as nat),
                    None => None,
                }
            } else { None },
            Node::Collect(items) => if g.collect {
                Some(items.filter(|p: (int, bool)| !p.1 || r.guards.contains(p.0))
                    .map_values(|p: (int, bool)| p.0))
            } else { None },
        }
    }
}

pub open spec fn eval_tree_spec(tree: Tree, row: Row) -> Option<int> {
    match walk(tree, tree.root, row, tree.nodes.len()) {
        Some(ids) => first(ids),
        None => None,
    }
}

pub open spec fn covers(a: Arm, b: Region) -> bool {
    a.pats.len() == b.len()
    && forall|c: int, x: Cell| 0 <= c < b.len() && b[c].contains(x)
        ==> holds(a.pats[c], x)
}

pub open spec fn apart(p: Pattern, column: Set<Cell>) -> bool {
    forall|x: Cell| #[trigger] column.contains(x) ==> !holds(p, x)
}

pub open spec fn separate(p: Pattern, q: Pattern, column: Set<Cell>) -> bool {
    forall|x: Cell| #[trigger] column.contains(x) ==> !(holds(p, x) && holds(q, x))
}

pub open spec fn excluded(a: Arm, b: Region) -> bool {
    exists|c: int| 0 <= c < b.len() && c < a.pats.len() && #[trigger] apart(a.pats[c], b[c])
}

pub open spec fn candidates(t: Table, b: Region, start: int) -> Seq<int> {
    Seq::new(t.arms.len(), |i: int| i).filter(|i: int| start <= i && !excluded(t.arms[i], b))
}

pub open spec fn branch(g: Tree, b: Region, c: int, edges: Map<int, int>, next: int) -> Region {
    b.update(c, b[c].filter(|x: Cell| target(g, c, edges, x) == Some(next)))
}

pub open spec fn derivation(t: Table, g: Tree, id: int, b: Region, start: int, fuel: nat) -> bool
    decreases fuel,
{
    let live = candidates(t, b, start);
    fuel > 0 && 0 <= id < g.nodes.len() && match g.nodes[id] {
        Node::Leaf(None) => !g.collect && live.len() == 0,
        Node::Leaf(Some(i)) => !g.collect && first(live) == Some(i)
            && !t.arms[i].guarded && covers(t.arms[i], b),
        Node::Guard(i, next) => !g.collect && first(live) == Some(i)
            && t.arms[i].guarded && covers(t.arms[i], b)
            && derivation(t, g, next, b, i + 1, (fuel - 1) as nat),
        Node::Test(c, edges) => 0 <= c < b.len() && forall|x: Cell| b[c].contains(x) ==>
            match target(g, c, edges, x) {
                None => false,
                Some(next) => derivation(t, g, next, branch(g, b, c, edges, next),
                    start, (fuel - 1) as nat),
            },
        Node::Collect(items) => g.collect
            && items == live.map_values(|i: int| (i, t.arms[i].guarded))
            && forall|k: int| 0 <= k < live.len() ==> covers(t.arms[live[k]], b),
    }
}

pub open spec fn compiled(t: Table, g: Tree) -> bool {
    g.collect == (t.policy == Policy::Collect) && g.encoders.len() == t.columns.len()
    && ((exists|c: int| 0 <= c < t.columns.len() && t.columns[c] == Set::empty())
        || derivation(t, g, g.root, t.columns, 0, g.nodes.len()))
}

pub enum Coverage { Complete, Missing, TooLarge }

pub struct Report {
    pub coverage: Coverage,
    pub pairs: Seq<(int, int)>,
}

pub open spec fn coverage_certificate(t: Table, boxes: Set<Region>) -> bool {
    (forall|r: Row| #[trigger] inside(t.columns, r) ==>
        exists|b: Region| #[trigger] boxes.contains(b) && inside(b, r))
    && (forall|b: Region| #[trigger] boxes.contains(b) ==>
        exists|i: int| 0 <= i < t.arms.len() && !t.arms[i].guarded
            && #[trigger] covers(t.arms[i], b))
}

pub open spec fn pair_certificate(t: Table, pairs: Seq<(int, int)>) -> bool {
    forall|i: int, j: int| #![trigger pairs.contains((i, j))]
        0 <= i < j < t.arms.len() && !pairs.contains((i, j)) ==>
        exists|c: int| 0 <= c < t.columns.len() && c < t.arms[i].pats.len()
            && c < t.arms[j].pats.len()
            && #[trigger] separate(t.arms[i].pats[c], t.arms[j].pats[c], t.columns[c])
}

pub open spec fn analyzed(t: Table, report: Report) -> bool {
    (report.coverage == Coverage::Complete ==>
        exists|boxes: Set<Region>| coverage_certificate(t, boxes))
    && (t.policy == Policy::Unique && report.coverage != Coverage::TooLarge
        ==> pair_certificate(t, report.pairs))
}

pub enum Event {
    Expand,
    Intern(Node),
    Finish(int, Seq<Map<Cell, int>>, bool),
    Reject,
}

pub type Events = spec_fn(nat) -> Event;

pub open spec fn run(events: Events, at: nat, expansions: nat, slots: nat, nodes: Seq<Node>)
    -> Result<Tree, ()>
    decreases expansions + slots,
{
    match events(at) {
        Event::Expand => if expansions == 0 { Err(()) } else {
            run(events, at + 1, (expansions - 1) as nat, slots, nodes)
        },
        Event::Intern(n) => if slots == 0 { Err(()) } else {
            run(events, at + 1, expansions, (slots - 1) as nat, nodes.push(n))
        },
        Event::Finish(root, encoders, collect) => if 0 <= root < nodes.len() {
            Ok(Tree { encoders, nodes, root, collect })
        } else { Err(()) },
        Event::Reject => Err(()),
    }
}

pub open spec fn compile_run(events: Events, max_nodes: nat) -> Result<Tree, ()> {
    run(events, 0, max_nodes, max_nodes, Seq::empty())
}

pub open spec fn cell(value: Scalar) -> Cell {
    Cell { depth: 0, value }
}

pub open spec fn plain(pats: Seq<Pattern>) -> Arm {
    Arm { pats, guarded: false }
}

pub open spec fn useful(t: Table, pairs: Seq<(int, int)>) -> bool {
    analyzed(t, Report { coverage: Coverage::Complete, pairs })
    && pair_certificate(t, pairs)
    && (exists|events: Events, tree: Tree|
        #![trigger compile_run(events, 4096), compiled(t, tree)]
        compile_run(events, 4096) == Ok(tree)
        && compiled(t, tree) && 0 < tree.nodes.len() <= 4096)
    && (exists|r: Row| inside(t.columns, r))
}

pub open spec fn routing_table() -> Table {
    let a = cell(Scalar::Variant(seq![97u8]));
    let b = cell(Scalar::Variant(seq![98u8]));
    let c = cell(Scalar::Variant(seq![99u8]));
    let lo = cell(Scalar::Bit(false));
    let hi = cell(Scalar::Bit(true));
    Table {
        policy: Policy::Unique,
        columns: seq![set![a, b, c], set![lo, hi]],
        arms: seq![
            plain(seq![Pattern::Literal(a), Pattern::Literal(lo)]),
            plain(seq![Pattern::Literal(a), Pattern::Literal(hi)]),
            plain(seq![Pattern::Literal(b), Pattern::Wild(0)]),
            plain(seq![Pattern::Literal(c), Pattern::Wild(0)]),
        ],
    }
}

pub open spec fn priority_table() -> Table {
    let hi = cell(Scalar::Bit(true));
    Table {
        policy: Policy::First,
        columns: seq![set![cell(Scalar::Bit(false)), hi]],
        arms: seq![plain(seq![Pattern::Wild(0)]), plain(seq![Pattern::Literal(hi)])],
    }
}

pub open spec fn interval_table() -> Table {
    Table {
        policy: Policy::First,
        columns: seq![vstd::set_lib::set_int_range(-3, 4).map(|v: int| cell(Scalar::Integer(v)))],
        arms: seq![plain(seq![Pattern::Interval(0, -2, 1)]), plain(seq![Pattern::Wild(0)])],
    }
}

pub open spec fn reachable(t: Table, i: int) -> bool {
    exists|r: Row| inside(t.columns, r) && eval_table_spec(t, r) == Some(i)
}

proof fn listed(s: Seq<int>, p: spec_fn(int) -> bool)
    requires forall|k: int| 0 <= k < s.len() ==> #[trigger] s[k] == k,
    ensures
        forall|x: int, y: int| 0 <= x < y < s.filter(p).len()
            ==> #[trigger] s.filter(p)[x] < #[trigger] s.filter(p)[y],
        forall|x: int| 0 <= x < s.filter(p).len()
            ==> 0 <= #[trigger] s.filter(p)[x] < s.len() && p(s.filter(p)[x]),
        forall|k: int| 0 <= k < s.len() && p(k) ==> #[trigger] s.filter(p).contains(k),
    decreases s.len(),
{
    reveal(Seq::filter);
    let f = s.filter(p);
    if s.len() > 0 {
        let rest = s.drop_last();
        let n = s.len() - 1;
        assert(s.last() == s[n]);
        assert(s[n] == n);
        assert forall|k: int| 0 <= k < rest.len() implies #[trigger] rest[k] == k by {
            assert(s[k] == k);
        }
        listed(rest, p);
        let g = rest.filter(p);
        assert(f == if p(n) { g.push(n) } else { g });
        assert forall|k: int| 0 <= k < s.len() && p(k) implies #[trigger] f.contains(k) by {
            if k == n {
                assert(f[g.len() as int] == k);
            } else {
                assert(g.contains(k));
                let w = choose|w: int| 0 <= w < g.len() && g[w] == k;
                assert(f[w] == k);
            }
        }
    }
}

proof fn same(a: Seq<int>, b: Seq<int>)
    requires
        forall|x: int, y: int| 0 <= x < y < a.len() ==> #[trigger] a[x] < #[trigger] a[y],
        forall|x: int, y: int| 0 <= x < y < b.len() ==> #[trigger] b[x] < #[trigger] b[y],
        forall|k: int| #![trigger a.contains(k)] #![trigger b.contains(k)]
            a.contains(k) <==> b.contains(k),
    ensures a == b,
    decreases a.len(),
{
    if a.len() == 0 {
        if b.len() > 0 {
            assert(b.contains(b[0]));
            assert(a.contains(b[0]));
        }
        assert(a =~= b);
    } else {
        let m = a.len() - 1;
        assert(a.contains(a[m]));
        assert(b.contains(a[m]));
        let u = choose|u: int| 0 <= u < b.len() && b[u] == a[m];
        let n = b.len() - 1;
        assert(b.contains(b[n]));
        assert(a.contains(b[n]));
        let v = choose|v: int| 0 <= v < a.len() && a[v] == b[n];
        assert(u == n || b[u] < b[n]);
        assert(v == m || a[v] < a[m]);
        assert(a[m] == b[n]);
        let c = a.drop_last();
        let d = b.drop_last();
        assert forall|x: int, y: int| 0 <= x < y < c.len()
            implies #[trigger] c[x] < #[trigger] c[y] by {
            assert(a[x] < a[y]);
        }
        assert forall|x: int, y: int| 0 <= x < y < d.len()
            implies #[trigger] d[x] < #[trigger] d[y] by {
            assert(b[x] < b[y]);
        }
        assert forall|k: int| #![trigger c.contains(k)] #![trigger d.contains(k)]
            c.contains(k) <==> d.contains(k) by {
            if c.contains(k) {
                let w = choose|w: int| 0 <= w < c.len() && c[w] == k;
                assert(a[w] == k && a[w] < a[m]);
                assert(a.contains(k));
                assert(b.contains(k));
                let z = choose|z: int| 0 <= z < b.len() && b[z] == k;
                assert(z != n);
                assert(d[z] == k);
            }
            if d.contains(k) {
                let w = choose|w: int| 0 <= w < d.len() && d[w] == k;
                assert(b[w] == k && b[w] < b[n]);
                assert(b.contains(k));
                assert(a.contains(k));
                let z = choose|z: int| 0 <= z < a.len() && a[z] == k;
                assert(z != m);
                assert(c[z] == k);
            }
        }
        same(c, d);
        assert(a =~= c.push(a[m]));
        assert(b =~= d.push(b[n]));
    }
}

proof fn missed(a: Arm, b: Region, r: Row)
    requires inside(b, r), excluded(a, b),
    ensures !fits(a, r),
{
    if fits(a, r) {
        let c = choose|c: int| 0 <= c < b.len() && c < a.pats.len()
            && #[trigger] apart(a.pats[c], b[c]);
        assert(b[c].contains(r.values[c]));
        assert(holds(a.pats[c], r.values[c]));
    }
}

proof fn hit(a: Arm, b: Region, r: Row)
    requires inside(b, r), covers(a, b),
    ensures fits(a, r),
{
    assert forall|c: int| 0 <= c < a.pats.len() implies holds(a.pats[c], r.values[c]) by {
        assert(b[c].contains(r.values[c]));
    }
}

proof fn live(t: Table, b: Region, start: int)
    ensures
        forall|x: int, y: int| 0 <= x < y < candidates(t, b, start).len()
            ==> #[trigger] candidates(t, b, start)[x] < #[trigger] candidates(t, b, start)[y],
        forall|x: int| 0 <= x < candidates(t, b, start).len() ==> {
            &&& start <= #[trigger] candidates(t, b, start)[x]
            &&& 0 <= candidates(t, b, start)[x] < t.arms.len()
            &&& !excluded(t.arms[candidates(t, b, start)[x]], b)
        },
        forall|i: int| start <= i && 0 <= i < t.arms.len() && !excluded(t.arms[i], b)
            ==> #[trigger] candidates(t, b, start).contains(i),
{
    let s = Seq::new(t.arms.len(), |i: int| i);
    let p = |i: int| start <= i && !excluded(t.arms[i], b);
    listed(s, p);
    let ids = candidates(t, b, start);
    assert(ids == s.filter(p));
    assert forall|x: int| 0 <= x < ids.len() implies
        start <= #[trigger] ids[x] && 0 <= ids[x] < t.arms.len()
        && !excluded(t.arms[ids[x]], b) by {
        assert(p(ids[x]));
    }
    assert forall|i: int| start <= i && 0 <= i < t.arms.len() && !excluded(t.arms[i], b)
        implies #[trigger] ids.contains(i) by {
        assert(p(i));
        assert(s.filter(p).contains(i));
    }
}

proof fn chosen(t: Table, r: Row)
    ensures
        forall|x: int, y: int| 0 <= x < y < source_hits(t, r).len()
            ==> #[trigger] source_hits(t, r)[x] < #[trigger] source_hits(t, r)[y],
        forall|i: int| #[trigger] source_hits(t, r).contains(i) <==> matches_arm(t, r, i),
{
    let s = Seq::new(t.arms.len(), |i: int| i);
    let p = |i: int| matches_arm(t, r, i);
    listed(s, p);
    let hits = source_hits(t, r);
    assert(hits == s.filter(p));
    assert forall|i: int| #[trigger] hits.contains(i) <==> matches_arm(t, r, i) by {
        if hits.contains(i) {
            let x = choose|x: int| 0 <= x < hits.len() && hits[x] == i;
            assert(p(hits[x]));
        }
        if matches_arm(t, r, i) {
            assert(p(i));
            assert(s.filter(p).contains(i));
        }
    }
}

proof fn kept(items: Seq<(int, bool)>, p: spec_fn((int, bool)) -> bool)
    requires
        forall|x: int, y: int| 0 <= x < y < items.len()
            ==> (#[trigger] items[x]).0 < (#[trigger] items[y]).0,
    ensures
        forall|x: int, y: int| 0 <= x < y < items.filter(p).len()
            ==> (#[trigger] items.filter(p)[x]).0 < (#[trigger] items.filter(p)[y]).0,
        forall|x: int| 0 <= x < items.filter(p).len()
            ==> items.contains(#[trigger] items.filter(p)[x]) && p(items.filter(p)[x]),
        forall|k: int| 0 <= k < items.len() && p(items[k])
            ==> items.filter(p).contains(#[trigger] items[k]),
    decreases items.len(),
{
    reveal(Seq::filter);
    let f = items.filter(p);
    if items.len() > 0 {
        let rest = items.drop_last();
        let n = items.len() - 1;
        assert(items.last() == items[n]);
        assert forall|x: int, y: int| 0 <= x < y < rest.len()
            implies (#[trigger] rest[x]).0 < (#[trigger] rest[y]).0 by {
            assert(items[x].0 < items[y].0);
        }
        kept(rest, p);
        let g = rest.filter(p);
        assert(f == if p(items[n]) { g.push(items[n]) } else { g });
        assert forall|x: int| 0 <= x < g.len()
            implies items.contains(#[trigger] g[x]) && g[x].0 < items[n].0 by {
            assert(rest.contains(g[x]));
            let w = choose|w: int| 0 <= w < rest.len() && rest[w] == g[x];
            assert(items[w] == g[x]);
            assert(items[w].0 < items[n].0);
        }
        assert forall|x: int, y: int| 0 <= x < y < f.len()
            implies (#[trigger] f[x]).0 < (#[trigger] f[y]).0 by {
            assert(f[x] == g[x]);
            if y < g.len() {
                assert(f[y] == g[y]);
                assert(g[x].0 < g[y].0);
            } else {
                assert(f[y] == items[n]);
            }
        }
        assert forall|x: int| 0 <= x < f.len()
            implies items.contains(#[trigger] f[x]) && p(f[x]) by {
            if x < g.len() {
                assert(f[x] == g[x]);
            } else {
                assert(f[x] == items[n]);
            }
        }
        assert forall|k: int| 0 <= k < items.len() && p(items[k])
            implies f.contains(#[trigger] items[k]) by {
            if k == n {
                assert(f[g.len() as int] == items[k]);
            } else {
                assert(rest[k] == items[k]);
                assert(g.contains(rest[k]));
                let w = choose|w: int| 0 <= w < g.len() && g[w] == rest[k];
                assert(f[w] == items[k]);
            }
        }
    }
}

proof fn routed(t: Table, g: Tree, id: int, b: Region, start: int, fuel: nat, r: Row)
    requires derivation(t, g, id, b, start, fuel), inside(b, r), 0 <= start,
    ensures
        walk(g, id, r, fuel) is Some,
        g.collect ==> {
            let out = walk(g, id, r, fuel)->0;
            &&& forall|x: int, y: int| 0 <= x < y < out.len()
                ==> #[trigger] out[x] < #[trigger] out[y]
            &&& forall|i: int| #[trigger] out.contains(i)
                <==> (start <= i && matches_arm(t, r, i))
        },
        !g.collect ==> {
            let out = walk(g, id, r, fuel)->0;
            &&& out.len() <= 1
            &&& (out.len() == 0
                ==> (forall|i: int| start <= i ==> !#[trigger] matches_arm(t, r, i)))
            &&& (out.len() == 1 ==> start <= out[0] && matches_arm(t, r, out[0])
                && (forall|i: int| start <= i < out[0] ==> !#[trigger] matches_arm(t, r, i)))
        },
    decreases fuel,
{
    live(t, b, start);
    let ids = candidates(t, b, start);
    assert forall|i: int| start <= i && #[trigger] matches_arm(t, r, i)
        implies ids.contains(i) by {
        if excluded(t.arms[i], b) {
            missed(t.arms[i], b, r);
        }
    }
    assert forall|i: int| ids.len() > 0 && start <= i < ids[0]
        implies !#[trigger] matches_arm(t, r, i) by {
        if matches_arm(t, r, i) {
            assert(ids.contains(i));
            let w = choose|w: int| 0 <= w < ids.len() && ids[w] == i;
            assert(w == 0 || ids[0] < ids[w]);
        }
    }
    match g.nodes[id] {
        Node::Leaf(None) => {
            assert forall|i: int| start <= i implies !#[trigger] matches_arm(t, r, i) by {
                if matches_arm(t, r, i) {
                    assert(ids.contains(i));
                }
            }
        },
        Node::Leaf(Some(i)) => {
            assert(ids[0] == i);
            hit(t.arms[i], b, r);
            assert(matches_arm(t, r, i));
            assert(walk(g, id, r, fuel) == Some(seq![i]));
        },
        Node::Guard(i, next) => {
            assert(ids[0] == i);
            hit(t.arms[i], b, r);
            if r.guards.contains(i) {
                assert(matches_arm(t, r, i));
                assert(walk(g, id, r, fuel) == Some(seq![i]));
            } else {
                routed(t, g, next, b, i + 1, (fuel - 1) as nat, r);
                assert forall|k: int| start <= k < i + 1
                    implies !#[trigger] matches_arm(t, r, k) by {
                    assert(k < i || k == i);
                }
            }
        },
        Node::Test(c, edges) => {
            let x = r.values[c];
            assert(b[c].contains(x));
            assert(target(g, c, edges, x) is Some);
            let next = target(g, c, edges, x)->0;
            let n = branch(g, b, c, edges, next);
            assert(derivation(t, g, next, n, start, (fuel - 1) as nat));
            assert forall|k: int| 0 <= k < n.len() implies n[k].contains(r.values[k]) by {
                assert(b[k].contains(r.values[k]));
                if k == c {
                    assert(n[c].contains(x));
                } else {
                    assert(n[k] == b[k]);
                }
            }
            assert(inside(n, r));
            routed(t, g, next, n, start, (fuel - 1) as nat, r);
        },
        Node::Collect(items) => {
            assert forall|x: int, y: int| 0 <= x < y < items.len()
                implies (#[trigger] items[x]).0 < (#[trigger] items[y]).0 by {
                assert(ids[x] < ids[y]);
            }
            let p = |p: (int, bool)| !p.1 || r.guards.contains(p.0);
            kept(items, p);
            let some = items.filter(p);
            let out = some.map_values(|p: (int, bool)| p.0);
            assert(walk(g, id, r, fuel) == Some(out));
            assert forall|x: int, y: int| 0 <= x < y < out.len()
                implies #[trigger] out[x] < #[trigger] out[y] by {
                assert(some[x].0 < some[y].0);
            }
            assert forall|i: int| #[trigger] out.contains(i)
                <==> (start <= i && matches_arm(t, r, i)) by {
                if out.contains(i) {
                    let x = choose|x: int| 0 <= x < out.len() && out[x] == i;
                    assert(out[x] == some[x].0);
                    assert(items.contains(some[x]) && p(some[x]));
                    let w = choose|w: int| 0 <= w < items.len() && items[w] == some[x];
                    assert(items[w] == (ids[w], t.arms[ids[w]].guarded));
                    assert(ids[w] == i);
                    assert(covers(t.arms[ids[w]], b));
                    hit(t.arms[i], b, r);
                }
                if start <= i && matches_arm(t, r, i) {
                    assert(ids.contains(i));
                    let w = choose|w: int| 0 <= w < ids.len() && ids[w] == i;
                    assert(items[w] == (i, t.arms[i].guarded));
                    assert(p(items[w]));
                    assert(some.contains(items[w]));
                    let x = choose|x: int| 0 <= x < some.len() && some[x] == items[w];
                    assert(out[x] == i);
                }
            }
        },
    }
}

proof fn bounded(events: Events, at: nat, expansions: nat, slots: nat, nodes: Seq<Node>)
    ensures
        match run(events, at, expansions, slots, nodes) {
            Ok(g) => 0 <= g.root < g.nodes.len() <= nodes.len() + slots,
            Err(()) => true,
        },
    decreases expansions + slots,
{
    match events(at) {
        Event::Expand => {
            if expansions > 0 {
                bounded(events, (at + 1) as nat, (expansions - 1) as nat, slots, nodes);
            }
        },
        Event::Intern(n) => {
            if slots > 0 {
                let more = nodes.push(n);
                bounded(events, (at + 1) as nat, expansions, (slots - 1) as nat, more);
            }
        },
        Event::Finish(_, _, _) => {},
        Event::Reject => {},
    }
}

proof fn agree(
    events: Events, other: Events, at: nat, expansions: nat, slots: nat, nodes: Seq<Node>,
)
    requires
        forall|k: nat| at <= k <= at + expansions + slots ==> #[trigger] events(k) == other(k),
    ensures
        run(events, at, expansions, slots, nodes) == run(other, at, expansions, slots, nodes),
    decreases expansions + slots,
{
    assert(events(at) == other(at));
    let next = (at + 1) as nat;
    match events(at) {
        Event::Expand => {
            if expansions > 0 {
                agree(events, other, next, (expansions - 1) as nat, slots, nodes);
            }
        },
        Event::Intern(n) => {
            if slots > 0 {
                agree(events, other, next, expansions, (slots - 1) as nat, nodes.push(n));
            }
        },
        Event::Finish(_, _, _) => {},
        Event::Reject => {},
    }
}

proof fn least(s: Seq<int>, p: spec_fn(int) -> bool, i: int)
    requires
        forall|k: int| 0 <= k < s.len() ==> #[trigger] s[k] == k,
        0 <= i,
        forall|k: int| 0 <= k < i && k < s.len() ==> !#[trigger] p(k),
        i < s.len() ==> p(i),
    ensures
        i < s.len() ==> s.filter(p).len() > 0 && s.filter(p)[0] == i,
        i >= s.len() ==> s.filter(p).len() == 0,
    decreases s.len(),
{
    reveal(Seq::filter);
    if s.len() > 0 {
        let rest = s.drop_last();
        let n = s.len() - 1;
        assert(s.last() == s[n]);
        assert(s[n] == n);
        assert forall|k: int| 0 <= k < rest.len() implies #[trigger] rest[k] == k by {
            assert(s[k] == k);
        }
        least(rest, p, i);
        let g = rest.filter(p);
        assert(s.filter(p) == if p(n) { g.push(n) } else { g });
    }
}

proof fn selects(t: Table, r: Row, i: int)
    requires
        matches_arm(t, r, i),
        forall|j: int| 0 <= j < i ==> !#[trigger] matches_arm(t, r, j),
    ensures eval_table_spec(t, r) == Some(i),
{
    let s = Seq::new(t.arms.len(), |i: int| i);
    let p = |i: int| matches_arm(t, r, i);
    assert(p(i));
    least(s, p, i);
    assert(source_hits(t, r) == s.filter(p));
}

proof fn leaf(t: Table, g: Tree, id: int, b: Region, i: int, fuel: nat, w: Seq<Cell>)
    requires
        fuel > 0,
        0 <= id < g.nodes.len(),
        g.nodes[id] == Node::Leaf(Some(i)),
        !g.collect,
        0 <= i < t.arms.len(),
        !t.arms[i].guarded,
        covers(t.arms[i], b),
        forall|j: int| 0 <= j < i ==> #[trigger] excluded(t.arms[j], b),
        forall|c: int| 0 <= c < b.len() ==> #[trigger] b[c].contains(w[c]),
    ensures derivation(t, g, id, b, 0, fuel),
{
    if excluded(t.arms[i], b) {
        let c = choose|c: int| 0 <= c < b.len() && c < t.arms[i].pats.len()
            && #[trigger] apart(t.arms[i].pats[c], b[c]);
        assert(b[c].contains(w[c]));
        assert(holds(t.arms[i].pats[c], w[c]));
    }
    let start: int = 0;
    let s = Seq::new(t.arms.len(), |i: int| i);
    let p = |i: int| start <= i && !excluded(t.arms[i], b);
    assert(p(i));
    assert forall|k: int| 0 <= k < i && k < s.len() implies !#[trigger] p(k) by {
        assert(excluded(t.arms[k], b));
    }
    least(s, p, i);
    assert(candidates(t, b, start) == s.filter(p));
}

proof fn replay(events: Events, g: Tree, at: nat, expansions: nat, slots: nat)
    requires
        at <= g.nodes.len(),
        g.nodes.len() - at <= slots,
        0 <= g.root < g.nodes.len(),
        forall|k: nat| k < g.nodes.len()
            ==> #[trigger] events(k) == Event::Intern(g.nodes[k as int]),
        events(g.nodes.len()) == Event::Finish(g.root, g.encoders, g.collect),
    ensures
        run(events, at, expansions, slots, g.nodes.take(at as int)) == Ok::<Tree, ()>(g),
    decreases g.nodes.len() - at,
{
    let nodes = g.nodes.take(at as int);
    if at < g.nodes.len() {
        let next = (at + 1) as nat;
        assert(events(at) == Event::Intern(g.nodes[at as int]));
        assert(nodes.push(g.nodes[at as int]) =~= g.nodes.take(next as int));
        replay(events, g, next, expansions, (slots - 1) as nat);
    } else {
        assert(nodes =~= g.nodes);
        assert(events(at) == Event::Finish(g.root, g.encoders, g.collect));
    }
}

proof fn builds(t: Table, g: Tree)
    requires compiled(t, g), 0 <= g.root < g.nodes.len() <= 4096,
    ensures
        exists|events: Events, tree: Tree|
            #![trigger compile_run(events, 4096), compiled(t, tree)]
            compile_run(events, 4096) == Ok(tree)
            && compiled(t, tree) && 0 < tree.nodes.len() <= 4096,
{
    let events: Events = |k: nat| if k < g.nodes.len() {
        Event::Intern(g.nodes[k as int])
    } else {
        Event::Finish(g.root, g.encoders, g.collect)
    };
    replay(events, g, 0, 4096, 4096);
    assert(g.nodes.take(0) =~= Seq::<Node>::empty());
    assert(compile_run(events, 4096) == Ok::<Tree, ()>(g));
}

proof fn pair(a: Arm, b: Region)
    requires
        a.pats.len() == 2,
        b.len() == 2,
        forall|x: Cell| #[trigger] b[0].contains(x) ==> holds(a.pats[0], x),
        forall|x: Cell| #[trigger] b[1].contains(x) ==> holds(a.pats[1], x),
    ensures covers(a, b),
{
    assert forall|c: int, x: Cell| 0 <= c < b.len() && b[c].contains(x)
        implies holds(a.pats[c], x) by {
        if c == 0 {
            assert(b[0].contains(x));
        } else {
            assert(c == 1);
            assert(b[1].contains(x));
        }
    }
}

proof fn misses(a: Arm, b: Region, c: int)
    requires
        0 <= c < b.len(),
        c < a.pats.len(),
        forall|x: Cell| #[trigger] b[c].contains(x) ==> !holds(a.pats[c], x),
    ensures excluded(a, b),
{
    assert(apart(a.pats[c], b[c]));
}

proof fn within(b: Region, r: Row)
    requires
        b.len() == 2,
        r.values.len() == 2,
        b[0].contains(r.values[0]),
        b[1].contains(r.values[1]),
    ensures inside(b, r),
{
    assert forall|c: int| 0 <= c < b.len() implies b[c].contains(r.values[c]) by {
        assert(c == 0 || c == 1);
    }
}

proof fn takes(t: Table, r: Row, i: int)
    requires
        0 <= i < t.arms.len(),
        t.arms[i].pats.len() == 2,
        r.values.len() == 2,
        !t.arms[i].guarded,
        holds(t.arms[i].pats[0], r.values[0]),
        holds(t.arms[i].pats[1], r.values[1]),
    ensures matches_arm(t, r, i),
{
    assert forall|c: int| 0 <= c < t.arms[i].pats.len()
        implies holds(t.arms[i].pats[c], r.values[c]) by {
        assert(c == 0 || c == 1);
    }
}

proof fn skips(t: Table, r: Row, i: int, c: int)
    requires
        0 <= i < t.arms.len(),
        0 <= c < t.arms[i].pats.len(),
        !holds(t.arms[i].pats[c], r.values[c]),
    ensures !matches_arm(t, r, i),
{
    if fits(t.arms[i], r) {
        assert(holds(t.arms[i].pats[c], r.values[c]));
    }
}

proof fn single(a: Arm, b: Region)
    requires
        a.pats.len() == 1,
        b.len() == 1,
        forall|x: Cell| #[trigger] b[0].contains(x) ==> holds(a.pats[0], x),
    ensures covers(a, b),
{
    assert forall|c: int, x: Cell| 0 <= c < b.len() && b[c].contains(x)
        implies holds(a.pats[c], x) by {
        assert(c == 0);
        assert(b[0].contains(x));
    }
}

proof fn whole(t: Table, i: int)
    requires 0 <= i < t.arms.len(), !t.arms[i].guarded, covers(t.arms[i], t.columns),
    ensures exists|boxes: Set<Region>| coverage_certificate(t, boxes),
{
    let boxes: Set<Region> = set![t.columns];
    assert(boxes.contains(t.columns));
    assert forall|b: Region| #[trigger] boxes.contains(b) implies
        exists|i: int| 0 <= i < t.arms.len() && !t.arms[i].guarded
            && #[trigger] covers(t.arms[i], b) by {
        assert(b == t.columns);
        assert(covers(t.arms[i], b));
    }
    assert forall|r: Row| #[trigger] inside(t.columns, r) implies
        exists|b: Region| #[trigger] boxes.contains(b) && inside(b, r) by {
        assert(boxes.contains(t.columns) && inside(t.columns, r));
    }
    assert(coverage_certificate(t, boxes));
}

proof fn listed_pair(t: Table)
    requires t.arms.len() == 2,
    ensures pair_certificate(t, seq![(0int, 1int)]),
{
    let pairs = seq![(0int, 1int)];
    assert(pairs[0] == (0int, 1int));
    assert(pairs.contains((0int, 1int)));
    assert forall|i: int, j: int| 0 <= i < j < t.arms.len()
        implies #[trigger] pairs.contains((i, j)) by {
        assert(i == 0 && j == 1);
    }
}

proof fn accepts(t: Table, r: Row, i: int)
    requires
        0 <= i < t.arms.len(),
        t.arms[i].pats.len() == 1,
        r.values.len() == 1,
        !t.arms[i].guarded,
        holds(t.arms[i].pats[0], r.values[0]),
    ensures matches_arm(t, r, i),
{
    assert forall|c: int| 0 <= c < t.arms[i].pats.len()
        implies holds(t.arms[i].pats[c], r.values[c]) by {
        assert(c == 0);
    }
}

proof fn all(s: Seq<int>, p: spec_fn(int) -> bool)
    requires forall|k: int| 0 <= k < s.len() ==> p(#[trigger] s[k]),
    ensures s.filter(p) == s,
    decreases s.len(),
{
    reveal(Seq::filter);
    if s.len() > 0 {
        let rest = s.drop_last();
        assert forall|k: int| 0 <= k < rest.len() implies p(#[trigger] rest[k]) by {
            assert(rest[k] == s[k]);
        }
        all(rest, p);
        assert(s.last() == s[s.len() - 1]);
        assert(p(s.last()));
        assert(rest.push(s.last()) =~= s);
    } else {
        assert(s.filter(p) =~= s);
    }
}

pub proof fn routing_witness()
    ensures
        useful(routing_table(), Seq::empty()),
        forall|i: int| 0 <= i < 4 ==> reachable(routing_table(), i),
{
    let t = routing_table();
    let cols = t.columns;
    let a = cell(Scalar::Variant(seq![97u8]));
    let b = cell(Scalar::Variant(seq![98u8]));
    let c = cell(Scalar::Variant(seq![99u8]));
    let lo = cell(Scalar::Bit(false));
    let hi = cell(Scalar::Bit(true));
    assert(a != b && a != c && b != c) by {
        assert(seq![97u8][0] == 97u8);
        assert(seq![98u8][0] == 98u8);
        assert(seq![99u8][0] == 99u8);
    }
    assert(lo != hi);
    assert(cols.len() == 2 && t.arms.len() == 4);
    assert(cols[0] == set![a, b, c]);
    assert(cols[1] == set![lo, hi]);
    assert(t.arms[0] == plain(seq![Pattern::Literal(a), Pattern::Literal(lo)]));
    assert(t.arms[1] == plain(seq![Pattern::Literal(a), Pattern::Literal(hi)]));
    assert(t.arms[2] == plain(seq![Pattern::Literal(b), Pattern::Wild(0)]));
    assert(t.arms[3] == plain(seq![Pattern::Literal(c), Pattern::Wild(0)]));
    assert(t.arms[0].pats.len() == 2 && t.arms[1].pats.len() == 2);
    assert(t.arms[2].pats.len() == 2 && t.arms[3].pats.len() == 2);
    assert(t.arms[0].pats[0] == Pattern::Literal(a) && t.arms[0].pats[1] == Pattern::Literal(lo));
    assert(t.arms[1].pats[0] == Pattern::Literal(a) && t.arms[1].pats[1] == Pattern::Literal(hi));
    assert(t.arms[2].pats[0] == Pattern::Literal(b) && t.arms[2].pats[1] == Pattern::Wild(0));
    assert(t.arms[3].pats[0] == Pattern::Literal(c) && t.arms[3].pats[1] == Pattern::Wild(0));

    let top = map![0int => 2int, 1int => 3int, 2int => 4int];
    let mid = map![0int => 0int, 1int => 1int];
    let g = Tree {
        encoders: seq![
            map![a => 0int, b => 1int, c => 2int],
            map![lo => 0int, hi => 1int],
        ],
        nodes: seq![
            Node::Leaf(Some(0int)),
            Node::Leaf(Some(1int)),
            Node::Test(1int, mid),
            Node::Leaf(Some(2int)),
            Node::Leaf(Some(3int)),
            Node::Test(0int, top),
        ],
        root: 5,
        collect: false,
    };
    assert(g.encoders.len() == 2 && g.nodes.len() == 6);
    assert(g.encoders[0] == map![a => 0int, b => 1int, c => 2int]);
    assert(g.encoders[1] == map![lo => 0int, hi => 1int]);
    assert(g.nodes[0] == Node::Leaf(Some(0int)) && g.nodes[1] == Node::Leaf(Some(1int)));
    assert(g.nodes[2] == Node::Test(1int, mid) && g.nodes[3] == Node::Leaf(Some(2int)));
    assert(g.nodes[4] == Node::Leaf(Some(3int)) && g.nodes[5] == Node::Test(0int, top));
    assert(target(g, 0, top, a) == Some(2int));
    assert(target(g, 0, top, b) == Some(3int));
    assert(target(g, 0, top, c) == Some(4int));
    assert(target(g, 1, mid, lo) == Some(0int));
    assert(target(g, 1, mid, hi) == Some(1int));

    let na = branch(g, cols, 0, top, 2);
    let nb = branch(g, cols, 0, top, 3);
    let nc = branch(g, cols, 0, top, 4);
    assert(na.len() == 2 && nb.len() == 2 && nc.len() == 2);
    assert(na[1] == cols[1] && nb[1] == cols[1] && nc[1] == cols[1]);
    assert forall|x: Cell| #[trigger] na[0].contains(x) <==> x == a by {
        assert(cols[0].contains(x) <==> (x == a || x == b || x == c));
    }
    assert forall|x: Cell| #[trigger] nb[0].contains(x) <==> x == b by {
        assert(cols[0].contains(x) <==> (x == a || x == b || x == c));
    }
    assert forall|x: Cell| #[trigger] nc[0].contains(x) <==> x == c by {
        assert(cols[0].contains(x) <==> (x == a || x == b || x == c));
    }
    assert forall|x: Cell| #[trigger] cols[1].contains(x) <==> (x == lo || x == hi) by {}

    assert(derivation(t, g, 2, na, 0, 5)) by {
        assert forall|x: Cell| na[1].contains(x) implies
            match target(g, 1, mid, x) {
                None => false,
                Some(next) => derivation(t, g, next, branch(g, na, 1, mid, next), 0, 4),
            } by {
            let next: int = if x == lo { 0 } else { 1 };
            let n = branch(g, na, 1, mid, next);
            assert(n.len() == 2 && n[0] == na[0]);
            assert forall|y: Cell| #[trigger] n[1].contains(y) <==> y == x by {
                assert(cols[1].contains(y) <==> (y == lo || y == hi));
            }
            assert(na[0].contains(a));
            assert(n[1].contains(x));
            let w = seq![a, x];
            assert forall|k: int| 0 <= k < n.len() implies #[trigger] n[k].contains(w[k]) by {
                assert(k == 0 || k == 1);
            }
            if x == lo {
                pair(t.arms[0], n);
                leaf(t, g, 0, n, 0, 4, w);
            } else {
                assert(x == hi);
                misses(t.arms[0], n, 1);
                pair(t.arms[1], n);
                assert forall|j: int| 0 <= j < 1 implies #[trigger] excluded(t.arms[j], n) by {
                    assert(j == 0);
                }
                leaf(t, g, 1, n, 1, 4, w);
            }
        }
    }
    assert(derivation(t, g, 3, nb, 0, 5)) by {
        let w = seq![b, lo];
        assert(nb[0].contains(b) && nb[1].contains(lo));
        assert forall|k: int| 0 <= k < nb.len() implies #[trigger] nb[k].contains(w[k]) by {
            assert(k == 0 || k == 1);
        }
        misses(t.arms[0], nb, 0);
        misses(t.arms[1], nb, 0);
        pair(t.arms[2], nb);
        assert forall|j: int| 0 <= j < 2 implies #[trigger] excluded(t.arms[j], nb) by {
            assert(j == 0 || j == 1);
        }
        leaf(t, g, 3, nb, 2, 5, w);
    }
    assert(derivation(t, g, 4, nc, 0, 5)) by {
        let w = seq![c, lo];
        assert(nc[0].contains(c) && nc[1].contains(lo));
        assert forall|k: int| 0 <= k < nc.len() implies #[trigger] nc[k].contains(w[k]) by {
            assert(k == 0 || k == 1);
        }
        misses(t.arms[0], nc, 0);
        misses(t.arms[1], nc, 0);
        misses(t.arms[2], nc, 0);
        pair(t.arms[3], nc);
        assert forall|j: int| 0 <= j < 3 implies #[trigger] excluded(t.arms[j], nc) by {
            assert(j == 0 || j == 1 || j == 2);
        }
        leaf(t, g, 4, nc, 3, 5, w);
    }
    assert(derivation(t, g, 5, cols, 0, 6)) by {
        assert forall|x: Cell| cols[0].contains(x) implies
            match target(g, 0, top, x) {
                None => false,
                Some(next) => derivation(t, g, next, branch(g, cols, 0, top, next), 0, 5),
            } by {
            assert(x == a || x == b || x == c);
        }
    }
    assert(compiled(t, g));
    builds(t, g);

    let b0: Region = seq![set![a], set![lo]];
    let b1: Region = seq![set![a], set![hi]];
    let b2: Region = seq![set![b], set![lo, hi]];
    let b3: Region = seq![set![c], set![lo, hi]];
    let boxes: Set<Region> = set![b0, b1, b2, b3];
    assert(b0.len() == 2 && b0[0] == set![a] && b0[1] == set![lo]);
    assert(b1.len() == 2 && b1[0] == set![a] && b1[1] == set![hi]);
    assert(b2.len() == 2 && b2[0] == set![b] && b2[1] == set![lo, hi]);
    assert(b3.len() == 2 && b3[0] == set![c] && b3[1] == set![lo, hi]);
    pair(t.arms[0], b0);
    pair(t.arms[1], b1);
    pair(t.arms[2], b2);
    pair(t.arms[3], b3);
    assert(boxes.contains(b0) && boxes.contains(b1) && boxes.contains(b2) && boxes.contains(b3));
    assert forall|r: Row| #[trigger] inside(t.columns, r) implies
        exists|b: Region| #[trigger] boxes.contains(b) && inside(b, r) by {
        assert(cols[0].contains(r.values[0]));
        assert(cols[1].contains(r.values[1]));
        if r.values[0] == a {
            if r.values[1] == lo {
                within(b0, r);
            } else {
                within(b1, r);
            }
        } else if r.values[0] == b {
            within(b2, r);
        } else {
            within(b3, r);
        }
    }
    assert forall|b: Region| #[trigger] boxes.contains(b) implies
        exists|i: int| 0 <= i < t.arms.len() && !t.arms[i].guarded
            && #[trigger] covers(t.arms[i], b) by {
        if b == b0 {
            assert(covers(t.arms[0], b));
        } else if b == b1 {
            assert(covers(t.arms[1], b));
        } else if b == b2 {
            assert(covers(t.arms[2], b));
        } else {
            assert(b == b3);
            assert(covers(t.arms[3], b));
        }
    }
    assert(coverage_certificate(t, boxes));

    let pairs = Seq::<(int, int)>::empty();
    assert forall|i: int, j: int| #![trigger pairs.contains((i, j))]
        0 <= i < j < t.arms.len() && !pairs.contains((i, j)) implies
        exists|c: int| 0 <= c < t.columns.len() && c < t.arms[i].pats.len()
            && c < t.arms[j].pats.len()
            && #[trigger] separate(t.arms[i].pats[c], t.arms[j].pats[c], t.columns[c]) by {
        assert(i == 0 || i == 1 || i == 2);
        assert(j == 1 || j == 2 || j == 3);
        let k: int = if i == 0 && j == 1 { 1 } else { 0 };
        assert(0 <= k < t.columns.len());
        assert(k < t.arms[i].pats.len() && k < t.arms[j].pats.len());
        assert forall|x: Cell| #[trigger] t.columns[k].contains(x)
            implies !(holds(t.arms[i].pats[k], x) && holds(t.arms[j].pats[k], x)) by {
            if holds(t.arms[i].pats[k], x) && holds(t.arms[j].pats[k], x) {
                if i == 0 {
                    assert(j == 1 || j == 2 || j == 3);
                } else if i == 1 {
                    assert(j == 2 || j == 3);
                } else {
                    assert(j == 3);
                }
            }
        }
        assert(separate(t.arms[i].pats[k], t.arms[j].pats[k], t.columns[k]));
    }
    assert(pair_certificate(t, pairs));
    assert(analyzed(t, Report { coverage: Coverage::Complete, pairs }));

    assert forall|i: int| 0 <= i < 4 implies reachable(t, i) by {
        let head = if i == 0 || i == 1 { a } else if i == 2 { b } else { c };
        let tail = if i == 1 { hi } else { lo };
        let r = Row { values: seq![head, tail], guards: Set::empty() };
        assert(r.values.len() == 2 && r.values[0] == head && r.values[1] == tail);
        assert(cols[0].contains(head) && cols[1].contains(tail));
        within(t.columns, r);
        if i == 0 {
            takes(t, r, 0);
        } else if i == 1 {
            takes(t, r, 1);
            skips(t, r, 0, 1);
        } else if i == 2 {
            takes(t, r, 2);
            skips(t, r, 0, 0);
            skips(t, r, 1, 0);
        } else {
            assert(i == 3);
            takes(t, r, 3);
            skips(t, r, 0, 0);
            skips(t, r, 1, 0);
            skips(t, r, 2, 0);
        }
        assert forall|j: int| 0 <= j < i implies !#[trigger] matches_arm(t, r, j) by {
            assert(j == 0 || j == 1 || j == 2);
        }
        selects(t, r, i);
    }
    assert(reachable(t, 0));
}

pub proof fn priority_witness()
    ensures
        useful(priority_table(), seq![(0int, 1int)]),
        exists|r: Row| inside(priority_table().columns, r)
            && source_hits(priority_table(), r) == seq![0int, 1int]
            && eval_table_spec(priority_table(), r) == Some(0int),
{
    let t = priority_table();
    let cols = t.columns;
    let lo = cell(Scalar::Bit(false));
    let hi = cell(Scalar::Bit(true));
    assert(cols.len() == 1 && t.arms.len() == 2);
    assert(cols[0] == set![lo, hi]);
    assert(cols[0].contains(hi));
    assert(t.arms[0] == plain(seq![Pattern::Wild(0)]));
    assert(t.arms[1] == plain(seq![Pattern::Literal(hi)]));
    assert(t.arms[0].pats.len() == 1 && t.arms[1].pats.len() == 1);
    assert(t.arms[0].pats[0] == Pattern::Wild(0) && t.arms[1].pats[0] == Pattern::Literal(hi));
    single(t.arms[0], cols);

    let g = Tree {
        encoders: seq![map![lo => 0int, hi => 1int]],
        nodes: seq![Node::Leaf(Some(0int))],
        root: 0,
        collect: false,
    };
    assert(g.encoders.len() == 1 && g.nodes.len() == 1);
    assert(g.nodes[0] == Node::Leaf(Some(0int)));
    let w = seq![hi];
    assert forall|k: int| 0 <= k < cols.len() implies #[trigger] cols[k].contains(w[k]) by {
        assert(k == 0);
    }
    leaf(t, g, 0, cols, 0, 1, w);
    assert(compiled(t, g));
    builds(t, g);
    whole(t, 0);
    let pairs = seq![(0int, 1int)];
    listed_pair(t);
    assert(analyzed(t, Report { coverage: Coverage::Complete, pairs }));

    let r = Row { values: w, guards: Set::empty() };
    assert(r.values.len() == 1 && r.values[0] == hi);
    assert(inside(t.columns, r));
    accepts(t, r, 0);
    accepts(t, r, 1);
    let s = Seq::new(t.arms.len(), |i: int| i);
    let p = |i: int| matches_arm(t, r, i);
    assert forall|k: int| 0 <= k < s.len() implies p(#[trigger] s[k]) by {
        assert(k == 0 || k == 1);
    }
    all(s, p);
    assert(source_hits(t, r) == s.filter(p));
    assert(s =~= seq![0int, 1int]);
    assert(eval_table_spec(t, r) == Some(0int));
}

pub proof fn interval_witness()
    ensures
        useful(interval_table(), seq![(0int, 1int)]),
        forall|v: int| #![trigger cell(Scalar::Integer(v))] -3 <= v <= 3 ==> {
            let r = Row { values: seq![cell(Scalar::Integer(v))], guards: Set::empty() };
            inside(interval_table().columns, r)
            && eval_table_spec(interval_table(), r) == Some(if -2 <= v <= 1 { 0int } else { 1int })
        },
{
    let t = interval_table();
    let cols = t.columns;
    let near = Pattern::Interval(0, -2, 1);
    assert(cols.len() == 1 && t.arms.len() == 2);
    assert(t.arms[0] == plain(seq![near]));
    assert(t.arms[1] == plain(seq![Pattern::Wild(0)]));
    assert(t.arms[0].pats.len() == 1 && t.arms[1].pats.len() == 1);
    assert(t.arms[0].pats[0] == near && t.arms[1].pats[0] == Pattern::Wild(0));
    assert forall|v: int| -3 <= v <= 3 implies
        #[trigger] cols[0].contains(cell(Scalar::Integer(v))) by {
        assert(vstd::set_lib::set_int_range(-3, 4).contains(v));
    }
    single(t.arms[1], cols);

    let code = Map::new(cols[0], |x: Cell| if holds(near, x) { 0int } else { 1int });
    let edges = map![0int => 0int, 1int => 1int];
    let g = Tree {
        encoders: seq![code],
        nodes: seq![
            Node::Leaf(Some(0int)),
            Node::Leaf(Some(1int)),
            Node::Test(0int, edges),
        ],
        root: 2,
        collect: false,
    };
    assert(g.encoders.len() == 1 && g.nodes.len() == 3);
    assert(g.encoders[0] == code);
    assert(g.nodes[0] == Node::Leaf(Some(0int)) && g.nodes[1] == Node::Leaf(Some(1int)));
    assert(g.nodes[2] == Node::Test(0int, edges));
    assert forall|x: Cell| #[trigger] cols[0].contains(x) implies
        target(g, 0, edges, x) == Some(if holds(near, x) { 0int } else { 1int }) by {
        assert(code.dom().contains(x));
        assert(code[x] == if holds(near, x) { 0int } else { 1int });
    }
    assert(derivation(t, g, 2, cols, 0, 3)) by {
        assert forall|x: Cell| cols[0].contains(x) implies
            match target(g, 0, edges, x) {
                None => false,
                Some(next) => derivation(t, g, next, branch(g, cols, 0, edges, next), 0, 2),
            } by {
            let next: int = if holds(near, x) { 0 } else { 1 };
            assert(target(g, 0, edges, x) == Some(next));
            let n = branch(g, cols, 0, edges, next);
            assert(n.len() == 1);
            assert forall|y: Cell| #[trigger] n[0].contains(y) implies
                holds(near, y) == holds(near, x) by {
                assert(cols[0].contains(y));
                assert(target(g, 0, edges, y) == Some(next));
            }
            assert(n[0].contains(x));
            let w = seq![x];
            assert forall|k: int| 0 <= k < n.len() implies #[trigger] n[k].contains(w[k]) by {
                assert(k == 0);
            }
            if holds(near, x) {
                single(t.arms[0], n);
                leaf(t, g, 0, n, 0, 2, w);
            } else {
                single(t.arms[1], n);
                assert(excluded(t.arms[0], n)) by {
                    assert(apart(t.arms[0].pats[0], n[0]));
                }
                assert forall|j: int| 0 <= j < 1 implies #[trigger] excluded(t.arms[j], n) by {
                    assert(j == 0);
                }
                leaf(t, g, 1, n, 1, 2, w);
            }
        }
    }
    assert(compiled(t, g));
    builds(t, g);
    whole(t, 1);
    let pairs = seq![(0int, 1int)];
    listed_pair(t);
    assert(analyzed(t, Report { coverage: Coverage::Complete, pairs }));

    assert forall|v: int| #![trigger cell(Scalar::Integer(v))] -3 <= v <= 3 implies {
        let r = Row { values: seq![cell(Scalar::Integer(v))], guards: Set::empty() };
        inside(interval_table().columns, r)
        && eval_table_spec(interval_table(), r) == Some(if -2 <= v <= 1 { 0int } else { 1int })
    } by {
        let x = cell(Scalar::Integer(v));
        let r = Row { values: seq![x], guards: Set::empty() };
        assert(r.values.len() == 1 && r.values[0] == x);
        assert(cols[0].contains(x));
        assert(inside(cols, r));
        assert(holds(near, x) <==> -2 <= v <= 1);
        if -2 <= v <= 1 {
            accepts(t, r, 0);
            selects(t, r, 0);
        } else {
            accepts(t, r, 1);
            assert(!matches_arm(t, r, 0)) by {
                if fits(t.arms[0], r) {
                    assert(holds(t.arms[0].pats[0], r.values[0]));
                }
            }
            assert forall|j: int| 0 <= j < 1 implies !#[trigger] matches_arm(t, r, j) by {
                assert(j == 0);
            }
            selects(t, r, 1);
        }
    }
    let origin = Row { values: seq![cell(Scalar::Integer(0))], guards: Set::empty() };
    assert(origin.values.len() == 1 && origin.values[0] == cell(Scalar::Integer(0)));
    assert(cols[0].contains(cell(Scalar::Integer(0))));
    assert(inside(t.columns, origin));
}

pub proof fn preservation(table: Table, tree: Tree, row: Row)
    requires compiled(table, tree), inside(table.columns, row),
    ensures
        eval_tree_spec(tree, row) == eval_table_spec(table, row),
        walk(tree, tree.root, row, tree.nodes.len()) == Some(
            if table.policy == Policy::Collect { source_hits(table, row) }
            else { match eval_table_spec(table, row) { Some(i) => seq![i], None => Seq::empty() } }
        ),
{
    if exists|c: int| 0 <= c < table.columns.len() && table.columns[c] == Set::<Cell>::empty() {
        let c = choose|c: int| 0 <= c < table.columns.len()
            && table.columns[c] == Set::<Cell>::empty();
        assert(table.columns[c].contains(row.values[c]));
        assert(false);
    }
    routed(table, tree, tree.root, table.columns, 0, tree.nodes.len(), row);
    chosen(table, row);
    let out = walk(tree, tree.root, row, tree.nodes.len())->0;
    let hits = source_hits(table, row);
    if tree.collect {
        assert forall|k: int| #![trigger out.contains(k)] #![trigger hits.contains(k)]
            out.contains(k) <==> hits.contains(k) by {}
        same(out, hits);
    } else {
        if hits.len() > 0 {
            assert(hits.contains(hits[0]));
            assert(matches_arm(table, row, hits[0]));
        }
        if out.len() == 0 {
            assert(hits.len() == 0);
            assert(out =~= Seq::empty());
        } else {
            let i = out[0];
            assert(hits.contains(i));
            let w = choose|w: int| 0 <= w < hits.len() && hits[w] == i;
            assert(w == 0 || hits[0] < hits[w]);
            assert(hits[0] == i);
            assert(out =~= seq![i]);
        }
    }
}

pub proof fn exhaustiveness(table: Table, report: Report, row: Row)
    requires
        analyzed(table, report), report.coverage == Coverage::Complete, inside(table.columns, row),
    ensures
        eval_table_spec(table, row).is_some(),
        forall|g: Tree| compiled(table, g) ==> eval_tree_spec(g, row).is_some(),
{
    let boxes = choose|boxes: Set<Region>| coverage_certificate(table, boxes);
    assert(coverage_certificate(table, boxes));
    let b = choose|b: Region| #[trigger] boxes.contains(b) && inside(b, row);
    assert(boxes.contains(b) && inside(b, row));
    let i = choose|i: int| 0 <= i < table.arms.len()
        && !table.arms[i].guarded && #[trigger] covers(table.arms[i], b);
    assert(covers(table.arms[i], b));
    assert forall|c: int| 0 <= c < table.arms[i].pats.len()
        implies holds(table.arms[i].pats[c], row.values[c]) by {
        assert(b[c].contains(row.values[c]));
    }
    assert(matches_arm(table, row, i));
    let s = Seq::new(table.arms.len(), |i: int| i);
    let p = |i: int| matches_arm(table, row, i);
    assert(s[i] == i);
    assert(p(s[i]));
    s.lemma_filter_contains(p, i);
    assert(source_hits(table, row) == s.filter(p));
    assert(source_hits(table, row).contains(i));
    assert forall|g: Tree| compiled(table, g) implies eval_tree_spec(g, row).is_some() by {
        preservation(table, g, row);
    }
}

pub proof fn determinism(table: Table, row: Row, i: int, j: int)
    requires
        inside(table.columns, row),
        pair_certificate(table, Seq::empty()) || (exists|report: Report|
            analyzed(table, report) && table.policy == Policy::Unique
            && report.coverage != Coverage::TooLarge && report.pairs.len() == 0),
        matches_arm(table, row, i),
        matches_arm(table, row, j),
    ensures i == j, source_hits(table, row).len() == 1,
{
    let pairs = Seq::<(int, int)>::empty();
    if !pair_certificate(table, pairs) {
        let report = choose|report: Report|
            analyzed(table, report) && table.policy == Policy::Unique
            && report.coverage != Coverage::TooLarge && report.pairs.len() == 0;
        assert(report.pairs =~= pairs);
        assert(pair_certificate(table, report.pairs));
    }
    assert forall|x: int, y: int| x < y && #[trigger] matches_arm(table, row, x)
        implies !#[trigger] matches_arm(table, row, y) by {
        if matches_arm(table, row, y) {
            assert(!pairs.contains((x, y)));
            let c = choose|c: int| 0 <= c < table.columns.len()
                && c < table.arms[x].pats.len() && c < table.arms[y].pats.len()
                && #[trigger] separate(
                    table.arms[x].pats[c], table.arms[y].pats[c], table.columns[c]);
            let q = row.values[c];
            assert(table.columns[c].contains(q));
            assert(holds(table.arms[x].pats[c], q));
            assert(holds(table.arms[y].pats[c], q));
        }
    }
    assert(!(i < j) && !(j < i));
    chosen(table, row);
    let hits = source_hits(table, row);
    assert(hits.contains(i));
    if hits.len() > 1 {
        assert(hits[0] < hits[1]);
        assert(hits.contains(hits[0]) && hits.contains(hits[1]));
        assert(matches_arm(table, row, hits[0]) && matches_arm(table, row, hits[1]));
    }
}

pub proof fn termination(events: Events, max_nodes: nat)
    ensures
        match compile_run(events, max_nodes) {
            Ok(g) => 0 <= g.root < g.nodes.len() <= max_nodes,
            Err(()) => true,
        },
        forall|other: Events|
            (forall|k: nat| k <= 2 * max_nodes ==> #[trigger] events(k) == other(k))
            ==> compile_run(events, max_nodes) == compile_run(other, max_nodes),
{
    bounded(events, 0, max_nodes, max_nodes, Seq::empty());
    assert forall|other: Events|
        (forall|k: nat| k <= 2 * max_nodes ==> #[trigger] events(k) == other(k))
        implies compile_run(events, max_nodes) == compile_run(other, max_nodes) by {
        agree(events, other, 0, max_nodes, max_nodes, Seq::empty());
    }
}

}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result.is_some() == (used < limit),
    result matches Some(next) ==> next as int == used as int + 1 && next <= limit,
    forall|events: Events, slots: nat, nodes: Seq<Node>|
        used <= limit && events(0) == Event::Expand ==>
        #[trigger] run(events, 0, (limit - used) as nat, slots, nodes) == match result {
            Some(next) => run(events, 1, (limit - next) as nat, slots, nodes),
            None => Err(()),
        },
))]
pub fn reserve_expansion(used: usize, limit: usize) -> Option<usize> {
    if used >= limit {
        None
    } else {
        used.checked_add(1)
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires a.0 <= a.1, b.0 <= b.1,
    ensures
        result == (exists|x: int|
            holds(Pattern::Interval(0, a.0 as int, a.1 as int), cell(Scalar::Integer(x)))
            && holds(Pattern::Interval(0, b.0 as int, b.1 as int), cell(Scalar::Integer(x)))),
))]
pub fn intervals_overlap(a: (u32, u32), b: (u32, u32)) -> bool {
    #[cfg(verus_keep_ghost)]
    proof! {
        if a.0 <= b.1 && b.0 <= a.1 {
            let x = if a.0 >= b.0 { a.0 as int } else { b.0 as int };
            assert(holds(Pattern::Interval(0, a.0 as int, a.1 as int), cell(Scalar::Integer(x))));
            assert(holds(Pattern::Interval(0, b.0 as int, b.1 as int), cell(Scalar::Integer(x))));
        }
    }
    a.0 <= b.1 && b.0 <= a.1
}
