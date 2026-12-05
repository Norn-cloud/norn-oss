#![allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration-test crate"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

//! Static type checking, exact arithmetic, temporal, unary, and generated soundness tests.

use super::support::*;
use norn_expr::check::{CHECKER_PROFILE, codes as C};
use norn_expr::{InferredType as IT, *};
use norn_ir::{ObjectTypeDef, ResourceLimitProfile, Rounding, TextFormat, TimezonePolicy};
use std::collections::{BTreeMap, BTreeSet};

const SKU: &str = "retail.Sku";
const ORDER: &str = "commerce.SalesOrder";

fn dec(scale: u64, rounding: Rounding) -> Type {
    let (unit, currency_source, per_unit) = (None, None, None);
    Type::Decimal {
        scale,
        unit,
        rounding,
        currency_source,
        per_unit,
    }
}
fn num(s: &str) -> Value {
    Value::Number(s.parse().expect("num"))
}
fn c(s: &str) -> Expression {
    Expression::compile(s).unwrap_or_else(|e| panic!("{s}: {e}"))
}
fn bmap(fs: &[(&str, Type)]) -> BTreeMap<String, Type> {
    fs.iter().map(|(k, t)| ((*k).into(), t.clone())).collect()
}
fn in_env(e: &[(&str, Type)]) -> ZenTypeEnv {
    ZenTypeEnv::input_only(bmap(e), EnvOptions::default()).expect("env")
}
fn ty_map(spec: &str) -> BTreeMap<String, Type> {
    let f = |kv: &str| {
        let (k, t) = kv.split_once(':').expect("kv");
        (k.into(), ty_of(t))
    };
    spec.split_whitespace().map(f).collect()
}
fn env_s(spec: &str) -> ZenTypeEnv {
    ZenTypeEnv::input_only(ty_map(spec), EnvOptions::default()).expect("env")
}
fn rec_env(recs: &[(&str, &[(&str, Type)])], ins: &[(&str, Type)]) -> ZenTypeEnv {
    let rs = recs.iter().map(|(k, fs)| ((*k).into(), bmap(fs))).collect();
    ZenTypeEnv::input_only_with_records(rs, bmap(ins), EnvOptions::default()).expect("env")
}
fn input<const N: usize>(e: [(&str, Value); N]) -> Value {
    Value::object([("input", Value::object(e))])
}
fn kvs_map(s: &str) -> BTreeMap<String, Value> {
    let f = |kv: &str| {
        let (k, v) = kv.split_once('=').expect("kv");
        (k.into(), v.into())
    };
    s.split_whitespace().map(f).collect()
}
fn chk(e: &ZenTypeEnv, s: &str, ty: &Type) -> Result<IT, Vec<&'static str>> {
    let ex = Expression::compile(s).map_err(|_e| vec![C::SYNTAX])?;
    check_expression(&ex, e, ty).map_err(|ds| ds.iter().map(|d| d.code).collect())
}
fn acc(g: &str, s: &str, ty: &Type) -> IT {
    let r = check_expression_with(&c(s), &env_for(g), ty, &roomy_limits());
    r.map(|x| x.into_inferred())
        .unwrap_or_else(|ds| panic!("`{s}`: {ds:?}"))
}
fn utest(g: &str, s: &str, sub: &Type) -> Result<(), Vec<&'static str>> {
    let t = UnaryTest::compile(s).map_err(|_e| vec![C::SYNTAX])?;
    let r = check_unary_with(&t, &env_for(g), sub, &roomy_limits());
    r.map(|_| ())
        .map_err(|ds| ds.iter().map(|d| d.code).collect())
}
fn inexact(s: &str, env: &ZenTypeEnv, ty: &Type) {
    let ds = c(s).check_typed(env, ty).expect_err(s);
    assert!(ds.iter().any(|d| d.code == "core.values.inexact"), "{s}");
}
fn rows(t: &str) -> impl Iterator<Item = &str> {
    t.lines().map(str::trim).filter(|l| !l.is_empty())
}
fn cells(t: &str) -> impl Iterator<Item = &str> {
    rows(t).flat_map(|r| r.split(";;")).map(str::trim)
}
fn ev_t(e: &ZenTypeEnv, x: &Value, s: &str, t: &Type) -> Result<Value, String> {
    let r = c(s)
        .evaluate_typed_metered(x, EvaluationBudget::default(), e, t)
        .result;
    r.map(Evaluation::into_value).map_err(|e| format!("{e}"))
}
fn ev_e(x: &Value, s: &str, site: Option<&norn_ir::PropertyType>) -> Result<Value, String> {
    let r = c(s)
        .evaluate_exact_metered(x, EvaluationBudget::default(), site)
        .result;
    r.map(Evaluation::into_value).map_err(|e| format!("{e}"))
}
fn ok_t(e: &ZenTypeEnv, x: &Value, s: &str, t: &Type, w: Value) {
    assert_eq!(ev_t(e, x, s, t), Ok(w), "{s}");
}
fn c_er(e: &ZenTypeEnv, s: &str, t: &Type) {
    assert!(c(s).check_typed(e, t).is_err(), "{s}");
}
fn chk_err_tbl(tbl: &str, mut f: impl FnMut(&str, &Type) -> Result<IT, Vec<&'static str>>) {
    for r in rows(tbl) {
        let p: Vec<_> = r.split('|').collect();
        for s in cells(p[2]) {
            assert_eq!(f(s, &ty_of(p[0])), Err(vec![code_of(p[1])]), "{s}");
        }
    }
}
fn ty_of(s: &str) -> Type {
    use TextFormat::Uuid;
    use TimezonePolicy::{Offset, Utc};
    if let Some(i) = s.strip_suffix('?') {
        return ty_of(i).optional();
    }
    if let Some(i) = s.strip_suffix("[]") {
        return ty_of(i).list();
    }
    match s {
        "bool" => Type::Bool,
        "int" => Type::Integer,
        "num" => Type::Number,
        "text" => Type::text(),
        "json" => Type::Json,
        "date" => Type::Date,
        "utc" => Type::Timestamp { timezone: Utc },
        "off" => Type::Timestamp { timezone: Offset },
        "uuid" => Type::Text { format: Some(Uuid) },
        "status" => Type::enumeration(["active", "discontinued", "draft"]),
        "dec2" => dec(2, Rounding::Refuse),
        "dec3" => dec(3, Rounding::Refuse),
        "line" => Type::Record("commerce.OrderLine".into()),
        _ => panic!("ty {s}"),
    }
}
fn code_of(s: &str) -> &'static str {
    match s {
        "UNSUP" => C::UNSUPPORTED_CONSTRUCT,
        "SYN" => C::SYNTAX,
        "EMPTY" => C::UNTYPED_EMPTY_LIST,
        "IDX" => C::INDEX,
        "NULL" => C::NULLABLE,
        "TY" => C::TYPE_ERROR,
        "MEM" => C::UNKNOWN_MEMBER,
        "VAR" => C::UNKNOWN_VARIABLE,
        "DYN" => C::DYNAMIC_READ,
        "UP" => C::UPSTREAM,
        "CONST" => C::CONSTANT_COMPARISON,
        "OPQ" => C::OPAQUE_READ,
        "RES" => C::RESULT_MISMATCH,
        _ => panic!("code {s}"),
    }
}

