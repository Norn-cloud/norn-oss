//! Exercise the real CLI against four brownfield formats.

use std::{fs, path::Path, process::Command};

use norn_testkit::finite::check_oracle;
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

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

const ORDERS: &str = "id,customer_id,status,total,active\n1,1,\"new, pending\",1.25,true\n2,1,complete,2.50,false\n3,2,complete,,true\n4,1,complete,1.25,false\n5,2,\"new, pending\",2.50,true\n";

const TSV: &str = "id\tname\r\n1\tAda\r\n2\tGrace\r\n";

const PG: &str = "CREATE TABLE balances (customer_id BIGINT NOT NULL, period_date DATE NOT NULL, UNIQUE NULLS NOT DISTINCT (customer_id, period_date));";

const SQLITE: &str = r#"
import sqlite3
db = sqlite3.connect('source.sqlite')
db.execute('PRAGMA journal_mode = WAL')
db.executescript(open('schema.sql').read())
db.executescript("CREATE TABLE shipments (id INTEGER PRIMARY KEY, order_id INTEGER REFERENCES orders(id)); CREATE TABLE wares (code TEXT PRIMARY KEY, label TEXT); INSERT INTO wares VALUES (NULL, 'a'), ('B', 'b')")
db.executescript("INSERT INTO customers VALUES (1); INSERT INTO orders VALUES (1, 1, 'complete', 12.34, 1.25, '2026-01-01', '2026-01-01T00:00:00Z', '2026-01-01T01:00:00Z')")
db.close()
"#;

#[allow(clippy::disallowed_methods, reason = "spawns the CLI")]
fn run(program: &str, cwd: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new(program).current_dir(cwd).args(args).output()?;
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}\n{err}");
    Ok(String::from_utf8(output.stdout)?)
}

fn cli(cwd: &Path, args: &str, extra: &[&str]) -> Result<String> {
    let args: Vec<&str> = args.split(' ').chain(extra.iter().copied()).collect();
    run(env!("CARGO_BIN_EXE_norn"), cwd, &args)
}

fn fixtures(path: &Path) -> Result<()> {
    fs::create_dir(path.join("delimited"))?;
    for (file, text) in [
        ("delimited/customers.tsv", TSV),
        ("delimited/orders.csv", ORDERS),
        ("schema.sql", DDL),
        ("pg.sql", PG),
        ("schema.yaml", OSSIE),
    ] {
        fs::write(path.join(file), text)?;
    }
    run("python3", path, &["-c", SQLITE]).map(drop)
}

type Row = (&'static str, Option<&'static str>, Option<u64>);

fn draft_round_trip(path: &Path, (input, confidence, samples): Row) -> Result<()> {
    let intro = format!("source introspect {input} --namespace brownfield");
    let before = fs::read_dir(path)?.count();
    let json = cli(path, &intro, &["--json"])?;
    let again = cli(path, &intro, &["--json"])?;
    assert_eq!((&json, fs::read_dir(path)?.count()), (&again, before));
    let report: Value = serde_json::from_str(&json)?;
    let ts = report["typescript"].as_str().ok_or("missing TypeScript")?;
    assert_eq!(ts.trim_end(), cli(path, &intro, &[])?.trim_end());
    let expected = match confidence {
        Some(c) => {
            json!({"/tables/1/links/0/confidence": c, "/tables/1/sourceSchema/sampleRows": samples})
        }
        None => {
            json!({"/tables/0/synthesizedIdentity": null, "/tables/0/sourceSchema/primaryKey": ["customer_id", "period_date"]})
        }
    };
    for (pointer, want) in expected.as_object().into_iter().flatten() {
        assert_eq!(report.pointer(pointer), Some(want), "{input} {pointer}");
    }
    let literals = report.pointer("/tables/1/sourceSchema/columns/2/literals");
    let enumerated = matches!(input, "delimited" | "schema.sql" | "source.sqlite");
    let listed = literals == Some(&json!(["complete", "new, pending"]));
    assert!(!enumerated || listed, "{input}: {literals:?}");
    let mut typed =
        "Norn.decimal(4)|Norn.decimal(2)|Norn.date()|Norn.timestamp(\"utc\")".split('|');
    let sql = matches!(input, "schema.sql" | "source.sqlite");
    assert!(!sql || typed.all(|want| ts.contains(want)), "{ts}");
    let warned = report["warnings"].to_string().contains("Decimal");
    assert_eq!(warned, !matches!(input, "schema.yaml" | "pg.sql"));
    let anchored = ts.contains("implements: [\"core.Observation\"]");
    assert!(anchored && ts.contains("role: \"happening\""), "{ts}");
    cli(path, &intro, &["--out", "draft.ts"])?;
    assert_eq!(fs::read_to_string(path.join("draft.ts"))?, ts);
    cli(path, "fmt --check draft.ts", &[])?;
    cli(path, "compile draft.ts --org org_demo --env dev", &[])?;
    let check = "check --source draft.ts --base std --strict-anchoring --format compact --org org_demo --env dev";
    let checked: Value = serde_json::from_str(&cli(path, check, &[])?)?;
    let findings = checked["diagnostics"].as_array().ok_or("no diagnostics")?;
    let clean = findings.iter().all(|f| f["severity"] != "error");
    assert!(checked["admitted"] == true && clean, "{checked}");
    Ok(())
}

