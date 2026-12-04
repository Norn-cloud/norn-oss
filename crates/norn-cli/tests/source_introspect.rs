//! Exercise the real CLI against four brownfield formats.

use std::{fs, path::Path, process::Command};

use serde_json::Value;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const DDL: &str = "CREATE TABLE IF NOT EXISTS customers (id BIGINT PRIMARY KEY);
CREATE TABLE orders (id INTEGER PRIMARY KEY,
  customer_id BIGINT NOT NULL REFERENCES customers(id),
  status TEXT CHECK (status IN ('new, pending', 'complete')), total DECIMAL(12, 4));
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
    fs::write(path.join("schema.yaml"), OSSIE)?;
    let output = Command::new("python3").current_dir(path).args(["-c", r#"
import sqlite3
db = sqlite3.connect('source.sqlite')
db.execute('PRAGMA journal_mode = WAL')
db.executescript(open('schema.sql').read())
db.executescript("INSERT INTO customers VALUES (1); INSERT INTO orders VALUES (1, 1, 'complete', 12.34)")
db.close()
"#]).output()?;
    assert!(
        output.status.success(),
        "SQLite fixture creation failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn drafts_compile_check_and_report_deterministically() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let path = workspace.path();
    fixtures(path)?;
    let sqlite_before = fs::read(path.join("source.sqlite"))?;
    for (input, confidence, samples) in [
        ("delimited", "candidate", Some(5)),
        ("schema.sql", "high", None),
        ("source.sqlite", "high", Some(1)),
        ("schema.yaml", "high", None),
    ] {
        let args = ["source", "introspect", input, "--namespace", "brownfield"];
        let json_args = [args.as_slice(), &["--json"]].concat();
        let before = fs::read_dir(path)?.count();
        let json = cli(path, &json_args)?;
        assert_eq!(json, cli(path, &json_args)?);
        assert_eq!(fs::read_dir(path)?.count(), before);
        let report: Value = serde_json::from_str(&json)?;
        let typescript = report
            .get("typescript")
            .and_then(Value::as_str)
            .ok_or("missing TypeScript")?;
        assert_eq!(typescript.trim_end(), cli(path, &args)?.trim_end());
        assert_eq!(
            report.pointer("/tables/1/links/0/confidence"),
            Some(&Value::from(confidence))
        );
        assert_eq!(
            report.pointer("/tables/1/sourceSchema/sampleRows"),
            Some(&serde_json::json!(samples))
        );
        if input != "schema.yaml" {
            assert_eq!(
                report.pointer("/tables/1/sourceSchema/columns/2/literals"),
                Some(&serde_json::json!(["complete", "new, pending"]))
            );
        }
        cli(path, &[args.as_slice(), &["--out", "draft.ts"]].concat())?;
        assert_eq!(fs::read_to_string(path.join("draft.ts"))?, typescript);
        cli(path, &["fmt", "--check", "draft.ts"])?;
        let scope = ["--org", "org_demo", "--env", "dev"];
        cli(
            path,
            &["compile", "draft.ts", "--org", "org_demo", "--env", "dev"],
        )?;
        let check = ["check", "--source", "draft.ts", "--format", "compact"];
        let report: Value =
            serde_json::from_str(&cli(path, &[check.as_slice(), &scope].concat())?)?;
        assert_eq!(report.get("admitted").and_then(Value::as_bool), Some(true));
        assert!(
            report
                .get("diagnostics")
                .and_then(Value::as_array)
                .is_some_and(|items| {
                    items.iter().all(|finding| {
                        finding.get("severity").and_then(Value::as_str) != Some("error")
                    })
                })
        );
    }
    assert_eq!(fs::read(path.join("source.sqlite"))?, sqlite_before);
    Ok(())
}
