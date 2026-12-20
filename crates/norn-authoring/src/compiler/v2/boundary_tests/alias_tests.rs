use norn_ir::Multiplicity;
use norn_ir::v2::ty::{CoreType, IntRange};

use super::super::{ObjectDecl, Options, Outcome, Output, Payload, compile_module_graph};
use super::{INTENT_ORIGIN, expect_err, expect_ok, goal_parent};

const ITEM: &str = r#"export const app = Norn.domain({ namespace: "lab", version: "1.0.0", scope: ["org","environment"], access: "lab.ops" })
export const ops = Norn.access(app, { id: "ops", roles: ["clerk"] })"#;

fn item(output: &Output) -> &ObjectDecl {
    output
        .definitions
        .iter()
        .find_map(|def| {
            if let Payload::Object(object) = &def.payload
                && object.name.0 == "lab.Item"
            {
                Some(object.as_ref())
            } else {
                None
            }
        })
        .unwrap_or_else(|| panic!("missing lab.Item"))
}

fn check_item(files: &[(&str, &str)], check: impl Fn(&ObjectDecl)) {
    let mut files = files.to_vec();
    let options = Options::default();
    for _ in 0..2 {
        check(item(&expect_ok(&files, &options)));
        let Ok(Outcome::Ok(graph)) = compile_module_graph(&files, &options) else {
            panic!("could not compile the connected graph");
        };
        check(item(&graph));
        files.reverse();
    }
}

fn rejected(files: &[(&str, &str)], code: &str) {
    let mut files = files.to_vec();
    for _ in 0..2 {
        let diagnostics = expect_err(&files, &Options::default());
        assert!(
            diagnostics.iter().any(|d| d.code == code),
            "{diagnostics:#?}"
        );
        files.reverse();
    }
}

#[test]
fn imported_types_keep_the_bounds_and_sdk_names_from_their_source() {
    let origin = r#"import { Norn, T as Ty } from "@norn/authoring/v2"
const cap = 1
export const Shared = Ty.int({ lo: 0, hi: cap })
export const Alias = Shared"#;
    let other = r#"import { Norn } from "@norn/authoring/v2"
export const substitute = 100"#;
    let consumer = format!(
        r#"import {{ Norn, T }} from "@norn/authoring/v2"
import {{ substitute as cap }} from "./other"
import {{ Alias }} from "./origin"
const Local = Alias
{ITEM}
export const Item = Norn.object(app, {{
  name: "Item", implements: ["core.Entity"],
  properties: {{ direct: Alias, local: Local, wrapped: T.option(Local), caller: T.int({{ lo: 0, hi: cap }}) }},
}})"#
    );
    let other_file = ("/lab/other.ts", other);
    let consumer_file = ("/lab/consumer.ts", consumer.as_str());
    check_item(
        &[("/lab/origin.ts", origin), other_file, consumer_file],
        |row| {
            let bounded = CoreType::Int(IntRange { lo: 0, hi: 1 });
            for field in ["direct", "local"] {
                assert_eq!(row.properties.get(field).map(|p| &p.ty), Some(&bounded));
            }
            let wrapped = CoreType::Option {
                inner: Box::new(bounded),
            };
            let caller = CoreType::Int(IntRange { lo: 0, hi: 100 });
            assert_eq!(row.properties.get("wrapped").map(|p| &p.ty), Some(&wrapped));
            assert_eq!(row.properties.get("caller").map(|p| &p.ty), Some(&caller));
        },
    );
    for decl in ["", "const cap = a\nconst a = cap"] {
        let bad = origin.replace("const cap = 1", decl);
        rejected(
            &[("/lab/origin.ts", &bad), other_file, consumer_file],
            "NORN-V2-LITERAL",
        );
    }
}

#[test]
fn transitive_aliases_keep_nested_types_in_their_defining_scope() {
    let bounds = r#"import { Norn } from "@norn/authoring/v2"
const raw = 2
export const limit = raw"#;
    let origin = r#"import { Norn, T as Ty } from "@norn/authoring/v2"
import { limit as cap } from "./bounds"
const Inner = Ty.int({ lo: 0, hi: cap })
const Spec = { maxLen: cap }
export const Shared = Ty.list(Inner, Spec)
export const Alias = Shared"#;
    let mid = r#"import { Norn } from "@norn/authoring/v2"
import { Alias as Step } from "./origin"
export const ReExport = Step"#;
    let consumer = format!(
        r#"import {{ Norn }} from "@norn/authoring/v2"
import {{ ReExport }} from "./mid"
const cap = 100
const Local = ReExport
{ITEM}
export const Item = Norn.object(app, {{ name: "Item", implements: ["core.Entity"], properties: {{ items: Local }} }})"#
    );
    check_item(
        &[
            ("/bounds.ts", bounds),
            ("/origin.ts", origin),
            ("/mid.ts", mid),
            ("/consumer.ts", &consumer),
        ],
        |row| {
            let nested = CoreType::List {
                elem: Box::new(CoreType::Int(IntRange { lo: 0, hi: 2 })),
                max_len: 2,
            };
            assert_eq!(row.properties.get("items").map(|p| &p.ty), Some(&nested));
        },
    );
}

