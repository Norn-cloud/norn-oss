use norn_projections::{
    CanonicalPropertySpec as Prop, CanonicalTypeSpec as Ty, EntityRecord as Rec, MatchProposal,
    ProposalStatus as PS, SourceColumnProfile as Col, SourceTableProfile as Table,
    auto_resolve_entities, match_tables_to_ontology,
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
         phone=mobile:string",
        "sales.SalesOrder|order_number=order_no:string! customer_id:string! order_date:date! \
         total_amount=grand_total:decimal! status:string",
        "finance.LedgerEntry|entry_id=je_id:string! account=gl_account:string! \
         posted_on=posting_date:date! debit:decimal credit:decimal",
    ]
    .map(ty)
    .to_vec();
    for (source, expected) in [
        (
            "cust_master|cust_no:varchar(32) full_name:varchar email_addr:text#email \
             mobile:varchar#phone legacy_flag:bool",
            "party.Customer cust_no>customer_id email_addr>email full_name>name mobile>phone \
             | missing | unmatched legacy_flag",
        ),
        (
            "gl_entries|je_id:varchar gl_account:varchar posting_date:date#date \
             debit:numeric#money credit:int",
            "finance.LedgerEntry credit>credit debit>debit gl_account>account je_id>entry_id \
             posting_date>posted_on | missing | unmatched",
        ),
        (
            "sales_orders_lite|order_no:varchar total_amount:boolean",
            "sales.SalesOrder order_no>order_number \
             | missing customer_id order_date total_amount | unmatched total_amount",
        ),
    ] {
        let source = table(source);
        let proposals = match_tables_to_ontology(std::slice::from_ref(&source), &targets, 0.0);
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
        let reversed: Vec<Ty> = targets.iter().rev().cloned().collect();
        let again = match_tables_to_ontology(&[source], &reversed, 0.0);
        assert_eq!(again, proposals);
    }
}
#[test]
fn auto_resolve_clusters_cross_source_duplicates_order_independently() {
    for (records, expected) in [
        (
            "erp:c1|name=أحمد محمد;phone=010-1234-5678;city=القاهرة/\
             shop:c9|name=احمد محمد;phone=01012345678;city=القاهره/\
             wa:u4|name=احمد محمّد;phone=+20 10 1234 5678/\
             wa:u5|name=احمد علي;phone=01099999999/\
             erp:c2|name=John Smith;email=john.smith@example.com/\
             shop:c3|name=Jon Smith;email=JOHN.SMITH@example.com/wa:u7|name=Jane Doe;phone=+1 555",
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
        let report = auto_resolve_entities(&records, None, 0.5).unwrap();
        let roles = report.derived_fields.iter();
        let mut got: Vec<String> = roles.map(|f| format!("{}:{:?}", f.field, f.role)).collect();
        got.push(format!("em={} |", report.em_fitted));
        let clusters = report.clusters.iter().filter(|c| c.member_ids.len() > 1);
        got.extend(clusters.map(|c| c.member_ids.join(",")));
        assert_eq!(words(&got.join(" ")), words(expected), "{report:#?}");
        let members: usize = report.clusters.iter().map(|c| c.member_ids.len()).sum();
        assert_eq!(members, records.len());
        assert!(report.clusters.iter().all(|c| suggested(c.status)));
        let sound = |p: &MatchProposal| p.match_probability.is_finite() && suggested(p.status);
        assert!(
            report
                .proposals
                .iter()
                .all(|p| sound(p) && !p.field_evidence.is_empty())
        );
        for shift in 1..records.len() {
            let mut shuffled = records.clone();
            shuffled.rotate_left(shift);
            shuffled.reverse();
            assert_eq!(auto_resolve_entities(&shuffled, None, 0.5).unwrap(), report);
        }
    }
    for (records, min_probability) in [
        ("x|name=A/x|name=B", 0.5),
        ("\t|name=A", 0.5),
        ("x|name=A", f64::NAN),
        ("x|name=A", 1.5),
    ] {
        let records: Vec<Rec> = records.split('/').map(rec).collect();
        assert!(auto_resolve_entities(&records, None, min_probability).is_err());
    }
}
