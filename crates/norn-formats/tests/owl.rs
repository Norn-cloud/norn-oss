#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration tests"
)]
//! The OWL reader on a synthetic, finance-shaped ontology
//! (`fixtures/synthetic/ledger.ttl`, normalised to `ledger.nt` by the pinned
//! rdflib used for a pack's
//! originals). Not FIBO content: three small modules that exercise every
//! lowering rule and every deferral reason.

use super::support;
use hegel::generators as gs;

use std::collections::BTreeMap;

use super::support::{synthetic_ledger_config as config, synthetic_ledger_graph as graph};
use norn_formats::SchemaImporter;
use norn_formats::contract::{Disposition, SourceElement, sha256_hex};
use norn_formats::owl::{
    OwlGraph, OwlNamespace, OwlReader,
    WitnessPolicy::{self, Closed, Open},
};
use serde_json::Value;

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

#[hegel::test(super::hegel_cases(4))]
fn the_ledger_import_conforms_under_either_witness_policy(tc: hegel::TestCase) {
    let mut config = config();
    config.witnesses = if tc.draw(gs::booleans()) {
        Closed
    } else {
        Open
    };
    let import = support::check_conformance(&OwlReader, graph(), &config, "ledger");
    assert!(!interfaces(&import).is_empty(), "{:?}", config.witnesses);
}

#[hegel::test(super::hegel_cases(256))]
fn owl_unpinned_graph_fails_closed_with_complete_inventory(tc: hegel::TestCase) {
    let index = tc.draw(gs::integers::<usize>().max_value(63));
    let mut config = config();
    let digest = &mut config.graph_sha256;
    let old = digest.as_bytes()[index];
    let replacement = if old == b'0' { "1" } else { "0" };
    digest.replace_range(index..=index, replacement);
    let import = OwlReader.import(graph(), &config);
    assert!(import.source_schema.is_none() && import.layers.is_empty());
    let diagnostics = &import.diagnostics;
    assert!(diagnostics.iter().any(|d| d.code == "format.owl.invalid"));
    let inventory = OwlReader.inventory(graph(), &config);
    assert!(import.loss_report.validate_inventory(&inventory).is_empty());
    assert_eq!(import.loss_report.summary().unexplained, 0);
}
#[hegel::test(super::hegel_cases(256))]
fn owl_malformed_graph_is_refused(tc: hegel::TestCase) {
    let relative = tc.draw(gs::from_regex("[a-z]{1,32}"));
    let text = format!("<https://example.org/onto/Parties/A> <{relative}> <https://e.x/o> .\n");
    let bytes = text.as_bytes();
    let mut config = config();
    config.graph_sha256 = sha256_hex(bytes);
    let import = OwlReader.import(
        OwlGraph {
            path: "bad.nt",
            bytes,
        },
        &config,
    );
    let diagnostics = &import.diagnostics;
    let error = diagnostics.iter().find(|d| d.code == "format.owl.invalid");
    let message = &error.unwrap().message;
    assert!(message.contains("not absolute"), "{message}");
}

