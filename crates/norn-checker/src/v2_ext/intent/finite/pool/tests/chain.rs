use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{
    Assessment, CHECKED, EXHAUSTIVE, FUEL_ERROR, Fixture as ChainFixture, LINK, NodeSpec, PEER,
    PROJECT_FUEL, Result, UNK, check, pinned_writer, root_writer, run, unproved,
};
use crate::DEFAULT_MAX_JOIN_HOPS;

const MID: &str = "demo.Category";
const LEAF: &str = "demo.Item";
const BRANCH: &str = "demo.Voucher";
const CYCLE_A: &str = "demo.CycleA";
const CYCLE_B: &str = "demo.CycleB";
const CYCLE_C: &str = "demo.CycleC";
const CHAIN_ALL: [&str; 3] = [PEER, MID, LEAF];
const CHAIN_OK: [(&str, &str); 3] = [(PEER, EXHAUSTIVE), (MID, CHECKED), (LEAF, CHECKED)];

impl ChainFixture {
    fn three(active: bool) -> Self {
        Self {
            nodes: vec![
                NodeSpec::root(PEER, "demo.create_taxonomy", active),
                NodeSpec::linked(
                    MID,
                    PEER,
                    "active",
                    "demo.create_category",
                    "demo.mid",
                    "inactive_parent",
                ),
                NodeSpec::linked(
                    LEAF,
                    MID,
                    "ok",
                    "demo.create_item",
                    "demo.leaf",
                    "inactive_mid",
                ),
            ],
        }
    }

    fn fork() -> Self {
        let mut fixture = Self::three(true);
        fixture.nodes.push(NodeSpec::linked(
            BRANCH,
            MID,
            "ok",
            "demo.create_voucher",
            "demo.branch",
            "inactive_mid",
        ));
        fixture
    }

    fn cycle(names: &[&str]) -> Self {
        let mut nodes = Vec::with_capacity(names.len());
        for (index, &name) in names.iter().enumerate() {
            let Some(&target) = names.get(index.saturating_add(1)).or_else(|| names.first()) else {
                continue;
            };
            let writer_id = format!("demo.create_cycle_{index}");
            let prefix = format!("demo.cycle_{index}");
            nodes.push(NodeSpec::linked(
                name,
                target,
                "ok",
                &writer_id,
                &prefix,
                "inactive_cycle_peer",
            ));
        }
        Self { nodes }
    }

    fn depth(links: usize) -> Self {
        let mut nodes = Vec::with_capacity(links.saturating_add(1));
        nodes.push(NodeSpec::root("demo.Hop0", "demo.create_hop_0", true));
        for step in 1..=links {
            let prev = step.saturating_sub(1);
            let name = format!("demo.Hop{step}");
            let target = format!("demo.Hop{prev}");
            let target_field = if prev == 0 { "active" } else { "ok" };
            let writer_id = format!("demo.create_hop_{step}");
            let prefix = format!("demo.hop_{step}");
            nodes.push(NodeSpec::linked(
                &name,
                &target,
                target_field,
                &writer_id,
                &prefix,
                "inactive_hop",
            ));
        }
        Self { nodes }
    }

    fn node_mut(&mut self, name: &str) -> Result<&mut NodeSpec> {
        self.nodes
            .iter_mut()
            .find(|node| node.name == name)
            .ok_or_else(|| format!("missing fixture node {name}"))
    }
}

fn pinned_record<'a>(report: &'a BTreeMap<&str, Assessment>, name: &str) -> Result<&'a Value> {
    report
        .get(name)
        .and_then(|assessment| assessment.evidence.get("pinnedRecord"))
        .ok_or_else(|| format!("missing pinnedRecord for {name}"))
}

fn pin_digest<'a>(report: &'a BTreeMap<&str, Assessment>, name: &str) -> Result<&'a str> {
    pinned_record(report, name)?
        .get("bindingDigest")
        .and_then(Value::as_str)
        .filter(|digest| !digest.is_empty())
        .ok_or_else(|| format!("missing pinnedRecord.bindingDigest for {name}"))
}

fn writer_certs<'a>(report: &'a BTreeMap<&str, Assessment>, name: &str) -> Result<&'a Value> {
    report
        .get(name)
        .and_then(|assessment| assessment.evidence.get("writerCertificates"))
        .ok_or_else(|| format!("missing writerCertificates for {name}"))
}