#[test]
fn profile_construction_well_typed_closures_temporal_and_rules() {
    assert_eq!(CHECKER_PROFILE, "norn-zen/7");
    let mut u = C::ALL.to_vec();
    u.sort_unstable();
    u.dedup();
    assert!(u.len() == C::ALL.len() && C::ALL.contains(&C::UNSUPPORTED_CONSTRUCT));
    let (env, lim) = (env_for(SKU), roomy_limits());
    let e = c("({'label': 'λ', values: [(1), 1.5, (self.stock)]})");
    let (ck, cs) = check_expression_with_sources(&e, &env, &Type::Json, &lim).expect("ok");
    let leg = check_expression_with(&e, &env, &Type::Json, &lim).expect("leg");
    assert_eq!(ck, leg);
    let sc = |s: &str| ConstructionSource::Scalar(s.to_owned());
    let vs = ConstructionSource::List(vec![sc("1"), sc("1.5"), sc("self.stock")]);
    let rec = BTreeMap::from([("label".into(), sc("'λ'")), ("values".into(), vs)]);
    assert_eq!(cs, Some(ConstructionSource::Record(rec)));
    let a = check_expression_with_sources(&c("((1 + 1))"), &env, &Type::Number, &lim).expect("a");
    assert_eq!(a.1, Some(sc("1 + 1")));
    let dup = c("{count: 1, count: 2}");
    assert!(check_expression_with_sources(&dup, &env, &Type::Json, &lim).is_err());
    let deep = c(&format!("{}true", "not ".repeat(200)));
    let dfs = check_expression_with_sources(&deep, &env, &Type::Bool, &lim).expect_err("d");
    assert!(dfs.iter().any(|f| f.code == C::BOUND_DEPTH));
    let wt = "SKU~dec2~number~self.price*2;;self.price/2;;self['price']\nSKU~num~number~-self.price+1;;self.weight??0;;round(self.price,1)\nSKU~bool~bool~self.status=='active';;self.stock>0 and not self.is_taxable;;self.weight==null;;len(self.name)>=3\nSKU~text~string~upper(self.name)\nSKU~text~timestamp~self.launched_at\nSKU~utc~timestamp~self.launched_at\nSKU~json~date?~self.launch_date\nSKU~json~list<timestamp>~[self.launched_at,self.launched_at]\nSKU~json~timestamp~true?self.launched_at:self.launched_at\nSKU~json~record{at}~{at:self.launched_at}\nSKU~json~record{a, b}~{a:1,b:[self.name]}\nSKU~text~\"a\"~'a'\nSKU~text~enum[\"in\", \"out\"]~self.stock>0?'in':'out'\nORDER~bool~bool~self.customer.tier=='gold';;len(self.lines)>0;;some(self.lines as line,line.quantity>1);;(self.customer.note??'')=='';;one(self.lines,#.quantity>1);;some(self.customer.orders,all(#.lines,#.quantity>0))\nORDER~dec2~number~sum(map(self.lines,#.amount))\nORDER~int~number~count(self.lines,#.quantity>1)\nORDER~text[]~list<string>~map(self.customer.orders,#.customer.email)\nORDER~num[]~list<number>~flatMap(self.lines,[#.quantity,#.amount]);;flatMap(self.lines as l,map(l.item.order_lines,#.quantity));;map(self.lines as l,count(actor.roles,#==l.item.name))";
    for r in rows(wt) {
        let p: Vec<_> = r.split('~').map(str::trim).collect();
        let (g, ty) = (if p[0] == "SKU" { SKU } else { ORDER }, ty_of(p[1]));
        for s in cells(p[3]) {
            assert_eq!(acc(g, s, &ty).to_string(), p[2], "`{s}`");
        }
    }
    let mt = acc(ORDER, "map(self.customer.orders, #.lines)", &Type::Json);
    let IT::List(nested) = mt else { panic!("l") };
    let fm = acc(ORDER, "flatMap(self.customer.orders, #.lines)", &Type::Json);
    assert_eq!(fm, *nested);
    let tf_s = "timestamp_offset:off date_a:date date_b:date maybe_date:date? timestamp_utc:utc text:text flag:bool";
    let tenv = Model::retail()
        .env()
        .bind_input(ty_map(tf_s))
        .expect("bind");
    let tok = "text|date|input.date_a\ntext|timestamp|input.timestamp_utc\njson|date|input.flag?input.date_a:input.date_b\njson|list<date>|[input.date_a,input.date_b]\ntext[]|list<date>|[input.date_a,input.date_b]\njson|record{at, date}|{date:input.date_a,at:input.timestamp_utc}\nbool|bool|input.date_a==input.date_b;;input.timestamp_utc==input.timestamp_offset";
    for r in rows(tok) {
        let p: Vec<_> = r.split('|').collect();
        for s in cells(p[2]) {
            assert_eq!(chk(&tenv, s, &ty_of(p[0])).expect(s).to_string(), p[1]);
        }
    }
    let bad_u = chk(&tenv, "input.date_a", &ty_of("uuid"));
    assert_eq!(bad_u, Err(vec![C::RESULT_MISMATCH]));
    let tbad = "input.date_a==input.text;;input.date_a==input.timestamp_utc;;input.date_a<input.date_b;;input.date_a+'';;len(input.timestamp_utc);;input.flag?input.date_a:input.text;;[input.date_a,input.text];;([input.date_a,input.date_b])[0]==input.text;;input.maybe_date??input.text";
    for s in cells(tbad) {
        let err = chk(&tenv, s, &Type::Json).expect_err(s);
        assert!(err.contains(&C::TYPE_ERROR));
    }
    let eq = c("input.date_a == input.date_b and input.timestamp_utc == input.timestamp_offset");
    check_expression(&eq, &tenv, &Type::Bool).expect("chk");
    let ts = norn_expr::temporal::canonical_timestamp("2026-01-01T02:00:00+02:00").expect("ts");
    let mut tm =
        kvs_map("date_a=2026-02-28 date_b=2026-02-28 timestamp_offset=2026-01-01T00:00:00Z");
    tm.insert("timestamp_utc".into(), ts.into());
    let tctx = Value::object([("input", Value::Object(tm))]);
    let ev = eq.evaluate(&tctx, EvaluationBudget::default()).expect("ev");
    assert_eq!(ev.value(), &Value::Bool(true));
    let ok_tbl = "ORDER|int[]|[]\nSKU|json|self.stock>0?[]:[1];;{a:'x',b:[true]}\nSKU|status|self.status;;'draft';;self.stock>0?'active':'draft'\nSKU|dec3?|self.weight\nSKU|date?|self.launch_date\nSKU|text?|null\nSKU|dec2|1.25;;self.price\nSKU|int|self['stock']\nSKU|num|({a:1}).a;;([1,2,3])[2];;self.price*2-self.stock/4\nSKU|num[]|[1,2];;[[1],[2,3]][0]\nSKU|text|'x';;[self.name,'x'][1];;(actor.agentSessionId??'')+'!';;self.name+' '+self.sku_code;;self.stock>0?'a':'b'\nSKU|bool|true;;self.stock>=0 and not self.is_taxable;;self.status!='draft';;self.status in ['draft','active'];;self.status not in ['draft'];;'admin' in actor.roles;;self.stock in [1,2,3];;self.is_taxable in [true];;self.stock in [0..10];;self.price in (0..self.stock];;self.stock not in [0..10);;actor.actorKind=='user';;actor.subjectId!='';;actor.agentSessionId==null;;actor.capability=='retail.sku.update';;all(actor.roles,#!='guest');;actor.authMethod=='oidc';;actor.scope.orgId=='o1' and (actor.scope.tenantId??'')=='t1';;(self.weight??0)>1\nORDER|bool|some(self.lines,#.quantity in [1..(self.customer.tier=='gold'?9:3)])";
    for r in rows(ok_tbl) {
        let p: Vec<_> = r.split('|').collect();
        let (g, ty) = (if p[0] == "SKU" { SKU } else { ORDER }, ty_of(p[1]));
        for s in cells(p[2]) {
            acc(g, s, &ty);
        }
    }
    let rej_tbl = "SKU|status|RES|'retired';;self.name\nSKU|bool|RES|self.price\nSKU|int|RES|self.name\nSKU|dec3|RES|self.weight\nSKU|date|RES|'2026-01-01'\nSKU|uuid|RES|self.launched_at\nSKU|utc|RES|'2026-01-01T00:00:00Z'\nSKU|text|RES|null\nORDER|bool[]|RES|map(self.lines,#.quantity)\nORDER|json|EMPTY|[]\nORDER|num|EMPTY|len([])\nORDER|json|TY|one(self.lines,#.quantity);;flatMap(self.lines,#.quantity);;some(self.number,#=='x');;all(self.lines,1)\nORDER|json|NULL|flatMap(self.lines,#.order);;map(self.lines,#.order);;filter(self.customer.note,#=='x');;map(self.lines,#.order.number)\nORDER|json|MEM|some(self.lines,#.nope);;map(self.customer.orders,len(#.customer.orders))\nORDER|json|VAR|#;;map(self.lines,line.quantity)\nSKU|json|UNSUP|string(actor);;number('x');;number(self.name);;`${self.order_lines}`;;`${self.name}`;;values(null);;merge([null]);;mergeDeep([{a:1},null]);;keys(self);;self.name[0:100];;[1..2];;{a:[1..2]};;matches(self.name,'^W');;max([1,self.price]);;avg(map(self.order_lines,#.quantity));;self.stock%2;;self.stock^2;;a=1;a;;$root.self.price;;self.name[0];;self.stock>0?[1..2]:[3..4]\nSKU|json|SYN|self.launched_at.year();;d(self.name,'UTC').year();;d('UTC','UTC');;d('2024-02-29','UTC').add('1y').year();;d('2026-03-29 02:30:00','Europe/Berlin').hour();;[d(self.launched_at,'UTC')];;{a:d(self.launched_at,'UTC')};;rand(10);;d();;date();;d(self.launched_at,'UTC') in [d(self.launched_at,'UTC')..d(self.launched_at,'UTC')]\nSKU|json|EMPTY|[[],[{a:1}]];;(self.stock>0?{a:[]}:{a:[{b:1}]}).a;;[]\nSKU|json|IDX|self.order_lines[0];;[1,2][2];;[1,2][-1];;[1,2][0.5];;[1,2][self.stock];;actor.roles[0];;map(self.order_lines,#.quantity)[0];;[1]['0'];;actor.roles['0']\nSKU|json|NULL|(actor.actorKind=='user'?{a:1}:{}).a+1;;self.weight+1;;self.weight>1;;len(self.launch_date);;self.weight in [1,2];;self.stock in [1..self.weight];;actor.scope.tenantId=='t1'\nSKU|json|TY|round(self.price,self.stock);;round(self.price,29);;'a'+1;;[1,'x'];;{a:1,a:2};;self.price??0;;self.weight??'x';;self.name+1;;1+self.name;;self.name-'x';;self.is_taxable+self.is_taxable;;self.name<'x';;self.stock=='x';;self.stock and true;;self.stock in ['1'];;self.name in [1..2];;self.stock in [1..self.name];;'a' in {a:1};;[1] in [[1]]\nSKU|json|MEM|self.nope;;({a:1}).b;;actor.email;;actor.userId;;actor.scope.region\nSKU|json|VAR|$>1;;zzz+1\nSKU|json|DYN|self[self.name];;actor[self.name]\nSKU|json|UP|[1,2,3][2]+1\nSKU|json|CONST|self.status=='retired';;actor.actorKind=='robot';;self.status in ['retired'];;self.stock in [];;self.price==null\nSKU|json|OPQ|self.attributes;;self.attributes.color=='red';;self";
    for r in rows(rej_tbl) {
        let p: Vec<_> = r.split('|').collect();
        let g = if p[0] == "SKU" { SKU } else { ORDER };
        let (ty, cd) = (ty_of(p[1]), code_of(p[2]));
        for s in cells(p[3]) {
            let err = chk(&env_for(g), s, &ty).expect_err(s);
            assert!(err.contains(&cd), "{s}");
        }
    }
    let sp_s = "self.stock > 0 and self.name|bool|TY|19|28\n1 + self.nope|num|MEM|4|13";
    for r in rows(sp_s) {
        let p: Vec<_> = r.split('|').collect();
        let ds = check_expression(&c(p[0]), &env, &ty_of(p[1])).expect_err(p[0]);
        let sp = (p[3].parse().expect("s"), p[4].parse().expect("e"));
        assert_eq!((ds.len(), ds[0].code, ds[0].span), (1, code_of(p[2]), sp));
    }
    let m = Model::retail();
    let d1 = EnvOptions { max_link_depth: 1 };
    let e1 = ZenTypeEnv::from_artifact_set(&m.definitions(), d1).expect("e");
    let sh = e1.bind_self(&name(ORDER)).expect("s");
    assert!(chk(&sh, "self.customer.email", &Type::text()).is_ok());
    let d_er = chk(&sh, "len(self.customer.orders)", &Type::Json);
    assert_eq!(d_er, Err(vec![C::UNKNOWN_MEMBER]));
    use zen_expression::{intellisense::IntelliSense, variable::VariableType};
    let up = VariableType::from(&serde_json::json!({"o": {"x": "text"}, "k": "x"}));
    let an = IntelliSense::new()
        .with_strict(true)
        .analyze("o[k] - 1", &up);
    assert_eq!(an.return_type, VariableType::Number);
    assert_eq!(an.diagnostics.len(), 0);
    let mut objs: Vec<ObjectTypeDef> = m.object_types.clone();
    let pr = r#"{"name":"probe.O","properties":[{"id":"x","type":{"kind":"text"}}]}"#;
    objs.push(serde_json::from_str(pr).expect("p"));
    let (property_types, interfaces, extensions) =
        (&m.property_types, &m.interfaces, &m.extensions);
    let defs = norn_expr::EntityDefinitions {
        property_types,
        interfaces,
        object_types: &objs,
        extensions,
    };
    let ins = fields([("o", Type::Record("probe.O".into())), ("k", Type::text())]);
    let e2 = ZenTypeEnv::from_artifact_set(&defs, EnvOptions::default()).expect("e");
    let f2 = e2.bind_input(ins).expect("i");
    let f_dyn = chk(&f2, "input.o[input.k] - 1", &Type::Number);
    assert_eq!(f_dyn, Err(vec![C::DYNAMIC_READ]));
    let r2 = chk(&f2, "o[k] - 1", &Type::Number).expect_err("r");
    assert!(r2.contains(&C::UNKNOWN_VARIABLE));
    let f_ty = chk(&f2, "input.o['x'] - 1", &Type::Number);
    assert_eq!(f_ty, Err(vec![C::TYPE_ERROR]));
}

