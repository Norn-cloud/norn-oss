use super::introspect::{self, Column, Reference, SampleTable, Table};
use crate::authoring::{InvocationBudget, TrustedDir, write_file_atomic};
use clap::{Args, ValueEnum};
use std::fs::{self, Metadata};
use std::path::{Component, Path, PathBuf};

const MAX_DATABASE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_FILES: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Format {
    Auto,
    Csv,
    Json,
    Sql,
    Sqlite,
    Ossie,
}

#[derive(Debug, Args)]
pub(super) struct IntrospectCli {
    #[command(flatten)]
    args: IntrospectArgs,
    /// Draft an evidence-backed `@norn/authoring/v2` module from sampled rows.
    #[arg(long)]
    v2: bool,
}

#[derive(Debug, Args)]
pub(super) struct IntrospectArgs {
    /// Source file or directory within the working directory. Use a checkpointed SQLite snapshot.
    path: PathBuf,
    /// Namespace for drafted entity types.
    #[arg(long)]
    namespace: String,
    /// Input format. Auto detects from the file extension.
    #[arg(long, value_enum, default_value = "auto")]
    format: Format,
    /// Write the TypeScript draft to this file.
    #[arg(long)]
    out: Option<PathBuf>,
    /// Print the structured report including the TypeScript draft.
    #[arg(long)]
    json: bool,
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

impl Format {
    fn resolve(self, path: &Path) -> Result<Self, String> {
        match self {
            Self::Auto => match extension(path).as_str() {
                "csv" | "tsv" => Ok(Self::Csv),
                "json" | "jsonl" | "ndjson" => Ok(Self::Json),
                "sql" => Ok(Self::Sql),
                "sqlite" | "sqlite3" | "db" => Ok(Self::Sqlite),
                "yaml" | "yml" => Ok(Self::Ossie),
                _ => Err("cannot infer source format from the extension; use --format".into()),
            },
            Self::Csv | Self::Json | Self::Sql | Self::Sqlite | Self::Ossie => Ok(self),
        }
    }
}

fn confined(root: &Path, path: &Path, allow_missing_leaf: bool) -> Result<PathBuf, String> {
    let relative = if path.is_absolute() {
        path.strip_prefix(root).map_err(|error| {
            format!("source paths must remain within the working directory: {error}")
        })?
    } else {
        path
    };
    let mut resolved = root.to_path_buf();
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        match component {
            Component::CurDir => continue,
            Component::Normal(name) => resolved.push(name),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("source paths must remain within the working directory".into());
            }
        }
        match fs::symlink_metadata(&resolved) {
            Ok(meta) if meta.is_symlink() => {
                return Err(format!("{}: symlinks are refused", resolved.display()));
            }
            Ok(_) => {}
            Err(error)
                if allow_missing_leaf
                    && components.peek().is_none()
                    && error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", resolved.display())),
        }
    }
    Ok(resolved)
}

fn metadata(path: &Path) -> Result<Metadata, String> {
    fs::symlink_metadata(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn check_file(path: &Path, limit: u64) -> Result<u64, String> {
    let meta = metadata(path)?;
    if !meta.is_file() || meta.len() > limit {
        return Err(format!(
            "{}: expected a regular file no greater than {limit} bytes",
            path.display()
        ));
    }
    Ok(meta.len())
}

fn read_text(
    dir: &TrustedDir,
    name: &Path,
    budget: &mut InvocationBudget,
) -> Result<String, String> {
    dir.try_read_regular_file_rel(name, budget)?.ok_or_else(|| {
        format!(
            "{}: source file disappeared",
            dir.display_path().join(name).display()
        )
    })
}

fn delimited(path: &Path, text: &str) -> Result<Table, String> {
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or("invalid delimited filename")?;
    let delimiter = if extension(path) == "tsv" { '\t' } else { ',' };
    introspect::read_delimited(stem, text, delimiter)
}

fn json_table(path: &Path, text: &str) -> Result<Table, String> {
    let sample = introspect::from_json(stem(path)?, text)?;
    let rows: Vec<Vec<String>> = sample
        .rows
        .into_iter()
        .map(|row| row.into_iter().map(Option::unwrap_or_default).collect())
        .collect();
    introspect::table_from_rows(&sample.name, sample.columns, &rows)
}

fn stem(path: &Path) -> Result<&str, String> {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| "invalid source filename".to_owned())
}

fn listing(path: &Path, keep: impl Fn(&Path) -> bool) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for (index, entry) in fs::read_dir(path)
        .map_err(|error| error.to_string())?
        .enumerate()
    {
        if index >= 4096 {
            return Err("source directory exceeds the 4096-entry scan bound".into());
        }
        let name = PathBuf::from(entry.map_err(|error| error.to_string())?.file_name());
        if keep(&name) {
            if files.len() == MAX_FILES {
                return Err("source directory exceeds 128 delimited files".into());
            }
            files.push(name);
        }
    }
    files.sort();
    Ok(files)
}