fn check_pin<'a>(
    report: &'a BTreeMap<&str, Assessment>,
    name: &str,
    expected_target: &str,
) -> Result<&'a str> {
    let pin = pinned_record(report, name)?;
    assert_eq!(pin.get("objectType"), Some(&json!(expected_target)));
    assert_eq!(pin.get("link"), Some(&json!(LINK)));
    pin_digest(report, name)
}

fn reason_str<'a>(report: &'a BTreeMap<&str, Assessment>, name: &str) -> Option<&'a str> {
    report
        .get(name)
        .and_then(|assessment| assessment.evidence.get("reason"))
        .and_then(Value::as_str)
}

fn check_rejected(report: &BTreeMap<&str, Assessment>, name: &str) -> Result<()> {
    assert!(unproved(report, name));
    let reason = reason_str(report, name)
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| format!("missing reason for {name}"))?;
    assert!(!reason.contains(FUEL_ERROR));
    Ok(())
}

#[test]
fn acyclic_chain_reuses_prefix_across_orders_and_hidden_nodes() -> Result<()> {
    let fx = ChainFixture::three(true);
    let g = fx.graph();

    let (solo_root, root_fuel) = run(&g, &[PEER], PROJECT_FUEL)?;
    check(&solo_root, &[(PEER, EXHAUSTIVE)]);
    assert!(root_fuel > 0);
    assert!(
        solo_root
            .get(PEER)
            .and_then(|assessment| assessment.evidence.get("pinnedRecord"))
            .is_none()
    );

    let (solo_mid, mid_fuel) = run(&g, &[MID], PROJECT_FUEL)?;
    check(&solo_mid, &[(MID, CHECKED)]);
    let mid_digest = check_pin(&solo_mid, MID, PEER)?;
    assert!(mid_fuel > root_fuel);

    let (solo_leaf, leaf_fuel) = run(&g, &[LEAF], PROJECT_FUEL)?;
    check(&solo_leaf, &[(LEAF, CHECKED)]);
    let leaf_digest = check_pin(&solo_leaf, LEAF, MID)?;
    assert!(leaf_fuel > mid_fuel);
    assert_ne!(mid_digest, leaf_digest);

    for order in [
        CHAIN_ALL,
        [PEER, LEAF, MID],
        [MID, PEER, LEAF],
        [MID, LEAF, PEER],
        [LEAF, PEER, MID],
        [LEAF, MID, PEER],
    ] {
        let (all, fuel) = run(&g, &order, PROJECT_FUEL)?;
        check(&all, &CHAIN_OK);
        assert_eq!(check_pin(&all, MID, PEER)?, mid_digest);
        assert_eq!(check_pin(&all, LEAF, MID)?, leaf_digest);
        assert_eq!(fuel, leaf_fuel);
    }

    for order in [[PEER, LEAF], [LEAF, PEER]] {
        let (hidden_mid, fuel) = run(&g, &order, PROJECT_FUEL)?;
        check(&hidden_mid, &[(PEER, EXHAUSTIVE), (LEAF, CHECKED)]);
        assert_eq!(check_pin(&hidden_mid, LEAF, MID)?, leaf_digest);
        assert_eq!(fuel, leaf_fuel);
    }

    for order in [[MID, LEAF], [LEAF, MID]] {
        let (hidden_root, fuel) = run(&g, &order, PROJECT_FUEL)?;
        check(&hidden_root, &[(MID, CHECKED), (LEAF, CHECKED)]);
        assert_eq!(check_pin(&hidden_root, MID, PEER)?, mid_digest);
        assert_eq!(check_pin(&hidden_root, LEAF, MID)?, leaf_digest);
        assert_eq!(fuel, leaf_fuel);
    }

    let mut installed_fx = ChainFixture::three(true);
    for node in &mut installed_fx.nodes {
        if node.name != LEAF {
            node.candidate = false;
        }
    }
    let installed_graph = installed_fx.graph();
    let (installed_leaf, installed_fuel) = run(&installed_graph, &[LEAF], PROJECT_FUEL)?;
    check(&installed_leaf, &[(LEAF, CHECKED)]);
    assert_eq!(check_pin(&installed_leaf, LEAF, MID)?, leaf_digest);
    assert_eq!(installed_fuel, leaf_fuel);

    let (short, _) = run(&g, &CHAIN_ALL, leaf_fuel.saturating_sub(1))?;
    check(&short, &[(PEER, EXHAUSTIVE), (MID, CHECKED), (LEAF, UNK)]);
    assert!(unproved(&short, LEAF));

    let (exact, spent) = run(&g, &CHAIN_ALL, leaf_fuel)?;
    check(&exact, &CHAIN_OK);
    assert_eq!(spent, leaf_fuel);
    Ok(())
}

