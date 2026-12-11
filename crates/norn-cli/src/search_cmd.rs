//! `norn search`: governed hybrid search segment CLI backed by `norn-search`.

use std::collections::BTreeSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use norn_search::segment::SearchSegment;
use norn_search::spfresh::SpFreshConfig;
use norn_search::{AllowedSet, SearchDoc};

const MAX_SEARCH_FILE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Args)]
pub(crate) struct SearchArgs {
    #[command(subcommand)]
    pub(crate) command: SearchCommand,
}

impl SearchArgs {
    pub(crate) const fn wants_json(&self) -> bool {
        match &self.command {
            SearchCommand::Index(args) => args.json,
            SearchCommand::Query(args) => args.json,
            SearchCommand::Grep(args) => args.json,
        }
    }
}

#[derive(Debug, Subcommand)]
pub(crate) enum SearchCommand {
    /// Build a checksummed `SearchSegment` from a JSON array of `SearchDoc`s.
    Index(SearchIndexArgs),
    /// Run pre-filtered BM25 or hybrid search against a `SearchSegment`.
    Query(SearchQueryArgs),
    /// Run pre-filtered trigram exact regex grep against a `SearchSegment`.
    Grep(SearchGrepArgs),
}

#[derive(Debug, Args)]
pub(crate) struct SearchIndexArgs {
    /// Path to a JSON array of `SearchDoc` records.
    #[arg(long)]
    pub(crate) input: PathBuf,
    /// Destination path for the encoded `.nseg` segment file.
    #[arg(long)]
    pub(crate) out: PathBuf,
    /// Optional vector dimension for SPFresh posting indexing.
    #[arg(long)]
    pub(crate) dim: Option<usize>,
    /// Emit structured JSON summary.
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Debug, Args)]
pub(crate) struct SearchQueryArgs {
    /// Path to an encoded `.nseg` segment file.
    #[arg(long)]
    pub(crate) segment: PathBuf,
    /// Full-text query string.
    #[arg(long)]
    pub(crate) query: String,
    /// Comma-separated authorized document keys (fail-closed if omitted).
    #[arg(long, value_delimiter = ',')]
    pub(crate) allowed_keys: Vec<String>,
    /// Maximum hits to return.
    #[arg(long, default_value_t = 10)]
    pub(crate) top_k: usize,
    /// Emit structured JSON output.
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Debug, Args)]
pub(crate) struct SearchGrepArgs {
    /// Path to an encoded `.nseg` segment file.
    #[arg(long)]
    pub(crate) segment: PathBuf,
    /// Regular expression pattern.
    #[arg(long)]
    pub(crate) pattern: String,
    /// Comma-separated authorized document keys (fail-closed if omitted).
    #[arg(long, value_delimiter = ',')]
    pub(crate) allowed_keys: Vec<String>,
    /// Maximum matches to return.
    #[arg(long, default_value_t = 20)]
    pub(crate) limit: usize,
    /// Emit structured JSON output.
    #[arg(long)]
    pub(crate) json: bool,
}

fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let cap = u64::try_from(MAX_SEARCH_FILE_BYTES).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    file.take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if bytes.len() > MAX_SEARCH_FILE_BYTES {
        return Err(format!(
            "{}: exceeds {MAX_SEARCH_FILE_BYTES} byte limit",
            path.display()
        ));
    }
    Ok(bytes)
}

pub(crate) fn execute(args: &SearchArgs) -> Result<(String, bool), String> {
    match &args.command {
        SearchCommand::Index(cmd) => {
            let raw = read_bounded(&cmd.input)?;
            let docs: Vec<SearchDoc> =
                serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
            let cfg = cmd.dim.map(SpFreshConfig::new);
            let segment = SearchSegment::build(&docs, cfg).map_err(|err| err.to_string())?;
            let encoded = segment.encode().map_err(|err| err.to_string())?;
            std::fs::write(&cmd.out, &encoded)
                .map_err(|err| format!("{}: {err}", cmd.out.display()))?;
            let summary = serde_json::json!({
                "ok": true,
                "docs": segment.doc_keys().len(),
                "bytes": encoded.len(),
                "out": cmd.out.display().to_string(),
            });
            Ok((
                serde_json::to_string_pretty(&summary).map_err(|err| err.to_string())?,
                true,
            ))
        }
        SearchCommand::Query(cmd) => {
            let raw = read_bounded(&cmd.segment)?;
            let segment = SearchSegment::decode(&raw).map_err(|err| err.to_string())?;
            let key_set: BTreeSet<String> = cmd.allowed_keys.iter().cloned().collect();
            let allowed = AllowedSet::from_allowed_keys(segment.doc_keys(), &key_set);
            let hits = segment
                .search_hybrid(&cmd.query, None, cmd.top_k, &allowed)
                .map_err(|err| err.to_string())?;
            Ok((
                serde_json::to_string_pretty(&hits).map_err(|err| err.to_string())?,
                true,
            ))
        }
        SearchCommand::Grep(cmd) => {
            let raw = read_bounded(&cmd.segment)?;
            let segment = SearchSegment::decode(&raw).map_err(|err| err.to_string())?;
            let key_set: BTreeSet<String> = cmd.allowed_keys.iter().cloned().collect();
            let allowed = AllowedSet::from_allowed_keys(segment.doc_keys(), &key_set);
            let matches = segment
                .grep(&cmd.pattern, None, cmd.limit, &allowed)
                .map_err(|err| err.to_string())?;
            Ok((
                serde_json::to_string_pretty(&matches).map_err(|err| err.to_string())?,
                true,
            ))
        }
    }
}