fn directory(path: &Path, budget: &mut InvocationBudget) -> Result<Vec<Table>, String> {
    let dir = TrustedDir::open(path)?;
    listing(path, |name| {
        matches!(extension(name).as_str(), "csv" | "tsv")
    })?
    .into_iter()
    .map(|name| delimited(&name, &read_text(&dir, &name, budget)?))
    .collect()
}

fn sqlite(path: &Path) -> Result<Vec<Table>, String> {
    check_file(path, MAX_DATABASE_BYTES)?;
    Ok(norn_api::inspect_sqlite(path)?
        .into_iter()
        .map(sqlite_table)
        .collect())
}

fn sqlite_table(catalog: norn_api::SqliteTable) -> Table {
    let mut table = Table::new(catalog.name);
    let parsed = introspect::read_sql(&catalog.ddl)
        .ok()
        .and_then(|tables| tables.into_iter().next());
    let mut keys = Vec::new();
    for column in catalog.columns {
        let position = column.primary_key_position;
        if position != 0 {
            keys.push((position, column.name.clone()));
        }
        let mut field = Column::declared(
            column.name,
            column.native_type,
            column.sample_nulls != 0 || (!column.not_null && position == 0),
        );
        field.sample_nulls = Some(column.sample_nulls);
        if let Some(declared) = parsed.as_ref().and_then(|table| {
            table
                .columns
                .iter()
                .find(|parsed| parsed.name == field.name)
        }) {
            field.literals.clone_from(&declared.literals);
        }
        table.columns.push(field);
    }
    keys.sort();
    table.primary_key = keys.into_iter().map(|(_, key)| key).collect();
    if table.primary_key.is_empty()
        && let Some(parsed) = parsed.as_ref()
        && !parsed.primary_key.is_empty()
    {
        table.primary_key.clone_from(&parsed.primary_key);
    }
    table.references = catalog
        .foreign_keys
        .into_iter()
        .map(|key| Reference {
            columns: key.columns.iter().map(|(from, _)| from.clone()).collect(),
            target: key.target,
            target_columns: key.columns.into_iter().filter_map(|(_, to)| to).collect(),
            declared: true,
        })
        .collect();
    table.sample_rows = Some(catalog.sample_rows);
    table.notes.push(
        "Column types and keys come from the SQLite catalog. Sample row values are withheld."
            .into(),
    );
    if parsed.is_none() {
        table
            .notes
            .push("The catalog SQL was outside the supported CHECK constraint subset.".into());
    }
    table
}

fn discover(path: &Path, format: Format) -> Result<Vec<Table>, String> {
    let mut budget = InvocationBudget::new();
    if metadata(path)?.is_dir() {
        if !matches!(format, Format::Auto | Format::Csv) {
            return Err("only CSV and TSV support directory inputs".into());
        }
        return directory(path, &mut budget);
    }
    let format = format.resolve(path)?;
    if matches!(format, Format::Sqlite) {
        return sqlite(path);
    }
    let parent = TrustedDir::open(path.parent().ok_or("source file has no parent")?)?;
    let name = Path::new(path.file_name().ok_or("source file has no name")?);
    let text = read_text(&parent, name, &mut budget)?;
    match format {
        Format::Csv => delimited(path, &text).map(|table| vec![table]),
        Format::Json => json_table(path, &text).map(|table| vec![table]),
        Format::Sql => introspect::read_sql(&text),
        Format::Ossie => introspect::read_ossie(&text),
        Format::Auto | Format::Sqlite => Err("expected a text source format".into()),
    }
}

const V2_FORMATS: &str = "--v2 samples rows from CSV, TSV, JSON, JSONL or SQLite sources";