/// A small ratio ontology for the restriction rules: two
/// `some` restrictions with different fillers on one property, a qualified
/// `min 0`, a qualified `max 1`, a class-expression domain, and a range no
/// member takes its target from.
const RATIOS: &str = concat!(
    "<https://example.org/onto/Ratios/> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Ontology> .\n",
    "<https://example.org/onto/Ratios/Ratio> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .\n",
    "<https://example.org/onto/Ratios/LoanToValueRatio> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .\n",
    "<https://example.org/onto/Ratios/LoanToValueRatio> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <https://example.org/onto/Ratios/Ratio> .\n",
    "<https://example.org/onto/Ratios/Quantity> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .\n",
    "<https://example.org/onto/Ratios/Principal> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .\n",
    "<https://example.org/onto/Ratios/Principal> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <https://example.org/onto/Ratios/Quantity> .\n",
    "<https://example.org/onto/Ratios/AppraisedValue> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .\n",
    "<https://example.org/onto/Ratios/AppraisedValue> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <https://example.org/onto/Ratios/Quantity> .\n",
    "<https://example.org/onto/Ratios/Holder> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .\n",
    "<https://example.org/onto/Ratios/Gadget> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .\n",
    "<https://example.org/onto/Ratios/Widget> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .\n",
    "<https://example.org/onto/Ratios/Widget> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <https://example.org/onto/Ratios/Gadget> .\n",
    "<https://example.org/onto/Ratios/hasArgument> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#ObjectProperty> .\n",
    "<https://example.org/onto/Ratios/hasArgument> <http://www.w3.org/2000/01/rdf-schema#domain> <https://example.org/onto/Ratios/Ratio> .\n",
    "<https://example.org/onto/Ratios/hasArgument> <http://www.w3.org/2000/01/rdf-schema#range> <https://example.org/onto/Ratios/Quantity> .\n",
    "<https://example.org/onto/Ratios/LoanToValueRatio> <http://www.w3.org/2000/01/rdf-schema#subClassOf> _:r1 .\n",
    "_:r1 <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Restriction> .\n",
    "_:r1 <http://www.w3.org/2002/07/owl#onProperty> <https://example.org/onto/Ratios/hasArgument> .\n",
    "_:r1 <http://www.w3.org/2002/07/owl#someValuesFrom> <https://example.org/onto/Ratios/Principal> .\n",
    "<https://example.org/onto/Ratios/LoanToValueRatio> <http://www.w3.org/2000/01/rdf-schema#subClassOf> _:r2 .\n",
    "_:r2 <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Restriction> .\n",
    "_:r2 <http://www.w3.org/2002/07/owl#onProperty> <https://example.org/onto/Ratios/hasArgument> .\n",
    "_:r2 <http://www.w3.org/2002/07/owl#someValuesFrom> <https://example.org/onto/Ratios/AppraisedValue> .\n",
    "<https://example.org/onto/Ratios/holds> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#ObjectProperty> .\n",
    "<https://example.org/onto/Ratios/holds> <http://www.w3.org/2000/01/rdf-schema#domain> <https://example.org/onto/Ratios/Holder> .\n",
    "<https://example.org/onto/Ratios/holds> <http://www.w3.org/2000/01/rdf-schema#range> <https://example.org/onto/Ratios/Gadget> .\n",
    "<https://example.org/onto/Ratios/Holder> <http://www.w3.org/2000/01/rdf-schema#subClassOf> _:r3 .\n",
    "_:r3 <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Restriction> .\n",
    "_:r3 <http://www.w3.org/2002/07/owl#onProperty> <https://example.org/onto/Ratios/holds> .\n",
    "_:r3 <http://www.w3.org/2002/07/owl#minQualifiedCardinality> \"0\"^^<http://www.w3.org/2001/XMLSchema#nonNegativeInteger> .\n",
    "_:r3 <http://www.w3.org/2002/07/owl#onClass> <https://example.org/onto/Ratios/Widget> .\n",
    "<https://example.org/onto/Ratios/owns> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#ObjectProperty> .\n",
    "<https://example.org/onto/Ratios/owns> <http://www.w3.org/2000/01/rdf-schema#domain> <https://example.org/onto/Ratios/Holder> .\n",
    "<https://example.org/onto/Ratios/owns> <http://www.w3.org/2000/01/rdf-schema#range> <https://example.org/onto/Ratios/Gadget> .\n",
    "<https://example.org/onto/Ratios/Holder> <http://www.w3.org/2000/01/rdf-schema#subClassOf> _:r4 .\n",
    "_:r4 <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Restriction> .\n",
    "_:r4 <http://www.w3.org/2002/07/owl#onProperty> <https://example.org/onto/Ratios/owns> .\n",
    "_:r4 <http://www.w3.org/2002/07/owl#maxQualifiedCardinality> \"1\"^^<http://www.w3.org/2001/XMLSchema#nonNegativeInteger> .\n",
    "_:r4 <http://www.w3.org/2002/07/owl#onClass> <https://example.org/onto/Ratios/Widget> .\n",
    "<https://example.org/onto/Ratios/cites> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#ObjectProperty> .\n",
    "<https://example.org/onto/Ratios/cites> <http://www.w3.org/2000/01/rdf-schema#range> <https://example.org/onto/Ratios/Gadget> .\n",
    "<https://example.org/onto/Ratios/cites> <http://www.w3.org/2000/01/rdf-schema#domain> _:u .\n",
    "_:u <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .\n",
    "_:u <http://www.w3.org/2002/07/owl#unionOf> _:l1 .\n",
    "_:l1 <http://www.w3.org/1999/02/22-rdf-syntax-ns#first> <https://example.org/onto/Ratios/Ratio> .\n",
    "_:l1 <http://www.w3.org/1999/02/22-rdf-syntax-ns#rest> _:l2 .\n",
    "_:l2 <http://www.w3.org/1999/02/22-rdf-syntax-ns#first> <https://example.org/onto/Ratios/Holder> .\n",
    "_:l2 <http://www.w3.org/1999/02/22-rdf-syntax-ns#rest> <http://www.w3.org/1999/02/22-rdf-syntax-ns#nil> .\n",
    "<https://example.org/onto/Ratios/Holder> <http://www.w3.org/2000/01/rdf-schema#subClassOf> _:r5 .\n",
    "_:r5 <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Restriction> .\n",
    "_:r5 <http://www.w3.org/2002/07/owl#onProperty> <https://example.org/onto/Ratios/cites> .\n",
    "_:r5 <http://www.w3.org/2002/07/owl#allValuesFrom> <https://example.org/onto/Ratios/Widget> .\n",
    "<https://example.org/onto/Ratios/keeps> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#ObjectProperty> .\n",
    "<https://example.org/onto/Ratios/Keeper> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .\n",
    "<https://example.org/onto/Ratios/Minder> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .\n",
    "<https://example.org/onto/Ratios/KeeperMinder> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .\n",
    "<https://example.org/onto/Ratios/KeeperMinder> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <https://example.org/onto/Ratios/Keeper> .\n",
    "<https://example.org/onto/Ratios/KeeperMinder> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <https://example.org/onto/Ratios/Minder> .\n",
    "<https://example.org/onto/Ratios/Keeper> <http://www.w3.org/2000/01/rdf-schema#subClassOf> _:r6 .\n",
    "_:r6 <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Restriction> .\n",
    "_:r6 <http://www.w3.org/2002/07/owl#onProperty> <https://example.org/onto/Ratios/keeps> .\n",
    "_:r6 <http://www.w3.org/2002/07/owl#allValuesFrom> <https://example.org/onto/Ratios/Widget> .\n",
    "<https://example.org/onto/Ratios/Minder> <http://www.w3.org/2000/01/rdf-schema#subClassOf> _:r7 .\n",
    "_:r7 <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Restriction> .\n",
    "_:r7 <http://www.w3.org/2002/07/owl#onProperty> <https://example.org/onto/Ratios/keeps> .\n",
    "_:r7 <http://www.w3.org/2002/07/owl#allValuesFrom> <https://example.org/onto/Ratios/Quantity> .\n",
);