#[test]
fn shared_middle_chain_balances_reused_prefix_fuel() -> Result<()> {
    let fx = ChainFixture::fork();
    let g = fx.graph();

    let (solo_mid, prefix_fuel) = run(&g, &[MID], PROJECT_FUEL)?;
    check(&solo_mid, &[(MID, CHECKED)]);
    let mid_digest = check_pin(&solo_mid, MID, PEER)?;

    let (only_leaf, leaf_fuel) = run(&g, &[LEAF], PROJECT_FUEL)?;
    let (only_branch, branch_fuel) = run(&g, &[BRANCH], PROJECT_FUEL)?;
    check(&only_leaf, &[(LEAF, CHECKED)]);
    check(&only_branch, &[(BRANCH, CHECKED)]);
    assert!(leaf_fuel > prefix_fuel && branch_fuel > prefix_fuel);

    let (leaves, leaves_fuel) = run(&g, &[LEAF, BRANCH], PROJECT_FUEL)?;
    check(&leaves, &[(LEAF, CHECKED), (BRANCH, CHECKED)]);
    let leaf_pin = pinned_record(&leaves, LEAF)?;
    assert_eq!(leaf_pin, pinned_record(&leaves, BRANCH)?);
    let shared_digest = check_pin(&leaves, LEAF, MID)?;
    assert_eq!(check_pin(&leaves, BRANCH, MID)?, shared_digest);
    let saved = leaf_fuel
        .saturating_add(branch_fuel)
        .saturating_sub(leaves_fuel);
    assert_eq!(saved, prefix_fuel);

    let (reversed, reversed_fuel) = run(&g, &[BRANCH, LEAF], PROJECT_FUEL)?;
    check(&reversed, &[(LEAF, CHECKED), (BRANCH, CHECKED)]);
    assert_eq!(reversed_fuel, leaves_fuel);

    for order in [[MID, LEAF, BRANCH], [LEAF, MID, BRANCH]] {
        let (report, fuel) = run(&g, &order, PROJECT_FUEL)?;
        check(
            &report,
            &[(MID, CHECKED), (LEAF, CHECKED), (BRANCH, CHECKED)],
        );
        assert_eq!(check_pin(&report, MID, PEER)?, mid_digest);
        assert_eq!(check_pin(&report, LEAF, MID)?, shared_digest);
        assert_eq!(check_pin(&report, BRANCH, MID)?, shared_digest);
        assert_eq!(fuel, leaves_fuel);
    }

    for order in [
        [PEER, MID, LEAF, BRANCH],
        [BRANCH, LEAF, MID, PEER],
        [LEAF, PEER, BRANCH, MID],
    ] {
        let (report, fuel) = run(&g, &order, PROJECT_FUEL)?;
        check(
            &report,
            &[
                (PEER, EXHAUSTIVE),
                (MID, CHECKED),
                (LEAF, CHECKED),
                (BRANCH, CHECKED),
            ],
        );
        assert_eq!(fuel, leaves_fuel);
    }
    Ok(())
}