#[test]
fn protected_properties_reject_repeated_declarations_but_allow_nested_markings() {
    let origin = r#"import { Norn, T as Ty, marking as mark } from "@norn/authoring/v2"
const Inner = mark("lab.restricted", Ty.bool())
export const Wrapped = Ty.protected("lab.secret", Inner)"#;
    let item_decl = format!(
        r#"{ITEM}
export const Item = Norn.object(app, {{ name: "Item", implements: ["core.Entity"], properties: {{ flag: Wrapped }} }})"#
    );
    let consumer = format!(
        r#"import {{ Norn }} from "@norn/authoring/v2"
import {{ Wrapped }} from "./origin"
{item_decl}"#
    );
    let consumer_file = ("/lab/consumer.ts", consumer.as_str());
    check_item(&[("/lab/origin.ts", origin), consumer_file], |row| {
        let Some(flag) = row.properties.get("flag") else {
            panic!("missing flag")
        };
        assert_eq!(flag.ty, CoreType::Bool);
        let labels: Vec<_> = flag.markings.iter().map(|m| m.0.as_str()).collect();
        assert_eq!(labels, ["lab.secret", "lab.restricted"]);
    });
    let unbound = origin.replace(", marking as mark", "");
    rejected(&[("/lab/origin.ts", &unbound)], "NORN-V2-LITERAL");
    for cyclic in [
        origin.replace("Ty.bool()", "Wrapped"),
        origin.replace(", Inner)", ", Wrapped)"),
    ] {
        rejected(
            &[("/lab/origin.ts", &cyclic), consumer_file],
            "NORN-V2-LITERAL",
        );
        let local = format!("{cyclic}\n{item_decl}");
        rejected(&[("/lab/consumer.ts", &local)], "NORN-V2-LITERAL");
    }
}

#[test]
fn imported_links_use_the_declared_target_and_cardinality() {
    let base = format!(
        r#"import {{ Norn, T }} from "@norn/authoring/v2"
{ITEM}
export const ObjA = Norn.object(app, {{ name: "ObjA", implements: ["core.Entity"], properties: {{ a: T.bool() }} }})
export const ObjB = Norn.object(app, {{ name: "ObjB", implements: ["core.Entity"], properties: {{ b: T.bool() }} }})
export const manyCard = "many""#
    );
    let origin = r#"import { Norn, T } from "@norn/authoring/v2"
import { ObjA as Target } from "./base"
const card = "one"
export const SymbolLink = T.link(Target, card)
export const ClosedLink = T.link("lab.ObjA", card)"#;
    let consumer = r#"import { Norn, T } from "@norn/authoring/v2"
import { app, ObjB as Target, manyCard as card } from "./base"
import { SymbolLink, ClosedLink } from "./origin"
export const Item = Norn.object(app, { name: "Item", implements: ["core.Entity"],
  properties: { ok: T.bool() }, links: { symbolic: SymbolLink, closed: ClosedLink } })"#;
    let base_file = ("/base.ts", base.as_str());
    let consumer_file = ("/consumer.ts", consumer);
    check_item(&[base_file, ("/origin.ts", origin), consumer_file], |row| {
        for name in ["symbolic", "closed"] {
            let Some(link) = row.links.get(name) else {
                panic!("missing {name}")
            };
            assert_eq!(link.target.0, "lab.ObjA");
            assert_eq!(link.cardinality.to, Multiplicity::One);
            assert!(link.cardinality.required);
        }
    });
    let missing = origin.replace("import { ObjA as Target } from \"./base\"", "");
    rejected(
        &[base_file, ("/origin.ts", &missing), consumer_file],
        "NORN-V2-NAME",
    );
}

#[test]
fn imported_goal_specs_keep_their_parent_symbol() {
    let definitions = r#"import { Norn } from "@norn/authoring/v2"
import { Alias as Target } from "./origin"
export const GoalSpec = { id: "child", name: "Child", priorityTier: "operational_target", scopeOwner: "ops", parent: Target }"#;
    let consumer = r#"import { Norn } from "@norn/authoring/v2"
import { app } from "./origin"
import { GoalSpec } from "./spec"
export const Target = Norn.goal(app, { id: "other", name: "Other", priorityTier: "operational_target", scopeOwner: "ops" })
export const Child = Norn.goal(app, GoalSpec)"#;
    let mut files = [
        ("/origin.ts", INTENT_ORIGIN),
        ("/spec.ts", definitions),
        ("/consumer.ts", consumer),
    ];
    for _ in 0..2 {
        let output = expect_ok(&files, &Options::default());
        assert_eq!(goal_parent(&output, "ops.child"), Some("ops.origin"));
        files.reverse();
    }
    let missing = definitions.replace("import { Alias as Target } from \"./origin\"", "");
    rejected(
        &[
            ("/origin.ts", INTENT_ORIGIN),
            ("/spec.ts", &missing),
            ("/consumer.ts", consumer),
        ],
        "NORN-V2-INTENT",
    );
}
