use std::collections::BTreeMap;

use norn_authoring::{
    BoundedVfs, DefinitionsCompileOptions, DefinitionsCompileOutcome, EnvelopeOptions, Profile,
    ProfileChecker, compile_definitions_vfs,
};
use serde_json::{Value, json};

const MEMBERS_TS: &str = r#"import { Norn } from "@norn/authoring"

export const Rate = Norn.setting({
  id: "demo.setting.tax_rate",
  title: "Tax Rate",
  version: "1.0.0",
  settingKey: "tax.rate",
  valueType: "number",
  value: "0.12",
  effectiveFrom: "2026-01-01T00:00:00Z",
  review: { state: "active" },
  scopeRequired: ["orgId"],
})

export const Source = Norn.sourceSchema({
  id: "demo.erp.source",
  title: "ERP Source",
  version: "2.1.0",
  source: { system: "erp", instance: "prod" },
  observedAt: "2026-01-01T00:00:00Z",
  adapter: { name: "erp_sync", version: "1.0.0" },
  rawMetadata: {
    uri: "s3://demo/erp/schema.json",
    sha256: "0000000000000000000000000000000000000000000000000000000000000000",
  },
  datasets: [{ id: "orders", nativeName: "orders", kind: "table" }],
  fields: [
    {
      dataset: "orders",
      name: "id",
      ordinal: 1,
      nativeType: "varchar",
      typeCandidate: { type: "string", origin: "declared" },
    },
  ],
})

export const Inner = Norn.pack({
  id: "demo.pack.inner",
  title: "Inner",
  version: "1.0.0",
  artifacts: [Rate],
})

export const Outer = Norn.pack({
  id: "demo.pack.outer",
  title: "Outer",
  version: "1.2.0-rc.1",
  provides: ["demo.tax"],
  artifacts: [
    Source,
    Inner,
    { artifactId: "demo.Invoice.max_total.law", version: "3.0.0", kind: "law" },
  ],
})
"#;

fn pack_source(name: &str, version: &str, artifacts: &str) -> String {
    format!(
        "import {{ Norn }} from \"@norn/authoring\"\n\nexport const P = Norn.pack({{\n  id: \"{name}\",\n  title: \"Pack\",\n  version: \"{version}\",\n  artifacts: [{artifacts}],\n}})\n"
    )
}

fn compile(
    files: &[(&str, &str)],
) -> Result<Vec<DefinitionsCompileOutcome>, Box<dyn std::error::Error>> {
    let checker = ProfileChecker::new(Profile::load()?);
    let mut vfs = BoundedVfs::default();
    for (path, text) in files {
        vfs.add_file(path, *text)?;
    }
    let roots: Vec<&str> = files.iter().map(|(path, _)| *path).collect();
    Ok(compile_definitions_vfs(
        &checker,
        vfs,
        &roots,
        None,
        |file| DefinitionsCompileOptions {
            envelope: EnvelopeOptions {
                scope: BTreeMap::from([
                    ("environmentId".to_owned(), "dev".to_owned()),
                    ("orgId".to_owned(), "org_demo".to_owned()),
                ]),
                source_path: file.trim_start_matches('/').to_owned(),
                registry_package_path: None,
            },
            ..DefinitionsCompileOptions::default()
        },
    )?)
}

fn pin_of(artifact: &Value) -> Value {
    json!({
        "artifactId": artifact.get("artifactId"),
        "kind": artifact.get("kind"),
        "version": artifact.get("version"),
    })
}

