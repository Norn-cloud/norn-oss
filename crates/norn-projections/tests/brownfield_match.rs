use norn_projections::{
    EntityRecord as Rec, FellegiSunterConfig as FsCfg, MatchProposal, ProposalStatus as PS,
    auto_resolve_entities as resolve,
};
use norn_testkit::hegel::{Hegel, Settings, generators as gs};
fn suggested(status: PS) -> bool {
    status == PS::SuggestedNotAdmitted
}
fn rec(spec: &str) -> Rec {
    let (id, fields) = spec.split_once('|').unwrap_or((spec, ""));
    Rec::new(id, fields.split(';').filter_map(|f| f.split_once('=')))
}

#[test]
fn auto_resolve_clusters_cross_source_duplicates_order_independently() {
    let pools = "أحمد محمد/احمد محمد/احمد محمّد/احمد علي/John Smith/Jon Smith/Acme Trading/ACME Trading Co/Delta Foods";
    let names: Vec<&str> = pools.split('/').collect();
    let phones: Vec<&str> = "/010-1234-5678/01012345678/+20 10 1234 5678/01099999999/---"
        .split('/')
        .collect();
    let emails: Vec<&str> = "/john.smith@example.com/JOHN.SMITH@example.com/\u{064B}\u{0640}"
        .split('/')
        .collect();
    let reals = [0.0, 0.5, 1.0, 1.5, -0.1, 1e-9, f64::NAN, f64::INFINITY];
    Hegel::new(|tc| {
        let pick = |max: usize| tc.draw(gs::integers::<usize>().max_value(max));
        let field = |at| {
            let (source, city) = (
                ["erp", "shop", "wa"][pick(2)],
                ["", ";city=القاهرة", ";   =x"][pick(2)],
            );
            let (name, phone, email) = (names[pick(8)], phones[pick(5)], emails[pick(3)]);
            format!("{source}:{at}|name={name};phone={phone};email={email}{city}")
        };
        let specs: Vec<String> = (0..pick(8)).map(field).collect();
        let mut records: Vec<Rec> = specs.iter().map(|spec| rec(spec)).collect();
        let fault = pick(2);
        if fault == 1 && !records.is_empty() {
            records.push(records[0].clone());
        } else if fault == 2 {
            records.push(rec("\t|name=A"));
        }
        let faulty = records.len() > specs.len();
        let real = || reals[pick(7)];
        let mut cfg = FsCfg {
            max_iterations: pick(3),
            ..FsCfg::default()
        };
        (cfg.convergence_tol, cfg.laplace_alpha, cfg.initial_lambda) = (real(), real(), real());
        let positive = |value: f64| value.is_finite() && value > 0.0;
        let (lambda, min) = (cfg.initial_lambda, real());
        let valid = cfg.max_iterations > 0 && positive(cfg.convergence_tol * cfg.laplace_alpha);
        let valid = valid && positive(cfg.convergence_tol) && positive(lambda * (1.0 - lambda));
        let config = [None, Some(cfg)][pick(1)];
        let admitted = !faulty && config.is_none_or(|_| valid) && (0.0..=1.0).contains(&min);
        let Ok(report) = resolve(&records, config, min) else {
            return assert!(!admitted);
        };
        assert!(admitted);
        let members: usize = report.clusters.iter().map(|c| c.member_ids.len()).sum();
        assert_eq!(members, records.len());
        assert!(report.clusters.iter().all(|c| suggested(c.status)));
        let ok = |p: &MatchProposal| {
            p.match_probability.is_finite() && suggested(p.status) && !p.field_evidence.is_empty()
        };
        assert!(report.proposals.iter().all(ok));
        let shift = pick(records.len());
        records.rotate_left(shift);
        records.reverse();
        assert_eq!(resolve(&records, config, min).unwrap(), report);
        let crowd = 513usize.saturating_add(pick(16));
        let acme = |i| Rec::new(format!("r{i}"), [("name", "Acme")]);
        let s = resolve(&(0..crowd).map(acme).collect::<Vec<_>>(), None, 0.5).unwrap();
        assert!(s.oversized_blocks_skipped >= 1 && !s.em_fitted);
        let stats = (s.blocks_evaluated, s.proposals.len(), s.clusters.len());
        assert_eq!(stats, (0, 0, crowd));
    })
    .settings(Settings::new().test_cases(48))
    .run();
}
