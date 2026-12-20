use norn_authoring::{EnvelopeOptions, v2};
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

const SOURCE: &str = r#"import { Norn, T } from "@norn/authoring/v2"
export const ops = Norn.domain({ namespace:"ops", version:"1.0.0", scope:["org","environment"], access:"ops.read", timezone:"UTC" })
export const Ticket = Norn.object(ops, {
  name:"Ticket", implements:["core.Process"],
  properties:{subject:T.text({maxBytes:80}), internal_ref:T.text({maxBytes:30}), severity:T.enum(["low","high"])},
  title:"Tickets", description:"Service requests", titleProperty:"subject",
  summaryColumns:["subject","severity"],
  fields:{subject:{label:"Subject"},internal_ref:{technical:true}, severity:{values:{high:{label:"Urgent",tone:"critical"}}}},
})
export const tickets = Norn.view(ops,{
  id:"tickets",from:Ticket,
  select:{heading:t=>t.subject,level:t=>t.severity,reference:t=>t.internal_ref},
  title:"Inbox", titleProperty:"heading", summaryColumns:["heading","level"],
  fields:{level:{label:"Priority"},reference:{hidden:true}},
  orderBy:[{column:"heading"}],limit:{default:10,max:20},
})
export const read = Norn.access(ops, {id:"read", roles:["operator"]})
"#;

fn authored() -> TestResult<Vec<Value>> {
    let v2::Outcome::Ok(output) =
        v2::compile_source("/tickets.ts", SOURCE, &v2::Options::default())
            .map_err(|error| format!("{error:?}"))?
    else {
        return Err("display metadata rejected".into());
    };
    Ok(v2::envelopes(&output, &EnvelopeOptions::default())?)
}

fn check(docs: &[Value]) -> TestResult<Vec<String>> {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(json!(docs))?;
    Ok(
        norn_checker::v2_ext::check(&artifacts, &[super::process_interface()?])
            .into_iter()
            .map(|d| d.message)
            .collect(),
    )
}

#[test]
fn presentation_is_bound_to_the_declared_columns() -> TestResult<()> {
    let docs = authored()?;
    let display = docs
        .iter()
        .filter_map(|doc| doc.pointer("/payload/extensions/norn.v2~11.0.0"))
        .find(|ext| ext.get("views").is_some())
        .ok_or("missing views")?;
    assert_eq!(
        display.pointer("/object/presentation/title"),
        Some(&json!("Tickets"))
    );
    assert_eq!(
        display.pointer("/object/presentation/fields/severity/values/high/label"),
        Some(&json!("Urgent"))
    );
    assert_eq!(
        display.pointer("/views/0/presentation/fields/reference/hidden"),
        Some(&json!(true))
    );
    assert_eq!(
        display.pointer("/views/0/presentation/titleProperty"),
        Some(&json!("heading"))
    );
    assert_eq!(check(&docs)?, Vec::<String>::new());
    for (field, invalid, message) in [
        (
            "/object/presentation/titleProperty",
            json!("internal_ref"),
            "visible scalar",
        ),
        (
            "/object/presentation/fields/severity/values",
            json!({"other":{"label":"Other"}}),
            "enum value",
        ),
        (
            "/views/0/select/0/value/path/property",
            json!("absent"),
            "requires a stored property",
        ),
        (
            "/views/0/presentation/titleProperty",
            json!("subject"),
            "visible scalar",
        ),
        (
            "/views/0/presentation/summaryColumns",
            json!(["reference"]),
            "visible scalar",
        ),
        (
            "/views/0/presentation/fields",
            json!({"missing":{"label":"Bad"}}),
            "unknown display field",
        ),
    ] {
        let mut forged = docs.clone();
        let pointer = format!("/payload/extensions/norn.v2~11.0.0{field}");
        *forged
            .iter_mut()
            .find_map(|doc| doc.pointer_mut(&pointer))
            .ok_or("missing field")? = invalid;
        let errors = check(&forged)?;
        assert!(
            errors.iter().any(|error| error.contains(message)),
            "{field}: {errors:?}"
        );
    }
    Ok(())
}

#[test]
fn malformed_display_sources_are_not_silently_discarded() -> TestResult<()> {
    for (before, after) in [
        (
            "titleProperty:\"subject\"",
            "titleProperty:\"internal_ref\"",
        ),
        ("heading\",\"level", "heading\",\"heading"),
        ("titleProperty:\"heading\"", "titleProperty:\"reference\""),
        ("critical", "unregistered"),
        ("high:{label", "medium:{label"),
        ("internal_ref:{technical", "typo:{technical"),
        ("label:\"Priority\"", "label:\"  \""),
        ("label:\"Subject\"", "label:\"\\u202e\""),
    ] {
        let invalid = SOURCE.replace(before, after);
        assert_ne!(invalid, SOURCE);
        let result = v2::compile_source("/tickets.ts", &invalid, &v2::Options::default())
            .map_err(|e| format!("{e:?}"))?;
        assert!(
            matches!(result, v2::Outcome::Err { diagnostics } if diagnostics.iter().any(|d| d.code == "NORN-V2-LITERAL")),
            "{after}"
        );
    }
    Ok(())
}
