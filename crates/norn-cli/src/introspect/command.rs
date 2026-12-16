use super::{
    SAMPLE_LIMIT, SampleTable, StewardLedger, analyze, analyze_with_steward, from_delimited,
    from_json, from_sqlite,
};
use crate::authoring::{InvocationBudget, TrustedDir, write_file_atomic};
use clap::{Args, ValueEnum};
use std::fs::{self, Metadata};
use std::path::{Component, Path, PathBuf};

const MAX_DATABASE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_FILES: usize = 128;
const MAX_STEWARD_BYTES: u64 = 16 * 1024 * 1024;
const SUPPORTED_FORMATS: &str =
    "introspect samples rows from CSV, TSV, JSON, JSONL or SQLite sources";

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Format {
    Auto,
    Csv,
    Json,
    Sqlite,
}

#[derive(Debug, Args)]
pub(crate) struct IntrospectArgs {
    #[doc = " Source file or directory within the working directory. Use a checkpointed SQLite snapshot."]
    path: PathBuf,
    #[doc = " Namespace for drafted entity types."]
    #[arg(long)]
    namespace: String,
    #[doc = " Input format. Auto detects from the file extension."]
    #[arg(long, value_enum, default_value = "auto")]
    format: Format,
    #[doc = " Write the TypeScript draft to this file."]
    #[arg(long)]
    out: Option<PathBuf>,
    #[doc = " Print the structured report including the TypeScript draft."]
    #[arg(long)]
    pub(crate) json: bool,
    #[doc = " Path to a persistent steward certification ledger JSON sidecar (e.g. `norn.steward.json`)."]
    #[arg(long)]
    steward: Option<PathBuf>,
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
                "sqlite" | "sqlite3" | "db" => Ok(Self::Sqlite),
                _ => Err("cannot infer source format from the extension; use --format".into()),
            },
            Self::Csv | Self::Json | Self::Sqlite => Ok(self),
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
                return Err("source directory exceeds 128 source files".into());
            }
            files.push(name);
        }
    }
    files.sort();
    Ok(files)
}

fn sample_file(path: &Path, format: Format, text: &str) -> Result<SampleTable, String> {
    match format {
        Format::Csv => {
            let delimiter = if extension(path) == "tsv" { '\t' } else { ',' };
            from_delimited(stem(path)?, text, delimiter)
        }
        Format::Json => from_json(stem(path)?, text),
        Format::Auto | Format::Sqlite => Err(SUPPORTED_FORMATS.into()),
    }
}

