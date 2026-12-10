use norn_projections::{
    CanonicalPropertySpec as Prop, CanonicalTypeSpec as Ty, EntityRecord as Rec,
    FellegiSunterConfig as FsCfg, MatchProposal, ProposalStatus as PS, SourceColumnProfile as Col,
    SourceTableProfile as Table, auto_resolve_entities as resolve,
    match_tables_to_ontology as match_all,
};

fn suggested(status: PS) -> bool {
    status == PS::SuggestedNotAdmitted
}
fn words(spec: &str) -> Vec<String> {
    spec.split_whitespace().map(str::to_owned).collect()
}
fn table(spec: &str) -> Table {
    let (name, cols) = spec.split_once('|').unwrap_or((spec, ""));
    let col = |c: &str| {
        let (c, tag) = c.split_once('#').unwrap_or((c, ""));
        let (name, scalar) = c.split_once(':').unwrap_or((c, ""));
        let (name, scalar, semantic_tags) = (name.to_owned(), scalar.to_owned(), words(tag));
        Col {
            name,
            scalar,
            nullable: true,
            semantic_tags,
        }
    };
    Table {
        name: name.to_owned(),
        columns: cols.split_whitespace().map(col).collect(),
    }
}
fn ty(spec: &str) -> Ty {
    let (id, props) = spec.split_once('|').unwrap_or((spec, ""));
    let prop = |p: &str| {
        let (names, scalar) = p.split_once(':').unwrap_or((p, ""));
        let mut names = names.split('=').map(str::to_owned);
        let (name, required) = (names.next().unwrap_or_default(), scalar.ends_with('!'));
        let scalar = scalar.trim_end_matches('!').to_owned();
        Prop {
            name,
            scalar,
            required,
            aliases: names.collect(),
        }
    };
    let properties = props.split_whitespace().map(prop).collect();
    let name = id.rsplit('.').next().unwrap_or(id).to_owned();
    Ty {
        id: id.to_owned(),
        name,
        properties,
    }
}
fn rec(spec: &str) -> Rec {
    let (id, fields) = spec.split_once('|').unwrap_or((spec, ""));
    Rec::new(id, fields.split(';').filter_map(|f| f.split_once('=')))
}
#[test]
fn ontology_matcher_maps_tables_one_to_one_and_reports_gaps() {
    let targets: Vec<Ty> = [
        "party.Customer|customer_id=cust_no:string! name=full_name:string! email:string \
         phone=mobile:string address:string",
        "sales.SalesOrder|order_number=order_no:string! customer_id:string! order_date:date! \
         total_amount=grand_total:decimal! status:string sku:string",
        "finance.LedgerEntry|entry_id=je_id:string! account=gl_account:string! \
         posted_on=posting_date:date! debit:decimal credit:decimal",
    ]
    .map(ty)
    .to_vec();
    for (source, expected, min_score) in [
        (
            "cust_master|cust_no:varchar(32) full_name:varchar email_addr:text#email \
             mobile:varchar#phone addresses:text legacy_flag:bool",
            "party.Customer addresses>address cust_no>customer_id email_addr>email \
             full_name>name mobile>phone | missing | unmatched legacy_flag",
            0.7,
        ),
        (
            "gl_entries|je_id:varchar gl_account:varchar posting_date:date#date \
             debit:numeric#money credit:int",
            "finance.LedgerEntry credit>credit debit>debit gl_account>account je_id>entry_id \
             posting_date>posted_on | missing | unmatched",
            0.7,
        ),
        (
            "sales_orders_lite|order_no:varchar skus:varchar total_amount:boolean",
            "sales.SalesOrder order_no>order_number skus>sku \
             | missing customer_id order_date total_amount | unmatched total_amount",
            0.0,
        ),
        (
            "customers|cust_no:text name:text full_name:text",
            "party.Customer cust_no>customer_id full_name>name | missing | unmatched name",
            0.0,
        ),
    ] {
        let source = table(source);
        let one = std::slice::from_ref(&source);
        let proposals = match_all(one, &targets, 0.0);
        let top = &proposals[0];
        let mut got = vec![top.target_type.clone()];
        let pairs = top.column_mappings.iter();
        got.extend(pairs.map(|m| format!("{}>{}", m.source_column, m.target_property)));
        got.push("| missing".to_owned());
        got.extend(top.missing_required_properties.iter().cloned());
        got.push("| unmatched".to_owned());
        got.extend(top.unmatched_source_columns.iter().cloned());
        assert_eq!(words(&got.join(" ")), words(expected), "{proposals:#?}");
        assert_eq!(proposals.len(), targets.len());
        assert!(proposals.iter().all(|p| suggested(p.status)));
        assert!(proposals.windows(2).all(|w| w[0].score >= w[1].score));
        let mut rev_src = source.clone();
        rev_src.columns.reverse();
        let rev_t: Vec<Ty> = targets.iter().rev().cloned().collect();
        assert_eq!(match_all(&[rev_src], &rev_t, 0.0), proposals);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(match_all(one, &targets, bad).is_empty());
        }
        if min_score > 0.0 {
            let cut = match_all(one, &targets, min_score);
            assert!(cut.len() < proposals.len() && cut.first() == Some(top));
        }
    }
    let src = [table("a|bat:string")];
    let left = match_all(&src, &[ty("t.A|x=bar=baz:string!")], 0.0);
    let right = match_all(&src, &[ty("t.A|x=baz=bar:string!")], 0.0);
    assert_eq!(left, right);
}
#[test]
fn auto_resolve_clusters_cross_source_duplicates_order_independently() {
    let em_fixture = "erp:c1|name=أحمد محمد;phone=010-1234-5678;city=القاهرة;vat_id=123;   =x/\
         shop:c9|name=احمد محمد;phone=01012345678;city=القاهره/\
         wa:u4|name=احمد محمّد;phone=+20 10 1234 5678/\
         wa:u5|name=احمد علي;phone=01099999999/\
         erp:c2|name=John Smith;email=john.smith@example.com/\
         shop:c3|name=Jon Smith;email=JOHN.SMITH@example.com/\
         wa:u7|name=Jane Doe;phone=---;email=\u{064B}\u{0640}/\
         wa:u8|name=Omar Zaki;phone=---;email=\u{064B}\u{0640}";
    for (records, expected) in [
        (
            em_fixture,
            "city:Attribute email:Identifier name:Label phone:Phone em=true \
             | erp:c1,shop:c9,wa:u4 erp:c2,shop:c3",
        ),
        (
            "s1|nom=Acme Trading;ville=Cairo/s2|nom=ACME Trading Co;ville=Cairo/\
             s3|nom=Delta Foods;ville=Giza",
            "nom:Fallback ville:Fallback em=false | s1,s2",
        ),
        ("a|name=Alpha/b|name=Beta", "name:Label em=false |"),
    ] {
        let records: Vec<Rec> = records.split('/').map(rec).collect();
        let report = resolve(&records, None, 0.5).unwrap();
        let roles = report.derived_fields.iter();
        let mut got: Vec<String> = roles.map(|f| format!("{}:{:?}", f.field, f.role)).collect();
        got.push(format!("em={} |", report.em_fitted));
        let clusters = report.clusters.iter().filter(|c| c.member_ids.len() > 1);
        got.extend(clusters.map(|c| c.member_ids.join(",")));
        assert_eq!(words(&got.join(" ")), words(expected), "{report:#?}");
        let members: usize = report.clusters.iter().map(|c| c.member_ids.len()).sum();
        assert_eq!(members, records.len());
        assert!(report.clusters.iter().all(|c| suggested(c.status)));
        let ok = |p: &MatchProposal| {
            p.match_probability.is_finite() && suggested(p.status) && !p.field_evidence.is_empty()
        };
        assert!(report.proposals.iter().all(ok));
        for shift in 1..records.len() {
            let mut shuffled = records.clone();
            shuffled.rotate_left(shift);
            shuffled.reverse();
            assert_eq!(resolve(&shuffled, None, 0.5).unwrap(), report);
        }
    }
    let acme = |i| Rec::new(format!("r{i}"), [("name", "Acme")]);
    let big: Vec<Rec> = (0..513).map(acme).collect();
    let skipped = resolve(&big, None, 0.5).unwrap();
    assert!(
        skipped.oversized_blocks_skipped >= 1
            && skipped.blocks_evaluated == 0
            && skipped.proposals.is_empty()
            && !skipped.em_fitted
            && skipped.clusters.len() == 513
    );
    let em_recs: Vec<Rec> = em_fixture.split('/').map(rec).collect();
    let small = vec![rec("a|name=Alpha"), rec("b|name=Beta")];
    let edits: [fn(&mut FsCfg); 8] = [
        |c| c.max_iterations = 0,
        |c| c.convergence_tol = 0.0,
        |c| c.convergence_tol = f64::NAN,
        |c| c.laplace_alpha = 0.0,
        |c| c.laplace_alpha = f64::INFINITY,
        |c| c.initial_lambda = 0.0,
        |c| c.initial_lambda = 1.0,
        |c| c.initial_lambda = f64::NAN,
    ];
    for edit in edits {
        let mut cfg = FsCfg::default();
        edit(&mut cfg);
        for input in [&small, &em_recs] {
            assert!(resolve(input, Some(cfg), 0.5).is_err());
        }
    }
    for (records, min_probability) in [
        ("x|name=A/x|name=B", 0.5),
        ("\t|name=A", 0.5),
        ("x|name=A", f64::NAN),
        ("x|name=A", 1.5),
    ] {
        let records: Vec<Rec> = records.split('/').map(rec).collect();
        assert!(resolve(&records, None, min_probability).is_err());
    }
}
