#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration tests"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use hegel::generators as gs;
use norn_formats::SchemaImporter;
use norn_formats::contract::{Disposition, SourceElement, sha256_hex};
use norn_formats::owl::{
    OwlGraph, OwlNamespace, OwlReader,
    WitnessPolicy::{self, Closed, Open},
};
use serde_json::Value;

use super::support::{
    self, flip_hex_byte, synthetic_ledger_config as config, synthetic_ledger_graph as graph,
};

const RT: &str = "https://example.org/onto/Ratios/";
const OWL: &str = "http://www.w3.org/2002/07/owl#";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
const XSD_NNI: &str = "http://www.w3.org/2001/XMLSchema#nonNegativeInteger";
const FILLERS: [&str; 3] = ["Lease", "Asset", "Holding"];
const LTV_PRINCIPAL: &str =
    "SubClassOf(ex-rt:LoanToValueRatio ObjectSomeValuesFrom(ex-rt:hasArgument ex-rt:Principal))";
const LTV_APPRAISED: &str = "SubClassOf(ex-rt:LoanToValueRatio ObjectSomeValuesFrom(ex-rt:hasArgument ex-rt:AppraisedValue))";

fn expand(token: &str) -> String {
    if token.starts_with("_:") || token.starts_with('"') || token.starts_with('<') {
        token.to_owned()
    } else if token == "a" {
        format!("<{RDF}type>")
    } else if let Some(local) = token.strip_prefix("owl:") {
        format!("<{OWL}{local}>")
    } else if let Some(local) = token.strip_prefix("rdf:") {
        format!("<{RDF}{local}>")
    } else if let Some(local) = token.strip_prefix("rdfs:") {
        format!("<{RDFS}{local}>")
    } else if let Some(local) = token.strip_prefix("rt:") {
        format!("<{RT}{local}>")
    } else {
        format!("<{token}>")
    }
}

fn push_triples(out: &mut String, rows: &[(&str, &str, &str)]) {
    for &(s, p, o) in rows {
        writeln!(out, "{} {} {} .", expand(s), expand(p), expand(o)).unwrap();
    }
}