fn conforms(v: &Value, ty: &IT) -> bool {
    match (ty, v) {
        (IT::Optional(_) | IT::Null, Value::Null) => true,
        (IT::Optional(i), v) => conforms(v, i),
        (IT::Bool, Value::Bool(_))
        | (IT::Number, Value::Number(_))
        | (IT::String, Value::String(_)) => true,
        (IT::Date, Value::String(s)) => norn_expr::temporal::validate_date(s).is_ok(),
        (IT::Timestamp, Value::String(s)) => {
            norn_expr::temporal::canonical_timestamp(s).is_ok_and(|x| x == *s)
        }
        (IT::Const(e), Value::String(f)) => e == f,
        (IT::Enum(vs), Value::String(f)) => vs.contains(f),
        (IT::List(it), Value::Array(xs)) => xs.iter().all(|v| conforms(v, it)),
        (IT::Record(fs), Value::Object(es)) => {
            es.len() == fs.len()
                && es
                    .iter()
                    .all(|(k, v)| fs.get(k).is_some_and(|t| conforms(v, t)))
        }
        _ => false,
    }
}

fn contexts() -> Vec<Value> {
    use serde_json::{Value as J, json};
    let ln = |q, a| json!({"quantity":q,"amount":a,"order":null,"item":{"sku_code":"SKU-1","name":"Widget","order_lines":[]}});
    let rv = |d| norn_ir::RuntimeValue::from_json(d).expect("j");
    let rvt = |d: &str| norn_ir::RuntimeValue::from_json_text(d).expect("d");
    let mut out = Vec::new();
    let mut add = |spec: &str, ls: J, sid: J, rs: J| {
        let p: Vec<_> = spec.split('|').collect();
        let st: i64 = p[3].parse().expect("st");
        let s0 = r#"{"sku_code":"SKU-1","status":"draft","launch_date":null,"shelf_life":"PT1S","launched_at":"2024-02-29T00:00:00Z"}"#;
        let a0 = r#"{"actorKind":"system","subjectId":"","capability":"c","authMethod":"token","scope":{"orgId":"o","tenantId":null}}"#;
        let mut s: J = serde_json::from_str(s0).expect("s");
        let mut a: J = serde_json::from_str(a0).expect("a");
        (s["name"], s["stock"], s["is_taxable"]) = (json!(p[0]), json!(st), json!(st > 0));
        if !p[4].is_empty() {
            s["launch_date"] = json!(p[4]);
        }
        (s["order_lines"], a["agentSessionId"], a["roles"]) = (ls, sid, rs);
        let mut sku = rv(s);
        let norn_ir::RuntimeValue::Object(fs) = &mut sku else {
            panic!("sku")
        };
        fs.insert("price".into(), rvt(p[1]));
        fs.insert("weight".into(), rvt(p[2]));
        let vs = Value::try_from(&sku).expect("s");
        let va = Value::try_from(&rv(a)).expect("a");
        let ctx = Value::object([("self", vs), ("actor", va)]);
        assert!(within_slice_limits(&ctx), "{}", slice_bytes(&ctx));
        out.push(ctx);
    };
    let (nil, em) = (J::Null, json!([]));
    let long = "\u{390}".repeat(40_000);
    let maxd = "79228162514264.337593543950335";
    let ls1k: Vec<_> = (0..1_000)
        .map(|i| ln(i % 7, if i % 2 == 0 { 1.5 } else { -2.0 }))
        .collect();
    let rs40k: Vec<_> = (0..40_000)
        .map(|i| if i % 3 == 0 { "admin" } else { "" })
        .collect();
    add("|0|null|0|", em.clone(), nil.clone(), em.clone());
    let (l2, r2) = (json!([ln(1, 0.1), ln(5, -3.0)]), json!(["admin", ""]));
    add("Widget|-12.50|0.001|3|2024-02-29", l2, json!("s1"), r2);
    let s3 = format!("  ümlaut |{maxd}|0|-1|");
    add(&s3, json!([ln(0, 0.0)]), json!(""), json!(["x"]));
    add("Widget|1|2|5|", json!(ls1k), json!("s"), json!(["admin"]));
    let s5 = format!("{long}|1|null|1|");
    add(&s5, json!([ln(2, 1.0)]), json!(long), json!([long]));
    add("x|1|null|0|", em, nil, json!(rs40k));
    out
}

