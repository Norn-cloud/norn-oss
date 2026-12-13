//! Exercise the real CLI against four brownfield formats.

use std::{fs, path::Path, process::Command};

use norn_testkit::hegel::{self, generators as gs};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn assert_hegel(cases: u64, mut property: impl FnMut(hegel::TestCase) -> Result<()>) {
    use hegel::{Database, HealthCheck, Hegel, Settings};
    let settings = Settings::new()
        .test_cases(cases)
        .database(Database::Disabled)
        .suppress_health_check([HealthCheck::TooSlow]);
    Hegel::new(|tc| {
        let outcome = property(tc);
        assert!(outcome.is_ok(), "{outcome:?}");
    })
    .settings(settings)
    .run();
}

const DDL: &str = "CREATE TABLE IF NOT EXISTS customers (id BIGINT PRIMARY KEY);
CREATE TABLE orders (id INTEGER PRIMARY KEY,
  customer_id BIGINT NOT NULL REFERENCES customers(id),
  status TEXT CHECK (status IN ('new, pending', 'complete')),
  total DECIMAL(12, 4), tax NUMERIC(16, 2) NOT NULL,
  ordered_on DATE NOT NULL, created_at DATETIME NOT NULL, updated_at TIMESTAMP);
";

const OSSIE: &str = "models:
  - name: customers
  - name: orders
    columns:
      id: integer
      customer_id: integer
    joins:
      customer_id: customers
";

