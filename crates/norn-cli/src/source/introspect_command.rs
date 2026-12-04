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

pub(super) fn execute(args: &IntrospectArgs) -> Result<(String, bool), String> {
    let root = std::env::current_dir()
        .and_then(|path| path.canonicalize())
        .map_err(|error| error.to_string())?;
    let input = confined(&root, &args.path, false)?;
    let report = introspect::draft(&args.namespace, discover(&input, args.format)?)?;
    if let Some(path) = &args.out {
        let output = confined(&root, path, true)?;
        if extension(&output) != "ts" || output == input {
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