#[test]
fn generated_expressions_and_unary_tests_are_total_and_typed() {
    let atoms_s = "self.price;;self.stock;;0;;-1.5;;(self.weight ?? 0);;len(self.name);;len(self.order_lines);;sum(map(self.order_lines, #.quantity));;count(self.order_lines, #.quantity > 1);;abs(self.price);;round(self.price, 2);;floor(self.price);;ceil(self.stock);;trunc(self.price);;self.name;;'x';;self.status;;actor.actorKind;;self.launch_date;;lower(self.name);;upper(self.sku_code);;trim(self.name);;(actor.agentSessionId ?? '');;self.launched_at;;self.is_taxable;;true;;self.weight == null;;actor.agentSessionId != null;;startsWith(self.name, 'W');;self.status in ['draft', 'active'];;'admin' in actor.roles;;self.stock in [0..3);;self.price not in (self.stock..1];;endsWith(self.name, actor.subjectId);;contains(self.name, 'id');;some(self.order_lines, #.quantity > 1);;all(actor.roles, # != '');;none(actor.roles as r, r == 'admin');;one(self.order_lines, #.quantity > 1);;flatMap(self.order_lines, [#.quantity, #.amount]);;flatMap(self.order_lines as l, map(actor.roles, l.quantity));;actor.roles;;map(self.order_lines, #.amount);;filter(self.order_lines, #.quantity > 0);;[1, self.stock];;[self.name, 'y'];;[self.name, 'y'][1];;[[1], [self.stock, 2]][1];;['draft', 'active'];;[0, self.price];;[true];;{a: self.stock};;self.weight;;null";
    let atoms: Vec<&str> = cells(atoms_s).collect();
    let bin: Vec<_> = "+ - * == != < >= and or ?? in"
        .split_whitespace()
        .chain(["not in"])
        .collect();
    let mut cands = Vec::new();
    for &a in &atoms {
        cands.extend([a.into(), format!("-{a}"), format!("not {a}")]);
        cands.push(format!("map(actor.roles, {a})"));
        cands.push(format!("filter(self.order_lines, {a})"));
        cands.extend(["len", "lower", "abs", "sum", "floor"].map(|f| format!("{f}({a})")));
        for &b in &atoms {
            cands.extend(bin.iter().map(|op| format!("({a}) {op} ({b})")));
            cands.push(format!("self.is_taxable ? ({a}) : ({b})"));
            cands.push(format!("[{a}, {b}]"));
            cands.push(format!("startsWith({a}, {b})"));
            cands.push(format!("({a}) in [({b})..10]"));
            cands.push(format!("({a}) in (-1..({b}))"));
            cands.push(format!("[{a}, {b}][1]"));
        }
    }
    let nw = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let (acc_n, rej_n, peak, adm) = std::thread::scope(|sc| {
        let mut hs = Vec::with_capacity(nw);
        for w in 0..nw {
            let s: Vec<_> = cands.iter().skip(w).step_by(nw).collect();
            hs.push(sc.spawn(move || {
                let (env, ctxs) = (env_for(SKU), contexts());
                let lim = ResourceLimitProfile::norn_limits_v1();
                let (mut a, mut r, mut p, mut m) = (0_usize, 0_usize, 0_u64, BTreeSet::new());
                for src in s {
                    let e = c(src);
                    let Ok(ck) = check_expression_with(&e, &env, &Type::Json, &lim) else {
                        r += 1;
                        continue;
                    };
                    a += 1;
                    m.insert(src.clone());
                    let bnd = ck.cost().units();
                    assert!(bnd <= lim.decide.fuel_units);
                    for ctx in &ctxs {
                        let ev = e.evaluate(ctx, EvaluationBudget::new(bnd)).expect(src);
                        assert!(ev.units_used() <= bnd);
                        p = p.max(ev.units_used());
                        assert!(conforms(&ev.into_value(), ck.inferred()), "`{src}`");
                    }
                }
                (a, r, p, m)
            }));
        }
        hs.into_iter()
            .fold((0, 0, 0, BTreeSet::new()), |(a, r, p, mut m), h| {
                let (da, dr, dp, more) = h.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
                m.extend(more);
                (a + da, r + dr, p.max(dp), m)
            })
    });
    let must = "(self.name) + ('x');;(actor.actorKind) + (self.status);;(self.stock) in ([0, self.price]);;(self.status) in (['draft', 'active']);;(self.name) not in (actor.roles);;(self.is_taxable) in ([true]);;(self.price) in [(self.stock)..10];;(len(self.name)) in (-1..(self.stock));;[self.name, 'y'][1];;[self.price, len(self.name)][1];;self.is_taxable ? ([self.name, 'y'][1]) : (self.status);;(one(self.order_lines, #.quantity > 1)) or (self.is_taxable);;len(flatMap(self.order_lines, [#.quantity, #.amount]));;sum(flatMap(self.order_lines, [#.quantity, #.amount]))";
    let all_m = cells(must).all(|s| adm.contains(s));
    assert!(peak > 100_000 && acc_n > 1_000 && rej_n > 1_000 && all_m);
    let uok = "json|\ndec2|>10000\nint|!=0;;[1..5];;map(self.order_lines,#.quantity)\nnum|<=self.price;;>5 and <10;;>10,<-5;;5;;-1.5;;self.stock*2;;(0..self.stock];;[1,2,3];;$>5 and $<10;;$==0 or $>0;;$ in [1..3] or self.stock>0\ntext|=='x';;'gold';;in actor.roles;;len($)>3;;startsWith($,'W'),endsWith($,'x');;contains(lower($),'id');;self.stock>0 and $!='x'\nstatus|'draft','active';;self.status;;['draft','active'];;not in ['draft']\nbool|true;;self.is_taxable;;$;;not $\ndec3?|null\ntext?|!=null\nnum?|($??0)>5;;$==null or self.stock>0\nnum[]|some($,#>10 and #<20)\ntext[]|count($,#=='admin')==1\nline[]|one($,#.quantity>1)\nline|$.quantity>1";
    for r in rows(uok) {
        let (t, ss) = r.split_once('|').expect("r");
        let ty = ty_of(t);
        for s in cells(ss) {
            utest(SKU, s, &ty).expect(s);
        }
    }
    let urej = "num?|NULL|>5;;[1..5]\ntext?|NULL|'x';;len($)>0\ntext|TY|>'a';;<5;;[1..5];;[1,2];;in 'abc'\nnum|TY|'5';;self.name;;$+'a';;len($);;some($,#>1)\nbool|TY|5\nline|TY|$.quantity;;{quantity:1,amount:2}\nstatus|CONST|'retired';;'retired','draft';;['retired']\nnum|CONST|null;;[]\nline|MEM|$.nope>1\njson|OPQ|$==1;;>1\nnum[]|IDX|$[0]==1;;$['a']==1\nnum|VAR|>x\nnum|UNSUP|5%2;;2^3;;max([3,5,8]);;number('1');;$root.self.stock>1\ntext|UNSUP|matches($,'[0-9]+');;`a ${$}`;;$[0:5]=='sample';;string(true)\nbool|UNSUP|bool('true')\nline|UNSUP|len(keys($))>0\nbool|SYN|rand(100)>=0\ntext|SYN|d($).year()==2024";
    for r in rows(urej) {
        let p: Vec<_> = r.split('|').collect();
        let (ty, cd) = (ty_of(p[0]), code_of(p[1]));
        for s in cells(p[2]) {
            assert!(utest(SKU, s, &ty).expect_err(s).contains(&cd));
        }
    }
    for s in [" ", "-", "> > 1", "[1..", "'open"] {
        assert!(UnaryTest::compile(s).is_err());
    }
    let bad = UnaryTest::compile("'a', > 5").expect("c");
    let ds = check_unary(&bad, &env_for(SKU), &Type::Number.optional()).expect_err("r");
    let sp: Vec<_> = ds.iter().map(|d| (d.code, d.span)).collect();
    assert!(sp.contains(&(C::NULLABLE, (5, 8))) && sp.iter().all(|(_, s)| *s != (0, 0)));
    let vals = "5;;-1.5;;self.stock;;len(self.name);;(self.weight ?? 0);;'draft';;'x';;self.name;;self.status;;true;;self.is_taxable;;null;;[1, 2];;['draft', 'active'];;actor.roles;;[0..10];;(self.stock..5];;[];;map(self.order_lines, #.quantity)";
    let pts = "$ > 1;;$ == 'draft';;len($) > 0;;contains($, 'a');;some($, # > 1);;all($, # != '');;one($, # > 1);;count($, # == 'admin') > 0;;$ == null;;($ ?? 0) > 1;;($ ?? '') == 'x';;not $;;$;;$ in [1..3];;$ in actor.roles;;self.stock > 0;;$ + 1 > 2;;startsWith(lower($), 'd')";
    let pfxs = ["", "> ", "< ", ">= ", "<= ", "== ", "!= ", "in ", "not in "];
    let mut uc: Vec<String> = cells(vals)
        .flat_map(|v| pfxs.iter().map(move |p| format!("{p}{v}")))
        .chain(cells(pts).map(str::to_owned))
        .collect();
    let jns =
        "> 1;;< 10;;'draft';;[1..5];;null;;$ > 1;;len($) > 0;;some($, # > 1);;true;;$ == null";
    let jn: Vec<_> = cells(jns).collect();
    for &a in &jn {
        for &b in &jn {
            uc.extend([", ", " and ", " or "].map(|j| format!("{a}{j}{b}")));
        }
    }
    let sv = |vs: &[&str]| vs.iter().map(|v| Value::from(*v)).collect::<Vec<_>>();
    let nv = |vs: &[&str]| vs.iter().map(|v| num(v)).collect::<Vec<_>>();
    let arr = Value::Array;
    let mut subs: Vec<(Type, Vec<Value>)> = Vec::new();
    let mut ps = |t: &str, v: Vec<Value>| subs.push((ty_of(t), v));
    let mut s2 = sv(&["", "draft", "  Widget ", "ümlaut"]);
    s2.push("\u{390}".repeat(100_000).into());
    let maxd = "79228162514264.337593543950335";
    ps("num", nv(&["0", "-12.5", "3", maxd]));
    ps("text", s2);
    ps("status", sv(&["draft", "active", "discontinued"]));
    ps("bool", vec![Value::Bool(true), Value::Bool(false)]);
    ps("num?", vec![Value::Null, num("2"), num("-1")]);
    ps("text?", vec![Value::Null, "draft".into(), "".into()]);
    let (n1, n2) = (arr(nv(&["1", "15"])), arr(vec![num("7"); 100_000]));
    let (t1, t2) = (arr(sv(&["admin", "x"])), arr(vec!["".into(); 60_000]));
    ps("num[]", vec![arr(vec![]), n1, n2]);
    ps("text[]", vec![arr(vec![]), t1, t2]);
    let (env, ctxs) = (env_for(SKU), contexts());
    let lim = ResourceLimitProfile::norn_limits_v1();
    let (mut ua, mut ur, mut um) = (0_usize, 0_usize, BTreeSet::new());
    for (sty, svs) in subs {
        assert!(svs.iter().all(within_slice_limits));
        for s in &uc {
            let t = UnaryTest::compile(s).expect(s);
            let Ok(b) = check_unary_with(&t, &env, &sty, &lim) else {
                ur += 1;
                continue;
            };
            ua += 1;
            um.insert(format!("{sty}: {s}"));
            let bg = EvaluationBudget::new(b.units());
            for (i, ctx) in ctxs.iter().enumerate() {
                let sl = if i < 3 { &svs[..] } else { &svs[..1] };
                for v in sl {
                    t.evaluate(ctx, v, bg).expect(s);
                }
            }
        }
    }
    let umust = "number: > self.stock;;number: [0..10];;number: > 1, < 10;;text: 'draft';;text: in actor.roles;;bool: true;;number?: null;;number?: ($ ?? 0) > 1;;list<number>: len($) > 0;;list<text>: len($) > 0";
    assert!(ua > 200 && ur > 1_000 && cells(umust).all(|s| um.contains(s)));
}