fn samples(path: &Path, format: Format) -> Result<Vec<SampleTable>, String> {
    let mut budget = InvocationBudget::new();
    if metadata(path)?.is_dir() {
        if !matches!(format, Format::Auto | Format::Csv | Format::Json) {
            return Err(SUPPORTED_FORMATS.into());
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
                let found = kind(&name).ok_or(SUPPORTED_FORMATS)?;
                sample_file(&name, found, &read_text(&dir, &name, &mut budget)?)
            })
            .collect();
    }
    let format = format.resolve(path)?;
    if format == Format::Sqlite {
        check_file(path, MAX_DATABASE_BYTES)?;
        let limit = u32::try_from(SAMPLE_LIMIT).unwrap_or(u32::MAX);
        return Ok(norn_api::sample_sqlite(path, limit)?
            .into_iter()
            .map(from_sqlite)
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

fn read_steward_ledger(path: &Path) -> Result<Option<StewardLedger>, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() => Err(format!(
            "{}: symlinks are refused for --steward",
            path.display()
        )),
        Ok(_) => {
            let text =
                crate::cell::read_regular_file_bounded(path, MAX_STEWARD_BYTES, "steward ledger")?;
            StewardLedger::from_json_str(&text).map(Some)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

pub(crate) fn execute(args: &IntrospectArgs) -> Result<(String, bool), String> {
    let cwd = std::env::current_dir()
        .and_then(|path| path.canonicalize())
        .map_err(|error| error.to_string())?;
    execute_in(&cwd, args, None)
}

fn execute_in(
    cwd: &Path,
    args: &IntrospectArgs,
    boundary_root: Option<&Path>,
) -> Result<(String, bool), String> {
    let input_root = boundary_root.unwrap_or(cwd);
    let input = confined(input_root, &args.path, false)?;
    let loaded_samples = samples(&input, args.format)?;
    let report = if let Some(steward_arg) = &args.steward {
        let steward_path = match boundary_root {
            Some(bound) => confined(bound, steward_arg, true)?,
            None => resolve_cli_output(cwd, steward_arg),
        };
        if extension(&steward_path) != "json" || same_path_as_input(&steward_path, &input) {
            return Err("--steward must be a .json file distinct from the source".into());
        }
        let existing = read_steward_ledger(&steward_path)?;
        let report = analyze_with_steward(&args.namespace, loaded_samples, existing)?;
        if let Some(ledger) = &report.steward {
            let canonical = ledger.to_canonical_json()?;
            write_file_atomic(&steward_path, &canonical)?;
        }
        report
    } else {
        analyze(&args.namespace, loaded_samples)?
    };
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
                    steward: None,
                };
                let res = execute_in(&cwd, &args, boundary);
                assert_eq!(res.is_ok(), expect_ok, "{out_path:?} {boundary:?}: {res:?}");
                if expect_ok {
                    let text = fs::read_to_string(cwd.join(&out_path))?;
                    assert!(
                        text.contains("implements: [\"source.Synced\"]")
                            && text.contains("name: \"Employee\"")
                            && text.contains(&format!("namespace: \"{ns}\"")),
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

    fn markings(
        sample: Result<SampleTable, String>,
    ) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        let mut report = serde_json::to_value(analyze("shop", vec![sample?])?)?;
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
            let analyze_csv = || markings(from_delimited("t", &csv, ','));
            let from_csv = analyze_csv()?;
            assert_eq!(from_csv, analyze_csv()?);
            let want = json!([
                ["nid", "national_id", rows],
                ["card", "payment_card", rows],
                ["acct", "iban", rows]
            ]);
            assert_eq!(from_csv[0], want);
            let json_order = json!([want[2], want[1], want[0]]);
            assert_eq!(markings(from_json("t", &jsonl))?[0], json_order);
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

    #[test]
    fn steward_flag_parses_and_persists_sidecar_ledger() {
        let parsed = <crate::Cli as clap::Parser>::try_parse_from([
            "norn",
            "introspect",
            "orders.csv",
            "--namespace",
            "acme",
            "--steward",
            "norn.steward.json",
        ]);
        assert!(parsed.is_ok(), "{parsed:?}");

        let ws = TempWorkspace::new("introspect-steward").expect("temp workspace");
        let cwd = ws.path().canonicalize().expect("canonical cwd");
        fs::write(
            cwd.join("orders.csv"),
            "id,amount\nO1,10.00\nO2,20.00\nO3,30.00\n",
        )
        .expect("write csv");
        let args = IntrospectArgs {
            path: PathBuf::from("orders.csv"),
            namespace: "acme".to_owned(),
            format: Format::Auto,
            out: None,
            json: true,
            steward: Some(PathBuf::from("norn.steward.json")),
        };
        let (first, ok) = execute_in(&cwd, &args, None).expect("first steward run");
        assert!(ok);
        assert!(first.contains("\"steward\""), "{first}");
        let sidecar = fs::read_to_string(cwd.join("norn.steward.json")).expect("read sidecar");
        assert!(sidecar.contains("norn-steward-ledger/1"), "{sidecar}");
        let (second, ok2) = execute_in(&cwd, &args, None).expect("second steward run");
        assert!(ok2);
        assert_eq!(first, second);
    }
}
