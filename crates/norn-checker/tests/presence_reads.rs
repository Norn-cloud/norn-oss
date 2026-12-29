use std::collections::{BTreeMap, BTreeSet};

use norn_checker::v2_ext::law_flow::{Binding, Bindings, Writes, Written, only_presence};
use norn_core::{CoreEnv, ErrorCode, admit_core};
use norn_ir::v2::core::{CoreProgram, ReadPath, ReadSource};
use norn_ir::v2::label::LabelSet;
use norn_ir::v2::ty::CoreType;
use serde_json::json;

type Failure = Box<dyn std::error::Error>;

const OTHER: u8 = 9;

fn read(id: u8, property: &str) -> serde_json::Value {
    json!({
        "id": id, "ty": {"kind": "option", "inner": {"kind": "int", "lo": 0, "hi": 9}},
        "op": {"kind": "read", "path": {"alias": "self", "property": property}}
    })
}

fn asked(id: u8, of: u8) -> serde_json::Value {
    json!({
        "id": id, "ty": {"kind": "bool"},
        "op": {"kind": "un", "fun": "is-some", "arg": of}
    })
}

fn law(other: u8) -> Result<CoreProgram, Failure> {
    let compared = json!({"result": 4, "lets": [
        read(2, "amount"),
        {"id": 3, "ty": {"kind": "option", "inner": {"kind": "int", "lo": 0, "hi": 9}},
         "op": {"kind": "const", "value": {"kind": "none"}}},
        {"id": 4, "ty": {"kind": "bool"},
         "op": {"kind": "bin", "fun": "eq", "lhs": 2, "rhs": 3}}
    ]});
    let present = json!({"result": 5, "lets": [read(other, "count"), asked(5, other)]});
    Ok(serde_json::from_value(json!({"params": [], "body": {
        "result": 6,
        "lets": [
            read(0, "amount"),
            asked(1, 0),
            {"id": 6, "ty": {"kind": "bool"},
             "op": {"kind": "if", "cond": 1, "then": compared, "otherwise": present}}
        ]
    }}))?)
}

fn paths(found: BTreeSet<ReadPath>) -> Vec<String> {
    let named = |path: ReadPath| path.property.as_str().to_owned();
    found.into_iter().map(named).collect()
}

#[test]
fn a_repeated_value_id_is_refused_and_leaves_every_read_counted() -> Result<(), Failure> {
    let number: CoreType = serde_json::from_value(json!({"kind": "int", "lo": 0, "hi": 9}))?;
    let written = |property: &str| {
        let written = Written {
            label: LabelSet::default(),
            program: None,
            output: Some(number.clone()),
        };
        (("row".to_owned(), property.to_owned()), written)
    };
    let writes: Writes = ["amount", "count"].into_iter().map(written).collect();
    let bindings = [Binding {
        name: "row",
        object_type: "sample.Item",
        group: "sample.Item",
        produced: false,
    }];
    let shape = Bindings::new(&bindings, &[], &|_| Vec::new());
    let env = CoreEnv {
        aliases: BTreeMap::from([("self".to_owned(), ReadSource::Snapshot)]),
        budget: 10_000,
    };
    for other in [OTHER, 0, 1, 2, 3, 4, 5, 6] {
        let law = law(other)?;
        let found = paths(only_presence(&law, ("self", "row"), &writes, &shape));
        let refused = admit_core(law, &env).err().map(|error| error.code);
        if other == OTHER {
            assert_eq!((found, refused), (vec!["count".to_owned()], None));
        } else {
            let repeated = Some(ErrorCode::Redefined);
            assert_eq!((found, refused), (Vec::new(), repeated), "{other}");
        }
    }
    Ok(())
}