fn sample_file(path: &Path, format: Format, text: &str) -> Result<SampleTable, String> {
    match format {
        Format::Csv => {
            let delimiter = if extension(path) == "tsv" { '\t' } else { ',' };
            introspect::from_delimited(stem(path)?, text, delimiter)
        }
        Format::Json => introspect::from_json(stem(path)?, text),
        Format::Auto | Format::Sql | Format::Sqlite | Format::Ossie => Err(V2_FORMATS.into()),
    }
}

fn samples(path: &Path, format: Format) -> Result<Vec<SampleTable>, String> {
    let mut budget = InvocationBudget::new();
    if metadata(path)?.is_dir() {
        if !matches!(format, Format::Auto | Format::Csv | Format::Json) {
            return Err(V2_FORMATS.into());
        }
        let kind = |name: &Path| {
            Format::Auto.resolve(name).ok().filter(|found| {
                matches!(found, Format::Csv | Format::Json)
                    && (format == Format::Auto || *found == format)
            })
        };
        let dir = TrustedDir::open(path)?;
        return listing(path, |name| kind(name).is_some())?
            .into_iter()
            .map(|name| {
                let found = kind(&name).ok_or(V2_FORMATS)?;
                sample_file(&name, found, &read_text(&dir, &name, &mut budget)?)
            })
            .collect();
    }
    let format = format.resolve(path)?;
    if format == Format::Sqlite {
        check_file(path, MAX_DATABASE_BYTES)?;
        let limit = u32::try_from(introspect::SAMPLE_LIMIT).unwrap_or(u32::MAX);
        return Ok(norn_api::sample_sqlite(path, limit)?
            .into_iter()
            .map(introspect::from_sqlite)
            .collect());
    }
    let parent = TrustedDir::open(path.parent().ok_or("source file has no parent")?)?;
    let name = Path::new(path.file_name().ok_or("source file has no name")?);
    sample_file(path, format, &read_text(&parent, name, &mut budget)?).map(|table| vec![table])
}