#[test]
fn exact_arithmetic_rates_temporal_ternary_and_guards() {
    let b = EvaluationBudget::default();
    let (nil, tr, bl) = (Value::Null, Value::Bool(true), Type::Bool);
    let (nm, tx, js) = (Type::Number, Type::text(), Type::Json);
    let d2 = dec(2, Rounding::Refuse);
    let hafz = dec(2, Rounding::HalfAwayFromZero);
    let he = dec(2, Rounding::HalfEven);
    let lim = ResourceLimitProfile::norn_limits_v1();
    let ev_a =
        |e: &ZenTypeEnv, x: &Value, s: &str, t: &Type| c(s).evaluate_admitted_metered(x, b, e, t);
    let er_t = |e: &ZenTypeEnv, x: &Value, s: &str, t: &Type| assert!(ev_t(e, x, s, t).is_err());
    let (env, ctx) = (env_s("amount:dec3"), input([("amount", num("1.005"))]));
    ok_t(&env, &ctx, "input.amount * 0.1 > 0", &bl, tr.clone());
    ok_t(&env, &ctx, "input.amount", &hafz, num("1.01"));
    ok_t(&env, &ctx, "null", &d2.clone().optional(), Value::Null);
    let div = c("input.amount / 3 > 0");
    let att = div.evaluate_typed_metered(&ctx, b, &env, &bl);
    assert!(att.result.is_err() && att.units_used == 0);
    inexact("input.amount / 3 > 0", &env, &bl);
    er_t(&env, &ctx, "round(input.amount, 2) > 0", &bl);
    er_t(&env, &ctx, "null", &d2);
    let ity = env.variables().get("input").expect("in");
    for s in ["{amount: 1 / 3}", "{amount: 1.0005}"] {
        c(s).check_typed(&env, ity).expect(s);
        let a = c(s).evaluate_typed_metered(&ctx, b, &env, ity);
        assert!(a.result.is_err() && a.units_used > 0);
    }
    let pl = env_s("amount:num");
    let pck = check_expression_with(&div, &pl, &bl, &lim).expect("l");
    assert!(!pck.uses_exact_arithmetic() && ev_t(&pl, &ctx, "input.amount / 3 > 0", &bl).is_ok());
    let xe = env_s("x:num");
    ok_t(&xe, &nil, "round(1/3,2,'half_even')==0.33", &bl, tr.clone());
    let r2 = "round(round(1/3,3,'half_even'),2,'toward_zero')==0.33";
    ok_t(&xe, &nil, r2, &bl, tr.clone());
    ok_t(&xe, &nil, "round(1.005, 2)", &hafz, num("1.01"));
    let rbad = "round(1/3,2,'refuse');;round(1/0,2,'half_even');;round(1/3,2,'half_even')+1/3;;round((1/3)*3,2,'half_even')";
    for s in cells(rbad) {
        er_t(&xe, &nil, s, &nm);
    }
    c_er(&xe, "round(1, 19)", &hafz);
    assert!(c("round(1, 19)").check_typed(&xe, &nm).is_ok());
    let lg = c("round(1.005, 2)").evaluate_metered(&nil, b);
    assert_eq!(lg.units_used, 6);
    assert_eq!(lg.result.expect("r").into_value(), num("1.01"));
    assert!(Expression::compile("round(1, 2, 'unknown')").is_err());
    assert!(Expression::compile("round(1, 19, 'half_even')").is_err());
    let de = env_s("a:dec2 b:dec2");
    let s1 = "input.a / input.b";
    let s2 = "round(input.a / input.b, 2, 'half_even')";
    for (s, ty, okd) in [(s1, &d2, &["2"][..]), (s2, &nm, &["2", "3"][..])] {
        let (e, ck) = (c(s), c(s).check_typed(&de, ty).expect(s));
        for d in ["0", "2", "3"] {
            let x = input([("a", num("1")), ("b", num(d))]);
            let a = e.evaluate_typed_metered(&x, b, &de, ty);
            assert!(a.result.is_ok() == okd.contains(&d) && a.units_used <= ck.cost().units());
        }
    }
    let ce = env_s("flag:bool low:dec2 high:dec2");
    let c_e = c("input.flag ? input.low : input.high");
    let cs = c_e.check_typed(&ce, &d2).expect("c");
    let rt = "input.flag ? round((input.low), 2, 'refuse') : round((input.high), 2, 'refuse')";
    assert_eq!(cs.runtime_source(), rt);
    let csrc = || {
        let property = norn_ir::PropertyId("currency".into());
        Some(norn_ir::metric::DimensionPath {
            links: vec![],
            property,
        })
    };
    let mk_rate = |cur: &str, dn: &str| {
        let u = |k: &str| norn_ir::UnitRef {
            system: norn_ir::UnitSystem::Ucum,
            code: k.into(),
        };
        let d = |s, unit, cs, pu| Type::Decimal {
            scale: s,
            unit,
            rounding: Rounding::Refuse,
            currency_source: cs,
            per_unit: pu,
        };
        let (r, g) = (
            d(3, None, csrc(), Some(u(dn))),
            d(3, Some(u("g")), None, None),
        );
        let mut m = bmap(&[("rate", r), ("grams", g), ("scalar", nm.clone())]);
        m.insert("currency".into(), Type::enumeration([cur]));
        let e = ZenTypeEnv::input_only(m, EnvOptions::default()).expect("e");
        (e, d(2, None, csrc(), None))
    };
    let ((re, mon), (we, wm)) = (mk_rate("USD", "g"), mk_rate("USD", "mg"));
    let rg = "input.rate * input.grams";
    let ad = c(rg).check_typed(&re, &mon).expect("r");
    assert!(ad.uses_exact_arithmetic() && ad.runtime_source().contains("round(("));
    let mut rm = BTreeMap::from([("currency".into(), "USD".into())]);
    for (k, v) in [("rate", "15"), ("grams", "20"), ("scalar", "2")] {
        rm.insert(k.into(), num(v));
    }
    let rc = Value::object([("input", Value::Object(rm))]);
    ok_t(&re, &rc, rg, &mon, num("300"));
    let gn = c("input.grams > 0").check_typed(&re, &bl).expect("g");
    let has_u = gn
        .notes()
        .iter()
        .any(|n| n.code == "core.values.literal_unit" && n.message.contains('g'));
    assert!(has_u);
    c_er(&we, rg, &wm);
    c_er(&re, rg, &nm);
    let r_err = "input.rate * input.rate;;input.grams + input.scalar;;input.scalar * input.grams";
    for s in cells(r_err) {
        c_er(&re, s, &mon);
    }
    let ne = env_s("name:text?");
    let nc = input([("name", Value::String("a".repeat(30_000)))]);
    let nx = "len(lower(upper(input.name))) > 0";
    c_er(&ne, nx, &bl);
    let na = ev_a(&ne, &nc, nx, &bl);
    assert!(na.result.expect("a").into_value() == tr && na.units_used > 0);
    let ba = ev_a(&re, &nil, "input.scalar * input.grams", &mon);
    assert!(ba.result.is_err());
    let c_en = Type::enumeration(["USD", "EUR"]);
    let dye = in_env(&[("currency", c_en), ("amount", mon.clone())]);
    let eq_a = "input.amount == input.amount";
    c_er(&dye, eq_a, &bl);
    assert!(check_expression_with(&c(eq_a), &dye, &bl, &roomy_limits()).is_ok());
    let (pe, pc) = (env_s("n:num"), input([("n", 3_i64.into())]));
    let pos = c("input.n > 0");
    let prep = pos.prepare_admitted(&pe, &bl);
    let pv = pos.evaluate_prepared(&prep, &pc, b, &pe, &bl);
    assert_eq!(pv.result.expect("ok").into_value(), tr);
    let rf = c("input.n < 0").evaluate_prepared(&prep, &pc, b, &pe, &bl);
    let is_c = matches!(&rf.result, Err(norn_expr::ExprError::Compile { message }) if message.contains("input.n > 0"));
    assert!(is_c && rf.units_used == 0);
    let sdef: ObjectTypeDef = serde_json::from_str(r#"{"name":"time.Shift","properties":[{"id":"count","type":{"kind":"integer"}},{"id":"hours","type":{"kind":"decimal","scale":2}},{"id":"flag","type":{"kind":"boolean"}},{"id":"other_flag","type":{"kind":"boolean"}},{"id":"start_date","type":{"kind":"date"}},{"id":"end_date","type":{"kind":"date"}},{"id":"local_wall","type":{"kind":"text"}},{"id":"code","type":{"kind":"text"}},{"id":"start_ts","type":{"kind":"timestamp","timezone":"utc"}},{"id":"end_ts","type":{"kind":"timestamp","timezone":"utc"}},{"id":"other_start_ts","type":{"kind":"timestamp","timezone":"utc"}},{"id":"other_end_ts","type":{"kind":"timestamp","timezone":"utc"}},{"id":"one_sec_ts","type":{"kind":"timestamp","timezone":"utc"}},{"id":"nano_start","type":{"kind":"timestamp","timezone":"utc"}},{"id":"nano_end","type":{"kind":"timestamp","timezone":"utc"}},{"id":"nano_other_start","type":{"kind":"timestamp","timezone":"utc"}},{"id":"nano_other_end","type":{"kind":"timestamp","timezone":"utc"}},{"id":"nano_gap_start","type":{"kind":"timestamp","timezone":"utc"}},{"id":"nano_gap_end","type":{"kind":"timestamp","timezone":"utc"}}]}"#).expect("o");
    let defs = norn_expr::EntityDefinitions {
        property_types: &[],
        interfaces: &[],
        object_types: &[sdef],
        extensions: &[],
    };
    let t0 = ZenTypeEnv::from_artifact_set(&defs, EnvOptions::default()).expect("e");
    let tenv = t0.bind_self(&name("time.Shift")).expect("s");
    let sctx = |cnt: i64, h: &str, sd: &str, ed: &str, fl: (bool, bool)| {
        let s0 = "start_ts=2026-03-09T14:00:00Z end_ts=2026-03-09T18:00:00Z other_start_ts=2026-03-09T16:30:00Z other_end_ts=2026-03-09T20:00:00Z one_sec_ts=2026-03-09T14:00:01Z nano_start=2026-03-09T14:00:00.000000125Z nano_end=2026-03-09T14:00:01.000000625Z nano_other_start=2026-03-09T14:00:00.500000125Z nano_other_end=2026-03-09T14:00:02.000000625Z nano_gap_start=2026-03-09T14:00:01.250000625Z nano_gap_end=2026-03-09T14:00:02.250000625Z local_wall=2025-11-02T01:30:00";
        let mut m = kvs_map(s0);
        let mut i = |k: &str, v: Value| m.insert(k.into(), v);
        i("code", "  Shift-Alpha-01  ".into());
        i("start_date", sd.into());
        i("end_date", ed.into());
        i("count", cnt.into());
        i("hours", num(h));
        i("flag", fl.0.into());
        i("other_flag", fl.1.into());
        Value::object([("self", Value::Object(m))])
    };
    let shift = |fl, h| sctx(1, h, "2026-01-01", "2026-01-05", fl);
    let exp = |s: &str| {
        let mut out = s.to_owned();
        let repls = "@SD=date(self.start_date) @ED=date(self.end_date) @OS=timestamp(self.other_start_ts) @OE=timestamp(self.other_end_ts) @1S=timestamp(self.one_sec_ts) @NS=timestamp(self.nano_start) @NE=timestamp(self.nano_end) @S=timestamp(self.start_ts) @E=timestamp(self.end_ts)";
        for kv in repls.split_whitespace() {
            let (k, v) = kv.split_once('=').expect("kv");
            out = out.replace(k, v);
        }
        out.replace("@H", "(self.hours > 0.00) and ")
    };
    let pred_s =
        "((self.count >= 0) and ((self.hours >= 0.00) and (self.hours <= 24.00))) and (@SD < @ED)";
    let pred = c(&exp(pred_s));
    let p_ck = pred.check_typed(&tenv, &bl).expect("t");
    assert!(p_ck.uses_exact_arithmetic() && pred.check_admitted(&tenv, &bl).is_ok());
    let pprep = pred.prepare_admitted(&tenv, &bl);
    let pcases = "1|8.50|2026-01-01|2026-01-02|1\n0|0.00|2026-01-01|2026-12-31|1\n1|24.00|2026-01-02|2026-01-02|0\n1|8.50|2026-01-05|2026-01-02|0\n1|24.01|2026-01-01|2026-01-02|0\n-1|8.50|2026-01-01|2026-01-02|0";
    for r in rows(pcases) {
        let p: Vec<_> = r.split('|').collect();
        let sc = sctx(p[0].parse().expect("c"), p[1], p[2], p[3], (true, false));
        let w = Value::Bool(p[4] == "1");
        let a1 = pred.evaluate_typed_metered(&sc, b, &tenv, &bl);
        let a2 = pred.evaluate_admitted_metered(&sc, b, &tenv, &bl);
        let a3 = pred.evaluate_prepared(&pprep, &sc, b, &tenv, &bl);
        for a in [a1, a2, a3] {
            assert_eq!(a.result.expect("ev").value(), &w);
        }
    }
    let bad_dt = sctx(1, "8.50", "2026-02-30", "2026-03-01", (true, false));
    let bdr = pred.evaluate_prepared(&pprep, &bad_dt, b, &tenv, &bl);
    use norn_expr::ExprError::Evaluation as EvErr;
    assert!(matches!(bdr.result, Err(EvErr { .. })));
    let tctx = sctx(2, "8.50", "2026-01-01", "2026-01-05", (true, false));
    let nanos = shift((true, false), "8.50");
    let t_exprs = "@H(@S<@E);;@H(days_between(@SD,@ED)==4);;@H(add_days(@SD,self.count)==date('2026-01-03'));;(self.hours*3600>0) and (seconds_between(@S,@E)==14400);;@H(add_seconds(@S,14400)==@E);;@Hintervals_overlap(@S,@E,@OS,@OE);;@H(interval_gap_seconds(@S,@E,@OS,@OE)==0);;@H(interval_intersection_seconds(@S,@E,@OS,@OE)==5400);;@H(resolve_local_timestamp(self.local_wall,'America/New_York','earlier')<resolve_local_timestamp(self.local_wall,'America/New_York','later'));;@HstartsWith(self.code,'  Shift-');;@HendsWith(self.code,'-01  ');;@Hcontains(self.code,'Alpha');;@H(trim(self.code)=='Shift-Alpha-01');;@H(lower(self.code)=='  shift-alpha-01  ');;@H(upper(take(self.code,7))=='  SHIFT');;@H(join(tokens(self.code,'alnum',4,8),'/')=='Shift/Alpha/01');;@H(len(split(self.code,''))-2==18);;@H(round(seconds_between(@S,@OS)/3600,2,'half_even')==2.50)";
    let n_exprs = "@H(seconds_between(@NS,@NE)==1.0000005) and (seconds_between(@NS,@NE)>self.count);;seconds_between(@NS,@NE)+self.hours==9.5000005;;@H(seconds_between(@NS,@NE)*2==2.000001);;@H(interval_intersection_seconds(@NS,@NE,timestamp(self.nano_other_start),timestamp(self.nano_other_end))==0.5000005) and (interval_intersection_seconds(@NS,@NE,timestamp(self.nano_other_start),timestamp(self.nano_other_end))<self.count);;(interval_gap_seconds(@NS,@NE,timestamp(self.nano_gap_start),timestamp(self.nano_gap_end))==0.25) and (interval_gap_seconds(@NS,@NE,timestamp(self.nano_gap_start),timestamp(self.nano_gap_end))+self.hours==8.75);;@H(add_days(@SD,round(self.hours/2,0,'half_even'))==date('2026-01-05'));;@H(add_seconds(@S,round(seconds_between(@NS,@NE),0,'half_even'))==@1S)";
    for (x, tbl) in [(&tctx, t_exprs), (&nanos, n_exprs)] {
        for raw in cells(tbl) {
            let src = exp(raw);
            let ck = c(&src).check_typed(&tenv, &bl).expect(&src);
            assert!(ck.uses_exact_arithmetic());
            assert_eq!(ev_a(&tenv, x, &src, &bl).result.expect(&src).value(), &tr);
        }
    }
    let sb = exp("seconds_between(@S, @OS) / 3600");
    ok_t(&tenv, &tctx, &sb, &he, num("2.5"));
    let tinex = "abs(self.hours)>=0.00;;floor(self.hours)>=0;;ceil(self.hours)>=0;;trunc(self.hours,1)>=0;;round(self.hours,1)>=0;;round(self.hours)>=0;;self.hours/2>=0;;(self.hours>=0.00) and (seconds_between(@S,@E)/3600>=1);;round(days_between(@SD,add_days(@SD,1/3)),2,'half_even')>=0;;self.hours in [0.00,8.50];;self.hours not in [0.00,8.50];;self.hours>=0.0000000000000000001;;sum([self.hours])>=0;;@H(add_days(@SD,self.hours/2)==date('2026-01-05'));;@H(add_seconds(@S,self.hours/2)==@1S)";
    for raw in cells(tinex) {
        inexact(&exp(raw), &tenv, &bl);
    }
    inexact("round(self.hours, 19)", &tenv, &he);
    assert!(Expression::compile("round(self.hours, 19, 'half_even') >= 0").is_err());
    let t_ty = "avg([self.hours])>=0;;@H(add_days(@SD,1.5)==date('2026-01-02'));;@H(add_seconds(@S,0.25)==@1S)";
    cells(t_ty).for_each(|raw| c_er(&tenv, &exp(raw), &bl));
    let e_bad = "contains([1, 2], 1);;abs(1.5);;floor(1.5);;ceil(1.5);;sum([1.5])";
    assert!(cells(e_bad).all(|s| ev_e(&nil, s, None).is_err()));
    let frac = shift((true, false), "1.50");
    let fex = "@H(add_days(@SD,self.hours)==date('2026-01-02'));;@H(add_seconds(@S,self.hours)==@1S);;@H(add_seconds(@S,seconds_between(@NS,@NE))==@1S)";
    for raw in cells(fex) {
        let s = exp(raw);
        c(&s).check_typed(&tenv, &bl).expect(raw);
        let r = ev_a(&tenv, &frac, &s, &bl).result;
        assert!(matches!(r, Err(norn_expr::ExprError::Evaluation { .. })));
    }
    let tern = "num|1,0=0.33 0,0=0|round(self.flag?seconds_between(@S,@1S)/3:0,2,'half_even')\nnum|0,0=0.33 1,0=0|round(self.flag?0:seconds_between(@S,@1S)/3,2,'half_even')\nnum|1,1=0.33 1,0=0.67 0,1=1.67|round(self.flag?(self.other_flag?seconds_between(@S,@1S)/3:2/3):5/3,2,'half_even')\nhe|1,0=0.33 0,0=0.67|self.flag?seconds_between(@S,@1S)/3:2/3";
    for r in rows(tern) {
        let p: Vec<_> = r.split('|').collect();
        let (ty, src) = (if p[0] == "he" { &he } else { &nm }, exp(p[2]));
        c(&src).check_typed(&tenv, ty).expect(&src);
        for run in p[1].split_whitespace() {
            let (fl, w) = run.split_once('=').expect("r");
            let sc = shift((fl.starts_with('1'), fl.ends_with('1')), "8.50");
            ok_t(&tenv, &sc, &src, ty, num(w));
        }
    }
    let tbad2 = "0|round((1/3>0)?1:2,2,'half_even');;round((seconds_between(@S,@1S)/3>0)?1:2,2,'half_even');;round((0.0000000000000000001>0)?1:2,2,'half_even')\n1|round((1/2>0)?1:2,2,'half_even');;round((round(1.25,1)>1)?1:2,2,'half_even');;round(((self.flag?1/2:1)>0)?1:2,2,'half_even');;round(days_between(@SD,add_days(@SD,1/2)),2,'half_even');;round(days_between(@SD,add_days(@SD,round(1.25,0))),2,'half_even')";
    for r in rows(tbad2) {
        let (leg, ss) = r.split_once('|').expect("r");
        for raw in cells(ss) {
            let s = exp(raw);
            inexact(&s, &tenv, &nm);
            assert!(ev_e(&nanos, &s, None).is_err());
            if leg == "1" {
                assert!(c(&s).evaluate_metered(&nanos, b).result.is_err());
            }
        }
    }
    let t_er = "round(self.flag ? (1 / 3) * 3 : 0, 2, 'half_even')";
    er_t(&tenv, &nanos, t_er, &nm);
    let p_s = r#"{"kind":"decimal","scale":2,"rounding":"half_even"}"#;
    let top: norn_ir::PropertyType = serde_json::from_str(p_s).expect("p");
    let top_bad = "(1/2>0)?1:2;;(round(1.25,1)>1)?1:2;;days_between(@SD,add_days(@SD,1/2))";
    assert!(cells(top_bad).all(|raw| ev_e(&nanos, &exp(raw), Some(&top)).is_err()));
    let top_ok = ev_e(&nanos, "self.flag ? 1 / 3 : 2", Some(&top));
    assert_eq!(top_ok, Ok(num("0.33")));
    let tok2 = "0.33|round((round(1/2,1,'half_even')>0)?1/3:2,2,'half_even')\n0.33|round((@SD<@ED)?seconds_between(@S,@1S)/3:2,2,'half_even')\n0|round(days_between(@SD,add_days(@SD,round(1/2,0,'half_even'))),2,'half_even')";
    for r in rows(tok2) {
        let (w, raw) = r.split_once('|').expect("r");
        let (s, w) = (exp(raw), num(w));
        c(&s).check_typed(&tenv, &nm).expect(raw);
        assert_eq!(ev_e(&nanos, &s, None), Ok(w.clone()));
        ok_t(&tenv, &nanos, &s, &nm, w);
    }
    let uenv = env_s("uom:text maybe_uom:text? qty:int");
    let lk = c("({'Nos': 'each', 'Kg': 'kg', 'Litre': 'l'})[input.uom] ?? input.uom");
    check_expression(&lk, &uenv, &tx).expect("lk");
    for kv in "Nos=each Kg=kg Litre=l PALLET=PALLET".split_whitespace() {
        let (u, w) = kv.split_once('=').expect("kv");
        let (m, q) = (nil.clone(), num("1"));
        let x = input([("uom", u.into()), ("maybe_uom", m), ("qty", q)]);
        assert_eq!(lk.evaluate(&x, b).expect(u).value(), &Value::from(w));
    }
    let ubad = "json|DYN|input[input.uom];;({})[input.uom]\ntext|NULL|({'Nos':'each'})[input.maybe_uom]??'each'\ntext|TY|({'1':'each'})[input.qty]??'each'\njson|TY|({'a':'each','b':1})[input.uom]";
    chk_err_tbl(ubad, |s, t| chk(&uenv, s, t));
    let d6 = dec(6, Rounding::Refuse);
    let rcpt = Type::Record("test.Receipt".into()).optional();
    let r1 = [("received_qty", d6.clone())];
    let g_in = [("inspected_qty", d6), ("receipt", rcpt)];
    let genv = rec_env(&[("test.Receipt", &r1)], &g_in);
    let g_e = c("input.inspected_qty <= input.receipt.received_qty");
    let g_c = c("input.receipt != null");
    norn_expr::check_expression_under(&g_e, &g_c, &genv, &bl).expect("g");
    let rty = Type::Record("test.Resource".into());
    let rfs = [("unit", tx.clone()), ("currency", tx.clone().optional())];
    let mut ifs = vec![("unit", tx.clone()), ("maybe_unit", tx.optional())];
    ifs.extend([("resource", rty.clone()), ("maybe_link", rty.optional())]);
    let ienv = rec_env(&[("test.Resource", &rfs)], &ifs);
    let c_inh = |s: &str, t: &Type| {
        let r = norn_expr::check_inherited_expression(&c(s), &ienv, t);
        r.map_err(|ds| ds.iter().map(|d| d.code).collect::<Vec<_>>())
    };
    let i_tbl = "input.unit ?? ''|text|TY\nnull == input.unit|bool|CONST\ninput.unit == null|bool|CONST\ninput.unit != null|bool|CONST\ninput.resource.unit == null|bool|CONST\ninput.resource.unit ?? ''|text|TY";
    for r in rows(i_tbl) {
        let p: Vec<_> = r.split('|').collect();
        let t = ty_of(p[1]);
        assert_eq!(chk(&ienv, p[0], &t), Err(vec![code_of(p[2])]));
        assert!(c_inh(p[0], &t).is_ok());
    }
    let ieq = "((input.maybe_unit == null) == (input.resource.unit == null)) and ((input.maybe_unit ?? '') == (input.resource.unit ?? ''))";
    assert_eq!(c_inh(ieq, &bl), Ok(IT::Bool));
    let u1s = "(input.resource.unit == null) or ((input.resource.unit ?? '') == '')";
    let u2s = "((input.unit == null) == (input.maybe_link.unit == null)) and ((input.unit ?? '') == (input.maybe_link.unit ?? ''))";
    let ug = [
        (u1s, "input.resource != null"),
        (u2s, "input.maybe_link != null"),
    ];
    for (us, gs) in ug {
        check_inherited_expression_under(&c(us), &c(gs), &ienv, &bl).expect(us);
    }
    let ibad = "bool|CONST|null==null;;null!=null\ntext|TY|null??'';;input.unit??42\ntext|NULL|input.unit??null\nbool|NULL|input.maybe_link.unit=='';;input.maybe_unit==''";
    chk_err_tbl(ibad, c_inh);
    let (ee, ec) = (in_env(&[]), Value::object([] as [(&str, Value); 0]));
    let rtbl = "refuse|-|-|-\ntoward_zero|1|-1|-1\nhalf_even|1|-1|-1\nhalf_away_from_zero|1.01|-1.01|-1.000000000000000001\nfloor|1|-1.01|-1.000000000000000001";
    let (d18, d19) = ("-1.000000000000000001", "-1.0000000000000000005");
    for r in rows(rtbl) {
        let p: Vec<_> = r.split('|').collect();
        let rcs = [
            ("1.005", 2, p[1]),
            ("-1.005", 2, p[2]),
            (d19, 18, p[3]),
            (d18, 18, d18),
        ];
        for (inp, sc, ws) in rcs {
            let e = c(&format!("round({inp}, {sc}, '{}')", p[0]));
            let w = (ws != "-").then(|| num(ws));
            check_expression(&e, &ee, &nm).expect("a");
            let b1 = EvaluationBudget::new(1000);
            let a1 = e.evaluate_admitted_metered(&ec, b1, &ee, &nm);
            let a2 = e.evaluate_typed_metered(&ec, b1, &ee, &nm);
            assert_eq!(a1.result.ok().map(Evaluation::into_value), w);
            assert_eq!(a2.result.ok().map(Evaluation::into_value), w);
        }
    }
    for s in ["round(1.005, 19, 'floor')", "round(1.005, 2, 'unknown')"] {
        assert!(Expression::compile(s).is_err() || check_expression(&c(s), &ee, &nm).is_err());
    }
    let ps = "[{op: 'patch', objectType: 'Invoice', key: 'invoice', patch: {paid: 1, remaining: 2}}, {op: 'patch', objectType: 'Settlement', key: 'settlement', patch: {allocated: 1}}]";
    assert!(chk(&ee, "[{a: 1}, {}]", &js).is_ok() && chk(&ee, ps, &js).is_ok());
    assert!(chk(&ee, &format!("map({ps}, #.patch.paid + 1)"), &js).is_err());
    let mut lm = ty_map("saleAmount:dec2 refundAmount:dec2");
    lm.insert("kind".into(), Type::enumeration(["sale", "refund"]));
    let lenv = ZenTypeEnv::input_only(lm, EnvOptions::default()).expect("e");
    let out = d2.clone().optional();
    let lctx = |k: &str| {
        let (a, r) = (num("12.34"), num("12.34"));
        input([("kind", k.into()), ("saleAmount", a), ("refundAmount", r)])
    };
    let lexp = |s: &str| {
        let m = s.replace("@M", "({sale: input.saleAmount})");
        m.replace("@R", "input.refundAmount")
    };
    let lok = "12.34|@M[input.kind];;@M[trim(input.kind)];;@M[input.kind]!=null?round(@M[input.kind],2,'floor'):null\n24.68|@M[lower(trim(input.kind))]!=null?@M[lower(trim(input.kind))]+@R:null;;@M[input.kind]==null?null:@M[input.kind]+@R";
    for r in rows(lok) {
        let (w, ss) = r.split_once('|').expect("r");
        for raw in cells(ss) {
            let e = c(&lexp(raw));
            let u = e.check_typed(&lenv, &out).expect(raw).cost().units();
            assert!(u <= lim.decide.fuel_units);
            for (k, v) in [("sale", num(w)), ("refund", Value::Null)] {
                let ev = e.evaluate_typed_metered(&lctx(k), EvaluationBudget::new(u), &lenv, &out);
                assert_eq!(ev.result.expect(raw).value(), &v);
            }
        }
    }
    let lbad = "round(@M[input.kind],2,'floor');;@M[input.kind]+@R;;@M[trim(input.kind)]!=null?@M[lower(input.kind)]+@R:null;;@M[input.kind]!=null?({sale:@R})[input.kind]+@R:null;;@M[input.kind]!=null?null:@M[input.kind]+@R;;@M[input.kind]!=null or @M[input.kind]>@R?@R:null";
    for raw in cells(lbad) {
        let f = chk(&lenv, &lexp(raw), &out).expect_err(raw);
        assert!(f.contains(&C::NULLABLE) && !f.contains(&C::COST_EXCEEDS_BUDGET));
    }
    let gd_tbl = "0|0|input.amount!=null and input.amount>0\n0|1|input.amount==null or input.amount>0\n0|0|input.amount==null?false:input.amount>0\n0|0|input.amount!=null?input.amount>0:false\n1|0|(input.amount!=null) and (input.amount>0)\n1|1|(input.amount==null) or (input.amount>0)\n1|0|(input.amount!=null)?(input.amount>0):false";
    let ung = "input.amount>0;;input.amount!=null or input.amount>0;;input.amount==null and input.amount>0;;input.amount!=null?false:input.amount>0;;(input.amount!=null and input.amount>0) or input.amount>1;;(input.amount!=null) or (input.amount>0);;(input.amount==null) and (input.amount>0);;(input.amount!=null)?false:(input.amount>0);;((input.amount!=null) and (input.amount>0)) or (input.amount>1)";
    for ty in [Type::Integer, d2] {
        let e = in_env(&[("amount", ty.clone().optional())]);
        for r in rows(gd_tbl) {
            let p: Vec<_> = r.split('|').collect();
            if ty != Type::Integer && p[0] != "1" {
                continue;
            }
            let f = chk(&e, p[2], &bl);
            assert!(ty != Type::Integer || f.is_ok());
            assert!(f.as_ref().err().is_none_or(|cs| !cs.contains(&C::NULLABLE)));
            let b1 = EvaluationBudget::new(1000);
            let gs = [
                (Value::Null, p[1] == "1"),
                (num("-2"), false),
                (num("2"), true),
            ];
            for (v, w) in gs {
                let ev = c(p[2]).evaluate(&input([("amount", v)]), b1).expect(p[2]);
                assert_eq!(ev.value(), &Value::Bool(w));
            }
        }
        for s in cells(ung) {
            assert!(chk(&e, s, &bl).expect_err(s).contains(&C::NULLABLE));
        }
    }
    let (mut recs, mut ins) = (BTreeMap::new(), BTreeMap::new());
    let cs = "obs|canon.SettlementObservation|EGP,USD,EUR\npayout|cash.Payout|EGP\ndynamic_payout|cash.MultiCurrencyPayout|EGP,USD\nother|cash.Other|EGP,USD";
    for r in rows(cs) {
        let p: Vec<_> = r.split('|').collect();
        let en = Type::enumeration(p[2].split(','));
        let fs = bmap(&[("currency", en), ("amount", mon.clone())]);
        recs.insert(p[1].into(), fs);
        ins.insert(p[0].into(), Type::Record(p[1].into()));
    }
    let obs_l = Type::Record("canon.SettlementObservation".into()).list();
    ins.insert("observations".into(), obs_l);
    let o = EnvOptions::default();
    let mut cenv = ZenTypeEnv::input_only_with_records(recs, ins.clone(), o).expect("e");
    for (k, t) in ins {
        cenv = cenv.bind_operand(&k, t).expect("b");
    }
    let cok = "obs.currency==payout.currency and obs.amount==payout.amount;;payout.currency==obs.currency and obs.amount==payout.amount;;obs.currency=='EGP' and obs.amount==payout.amount;;obs.currency==payout.currency?obs.amount==payout.amount:false;;obs.currency!=payout.currency or obs.amount==payout.amount;;obs.currency==dynamic_payout.currency and obs.amount==dynamic_payout.amount;;obs.currency=='EGP' and dynamic_payout.currency=='EGP' and obs.amount==dynamic_payout.amount";
    assert!(cells(cok).all(|s| c(s).check_typed(&cenv, &bl).is_ok()));
    let rl = roomy_limits();
    let cin = "some(observations, #.currency == payout.currency and #.amount == payout.amount);;some(observations, #.currency == dynamic_payout.currency and #.amount == dynamic_payout.amount)";
    for s in cells(cin) {
        let ds = c(s).check_typed_with(&cenv, &bl, &rl).expect_err(s);
        assert!(ds.iter().all(|d| d.code == "core.values.inexact"));
    }
    let cu_e = c("some(observations, #.amount == payout.amount)");
    let cu = cu_e.check_typed_with(&cenv, &bl, &rl).expect_err("u");
    assert!(cu.iter().any(|d| d.code == C::UNIT));
    let cbad = "obs.amount==payout.amount;;obs.amount==dynamic_payout.amount;;obs.currency=='USD' and obs.amount==payout.amount;;obs.currency=='EGP' and dynamic_payout.currency=='USD' and obs.amount==dynamic_payout.amount;;obs.currency==payout.currency or obs.amount==payout.amount;;obs.amount==payout.amount and obs.currency==payout.currency;;obs.currency==dynamic_payout.currency and obs.amount==other.amount;;obs.currency=='EGP' and obs.amount==dynamic_payout.amount;;obs.currency=='EGP' and obs.currency=='USD' and obs.amount==payout.amount;;obs.currency==payout.currency?false:obs.amount==payout.amount";
    for s in cells(cbad) {
        let ds = c(s).check_typed(&cenv, &bl).expect_err(s);
        assert!(ds.iter().any(|d| d.code == C::UNIT));
    }
}
