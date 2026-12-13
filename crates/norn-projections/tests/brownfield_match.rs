use norn_projections::{
    EntityRecord as Rec, FellegiSunterConfig as FsCfg, MatchProposal, ProposalStatus as PS,
    auto_resolve_entities as resolve,
};
fn suggested(status: PS) -> bool {
    status == PS::SuggestedNotAdmitted
}
fn rec(spec: &str) -> Rec {
    let (id, fields) = spec.split_once('|').unwrap_or((spec, ""));
    Rec::new(id, fields.split(';').filter_map(|f| f.split_once('=')))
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
    crate::check_property(
        [
            (
                em_fixture,
                "city:Attribute email:Identifier name:Label phone:Phone em=true \
             | erp:c1,shop:c9,wa:u4 erp:c2,shop:c3",
            ),
            (
                "s1|nom=Acme Trading;ville=Cairo;   =x/s2|nom=ACME Trading Co;ville=Cairo;   =x/\
             s3|nom=Delta Foods;ville=Giza",
                "nom:Fallback ville:Fallback em=false | s1,s2",
            ),
            ("a|name=Alpha/b|name=Beta", "name:Label em=false |"),
        ],
        |(records, expected)| {
            let records: Vec<Rec> = records.split('/').map(rec).collect();
            let report = resolve(&records, None, 0.5).unwrap();
            let roles = report.derived_fields.iter();
            let mut got: Vec<String> = roles.map(|f| format!("{}:{:?}", f.field, f.role)).collect();
            got.push(format!("em={} |", report.em_fitted));
            let clusters = report.clusters.iter().filter(|c| c.member_ids.len() > 1);
            got.extend(clusters.map(|c| c.member_ids.join(",")));
            let words = |s: &str| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
            assert_eq!(words(&got.join(" ")), words(expected), "{report:#?}");
            let members: usize = report.clusters.iter().map(|c| c.member_ids.len()).sum();
            assert_eq!(members, records.len());
            assert!(report.clusters.iter().all(|c| suggested(c.status)));
            let ok = |p: &MatchProposal| {
                p.match_probability.is_finite()
                    && suggested(p.status)
                    && !p.field_evidence.is_empty()
            };
            assert!(report.proposals.iter().all(ok));
            for shift in 1..records.len() {
                let mut shuffled = records.clone();
                shuffled.rotate_left(shift);
                shuffled.reverse();
                assert_eq!(resolve(&shuffled, None, 0.5).unwrap(), report);
            }
        },
    );
    let acme = |i| Rec::new(format!("r{i}"), [("name", "Acme")]);
    let big: Vec<Rec> = (0..513).map(acme).collect();
    let s = resolve(&big, None, 0.5).unwrap();
    assert!(s.oversized_blocks_skipped >= 1 && !s.em_fitted);
    let stats = (s.blocks_evaluated, s.proposals.len(), s.clusters.len());
    assert_eq!(stats, (0, 0, 513));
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