fn resolve_cli_output(root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

fn same_path_as_input(output: &Path, input: &Path) -> bool {
    if output == input {
        return true;
    }
    if let (Some(parent), Some(name)) = (output.parent(), output.file_name())
        && let Ok(canon_parent) = parent.canonicalize()
    {
        return canon_parent.join(name) == input;
    }
    false
}

pub(super) fn execute_cli(cli: &IntrospectCli) -> Result<(String, bool), String> {
    if !cli.v2 {
        return execute(&cli.args);
    }
    let cwd = std::env::current_dir()
        .and_then(|path| path.canonicalize())
        .map_err(|error| error.to_string())?;
    let args = &cli.args;
    let input = confined(&cwd, &args.path, false)?;
    let report = introspect::analyze(&args.namespace, samples(&input, args.format)?)?;
    let json = if args.json {
        Some(serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?)
    } else {
        None
    };
    deliver(&cwd, args, None, &input, report.typescript, json)
}

pub(super) fn execute(args: &IntrospectArgs) -> Result<(String, bool), String> {
    let root = std::env::current_dir()
        .and_then(|path| path.canonicalize())
        .map_err(|error| error.to_string())?;
    execute_in(&root, args, None)
}

fn execute_in(
    cwd: &Path,
    args: &IntrospectArgs,
    boundary_root: Option<&Path>,
) -> Result<(String, bool), String> {
    let input_root = boundary_root.unwrap_or(cwd);
    let input = confined(input_root, &args.path, false)?;
    let report = introspect::draft(&args.namespace, discover(&input, args.format)?)?;
    let json = if args.json {
        Some(serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?)
    } else {
        None
    };
    deliver(cwd, args, boundary_root, &input, report.typescript, json)
}

fn deliver(
    cwd: &Path,
    args: &IntrospectArgs,
    boundary_root: Option<&Path>,
    input: &Path,
    typescript: String,
    json: Option<String>,
) -> Result<(String, bool), String> {
    if let Some(path) = &args.out {
        let output = match boundary_root {
            Some(bound) => confined(bound, path, true)?,
            None => resolve_cli_output(cwd, path),
        };
        if extension(&output) != "ts" || same_path_as_input(&output, input) {
            return Err("--out must be a .ts file distinct from the source".into());
        }
        write_file_atomic(&output, &typescript)?;
    }
    let stdout = if let Some(json) = json {
        json
    } else if args.out.is_none() {
        typescript
    } else {
        String::new()
    };
    Ok((stdout, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempWorkspace;
    use norn_testkit::hegel::generators as gs;
    use serde_json::json;

    #[test]
    fn cli_out_allows_paths_outside_cwd_while_confined_mode_refuses_escapes() {
        crate::test_support::assert_hegel(8, |tc| {
            let escape = tc.draw(gs::from_regex("[.][.]/[a-z]{3,8}[.]ts").fullmatch(true));
            let inside_out = tc.draw(gs::from_regex("[a-z]{3,8}[.]ts").fullmatch(true));
            let ns = tc.draw(gs::from_regex("[a-z]{3,8}").fullmatch(true));
            let salary = tc.draw(gs::integers::<u32>().min_value(1).max_value(9999));
            let root_ws = TempWorkspace::new("introspect-out-root")?;
            let ext_ws = TempWorkspace::new("introspect-out-ext")?;
            let (cwd, ext) = (
                root_ws.path().canonicalize()?,
                ext_ws.path().canonicalize()?,
            );
            fs::write(
                cwd.join("employees.csv"),
                format!("id,name,salary\n1,Ada,{salary}.50\n"),
            )?;
            let rel_out = PathBuf::from("../")
                .join(ext.file_name().ok_or("missing ext dir name")?)
                .join(&inside_out);
            let abs_out = ext.join(&inside_out);
            let inside = Some(cwd.as_path());
            for (out_path, boundary, expect_ok) in [
                (abs_out.clone(), None, true),
                (rel_out, None, true),
                (abs_out, inside, false),
                (PathBuf::from(&escape), inside, false),
                (PathBuf::from(&inside_out), inside, true),
            ] {
                let args = IntrospectArgs {
                    path: PathBuf::from("employees.csv"),
                    namespace: ns.clone(),
                    format: Format::Auto,
                    out: Some(out_path.clone()),
                    json: false,
                };
                let res = execute_in(&cwd, &args, boundary);
                assert_eq!(res.is_ok(), expect_ok, "{out_path:?} {boundary:?}: {res:?}");
                if expect_ok {
                    let text = fs::read_to_string(cwd.join(&out_path))?;
                    assert!(
                        text.contains("implements: [\"core.Observation\"]")
                            && text.contains("role: \"happening\"")
                            && text.contains(&format!("name: \"{ns}.Employees\"")),
                        "{text}"
                    );
                }
            }
            Ok(())
        });
    }

    fn luhn_complete(payload: &str) -> String {
        let digits = payload
            .chars()
            .rev()
            .filter_map(|c| c.to_digit(10))
            .enumerate();
        let sum = digits.fold(0_u32, |sum, (at, digit)| {
            let weighted = if at.checked_rem(2) == Some(0) {
                digit.saturating_mul(2)
            } else {
                digit
            };
            let folded = weighted
                .checked_rem(10)
                .unwrap_or(0)
                .saturating_add(weighted.checked_div(10).unwrap_or(0));
            sum.saturating_add(folded)
        });
        let check = 10_u32
            .saturating_sub(sum.checked_rem(10).unwrap_or(0))
            .checked_rem(10)
            .unwrap_or(0);
        format!("{payload}{check}")
    }

    fn iban(account: &str) -> String {
        let rearranged = format!("WEST{account}GB00");
        let rem = rearranged
            .chars()
            .filter_map(|c| c.to_digit(36))
            .fold(0_u64, |rem, value| {
                let shifted = rem.saturating_mul(if value < 10 { 10 } else { 100 });
                shifted
                    .saturating_add(u64::from(value))
                    .checked_rem(97)
                    .unwrap_or(0)
            });
        format!("GB{:02}WEST{account}", 98_u64.saturating_sub(rem))
    }

    fn check_cli(argv: &str) -> Result<(), clap::Error> {
        let cli = <crate::Cli as clap::Parser>::try_parse_from(argv.split(' '))?;
        let out = crate::run(cli.command);
        assert_eq!(out.exit_code, 0, "{argv}\n{}\n{}", out.stdout, out.stderr);
        Ok(())
    }

    #[test]
    fn generated_ddl_drafts_type_columns_link_tables_and_check_clean() {
        crate::test_support::assert_hegel(4, |tc| {
            let parent = format!("{}_src", tc.draw(gs::from_regex("[a-z]{3,8}")));
            let scales =
                tc.draw(gs::vecs(gs::integers::<u32>().min_value(1).max_value(6)).max_size(3));
            let ws = TempWorkspace::new("introspect-ddl")?;
            let cwd = ws.path().canonicalize()?;
            let columns = scales
                .iter()
                .enumerate()
                .map(|(at, scale)| format!("amount_{at} DECIMAL(12, {scale}) NOT NULL, "));
            let ddl = format!(
                "CREATE TABLE {parent} (id BIGINT PRIMARY KEY);\nCREATE TABLE events (id INTEGER PRIMARY KEY, {parent}_id BIGINT NOT NULL REFERENCES {parent}(id), {}ordered_on DATE NOT NULL, updated_at TIMESTAMP);\n",
                columns.collect::<String>()
            );
            fs::write(cwd.join("schema.sql"), ddl)?;
            let (path, namespace) = (PathBuf::from("schema.sql"), "brownfield".to_owned());
            let mut args = IntrospectArgs {
                path,
                namespace,
                format: Format::Auto,
                out: None,
                json: true,
            };
            let report = execute_in(&cwd, &args, None)?.0;
            assert_eq!(report, execute_in(&cwd, &args, None)?.0);
            let doc: serde_json::Value = serde_json::from_str(&report)?;
            let ts = doc["typescript"].as_str().ok_or("typescript")?;
            (args.out, args.json) = (Some(PathBuf::from("draft.ts")), false);
            assert_eq!(execute_in(&cwd, &args, None)?.0, "");
            assert_eq!(fs::read_to_string(cwd.join("draft.ts"))?, ts);
            let links = [
                report.matches(r#""confidence""#).count(),
                report.matches(r#""confidence": "high""#).count(),
            ];
            assert_eq!(links, [1, 1]);
            let mut typed: Vec<String> = scales
                .iter()
                .map(|scale| format!("Norn.decimal({scale})"))
                .collect();
            typed.extend(
                [
                    "Norn.date()",
                    "Norn.timestamp(\"utc\")",
                    "implements: [\"core.Observation\"]",
                ]
                .map(String::from),
            );
            assert!(typed.iter().all(|want| ts.contains(want.as_str())), "{ts}");
            let draft = cwd.join("draft.ts").display().to_string();
            let check = format!(
                "norn check --source {draft} --base std --strict-anchoring --org org_demo --env dev"
            );
            for argv in [format!("norn fmt --check {draft}"), check] {
                check_cli(&argv)?;
            }
            Ok(())
        });
    }

    fn markings(
        sample: Result<SampleTable, String>,
    ) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        let mut report = serde_json::to_value(introspect::analyze("shop", vec![sample?])?)?;
        let found = report["markings"].as_array().into_iter().flatten();
        let found: Vec<_> = found
            .map(|m| json!([m["column"], m["detector"], m["matchedRows"]]))
            .collect();
        Ok(json!([found, report["typescript"].take()]))
    }

    #[test]
    fn v2_drafts_mark_generated_identifiers_alike_from_csv_and_jsonl_and_check_clean() {
        crate::test_support::assert_hegel(4, |tc| {
            use std::fmt::Write as _;
            let rows = tc.draw(gs::integers::<usize>().min_value(3).max_value(16));
            let (mut csv, mut jsonl) = ("id,nid,card,acct\n".to_owned(), String::new());
            for row in 0..rows {
                let nid = tc.draw(gs::from_regex("[0-9]{3}-[0-9]{2}-[0-9]{4}"));
                let card = luhn_complete(&tc.draw(gs::from_regex("[1-9][0-9]{13}")));
                let acct = iban(&tc.draw(gs::from_regex("[0-9]{14}")));
                writeln!(csv, "K{row},{nid},{card},{acct}")?;
                let line = json!({"id": format!("K{row}"), "nid": nid, "card": card, "acct": acct});
                writeln!(jsonl, "{line}")?;
            }
            let analyze_csv = || markings(introspect::from_delimited("t", &csv, ','));
            let from_csv = analyze_csv()?;
            assert_eq!(from_csv, analyze_csv()?);
            let want = json!([
                ["nid", "national_id", rows],
                ["card", "payment_card", rows],
                ["acct", "iban", rows]
            ]);
            assert_eq!(from_csv[0], want);
            let json_order = json!([want[2], want[1], want[0]]);
            assert_eq!(markings(introspect::from_json("t", &jsonl))?[0], json_order);
            let ws = TempWorkspace::new("introspect-v2")?;
            let draft = ws.write("draft.ts", from_csv[1].as_str().unwrap_or_default())?;
            let argv = format!(
                "norn check --source {} --foundation --strict-anchoring --org o --env e",
                draft.display()
            );
            check_cli(&argv)?;
            Ok(())
        });
    }
}