fn ratios_base() -> String {
    let mut nt = String::new();
    push_triples(
        &mut nt,
        &[
            ("rt:", "a", "owl:Ontology"),
            ("rt:Ratio", "a", "owl:Class"),
            ("rt:LoanToValueRatio", "a", "owl:Class"),
            ("rt:LoanToValueRatio", "rdfs:subClassOf", "rt:Ratio"),
            ("rt:Quantity", "a", "owl:Class"),
            ("rt:Principal", "a", "owl:Class"),
            ("rt:Principal", "rdfs:subClassOf", "rt:Quantity"),
            ("rt:AppraisedValue", "a", "owl:Class"),
            ("rt:AppraisedValue", "rdfs:subClassOf", "rt:Quantity"),
            ("rt:Holder", "a", "owl:Class"),
            ("rt:Gadget", "a", "owl:Class"),
            ("rt:Widget", "a", "owl:Class"),
            ("rt:Widget", "rdfs:subClassOf", "rt:Gadget"),
            ("rt:hasArgument", "a", "owl:ObjectProperty"),
            ("rt:hasArgument", "rdfs:domain", "rt:Ratio"),
            ("rt:hasArgument", "rdfs:range", "rt:Quantity"),
            ("rt:LoanToValueRatio", "rdfs:subClassOf", "_:r1"),
            ("_:r1", "a", "owl:Restriction"),
            ("_:r1", "owl:onProperty", "rt:hasArgument"),
            ("_:r1", "owl:someValuesFrom", "rt:Principal"),
            ("rt:LoanToValueRatio", "rdfs:subClassOf", "_:r2"),
            ("_:r2", "a", "owl:Restriction"),
            ("_:r2", "owl:onProperty", "rt:hasArgument"),
            ("_:r2", "owl:someValuesFrom", "rt:AppraisedValue"),
            ("rt:holds", "a", "owl:ObjectProperty"),
            ("rt:holds", "rdfs:domain", "rt:Holder"),
            ("rt:holds", "rdfs:range", "rt:Gadget"),
            ("rt:Holder", "rdfs:subClassOf", "_:r3"),
            ("_:r3", "a", "owl:Restriction"),
            ("_:r3", "owl:onProperty", "rt:holds"),
            (
                "_:r3",
                "owl:minQualifiedCardinality",
                &format!("\"0\"^^<{XSD_NNI}>"),
            ),
            ("_:r3", "owl:onClass", "rt:Widget"),
            ("rt:owns", "a", "owl:ObjectProperty"),
            ("rt:owns", "rdfs:domain", "rt:Holder"),
            ("rt:owns", "rdfs:range", "rt:Gadget"),
            ("rt:Holder", "rdfs:subClassOf", "_:r4"),
            ("_:r4", "a", "owl:Restriction"),
            ("_:r4", "owl:onProperty", "rt:owns"),
            (
                "_:r4",
                "owl:maxQualifiedCardinality",
                &format!("\"1\"^^<{XSD_NNI}>"),
            ),
            ("_:r4", "owl:onClass", "rt:Widget"),
            ("rt:cites", "a", "owl:ObjectProperty"),
            ("rt:cites", "rdfs:range", "rt:Gadget"),
            ("rt:cites", "rdfs:domain", "_:u"),
            ("_:u", "a", "owl:Class"),
            ("_:u", "owl:unionOf", "_:l1"),
            ("_:l1", "rdf:first", "rt:Ratio"),
            ("_:l1", "rdf:rest", "_:l2"),
            ("_:l2", "rdf:first", "rt:Holder"),
            ("_:l2", "rdf:rest", "rdf:nil"),
            ("rt:Holder", "rdfs:subClassOf", "_:r5"),
            ("_:r5", "a", "owl:Restriction"),
            ("_:r5", "owl:onProperty", "rt:cites"),
            ("_:r5", "owl:allValuesFrom", "rt:Widget"),
            ("rt:keeps", "a", "owl:ObjectProperty"),
            ("rt:Keeper", "a", "owl:Class"),
            ("rt:Minder", "a", "owl:Class"),
            ("rt:KeeperMinder", "a", "owl:Class"),
            ("rt:KeeperMinder", "rdfs:subClassOf", "rt:Keeper"),
            ("rt:KeeperMinder", "rdfs:subClassOf", "rt:Minder"),
            ("rt:Keeper", "rdfs:subClassOf", "_:r6"),
            ("_:r6", "a", "owl:Restriction"),
            ("_:r6", "owl:onProperty", "rt:keeps"),
            ("_:r6", "owl:allValuesFrom", "rt:Widget"),
            ("rt:Minder", "rdfs:subClassOf", "_:r7"),
            ("_:r7", "a", "owl:Restriction"),
            ("_:r7", "owl:onProperty", "rt:keeps"),
            ("_:r7", "owl:allValuesFrom", "rt:Quantity"),
        ],
    );
    nt
}

fn interfaces(import: &norn_formats::SchemaImport) -> BTreeMap<String, Value> {
    import.layers[0]
        .artifacts
        .iter()
        .map(|artifact| {
            let value = serde_json::to_value(artifact).unwrap();
            (
                value["payload"]["interface"]["name"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
                value["payload"]["interface"].clone(),
            )
        })
        .collect()
}

fn ratios_config(bytes: &[u8], witnesses: WitnessPolicy) -> norn_formats::owl::OwlConfig {
    let mut cfg = config();
    cfg.graph_sha256 = sha256_hex(bytes);
    cfg.namespaces = vec![OwlNamespace {
        iri: RT.into(),
        prefix: "ex-rt".into(),
    }];
    cfg.witnesses = witnesses;
    cfg
}

fn import_ratios(text: &str, witnesses: WitnessPolicy) -> norn_formats::SchemaImport {
    let cfg = ratios_config(text.as_bytes(), witnesses);
    let import = OwlReader.import(
        OwlGraph {
            path: "ratios.nt",
            bytes: text.as_bytes(),
        },
        &cfg,
    );
    assert!(
        import
            .diagnostics
            .iter()
            .all(|d| d.severity != norn_ir::DiagnosticSeverity::Error),
        "{:#?}",
        import.diagnostics
    );
    assert_eq!(import.loss_report.summary().unexplained, 0);
    import
}

fn link<'a>(interfaces: &'a BTreeMap<String, Value>, class: &str, id: &str) -> Option<&'a Value> {
    interfaces[class]["links"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|link| link["id"] == id)
}