#[test]
fn oracle_drafts_compile_check_and_report_deterministically() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let path = workspace.path();
    fixtures(path)?;
    let sqlite_before = fs::read(path.join("source.sqlite"))?;
    let rows: [Row; 5] = [
        ("delimited", Some("candidate"), Some(5)),
        ("schema.sql", Some("high"), None),
        ("source.sqlite", Some("high"), Some(1)),
        ("schema.yaml", Some("high"), None),
        ("pg.sql", None, None),
    ];
    check_oracle(rows, |row| draft_round_trip(path, row))?;
    let ext = tempfile::tempdir()?;
    let ext_out = ext.path().join("draft.ts").to_string_lossy().into_owned();
    let intro = "source introspect schema.sql --namespace brownfield --out";
    cli(path, intro, &[&ext_out])?;
    assert!(fs::read_to_string(&ext_out)?.contains("implements: [\"core.Observation\"]"));
    assert_eq!(fs::read(path.join("source.sqlite"))?, sqlite_before);
    Ok(())
}

#[test]
fn oracle_v2_drafts_match_goldens_and_are_admitted() -> Result<()> {
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/brownfield_v2");
    let workspace = tempfile::tempdir()?;
    let (g, path) = (golden.as_path(), workspace.path());
    fixtures(path)?;
    let rows = [
        (g, "source", "dir"),
        (g, "source/orders.jsonl", "jsonl"),
        (path, "source.sqlite", "sqlite"),
        (g, "edge", "edge"),
    ];
    check_oracle(rows, |(cwd, input, name)| -> Result<()> {
        let args = format!("source introspect {input} --v2 --namespace shop --json");
        let mut report: Value = serde_json::from_str(&cli(cwd, &args, &[])?)?;
        let ts = report["typescript"].take();
        if name == "edge" {
            let marks = report["markings"].as_array().cloned().unwrap_or_default();
            let found: Vec<&Value> = marks.iter().map(|m| &m["detector"]).collect();
            let want = (json!(["national_id", "payment_card", "iban"]), json!([]));
            assert_eq!((json!(found), report["quarantine"].clone()), want);
        }
        let read = |ext: &str| fs::read_to_string(golden.join(format!("{name}.{ext}")));
        let want: Value = serde_json::from_str(&read("json")?)?;
        let golden_ts = read("ts")?;
        assert_eq!(ts.as_str(), Some(golden_ts.as_str()), "{input}");
        assert_eq!(report, want, "{input}");
        fs::write(path.join("draft.ts"), ts.as_str().unwrap_or_default())?;
        let check =
            "check --source draft.ts --foundation --strict-anchoring --org o --env e --json";
        let checked: Value = serde_json::from_str(&cli(path, check, &[])?)?;
        assert_eq!(checked["admitted"], true, "{input}: {checked}");
        Ok(())
    })
}
