use norn_ir::mapping::ObservedLifecycleSnapshot;
use norn_ir::provenance::InstanceProvenance;
use norn_kernel::cell_host::{BoundedFact, JsonObject, JsonValue};
use norn_kernel::snapshot_observe::ObservedSnapshot;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest,
    ActionReadTypeAuthzRequest, CellCommit, CellHost, Command, CommitError, CommitReceipt,
    DecisionTurn, DueTimer, FactEvent, FactKey, FactMutation, FactState, FactVersion, FactWrite,
    LinkKey, LinkMutation, LinkReadTarget, LinkState, LinkWrite, LogicalTime,
    NamingSeriesInspectionRequest, Observed, Performed, PredicateObject, PredicateQuery, World,
};
use norn_testkit::cell_host::MemoryCell;
use norn_testkit::hegel::{Hegel, Settings, TestCase, generators as gs};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::cell::{Cell as Counter, Ref, RefCell};
use std::collections::BTreeMap;
use std::convert::Infallible;
#[track_caller]
#[expect(clippy::expect_used, reason = "fixture json must decode")]
pub(crate) fn j<T: DeserializeOwned>(raw: &str) -> T {
    serde_json::from_str(raw).expect("fixture json")
}
#[track_caller]
#[expect(clippy::expect_used, reason = "fixture value must decode")]
pub(crate) fn jv<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("fixture value")
}
pub(crate) fn assert_hegel(test: impl FnMut(TestCase)) {
    let settings = Settings::new().test_cases(16).database(None);
    Hegel::new(test).settings(settings).run();
}
pub(crate) fn pick<T: Clone + Send + Sync + std::fmt::Debug>(
    tc: &TestCase,
    rows: &[T],
    fresh: impl FnOnce() -> T,
) -> T {
    let row = tc.draw(gs::sampled_from(rows));
    if tc.draw(gs::booleans()) {
        row
    } else {
        fresh()
    }
}
pub(crate) fn key(tc: &TestCase) -> String {
    let rows = ["a", "actor-42", "tenant:other", "é"].map(String::from);
    pick(tc, &rows, || {
        tc.draw(gs::from_regex("[a-z][a-z0-9:-]{0,11}"))
    })
}
pub(crate) fn rec(value: Value) -> JsonObject {
    jv(value)
}
pub(crate) type Cell = MemoryCell<FactEvent, JsonObject, JsonObject>;
pub(crate) fn grant(
    c: &Cell,
    cat: &norn_kernel::TypeCatalog<'_>,
    req: &mut norn_kernel::ActionCall<'_>,
    auth: &dyn ActionAuthorizer,
) -> Vec<FactWrite> {
    use norn_kernel::{Prepared, prepare_action_intent};
    let Ok(Prepared::Commit(i)) = prepare_action_intent(c, cat, req, auth) else {
        unreachable!("expected prepared commit")
    };
    req.approved_intent = Some(i.digest);
    i.writes
}
pub(crate) fn new_cell() -> Cell {
    MemoryCell::new(|command: &Command<JsonObject>| command.payload.clone())
}
pub(crate) fn closed_schema(properties: Value, required: &[&str]) -> Value {
    Value::Object(serde_json::Map::from_iter([
        ("type".into(), json!("object")),
        ("additionalProperties".into(), json!(false)),
        ("properties".into(), properties),
        ("required".into(), json!(required)),
    ]))
}
pub(crate) fn scalar_schema(fields: &[(&str, &str)]) -> Value {
    let properties = fields
        .iter()
        .map(|&(name, kind)| (name.to_owned(), json!({"type": kind})))
        .collect();
    let required = fields.iter().map(|&(name, _)| name).collect::<Vec<_>>();
    closed_schema(Value::Object(properties), &required)
}
pub(crate) fn array_schema(items: Value) -> Value {
    Value::Object(serde_json::Map::from_iter([
        ("type".into(), json!("array")),
        ("items".into(), items),
    ]))
}
pub(crate) const fn observed_snapshot<'a>(
    key: &'a FactKey,
    values: &'a JsonObject,
    lifecycles: &'a [ObservedLifecycleSnapshot],
    provenance: &'a InstanceProvenance,
) -> ObservedSnapshot<'a> {
    ObservedSnapshot {
        key,
        values,
        lifecycles,
        provenance,
    }
}
pub(crate) fn demo_scope() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("orgId".to_owned(), "org_demo".to_owned()),
        ("environmentId".to_owned(), "dev".to_owned()),
    ])
}
pub(crate) fn main_turn(id: impl Into<String>, now_ms: u64) -> DecisionTurn {
    DecisionTurn {
        id: id.into(),
        now: LogicalTime::from_millis(now_ms),
        world: World::Main,
        consumes: None,
    }
}
pub(crate) const fn put_fact(key: FactKey, expected: FactVersion, values: JsonObject) -> FactWrite {
    FactWrite {
        key,
        expected,
        mutation: FactMutation::Put { values },
    }
}
pub(crate) const fn delete_fact(key: FactKey, expected: FactVersion) -> FactWrite {
    FactWrite {
        key,
        expected,
        mutation: FactMutation::Delete,
    }
}
pub(crate) const fn add_link(key: LinkKey, expected: FactVersion, values: JsonObject) -> LinkWrite {
    LinkWrite {
        key,
        expected,
        mutation: LinkMutation::Add { values },
    }
}
pub(crate) const fn remove_link(key: LinkKey, expected: FactVersion) -> LinkWrite {
    LinkWrite {
        key,
        expected,
        mutation: LinkMutation::Remove,
    }
}
pub(crate) fn commit_writes<E, C, I>(writes: Vec<FactWrite>) -> CellCommit<E, C, I> {
    CellCommit {
        writes,
        ..CellCommit::empty()
    }
}
pub(crate) fn put_commit<E, C, I>(
    key: FactKey,
    expected: FactVersion,
    values: JsonObject,
) -> CellCommit<E, C, I> {
    commit_writes(vec![put_fact(key, expected, values)])
}
pub(crate) fn create_commit<E, C, I>(key: FactKey, values: JsonObject) -> CellCommit<E, C, I> {
    put_commit(key, FactVersion::ABSENT, values)
}
#[track_caller]
#[expect(clippy::expect_used, reason = "a fixture load must succeed")]
pub(crate) fn fact_values<H: CellHost>(cell: &H, key: &FactKey) -> JsonObject {
    cell.load(key)
        .expect("fixture fact load")
        .values
        .expect("fixture fact exists")
}
#[track_caller]
pub(crate) fn fact_value<H: CellHost>(cell: &H, key: &FactKey, field: &str) -> Option<JsonValue> {
    fact_values(cell, key).remove(field)
}
pub(crate) fn commit_links<E, C, I>(links: Vec<LinkWrite>) -> CellCommit<E, C, I> {
    CellCommit {
        links,
        ..CellCommit::empty()
    }
}
pub(crate) fn commit_writes_and_links<E, C, I>(
    writes: Vec<FactWrite>,
    links: Vec<LinkWrite>,
) -> CellCommit<E, C, I> {
    CellCommit {
        writes,
        links,
        ..CellCommit::empty()
    }
}
pub(crate) struct AllowAction;
impl ActionAuthorizer for AllowAction {
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}
pub(crate) struct AllowAll;
impl ActionAuthorizer for AllowAll {
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}
pub(crate) struct AllowWithNamingSeries;
impl ActionAuthorizer for AllowWithNamingSeries {
    fn can_inspect_naming_series(&self, _: &NamingSeriesInspectionRequest<'_>) -> bool {
        true
    }
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}
pub(crate) struct DenyAction(pub(crate) ActionDenial);
impl ActionAuthorizer for DenyAction {
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Err(self.0.clone())
    }
}
type CommitHook = Box<
    dyn FnMut(
        &mut Cell,
        &CellCommit<FactEvent, JsonObject, JsonObject>,
    ) -> Result<(), CommitError<Infallible>>,