fn restricted_graph(rows: &[(u8, u8, usize)]) -> String {
    let mut nt = ratios_base();
    push_triples(
        &mut nt,
        &[
            ("rt:Lease", "a", "owl:Class"),
            ("rt:Asset", "a", "owl:Class"),
            ("rt:Holding", "a", "owl:Class"),
            ("rt:Lease", "rdfs:subClassOf", "rt:Asset"),
            ("rt:Asset", "rdfs:subClassOf", "rt:Holding"),
            ("rt:bears", "a", "owl:ObjectProperty"),
            ("rt:bears", "rdfs:range", "rt:Asset"),
        ],
    );
    for (index, &(kind, count, filler)) in rows.iter().enumerate() {
        let (class, node, filler) = (
            format!("rt:Bearer{index}"),
            format!("_:w{index}"),
            format!("rt:{}", FILLERS[filler]),
        );
        push_triples(
            &mut nt,
            &[
                (&class, "a", "owl:Class"),
                (&class, "rdfs:subClassOf", &node),
                (&node, "a", "owl:Restriction"),
                (&node, "owl:onProperty", "rt:bears"),
            ],
        );
        match kind {
            0 => push_triples(&mut nt, &[(&node, "owl:someValuesFrom", &filler)]),
            1 | 2 => {
                let pred = if kind == 1 {
                    "owl:minQualifiedCardinality"
                } else {
                    "owl:maxQualifiedCardinality"
                };
                let lit = format!("\"{count}\"^^<{XSD_NNI}>");
                push_triples(
                    &mut nt,
                    &[(&node, pred, &lit), (&node, "owl:onClass", &filler)],
                );
            }
            _ => unreachable!(),
        }
    }
    nt
}

fn outcome(disposition: Disposition) -> (bool, bool) {
    let scoped = |code: &str| code == "format.owl.filler_scoped";
    match disposition {
        Disposition::Mapped { degraded, .. } => (true, degraded.is_some_and(|d| scoped(&d.code))),
        Disposition::Deferred { code, .. } => (false, scoped(&code)),
        other @ (Disposition::Extension { .. }
        | Disposition::Rejected { .. }
        | Disposition::Dropped { .. }
        | Disposition::Unexplained) => panic!("{other:?}"),
    }
}

#[hegel::test(crate::hegel_cases(4))]
fn the_ledger_import_conforms_under_either_witness_policy(tc: hegel::TestCase) {
    let mut cfg = config();
    cfg.witnesses = if tc.draw(gs::booleans()) {
        Closed
    } else {
        Open
    };
    let import = support::check_conformance(&OwlReader, graph(), &cfg, "ledger");
    assert!(!interfaces(&import).is_empty(), "{:?}", cfg.witnesses);
}

#[hegel::test(crate::hegel_cases(256))]
fn owl_unpinned_graph_fails_closed_with_complete_inventory(tc: hegel::TestCase) {
    let index = tc.draw(gs::integers::<usize>().max_value(63));
    let mut cfg = config();
    flip_hex_byte(&mut cfg.graph_sha256, index);
    let import = OwlReader.import(graph(), &cfg);
    assert!(import.source_schema.is_none() && import.layers.is_empty());
    assert!(
        import
            .diagnostics
            .iter()
            .any(|d| d.code == "format.owl.invalid")
    );
    let inventory = OwlReader.inventory(graph(), &cfg);
    assert!(import.loss_report.validate_inventory(&inventory).is_empty());
    assert_eq!(import.loss_report.summary().unexplained, 0);
}

#[hegel::test(crate::hegel_cases(256))]
fn owl_malformed_graph_is_refused(tc: hegel::TestCase) {
    let relative = tc.draw(gs::from_regex("[a-z]{1,32}"));
    let text = format!("<https://example.org/onto/Parties/A> <{relative}> <https://e.x/o> .\n");
    let mut cfg = config();
    cfg.graph_sha256 = sha256_hex(text.as_bytes());
    let import = OwlReader.import(
        OwlGraph {
            path: "bad.nt",
            bytes: text.as_bytes(),
        },
        &cfg,
    );
    let message = &import
        .diagnostics
        .iter()
        .find(|d| d.code == "format.owl.invalid")
        .unwrap()
        .message;
    assert!(message.contains("not absolute"), "{message}");
}

