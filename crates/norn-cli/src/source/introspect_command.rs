use super::introspect::{self, Column, Reference, Table};
use crate::authoring::{InvocationBudget, TrustedDir, write_file_atomic};
use clap::{Args, ValueEnum};
use std::fs::{self, Metadata};
use std::path::{Component, Path, PathBuf};

const MAX_DATABASE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_FILES: usize = 128;

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Format {
    Auto,
    Csv,
    Sql,
    Sqlite,
    Ossie,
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
                "sql" => Ok(Self::Sql),
                "sqlite" | "sqlite3" | "db" => Ok(Self::Sqlite),
                "yaml" | "yml" => Ok(Self::Ossie),
                _ => Err("cannot infer source format from the extension; use --format".into()),
            },
            Self::Csv | Self::Sql | Self::Sqlite | Self::Ossie => Ok(self),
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

fn directory(path: &Path, budget: &mut InvocationBudget) -> Result<Vec<Table>, String> {
    let dir = TrustedDir::open(path)?;
    let mut files = Vec::new();
    for (index, entry) in fs::read_dir(path)
        .map_err(|error| error.to_string())?
        .enumerate()
    {
        if index >= 4096 {
            return Err("source directory exceeds the 4096-entry scan bound".into());
        }
        let name = PathBuf::from(entry.map_err(|error| error.to_string())?.file_name());
        if matches!(extension(&name).as_str(), "csv" | "tsv") {
            if files.len() == MAX_FILES {
                return Err("source directory exceeds 128 delimited files".into());
            }
            files.push(name);
        }
    }
    files.sort();
    files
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
        Format::Sql => introspect::read_sql(&text),
        Format::Ossie => introspect::read_ossie(&text),
        Format::Auto | Format::Sqlite => Err("expected a text source format".into()),
    }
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
    if let Some(path) = &args.out {
        let output = match boundary_root {
            Some(bound) => confined(bound, path, true)?,
            None => resolve_cli_output(cwd, path),
        };
        if extension(&output) != "ts" || same_path_as_input(&output, &input) {
            return Err("--out must be a .ts file distinct from the source".into());
        }
        write_file_atomic(&output, &report.typescript)?;
    }
    let stdout = if args.json {
        serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?
    } else if args.out.is_none() {
        report.typescript
    } else {
        String::new()
    };
    Ok((stdout, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempWorkspace;

    #[test]
    fn cli_out_allows_paths_outside_cwd_while_confined_mode_refuses_escapes()
    -> Result<(), Box<dyn std::error::Error>> {
        let (root_ws, ext_ws) = (
            TempWorkspace::new("introspect-out-root")?,
            TempWorkspace::new("introspect-out-ext")?,
        );
        let (cwd, ext) = (
            root_ws.path().canonicalize()?,
            ext_ws.path().canonicalize()?,
        );
        fs::write(cwd.join("employees.csv"), "id,name,salary\n1,Ada,120.50\n")?;
        let rel_out = PathBuf::from("../")
            .join(ext.file_name().ok_or("missing ext dir name")?)
            .join("rel_draft.ts");
        let abs_out = ext.join("abs_draft.ts");
        for (out_path, boundary, expect_ok) in [
            (abs_out.clone(), None, true),
            (rel_out, None, true),
            (abs_out, Some(cwd.as_path()), false),
            (PathBuf::from("../escape.ts"), Some(cwd.as_path()), false),
            (PathBuf::from("inside.ts"), Some(cwd.as_path()), true),
        ] {
            let args = IntrospectArgs {
                path: PathBuf::from("employees.csv"),
                namespace: "acme".to_owned(),
                format: Format::Auto,
                out: Some(out_path.clone()),
                json: false,
            };
            let res = execute_in(&cwd, &args, boundary);
            assert_eq!(res.is_ok(), expect_ok, "{out_path:?} {boundary:?}: {res:?}");
            if expect_ok {
                let target = if out_path.is_absolute() {
                    out_path
                } else {
                    cwd.join(out_path)
                };
                let text = fs::read_to_string(&target)?;
                assert!(
                    text.contains("implements: [\"core.Observation\"]")
                        && text.contains("role: \"happening\""),
                    "{text}"
                );
            }
        }
        Ok(())
    }
}