>;
pub(crate) struct HookCell {
    cell: RefCell<Cell>,
    on_commit: Option<CommitHook>,
    predicate_unsupported: bool,
    page_size: Option<usize>,
    prefix_seen: Counter<Option<usize>>,
    commit_calls: usize,
    link_loads: Counter<usize>,
}
impl HookCell {
    pub(crate) const fn new(cell: Cell) -> Self {
        Self {
            cell: RefCell::new(cell),
            on_commit: None,
            predicate_unsupported: false,
            page_size: None,
            prefix_seen: Counter::new(None),
            commit_calls: 0,
            link_loads: Counter::new(0),
        }
    }
    pub(crate) fn with_page_size(cell: Cell, page_size: Option<usize>) -> Self {
        Self {
            page_size,
            ..Self::new(cell)
        }
    }
    pub(crate) const fn prefix_seen(&self) -> Option<usize> {
        self.prefix_seen.get()
    }
    pub(crate) fn on_commit_once(cell: Cell, hook: impl FnOnce(&mut Cell) + 'static) -> Self {
        let mut hook = Some(hook);
        Self {
            on_commit: Some(Box::new(move |inner, _| {
                if let Some(run) = hook.take() {
                    run(inner);
                }
                Ok(())
            })),
            ..Self::new(cell)
        }
    }
    pub(crate) fn on_commit_with_commit(
        cell: Cell,
        hook: impl FnMut(
            &mut Cell,
            &CellCommit<FactEvent, JsonObject, JsonObject>,
        ) -> Result<(), CommitError<Infallible>>
        + 'static,
    ) -> Self {
        Self {
            on_commit: Some(Box::new(hook)),
            ..Self::new(cell)
        }
    }
    pub(crate) fn without_predicates(cell: Cell) -> Self {
        Self {
            predicate_unsupported: true,
            ..Self::new(cell)
        }
    }
    pub(crate) fn cell(&self) -> Ref<'_, Cell> {
        self.cell.borrow()
    }
    pub(crate) fn cell_mut(&mut self) -> &mut Cell {
        self.cell.get_mut()
    }
    pub(crate) const fn commit_calls(&self) -> usize {
        self.commit_calls
    }
    pub(crate) const fn link_loads(&self) -> usize {
        self.link_loads.get()
    }
}
impl CellHost for HookCell {
    type Event = FactEvent;
    type Command = JsonObject;
    type Input = JsonObject;
    type Error = Infallible;
    fn load(&self, key: &FactKey) -> Result<FactState, Self::Error> {
        self.cell.borrow().load(key)
    }
    fn load_bounded(
        &self,
        key: &FactKey,
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, Self::Error> {
        self.cell.borrow().load_bounded(key, max_bytes)
    }
    fn load_link(&self, key: &LinkKey) -> Result<LinkState, Self::Error> {
        self.link_loads.set(self.link_loads.get().saturating_add(1));
        self.cell.borrow().load_link(key)
    }
    fn read_link_targets(
        &self,
        source: &FactKey,
        link: &str,
        max_targets: usize,
        max_key_bytes: u64,
    ) -> Result<Option<Vec<LinkReadTarget>>, Self::Error> {
        let targets =
            self.cell
                .borrow()
                .read_link_targets(source, link, max_targets, max_key_bytes)?;
        if let (Some(size), Some(items)) = (self.page_size, &targets) {
            self.prefix_seen.set(Some(size.min(items.len())));
            if size < items.len() {
                return Ok(None);
            }
        }
        Ok(targets)
    }
    fn read_predicate(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        max_bytes: u64,
    ) -> Result<Option<Vec<PredicateObject>>, Self::Error> {
        if self.predicate_unsupported {
            return Ok(None);
        }
        self.cell
            .borrow()
            .read_predicate(predicate, max_members, max_bytes)
    }
    fn commit(
        &mut self,
        commit: CellCommit<Self::Event, Self::Command, Self::Input>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        self.commit_calls = self.commit_calls.saturating_add(1);
        if let Some(hook) = self.on_commit.as_mut() {
            hook(self.cell.get_mut(), &commit)?;
        }
        self.cell.get_mut().commit(commit)
    }
    fn perform(&mut self) -> Result<Option<Performed<Self::Input>>, Self::Error> {
        self.cell.get_mut().perform()
    }
    fn observe(&mut self) -> Result<Option<Observed<Self::Input>>, Self::Error> {
        self.cell.get_mut().observe()
    }
    fn clock(&mut self) -> Result<Option<DueTimer<Self::Input>>, Self::Error> {
        self.cell.get_mut().clock()
    }
    fn publish(&mut self, receipt: &CommitReceipt) -> Result<(), Self::Error> {
        self.cell.get_mut().publish(receipt)
    }
}
pub(crate) fn fk(ty: &str, key: &str) -> FactKey {
    FactKey::new(ty, key)
}
pub(crate) fn tn(id: &str) -> DecisionTurn {
    main_turn(id, 1_000)
}
pub(crate) fn vis(c: &Cell, ks: &[FactKey]) -> (Vec<FactState>, usize, usize, usize) {
    let fs = ks.iter().map(|k| c.load(k).unwrap()).collect();
    (fs, c.ledger().len(), c.outbox().len(), c.timers().len())
}
#[rustfmt::skip]
mod core_helpers {
    use serde_json::{Value, json};
    pub(crate) fn core_int_ty() -> Value { json!({"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"}) }
    pub(crate) fn core_text_ty() -> Value { json!({"kind":"text","maxBytes":65536}) }
    pub(crate) fn core_dec_ty(scale: u8) -> Value { let f = "9".repeat(usize::from(scale)); let (lo, hi) = if scale == 0 { ("-999999999999".to_owned(), "999999999999".to_owned()) } else { (format!("-999999999999.{f}"), format!("999999999999.{f}")) }; json!({"kind":"decimal","scale":scale,"lo":lo,"hi":hi}) }
    pub(crate) fn core_path(alias: &str, hops: &[&str], prop: &str) -> Value { if hops.is_empty() { json!({"alias":alias,"property":prop}) } else { json!({"alias":alias,"hops":hops,"property":prop}) } }
    pub(crate) fn core_prog(lets: Vec<Value>, result: u32) -> Value { Value::Object(serde_json::Map::from_iter([("params".into(), Value::Array(Vec::new())), ("body".into(), Value::Object(serde_json::Map::from_iter([("lets".into(), Value::Array(lets)), ("result".into(), Value::from(result))])))])) }
    pub(crate) fn core_read(alias: &str, hops: &[&str], prop: &str, ty: Value) -> Value { core_prog(vec![Value::Object(serde_json::Map::from_iter([("id".into(), Value::from(0)), ("ty".into(), ty), ("op".into(), json!({"kind":"read","path":core_path(alias, hops, prop)}))]))], 0) }
    pub(crate) fn core_actor_stamp() -> Value { core_prog(vec![json!({"id":0,"ty":{"kind":"record","members":{"subjectId":core_text_ty()}},"op":{"kind":"read","path":{"alias":"self","property":"actor"}}}), json!({"id":1,"ty":core_text_ty(),"op":{"kind":"field","record":0,"field":"subjectId"}})], 1) }
    pub(crate) fn core_clock_iso_stamp() -> Value { core_prog(vec![json!({"id":0,"ty":{"kind":"record","members":{"nowIso":core_text_ty()}},"op":{"kind":"read","path":{"alias":"self","property":"clock"}}}), json!({"id":1,"ty":core_text_ty(),"op":{"kind":"field","record":0,"field":"nowIso"}})], 1) }
    pub(crate) fn core_trim_input(field: &str) -> Value { core_prog(vec![json!({"id":0,"ty":core_text_ty(),"op":{"kind":"read","path":{"alias":"input","property":field}}}), json!({"id":1,"ty":core_text_ty(),"op":{"kind":"un","fun":"trim","arg":0}})], 1) }
    pub(crate) fn core_len_gt_zero(alias: &str, prop: &str) -> Value { core_prog(vec![json!({"id":0,"ty":core_text_ty(),"op":{"kind":"read","path":core_path(alias, &[], prop)}}), json!({"id":1,"ty":{"kind":"int","lo":0,"hi":65536},"op":{"kind":"un","fun":"len","arg":0}}), json!({"id":2,"ty":{"kind":"int","lo":0,"hi":0},"op":{"kind":"const","value":{"kind":"int","value":0}}}), json!({"id":3,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":1,"rhs":2}})], 3) }
    pub(crate) fn core_cmp_int(alias: &str, hops: &[&str], prop: &str, op: &str, rhs: i64) -> Value { core_prog(vec![json!({"id":0,"ty":core_int_ty(),"op":{"kind":"read","path":core_path(alias, hops, prop)}}), json!({"id":1,"ty":{"kind":"int","lo":rhs,"hi":rhs},"op":{"kind":"const","value":{"kind":"int","value":rhs}}}), json!({"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":op,"lhs":0,"rhs":1}})], 2) }
    pub(crate) fn core_cmp_dec(alias: &str, hops: &[&str], prop: &str, scale: u8, op: &str, rhs: &str) -> Value { let dt = core_dec_ty(scale); core_prog(vec![json!({"id":0,"ty":dt,"op":{"kind":"read","path":core_path(alias, hops, prop)}}), json!({"id":1,"ty":dt,"op":{"kind":"const","value":{"kind":"decimal","value":rhs}}}), json!({"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":op,"lhs":0,"rhs":1}})], 2) }
    pub(crate) fn core_const_text(text: &str) -> Value { core_prog(vec![json!({"id":0,"ty":core_text_ty(),"op":{"kind":"const","value":{"kind":"text","value":text}}})], 0) }
    pub(crate) fn core_empty_list() -> Value { core_prog(vec![json!({"id":0,"ty":{"kind":"list","elem":{"kind":"record","members":{}},"maxLen":0},"op":{"kind":"list","items":[]}})], 0) }
}
pub(crate) use core_helpers::*;