#[hegel::test(crate::hegel_cases(8))]
fn restriction_witnesses_follow_the_policy_and_the_filler_scope(tc: hegel::TestCase) {
    let small = |lo: u8, hi: u8| gs::integers::<u8>().min_value(lo).max_value(hi);
    let row = hegel::tuples!(
        small(0, 2),
        small(1, 3),
        gs::integers::<usize>().max_value(2)
    );
    let rows = tc.draw(gs::vecs(row).min_size(1).max_size(4));
    let text = restricted_graph(&rows);
    for policy in [Open, Closed] {
        let closed = policy == Closed;
        let import = import_ratios(&text, policy);
        let ifaces = interfaces(&import);
        let entry = |axiom: &str| {
            let el = SourceElement::definition("owl.axiom", axiom);
            outcome(import.loss_report.entry(&el).unwrap().disposition.clone())
        };
        for (index, &(kind, count, filler)) in rows.iter().enumerate() {
            let least = [1, count, 0][usize::from(kind)];
            let covered = filler > 0;
            let witnessed = covered || (closed && least >= 1);
            let bears = link(&ifaces, &format!("ex.rt.Bearer{index}"), "bears");
            assert_eq!(bears.is_some(), witnessed, "{rows:?} {policy:?}");
            if let Some(bears) = bears {
                assert_eq!(bears["target"], "ex.rt.Asset");
                assert_eq!(
                    bears["cardinality"]["to"],
                    if covered && kind == 2 && count == 1 {
                        "one"
                    } else {
                        "many"
                    }
                );
                assert_eq!(
                    bears["cardinality"]["required"] == true,
                    least >= 1 && closed
                );
            }
            let shape = match kind {
                0 => "ObjectSomeValuesFrom(".to_owned(),
                1 => format!("ObjectMinCardinality({count} "),
                _ => format!("ObjectMaxCardinality({count} "),
            };
            let axiom = format!(
                "SubClassOf(ex-rt:Bearer{index} {shape}ex-rt:bears ex-rt:{}))",
                FILLERS[filler]
            );
            assert_eq!(entry(&axiom), (witnessed, !covered), "{axiom} {policy:?}");
        }
        let argument = link(&ifaces, "ex.rt.LoanToValueRatio", "has_argument");
        assert_eq!(
            argument.map(|a| a["cardinality"]["required"] == true),
            closed.then_some(true)
        );
        for axiom in [LTV_PRINCIPAL, LTV_APPRAISED] {
            assert_eq!(entry(axiom), (closed, true), "{axiom} {policy:?}");
        }
        assert_eq!(
            link(&ifaces, "ex.rt.Holder", "owns").unwrap()["cardinality"]["to"],
            "many"
        );
    }
}

#[hegel::test(crate::hegel_cases(4))]
fn owl_dag_blank_node_blowup_is_refused_within_budget(tc: hegel::TestCase) {
    let depth = tc.draw(gs::integers::<u32>().min_value(24).max_value(29));
    let mut nt = String::new();
    push_triples(
        &mut nt,
        &[
            ("rt:A", "a", "owl:Class"),
            ("rt:A", "rdfs:subClassOf", "_:b0"),
        ],
    );
    for level in 0..depth {
        let next = level.saturating_add(1);
        writeln!(
            nt,
            "_:b{level} <{RT}l> _:b{next} .\n_:b{level} <{RT}r> _:b{next} ."
        )
        .unwrap();
    }
    writeln!(nt, "_:b{depth} <{RT}leaf> \"x\" .").unwrap();
    let cfg = ratios_config(nt.as_bytes(), Open);
    let import = OwlReader.import(
        OwlGraph {
            path: "ratios.nt",
            bytes: nt.as_bytes(),
        },
        &cfg,
    );
    assert!(
        import
            .diagnostics
            .iter()
            .any(|d| d.message.contains("rendering size limit")),
        "{:?}",
        import.diagnostics
    );
}