#[test]
fn chain_dependency_evidence_tracks_root_and_intermediate_edits() -> Result<()> {
    let base_fx = ChainFixture::three(true);
    let base_graph = base_fx.graph();
    let (base, _) = run(&base_graph, &CHAIN_ALL, PROJECT_FUEL)?;
    check(&base, &CHAIN_OK);
    let base_root = &base.get(PEER).ok_or("missing base root")?.evidence;
    let base_mid_pin = check_pin(&base, MID, PEER)?;
    let base_leaf_pin = check_pin(&base, LEAF, MID)?;
    let base_mid_certs = writer_certs(&base, MID)?;
    let base_leaf_certs = writer_certs(&base, LEAF)?;

    let mut root_edit_fx = ChainFixture::three(true);
    root_edit_fx.node_mut(PEER)?.extension = root_writer(PEER, true, "demo.write_active_v2");
    let root_edit_graph = root_edit_fx.graph();
    let (root_edited, _) = run(&root_edit_graph, &CHAIN_ALL, PROJECT_FUEL)?;
    check(&root_edited, &CHAIN_OK);
    assert_ne!(check_pin(&root_edited, MID, PEER)?, base_mid_pin);
    assert_ne!(check_pin(&root_edited, LEAF, MID)?, base_leaf_pin);
    assert_ne!(writer_certs(&root_edited, MID)?, base_mid_certs);
    assert_ne!(writer_certs(&root_edited, LEAF)?, base_leaf_certs);

    let mut mid_edit_fx = ChainFixture::three(true);
    mid_edit_fx.node_mut(MID)?.extension =
        pinned_writer(MID, PEER, "active", "demo.mid_v2", "inactive_parent_v2");
    let mid_edit_graph = mid_edit_fx.graph();
    let (mid_edited, _) = run(&mid_edit_graph, &CHAIN_ALL, PROJECT_FUEL)?;
    check(&mid_edited, &CHAIN_OK);
    assert_eq!(
        mid_edited.get(PEER).map(|assessment| &assessment.evidence),
        Some(base_root)
    );
    assert_eq!(check_pin(&mid_edited, MID, PEER)?, base_mid_pin);
    assert_ne!(writer_certs(&mid_edited, MID)?, base_mid_certs);
    assert_ne!(check_pin(&mid_edited, LEAF, MID)?, base_leaf_pin);
    assert_ne!(writer_certs(&mid_edited, LEAF)?, base_leaf_certs);
    Ok(())
}

#[test]
fn invalid_root_blocks_entire_chain_even_when_hidden() -> Result<()> {
    let fx = ChainFixture::three(false);
    let g = fx.graph();

    let (with_root, root_fuel) = run(&g, &CHAIN_ALL, PROJECT_FUEL)?;
    check(
        &with_root,
        &[(PEER, "counterexample"), (MID, UNK), (LEAF, UNK)],
    );
    assert!(unproved(&with_root, PEER));
    assert!(unproved(&with_root, MID));
    assert!(unproved(&with_root, LEAF));

    let (reversed, rev_fuel) = run(&g, &[LEAF, MID, PEER], PROJECT_FUEL)?;
    check(
        &reversed,
        &[(PEER, "counterexample"), (MID, UNK), (LEAF, UNK)],
    );
    assert_eq!(rev_fuel, root_fuel);

    let (hidden_root, hidden_root_fuel) = run(&g, &[MID, LEAF], PROJECT_FUEL)?;
    check(&hidden_root, &[(MID, UNK), (LEAF, UNK)]);
    assert!(unproved(&hidden_root, MID));
    assert!(unproved(&hidden_root, LEAF));
    assert_eq!(hidden_root_fuel, root_fuel);

    let (hidden_both, hidden_both_fuel) = run(&g, &[LEAF], PROJECT_FUEL)?;
    check(&hidden_both, &[(LEAF, UNK)]);
    assert!(unproved(&hidden_both, LEAF));
    assert_eq!(hidden_both_fuel, root_fuel);
    Ok(())
}

#[test]
fn chain_rejects_related_endpoints_and_absent_middle_evidence() -> Result<()> {
    let fx = ChainFixture::three(true);
    for (derived, base) in [(LEAF, PEER), (PEER, LEAF)] {
        let mut graph = fx.graph();
        let ancestor = graph.subjects.get(base).ok_or("missing base")?.payload;
        graph
            .subjects
            .get_mut(derived)
            .ok_or("missing subtype")?
            .ancestors
            .push(ancestor);
        let (report, _) = run(&graph, &[LEAF], PROJECT_FUEL)?;
        check(&report, &[(LEAF, UNK)]);
        check_rejected(&report, LEAF)?;
        assert!(reason_str(&report, LEAF).is_some_and(|s| s.contains("independent types")));
    }
    let mut graph = fx.graph();
    graph
        .subjects
        .get_mut(MID)
        .ok_or("missing middle")?
        .writers
        .clear();
    let (report, _) = run(&graph, &[LEAF], PROJECT_FUEL)?;
    check(&report, &[(LEAF, UNK)]);
    check_rejected(&report, LEAF)?;
    graph.subjects.remove(MID);
    let (missing, _) = run(&graph, &[LEAF], PROJECT_FUEL)?;
    check(&missing, &[(LEAF, UNK)]);
    assert_eq!(reason_str(&missing, LEAF), Some("missing link target"));
    Ok(())
}

