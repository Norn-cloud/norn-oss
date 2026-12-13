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
use norn_testkit::hegel::generators as gs;

use std::collections::BTreeMap;

use super::support::{synthetic_ledger_config as config, synthetic_ledger_graph as graph};
use norn_formats::SchemaImporter;
use norn_formats::contract::{Disposition, SourceElement, sha256_hex};
use norn_formats::owl::{OwlGraph, OwlNamespace, OwlReader, WitnessPolicy};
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

#[test]
#[rustfmt::skip]
fn owl_closed_witness_policy_requires_the_ledger_witnesses() {
    crate::assert_hegel(6, |tc| {
        let generated = tc.draw(gs::booleans());
        let mut config = config();
        if generated {
            config.witnesses = WitnessPolicy::Closed;
        }
        let import = if generated {
            OwlReader.import(graph(), &config)
        } else {
            let import = support::check_conformance(&OwlReader, graph(), &config, "ledger");
            support::assert_golden("tests/goldens/owl/ledger.output.json", &support::output_without_loss(&import));
            support::assert_golden("tests/goldens/owl/ledger.loss.jsonl", &support::loss_jsonl(&import.loss_report));
            import
        };
        let interfaces = interfaces(&import);
        let member = |class: &str, id: &str| {
            interfaces[class]["links"].as_array().unwrap().iter().find(|l| l["id"] == id).unwrap().clone()
        };
        assert_eq!(
            member("ex.ln.Loan", "has_borrower")["cardinality"],
            if generated {
                serde_json::json!({"to": "one", "from": "many", "required": true})
            } else {
                serde_json::json!({"to":"one","from":"many"})
            }
        );
        assert_eq!(member("ex.agr.Contract", "has_party")["cardinality"]["required"] == true, generated);
    });
}

#[test]
#[rustfmt::skip]
fn owl_unpinned_graph_fails_closed_with_complete_inventory() {
    crate::assert_hegel(256, |tc| {
        let index = tc.draw(gs::integers::<usize>().min_value(0).max_value(63));
    let mut config = config();
    let digest = &mut config.graph_sha256;
    let replacement = if digest.as_bytes()[index]==b'0' { "1" } else { "0" };
    digest.replace_range(index..=index,replacement);
    let import = OwlReader.import(graph(), &config);
    assert!(import.source_schema.is_none() && import.layers.is_empty());
    assert!(
        import
            .diagnostics
            .iter()
            .any(|d| d.code == "format.owl.invalid")
    );
    assert_eq!(
        import
            .loss_report
            .validate_inventory(&OwlReader.inventory(graph(), &config))
            .len(),
        0
    );
    assert_eq!(import.loss_report.summary().unexplained, 0);
    });
}
#[test]
#[rustfmt::skip]
fn owl_malformed_graph_is_refused() {
    crate::assert_hegel(256, |tc| {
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
    let error = import
        .diagnostics
        .iter()
        .find(|d| d.code == "format.owl.invalid")
        .unwrap();
    assert!(error.message.contains("not absolute"), "{}", error.message);
    });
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

fn ratios(witnesses: WitnessPolicy) -> norn_formats::SchemaImport {
    import_ratios(RATIOS, witnesses)
}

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

#[test]
#[rustfmt::skip]
fn filler_scoped_witnesses_follow_the_import_policy() {
    crate::assert_hegel(6, |tc| {
        let closed = tc.draw(gs::booleans());
        let import = ratios(if closed { WitnessPolicy::Closed } else { WitnessPolicy::Open });
        let interfaces = interfaces(&import);
        let argument = link(&interfaces, "ex.rt.LoanToValueRatio", "has_argument");
        assert_eq!(argument.is_some(), closed);
        if let Some(argument) = argument {
            assert_eq!(argument["target"], "ex.rt.Quantity");
            assert_eq!(argument["cardinality"]["required"], true);
        }
        for axiom in [LTV_PRINCIPAL, LTV_APPRAISED] {
            let entry = import.loss_report.entry(&SourceElement::definition("owl.axiom", axiom)).unwrap();
            let disposition = &entry.disposition;
            if closed {
                assert!(matches!(disposition, Disposition::Mapped { degraded: Some(d), .. } if d.code == "format.owl.filler_scoped"), "{axiom}: {disposition:?}");
            } else {
                assert!(matches!(disposition, Disposition::Deferred { code, .. } if code == "format.owl.filler_scoped"), "{axiom}: {disposition:?}");
            }
        }
        let owns = link(&interfaces, "ex.rt.Holder", "owns").unwrap();
        assert_eq!(owns["cardinality"]["to"], "many");
    });
}

#[test]
#[rustfmt::skip]
fn owl_dag_blank_node_blowup_is_refused_within_budget() {
    crate::assert_hegel(4, |tc| {
        let depth = tc.draw(gs::integers::<u32>().min_value(24).max_value(29));
    use std::fmt::Write as _;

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
    writeln!(nt,"_:b{depth} <https://example.org/onto/Ratios/leaf> \"x\" .").unwrap();
    let config = ratios_config(nt.as_bytes(), WitnessPolicy::Open);
    let import = OwlReader.import(
        OwlGraph {
            path: "ratios.nt",
            bytes: nt.as_bytes(),
        },
        &config,
    );
    assert!(
        import
            .diagnostics
            .iter()
            .any(|d| d.message.contains("rendering size limit")),
        "{:?}",
        import.diagnostics
    );
    });
}