#[test]
fn pack_lowers_handles_and_pins_to_a_composition_business_pack()
-> Result<(), Box<dyn std::error::Error>> {
    let outcomes = compile(&[("/app/members.ts", MEMBERS_TS)])?;
    let Some(DefinitionsCompileOutcome::Ok(out)) = outcomes.first() else {
        return Err(format!("expected members.ts to compile, got {outcomes:?}").into());
    };
    let by_id = |id: &str| {
        out.artifacts
            .iter()
            .find(|a| a.get("artifactId").and_then(Value::as_str) == Some(id))
            .ok_or_else(|| format!("missing artifact {id}"))
    };
    let rate = by_id("demo.setting.tax_rate")?;
    let source = by_id("demo.erp.source")?;
    let inner = by_id("demo.pack.inner")?;
    let outer = by_id("demo.pack.outer")?;

    assert_eq!(inner.get("kind"), Some(&json!("business_pack")));
    assert_eq!(
        inner.get("payload"),
        Some(&json!({
            "packId": "demo.pack.inner",
            "packVersion": "1.0.0",
            "packKind": "composition",
            "artifacts": [pin_of(rate)],
        }))
    );
    assert_eq!(
        outer.get("payload"),
        Some(&json!({
            "packId": "demo.pack.outer",
            "packVersion": "1.2.0-rc.1",
            "packKind": "composition",
            "provides": ["demo.tax"],
            "artifacts": [
                pin_of(source),
                pin_of(inner),
                { "artifactId": "demo.Invoice.max_total.law", "kind": "law", "version": "3.0.0" },
            ],
        }))
    );
    assert_eq!(outer.get("namespace"), Some(&json!("demo")));
    assert_eq!(outer.get("version"), Some(&json!("1.2.0-rc.1")));
    assert_eq!(outer.get("dependencies"), Some(&json!([])));
    assert_eq!(
        out.artifacts
            .iter()
            .filter_map(|a| a.get("artifactId").and_then(Value::as_str))
            .collect::<Vec<_>>(),
        [
            "demo.setting.tax_rate",
            "demo.erp.source",
            "demo.pack.inner",
            "demo.pack.outer"
        ],
        "a handle pins its definition without emitting it twice"
    );
    Ok(())
}

#[test]
fn pack_refuses_unknown_duplicate_non_exact_and_self_members()
-> Result<(), Box<dyn std::error::Error>> {
    let law = r#"{ artifactId: "demo.Thing.rule.law", version: "1.0.0", kind: "law" }"#;
    let cases = [
        (
            "duplicate-pin.ts",
            pack_source("demo.pack.dup", "1.0.0", &format!("{law}, {law}")),
            "NORN-PACK-DUPLICATE",
        ),
        (
            "range-pin.ts",
            pack_source(
                "demo.pack.range",
                "1.0.0",
                r#"{ artifactId: "demo.Thing.rule.law", version: "^1.0.0", kind: "law" }"#,
            ),
            "NORN-PACK-VERSION",
        ),
        (
            "partial-pin.ts",
            pack_source(
                "demo.pack.partial",
                "1.0.0",
                r#"{ artifactId: "demo.Thing.rule.law", version: "1.0", kind: "law" }"#,
            ),
            "NORN-PACK-VERSION",
        ),
        (
            "range-pack.ts",
            pack_source("demo.pack.latest", "latest", law),
            "NORN-PACK-VERSION",
        ),
        (
            "self.ts",
            pack_source(
                "demo.pack.self",
                "1.0.0",
                r#"{ artifactId: "demo.pack.self", version: "1.0.0", kind: "business_pack" }"#,
            ),
            "NORN-PACK-CYCLE",
        ),
        (
            "empty.ts",
            pack_source("demo.pack.empty", "1.0.0", ""),
            "NORN-PACK-MEMBER",
        ),
        (
            "unknown-member.ts",
            pack_source("demo.pack.unknown", "1.0.0", "Pin").replace(
                "\nexport const P",
                "\nconst Pin = { artifactId: \"demo.Thing.rule.law\", version: \"1.0.0\", kind: \"law\", note: \"x\" } as const\n\nexport const P",
            ),
            "NORN-PACK-MEMBER",
        ),
        (
            "duplicate-handle.ts",
            format!(
                "{MEMBERS_TS}\nexport const Twice = Norn.pack({{ id: \"demo.pack.twice\", title: \"Twice\", version: \"1.0.0\", artifacts: [Rate, {{ artifactId: \"demo.setting.tax_rate\", version: \"1.0.0\", kind: \"setting\" }}] }})\n"
            ),
            "NORN-PACK-DUPLICATE",
        ),
    ];
    let paths: Vec<String> = cases
        .iter()
        .map(|(name, _, _)| format!("/app/{name}"))
        .collect();
    let refs: Vec<(&str, &str)> = paths
        .iter()
        .zip(&cases)
        .map(|(path, (_, text, _))| (path.as_str(), text.as_str()))
        .collect();
    let outcomes = compile(&refs)?;
    assert_eq!(outcomes.len(), cases.len());
    for ((name, _, code), outcome) in cases.iter().zip(outcomes) {
        let DefinitionsCompileOutcome::Err { diagnostics } = outcome else {
            return Err(format!("{name} unexpectedly compiled").into());
        };
        assert!(
            diagnostics.iter().any(|d| d.code == *code),
            "{name}: expected {code}, got {diagnostics:?}"
        );
    }
    Ok(())
}