#[allow(
    clippy::disallowed_methods,
    reason = "integration test invokes the compiled norn CLI binary"
)]
fn cli(path: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new(env!("CARGO_BIN_EXE_norn"))
        .current_dir(path)
        .args(args)
        .output()?;
    assert!(
        output.status.success(),
        "{args:?}\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

#[allow(
    clippy::disallowed_methods,
    reason = "integration test creates a checkpointed SQLite fixture via python3"
)]
fn fixtures(path: &Path) -> Result<()> {
    fs::create_dir(path.join("delimited"))?;
    fs::write(
        path.join("delimited/customers.tsv"),
        "id\tname\r\n1\tAda\r\n2\tGrace\r\n",
    )?;
    fs::write(
        path.join("delimited/orders.csv"),
        "id,customer_id,status,total,active\n1,1,\"new, pending\",1.25,true\n2,1,complete,2.50,false\n3,2,complete,,true\n4,1,complete,1.25,false\n5,2,\"new, pending\",2.50,true\n",
    )?;
    fs::write(path.join("schema.sql"), DDL)?;
    fs::write(
        path.join("pg.sql"),
        "CREATE TABLE balances (customer_id BIGINT NOT NULL, period_date DATE NOT NULL, UNIQUE NULLS NOT DISTINCT (customer_id, period_date));",
    )?;
    fs::write(path.join("schema.yaml"), OSSIE)?;
    let output = Command::new("python3").current_dir(path).args(["-c", r#"
import sqlite3
db = sqlite3.connect('source.sqlite')
db.execute('PRAGMA journal_mode = WAL')
db.executescript(open('schema.sql').read())
db.executescript("CREATE TABLE shipments (id INTEGER PRIMARY KEY, order_id INTEGER REFERENCES orders(id)); CREATE TABLE wares (code TEXT PRIMARY KEY, label TEXT); INSERT INTO wares VALUES (NULL, 'a'), ('B', 'b')")
db.executescript("INSERT INTO customers VALUES (1); INSERT INTO orders VALUES (1, 1, 'complete', 12.34, 1.25, '2026-01-01', '2026-01-01T00:00:00Z', '2026-01-01T01:00:00Z')")
db.close()
"#]).output()?;
    assert!(
        output.status.success(),
        "SQLite fixture creation failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[rustfmt::skip]
#[test]
fn oracle_drafts_compile_check_and_report_deterministically() {
    assert_hegel(15, |tc| {
    let workspace = tempfile::tempdir()?;
    let path = workspace.path();
    fixtures(path)?;
    let sqlite_before = fs::read(path.join("source.sqlite"))?;
    let (input, confidence, samples) = tc.draw(gs::sampled_from([
        ("delimited", Some("candidate"), Some(5)),
        ("schema.sql", Some("high"), None),
        ("source.sqlite", Some("high"), Some(1)),
        ("schema.yaml", Some("high"), None),
        ("pg.sql", None, None),
        ].as_slice()));
    {
        let args = ["source", "introspect", input, "--namespace", "brownfield"];
        let json_args = [args.as_slice(), &["--json"]].concat();
        let before = fs::read_dir(path)?.count();
        let json = cli(path, &json_args)?;
        assert_eq!(json, cli(path, &json_args)?);
        assert_eq!(fs::read_dir(path)?.count(), before);
        let report: Value = serde_json::from_str(&json)?;
        let ts = report["typescript"].as_str().ok_or("missing TypeScript")?;
        assert_eq!(ts.trim_end(), cli(path, &args)?.trim_end());
        let ptr = |p| report.pointer(p);
        if let Some(conf) = confidence {
            assert_eq!(ptr("/tables/1/links/0/confidence"), Some(&json!(conf)));
            assert_eq!(
                ptr("/tables/1/sourceSchema/sampleRows"),
                Some(&json!(samples))
            );
        } else {
            assert_eq!(ptr("/tables/0/synthesizedIdentity"), Some(&Value::Null));
            assert_eq!(
                ptr("/tables/0/sourceSchema/primaryKey"),
                Some(&json!(["customer_id", "period_date"]))
            );
        }
        if matches!(input, "delimited" | "schema.sql" | "source.sqlite") {
            assert_eq!(
                ptr("/tables/1/sourceSchema/columns/2/literals"),
                Some(&json!(["complete", "new, pending"]))
            );
        }
        if matches!(input, "schema.sql" | "source.sqlite") {
            for want in [
                "Norn.decimal(4)",
                "Norn.decimal(2)",
                "Norn.date()",
                "Norn.timestamp(\"utc\")",
            ] {
                assert!(ts.contains(want), "missing {want}:\n{ts}");
            }
        }
        let warn = report["warnings"].to_string().contains("Decimal");
        assert_eq!(warn, !matches!(input, "schema.yaml" | "pg.sql"));
        assert!(
            ts.contains("implements: [\"core.Observation\"]") && ts.contains("role: \"happening\"")
        );
        cli(path, &[args.as_slice(), &["--out", "draft.ts"]].concat())?;
        assert_eq!(fs::read_to_string(path.join("draft.ts"))?, ts);
        cli(path, &["fmt", "--check", "draft.ts"])?;
        let scope = ["--org", "org_demo", "--env", "dev"];
        cli(path, &[["compile", "draft.ts"].as_slice(), &scope].concat())?;
        let check = [
            "check",
            "--source",
            "draft.ts",
            "--base",
            "std",
            "--strict-anchoring",
            "--format",
            "compact",
        ];
        let checked: Value =
            serde_json::from_str(&cli(path, &[check.as_slice(), &scope].concat())?)?;
        assert_eq!(checked["admitted"].as_bool(), Some(true), "{checked}");
        assert!(
            checked["diagnostics"]
                .as_array()
                .is_some_and(|d| d.iter().all(|f| f["severity"] != "error")),
            "{checked}"
        );
    }
    let ext = tempfile::tempdir()?;
    let ext_out = ext.path().join("draft.ts").to_string_lossy().into_owned();
    let args = [
        "source",
        "introspect",
        "schema.sql",
        "--namespace",
        "brownfield",
        "--out",
        &ext_out,
    ];
    cli(path, &args)?;
    assert!(fs::read_to_string(&ext_out)?.contains("implements: [\"core.Observation\"]"));
    assert_eq!(fs::read(path.join("source.sqlite"))?, sqlite_before);
    Ok(())
    });
}

#[rustfmt::skip]
#[test]
fn oracle_v2_drafts_match_goldens_and_are_admitted() {
    assert_hegel(12, |tc| {
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/brownfield_v2");
    let workspace = tempfile::tempdir()?;
    let path = workspace.path();
    fixtures(path)?;
    let (cwd, input, name) = tc.draw(gs::sampled_from([
        (golden.as_path(), "source", "dir"),
        (golden.as_path(), "source/orders.jsonl", "jsonl"),
        (path, "source.sqlite", "sqlite"),
        (golden.as_path(), "edge", "edge"),
        ].as_slice()));
    {
        let args = format!("source introspect {input} --v2 --namespace shop --json");
        let args: Vec<&str> = args.split(' ').collect();
        let mut report: Value = serde_json::from_str(&cli(cwd, &args)?)?;
        let ts = report["typescript"].take();
        if name == "edge" {
            let marks = report["markings"].as_array().cloned().unwrap_or_default();
            let found: Vec<&Value> = marks.iter().map(|m| &m["detector"]).collect();
            let want = (json!(["national_id", "payment_card", "iban"]), json!([]));
            assert_eq!((json!(found), report["quarantine"].clone()), want);
        }
        let read = |ext: &str| fs::read_to_string(golden.join(format!("{name}.{ext}")));
        let want: Value = serde_json::from_str(&read("json")?)?;
        assert_eq!(
            (ts.as_str(), &report),
            (Some(read("ts")?.as_str()), &want),
            "{input}"
        );
        fs::write(path.join("draft.ts"), ts.as_str().unwrap_or_default())?;
        let check =
            "check --source draft.ts --foundation --strict-anchoring --org o --env e --json";
        let check: Vec<&str> = check.split(' ').collect();
        let checked: Value = serde_json::from_str(&cli(path, &check)?)?;
        assert_eq!(checked["admitted"], true, "{input}: {checked}");
    }
    Ok(())
    });
}