#[test]
fn two_and_three_node_cycles_are_rejected() -> Result<()> {
    let pair_fx = ChainFixture::cycle(&[CYCLE_A, CYCLE_B]);
    let pair_graph = pair_fx.graph();
    for order in [[CYCLE_A, CYCLE_B], [CYCLE_B, CYCLE_A]] {
        let (report, fuel) = run(&pair_graph, &order, PROJECT_FUEL)?;
        check(&report, &[(CYCLE_A, UNK), (CYCLE_B, UNK)]);
        check_rejected(&report, CYCLE_A)?;
        check_rejected(&report, CYCLE_B)?;
        assert!(fuel < PROJECT_FUEL);
    }
    let (pair_solo, pair_solo_fuel) = run(&pair_graph, &[CYCLE_A], PROJECT_FUEL)?;
    check(&pair_solo, &[(CYCLE_A, UNK)]);
    check_rejected(&pair_solo, CYCLE_A)?;
    assert!(pair_solo_fuel < PROJECT_FUEL);

    let triple_fx = ChainFixture::cycle(&[CYCLE_A, CYCLE_B, CYCLE_C]);
    let triple_graph = triple_fx.graph();
    for order in [[CYCLE_A, CYCLE_B, CYCLE_C], [CYCLE_C, CYCLE_B, CYCLE_A]] {
        let (report, fuel) = run(&triple_graph, &order, PROJECT_FUEL)?;
        check(&report, &[(CYCLE_A, UNK), (CYCLE_B, UNK), (CYCLE_C, UNK)]);
        check_rejected(&report, CYCLE_A)?;
        check_rejected(&report, CYCLE_B)?;
        check_rejected(&report, CYCLE_C)?;
        assert!(fuel < PROJECT_FUEL);
    }
    let (triple_solo, triple_solo_fuel) = run(&triple_graph, &[CYCLE_B], PROJECT_FUEL)?;
    check(&triple_solo, &[(CYCLE_B, UNK)]);
    check_rejected(&triple_solo, CYCLE_B)?;
    assert!(triple_solo_fuel < PROJECT_FUEL);
    Ok(())
}

#[test]
fn chain_depth_limit_allows_sixteen_links_and_rejects_seventeen() -> Result<()> {
    assert_eq!(DEFAULT_MAX_JOIN_HOPS, 16);
    let max_links = DEFAULT_MAX_JOIN_HOPS;
    let over_links = max_links.saturating_add(1);
    let fx = ChainFixture::depth(over_links);
    let g = fx.graph();

    let names: Vec<&str> = fx.nodes.iter().map(|node| node.name.as_str()).collect();
    let root = *names.first().ok_or("missing root hop")?;
    let prev_max = *names
        .get(max_links.saturating_sub(1))
        .ok_or("missing depth-15 hop")?;
    let max_node = *names.get(max_links).ok_or("missing depth-16 hop")?;
    let over_node = *names.get(over_links).ok_or("missing depth-17 hop")?;

    let (at_limit, limit_fuel) = run(&g, &[max_node], PROJECT_FUEL)?;
    check(&at_limit, &[(max_node, CHECKED)]);
    let max_digest = check_pin(&at_limit, max_node, prev_max)?;
    assert!(limit_fuel > 0);

    let allowed_names: Vec<&str> = names.iter().copied().take(over_links).collect();
    let allowed_expected: Vec<(&str, &str)> = allowed_names
        .iter()
        .copied()
        .map(|name| (name, if name == root { EXHAUSTIVE } else { CHECKED }))
        .collect();
    let (full_allowed, full_fuel) = run(&g, &allowed_names, PROJECT_FUEL)?;
    check(&full_allowed, &allowed_expected);
    assert_eq!(check_pin(&full_allowed, max_node, prev_max)?, max_digest);
    assert_eq!(full_fuel, limit_fuel);

    let (over_only, over_fuel) = run(&g, &[over_node], PROJECT_FUEL)?;
    check(&over_only, &[(over_node, UNK)]);
    check_rejected(&over_only, over_node)?;
    assert!(over_fuel < PROJECT_FUEL);

    let mut all_expected = allowed_expected;
    all_expected.push((over_node, UNK));
    let reversed: Vec<&str> = names.iter().copied().rev().collect();
    for order in [&names, &reversed] {
        let (report, fuel) = run(&g, order, PROJECT_FUEL)?;
        check(&report, &all_expected);
        assert_eq!(check_pin(&report, max_node, prev_max)?, max_digest);
        check_rejected(&report, over_node)?;
        assert!(fuel < PROJECT_FUEL);
    }
    Ok(())
}