fn ratios_config(bytes: &[u8], witnesses: WitnessPolicy) -> norn_formats::owl::OwlConfig {
    let mut config = config();
    config.graph_sha256 = sha256_hex(bytes);
    config.namespaces = vec![OwlNamespace {
        iri: "https://example.org/onto/Ratios/".into(),
        prefix: "ex-rt".into(),
    }];
    config.witnesses = witnesses;
    config
}

/// Import `text` with the `ex-rt` namespace owned.
fn import_ratios(text: &str, witnesses: WitnessPolicy) -> norn_formats::SchemaImport {
    let config = ratios_config(text.as_bytes(), witnesses);
    let graph = OwlGraph {
        path: "ratios.nt",
        bytes: text.as_bytes(),
    };
    let import = OwlReader.import(graph, &config);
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

const LTV_PRINCIPAL: &str =
    "SubClassOf(ex-rt:LoanToValueRatio ObjectSomeValuesFrom(ex-rt:hasArgument ex-rt:Principal))";
const LTV_APPRAISED: &str = "SubClassOf(ex-rt:LoanToValueRatio ObjectSomeValuesFrom(ex-rt:hasArgument ex-rt:AppraisedValue))";

const RT: &str = "https://example.org/onto/Ratios/";
const OWL: &str = "http://www.w3.org/2002/07/owl#";
const IS_A: &str = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
const SUB: &str = "<http://www.w3.org/2000/01/rdf-schema#subClassOf>";
const FILLERS: [&str; 3] = ["Lease", "Asset", "Holding"];

fn restricted_graph(rows: &[(u8, u8, usize)]) -> String {
    use std::fmt::Write as _;
    let mut nt = String::from(RATIOS);
    let mut fact = |s: &str, p: &str, o: &str| writeln!(nt, "{s} {p} {o} .").unwrap();
    for class in FILLERS {
        fact(&format!("<{RT}{class}>"), IS_A, &format!("<{OWL}Class>"));
    }
    fact(&format!("<{RT}Lease>"), SUB, &format!("<{RT}Asset>"));
    fact(&format!("<{RT}Asset>"), SUB, &format!("<{RT}Holding>"));
    fact(
        &format!("<{RT}bears>"),
        IS_A,
        &format!("<{OWL}ObjectProperty>"),
    );
    let range = "<http://www.w3.org/2000/01/rdf-schema#range>";
    fact(&format!("<{RT}bears>"), range, &format!("<{RT}Asset>"));
    for (index, &(kind, count, filler)) in rows.iter().enumerate() {
        let (class, node) = (format!("<{RT}Bearer{index}>"), format!("_:w{index}"));
        let filler = format!("<{RT}{}>", FILLERS[filler]);
        fact(&class, IS_A, &format!("<{OWL}Class>"));
        fact(&class, SUB, &node);
        fact(&node, IS_A, &format!("<{OWL}Restriction>"));
        fact(
            &node,
            &format!("<{OWL}onProperty>"),
            &format!("<{RT}bears>"),
        );
        let qualified = match kind {
            0 => None,
            1 => Some("minQualifiedCardinality"),
            _ => Some("maxQualifiedCardinality"),
        };
        if let Some(bound) = qualified {
            let n = format!("\"{count}\"^^<http://www.w3.org/2001/XMLSchema#nonNegativeInteger>");
            fact(&node, &format!("<{OWL}{bound}>"), &n);
            fact(&node, &format!("<{OWL}onClass>"), &filler);
        } else {
            fact(&node, &format!("<{OWL}someValuesFrom>"), &filler);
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

#[hegel::test(super::hegel_cases(8))]
fn restriction_witnesses_follow_the_policy_and_the_filler_scope(tc: hegel::TestCase) {
    let small = |lo: u8, hi: u8| gs::integers::<u8>().min_value(lo).max_value(hi);
    let filler = gs::integers::<usize>().min_value(0).max_value(2);
    let row = hegel::tuples!(small(0, 2), small(1, 3), filler);
    let rows = tc.draw(gs::vecs(row).min_size(1).max_size(4));
    let text = restricted_graph(&rows);
    for policy in [Open, Closed] {
        let closed = policy == Closed;
        let import = import_ratios(&text, policy);
        let interfaces = interfaces(&import);
        let entry = |axiom: &str| {
            let element = SourceElement::definition("owl.axiom", axiom);
            outcome(
                import
                    .loss_report
                    .entry(&element)
                    .unwrap()
                    .disposition
                    .clone(),
            )
        };
        for (index, &(kind, count, filler)) in rows.iter().enumerate() {
            let least = [1, count, 0][usize::from(kind)];
            let covered = filler > 0;
            let witnessed = covered || (closed && least >= 1);
            let bears = link(&interfaces, &format!("ex.rt.Bearer{index}"), "bears");
            assert_eq!(bears.is_some(), witnessed, "{rows:?} {policy:?}");
            if let Some(bears) = bears {
                assert_eq!(bears["target"], "ex.rt.Asset");
                let to = if covered && kind == 2 && count == 1 {
                    "one"
                } else {
                    "many"
                };
                assert_eq!(bears["cardinality"]["to"], to);
                let required = bears["cardinality"]["required"] == true;
                assert_eq!(required, least >= 1 && closed);
            }
            let shape = match kind {
                0 => "ObjectSomeValuesFrom(".to_owned(),
                1 => format!("ObjectMinCardinality({count} "),
                _ => format!("ObjectMaxCardinality({count} "),
            };
            let filler = FILLERS[filler];
            let axiom =
                format!("SubClassOf(ex-rt:Bearer{index} {shape}ex-rt:bears ex-rt:{filler}))");
            assert_eq!(entry(&axiom), (witnessed, !covered), "{axiom} {policy:?}");
        }
        let argument = link(&interfaces, "ex.rt.LoanToValueRatio", "has_argument");
        let required = argument.map(|a| a["cardinality"]["required"] == true);
        assert_eq!(required, closed.then_some(true));
        for axiom in [LTV_PRINCIPAL, LTV_APPRAISED] {
            assert_eq!(entry(axiom), (closed, true), "{axiom} {policy:?}");
        }
        let owns = link(&interfaces, "ex.rt.Holder", "owns").unwrap();
        assert_eq!(owns["cardinality"]["to"], "many");
    }
}

#[hegel::test(super::hegel_cases(4))]
fn owl_dag_blank_node_blowup_is_refused_within_budget(tc: hegel::TestCase) {
    use std::fmt::Write as _;
    let depth = tc.draw(gs::integers::<u32>().min_value(24).max_value(29));

    let mut nt = String::from(
        "<https://example.org/onto/Ratios/A> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .\n\
         <https://example.org/onto/Ratios/A> <http://www.w3.org/2000/01/rdf-schema#subClassOf> _:b0 .\n",
    );
    for level in 0..depth {
        let next = level.saturating_add(1);
        writeln!(
            nt,
            "_:b{level} <https://example.org/onto/Ratios/l> _:b{next} .\n\
             _:b{level} <https://example.org/onto/Ratios/r> _:b{next} ."
        )
        .unwrap();
    }
    let leaf = format!("_:b{depth} <https://example.org/onto/Ratios/leaf> \"x\" .\n");
    nt.push_str(&leaf);
    let config = ratios_config(nt.as_bytes(), WitnessPolicy::Open);
    let import = OwlReader.import(
        OwlGraph {
            path: "ratios.nt",
            bytes: nt.as_bytes(),
        },
        &config,
    );
    let refused = |d: &norn_ir::Diagnostic| d.message.contains("rendering size limit");
    assert!(
        import.diagnostics.iter().any(refused),
        "{:?}",
        import.diagnostics
    );
}
