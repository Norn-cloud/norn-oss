//! `norn worker`: stateless byte-oriented worker CLI backed by `norn-workers`
//! (`parsers`, `media`, `utilities`).

use std::io::Read as _;
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand, ValueEnum};
use norn_workers::media::{self, archive, audio, pdf as media_pdf, table as media_table};
use norn_workers::parsers::{self, email, html, office, pdf, schema, table, text};
use norn_workers::utilities::{calendar, evidence, invoice, pii};
use serde_json::json;

const MAX_WORKER_FILE_BYTES: usize = 64 * 1024 * 1024;

/// Arguments for `norn worker`.
#[derive(Debug, Args)]
pub(crate) struct WorkerArgs {
    #[command(subcommand)]
    pub(crate) command: WorkerCommand,
}

impl WorkerArgs {
    pub(crate) const fn wants_json(&self) -> bool {
        match &self.command {
            WorkerCommand::Parse(args) => args.json,
            WorkerCommand::Media(args) => args.json,
            WorkerCommand::Utility(args) => args.wants_json(),
        }
    }
}

#[derive(Debug, Subcommand)]
pub(crate) enum WorkerCommand {
    /// Parse a document, table, email, PDF, Office file, or schema with exact provenance.
    Parse(WorkerParseArgs),
    /// Transform media, tables, archives, or PDFs with input/output SHA-256 provenance.
    Media(WorkerMediaArgs),
    /// Run deterministic business and evidence utilities (PII scrub, VAT, QR SVG, evidence verification, recurrence).
    Utility(WorkerUtilityArgs),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum WorkerParseFormat {
    Csv,
    Spreadsheet,
    Pdf,
    Eml,
    Html,
    Text,
    Docx,
    Pptx,
    SqlDdl,
    OpenApiJson,
    OpenApiYaml,
    JsonSchema,
}

#[derive(Debug, Args)]
pub(crate) struct WorkerParseArgs {
    /// Path to the input file.
    pub(crate) path: PathBuf,
    /// Parser format to invoke.
    #[arg(long, value_enum)]
    pub(crate) format: WorkerParseFormat,
    /// Print full machine-readable JSON output including source digest and losses.
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum WorkerTableKind {
    Csv,
    Jsonl,
    Xlsx,
    Parquet,
}

impl WorkerTableKind {
    const fn to_format(self) -> media_table::TableFormat {
        match self {
            Self::Csv => media_table::TableFormat::Csv(table::Delimiter::Detect),
            Self::Jsonl => media_table::TableFormat::JsonLines,
            Self::Xlsx => media_table::TableFormat::Xlsx,
            Self::Parquet => media_table::TableFormat::Parquet,
        }
    }
}

#[derive(Debug, Subcommand)]
pub(crate) enum WorkerMediaOp {
    /// Convert a typed table between CSV, JSONL, XLSX, and Parquet.
    TableConvert {
        /// Source file path.
        input: PathBuf,
        /// Target output path.
        output: PathBuf,
        /// Input table format.
        #[arg(long, value_enum)]
        from: WorkerTableKind,
        /// Output table format.
        #[arg(long, value_enum)]
        to: WorkerTableKind,
    },
    /// Compress a file using deterministic Zstandard framing.
    ZstdCompress {
        /// Source file path.
        input: PathBuf,
        /// Output `.zst` path.
        output: PathBuf,
    },
    /// Decompress a Zstandard-compressed file.
    ZstdDecompress {
        /// Source `.zst` file path.
        input: PathBuf,
        /// Output path.
        output: PathBuf,
    },
    /// Inspect an audio file's codec, sample rate, and channel metadata.
    AudioInspect {
        /// Source audio file path.
        input: PathBuf,
    },
    /// Extract selected 1-based page numbers from a PDF.
    PdfSelect {
        /// Source PDF path.
        input: PathBuf,
        /// Target PDF path.
        output: PathBuf,
        /// Comma-separated 1-based page numbers.
        #[arg(long, value_delimiter = ',')]
        pages: Vec<u32>,
    },
}

#[derive(Debug, Args)]
pub(crate) struct WorkerMediaArgs {
    /// Print machine-readable JSON provenance report.
    #[arg(long)]
    pub(crate) json: bool,
    #[command(subcommand)]
    pub(crate) op: WorkerMediaOp,
}

#[derive(Debug, Args)]
pub(crate) struct WorkerUtilityArgs {
    /// Print machine-readable JSON output.
    #[arg(long)]
    pub(crate) json: bool,
    #[command(subcommand)]
    pub(crate) op: WorkerUtilityOp,
}

impl WorkerUtilityArgs {
    const fn wants_json(&self) -> bool {
        self.json
    }
}

#[derive(Debug, Subcommand)]
pub(crate) enum WorkerUtilityOp {
    /// Redact detected PII spans from UTF-8 text read from a file.
    PiiScrub {
        /// Path to the UTF-8 text file to scrub.
        input: PathBuf,
    },
    /// Calculate exact VAT in minor units (`rate_bps` = 1500 for 15%).
    Vat {
        /// Net amount in minor currency units.
        #[arg(long)]
        net_minor: i64,
        /// Tax rate in basis points (`1500` = 15.00%).
        #[arg(long)]
        rate_bps: u32,
    },
    /// Render a deterministic QR code SVG for a payload string.
    QrSvg {
        /// UTF-8 payload string to encode.
        #[arg(long)]
        payload: String,
    },
    /// Verify an unsigned evidence pack archive and report its manifest.
    VerifyEvidence {
        /// Path to the evidence pack `.zip` archive.
        input: PathBuf,
    },
    /// Expand an iCalendar RRULE string into bounded occurrence timestamps.
    Recurrence {
        /// iCalendar `DTSTART` + `RRULE` text.
        #[arg(long)]
        rules: String,
        /// Maximum number of expanded occurrences.
        #[arg(long, default_value_t = 16)]
        max_results: u16,
    },
}

fn read_bytes(path: &Path) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let cap = u64::try_from(MAX_WORKER_FILE_BYTES).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    file.take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if bytes.len() > MAX_WORKER_FILE_BYTES {
        return Err(format!(
            "{}: exceeds {MAX_WORKER_FILE_BYTES} byte worker limit",
            path.display()
        ));
    }
    Ok(bytes)
}

fn execute_parse(args: &WorkerParseArgs) -> Result<(String, bool), String> {
    let bytes = read_bytes(&args.path)?;
    let value = match args.format {
        WorkerParseFormat::Csv => serde_json::to_value(
            table::csv(&bytes, text::TextEncoding::Detect, table::Delimiter::Detect)
                .map_err(|error| error.to_string())?,
        ),
        WorkerParseFormat::Spreadsheet => {
            serde_json::to_value(table::spreadsheet(&bytes).map_err(|error| error.to_string())?)
        }
        WorkerParseFormat::Pdf => {
            serde_json::to_value(pdf::parse(&bytes).map_err(|error| error.to_string())?)
        }
        WorkerParseFormat::Eml => {
            serde_json::to_value(email::eml(&bytes).map_err(|error| error.to_string())?)
        }
        WorkerParseFormat::Html => serde_json::to_value(
            html::parse(&bytes, text::TextEncoding::Detect).map_err(|error| error.to_string())?,
        ),
        WorkerParseFormat::Text => serde_json::to_value(
            text::parse(&bytes, text::TextEncoding::Detect).map_err(|error| error.to_string())?,
        ),
        WorkerParseFormat::Docx => serde_json::to_value(
            office::parse(&bytes, office::OfficeFormat::Docx).map_err(|error| error.to_string())?,
        ),
        WorkerParseFormat::Pptx => serde_json::to_value(
            office::parse(&bytes, office::OfficeFormat::Pptx).map_err(|error| error.to_string())?,
        ),
        WorkerParseFormat::SqlDdl => serde_json::to_value(
            schema::parse(&bytes, schema::SchemaFormat::SqlDdl)
                .map_err(|error| error.to_string())?,
        ),
        WorkerParseFormat::OpenApiJson => serde_json::to_value(
            schema::parse(&bytes, schema::SchemaFormat::OpenApiJson)
                .map_err(|error| error.to_string())?,
        ),
        WorkerParseFormat::OpenApiYaml => serde_json::to_value(
            schema::parse(&bytes, schema::SchemaFormat::OpenApiYaml)
                .map_err(|error| error.to_string())?,
        ),
        WorkerParseFormat::JsonSchema => serde_json::to_value(
            schema::parse(&bytes, schema::SchemaFormat::JsonSchema)
                .map_err(|error| error.to_string())?,
        ),
    }
    .map_err(|error| error.to_string())?;
    let _attachment_type_marker = std::mem::size_of::<parsers::Attachment>();
    Ok((
        serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?,
        true,
    ))
}

fn write_artifact(
    output: &Path,
    artifact: &norn_workers::Artifact,
) -> Result<serde_json::Value, String> {
    std::fs::write(output, &artifact.bytes)
        .map_err(|error| format!("{}: {error}", output.display()))?;
    Ok(json!({
        "outputPath": output.display().to_string(),
        "source": artifact.source,
        "output": artifact.output,
        "losses": artifact.losses,
    }))
}

fn execute_media(args: &WorkerMediaArgs) -> Result<(String, bool), String> {
    let report = match &args.op {
        WorkerMediaOp::TableConvert {
            input,
            output,
            from,
            to,
        } => {
            let bytes = read_bytes(input)?;
            let artifact = media::table::convert(&bytes, from.to_format(), to.to_format())
                .map_err(|error| error.to_string())?;
            write_artifact(output, &artifact)?
        }
        WorkerMediaOp::ZstdCompress { input, output } => {
            let bytes = read_bytes(input)?;
            let artifact = archive::compress_zstd(&bytes).map_err(|error| error.to_string())?;
            write_artifact(output, &artifact)?
        }
        WorkerMediaOp::ZstdDecompress { input, output } => {
            let bytes = read_bytes(input)?;
            let artifact = archive::decompress_zstd(&bytes).map_err(|error| error.to_string())?;
            write_artifact(output, &artifact)?
        }
        WorkerMediaOp::AudioInspect { input } => {
            let bytes = read_bytes(input)?;
            let parsed = audio::inspect(&bytes).map_err(|error| error.to_string())?;
            serde_json::to_value(parsed).map_err(|error| error.to_string())?
        }
        WorkerMediaOp::PdfSelect {
            input,
            output,
            pages,
        } => {
            let bytes = read_bytes(input)?;
            let artifact = media_pdf::select(&bytes, pages).map_err(|error| error.to_string())?;
            write_artifact(output, &artifact)?
        }
    };
    Ok((
        serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?,
        true,
    ))
}

fn execute_utility(args: &WorkerUtilityArgs) -> Result<(String, bool), String> {
    let value = match &args.op {
        WorkerUtilityOp::PiiScrub { input } => {
            let bytes = read_bytes(input)?;
            let text_in = std::str::from_utf8(&bytes)
                .map_err(|error| format!("{}: invalid UTF-8: {error}", input.display()))?;
            let scrubbed =
                pii::scrub(text_in, pii::Treatment::Redact).map_err(|error| error.to_string())?;
            json!({
                "text": scrubbed.text,
                "findings": scrubbed.findings.len(),
            })
        }
        WorkerUtilityOp::Vat {
            net_minor,
            rate_bps,
        } => {
            let tax_minor = invoice::vat(*net_minor, *rate_bps, invoice::Rounding::HalfEven)
                .map_err(|error| error.to_string())?;
            json!({
                "netMinor": net_minor,
                "rateBps": rate_bps,
                "vatMinor": tax_minor,
                "grossMinor": net_minor.saturating_add(tax_minor),
            })
        }
        WorkerUtilityOp::QrSvg { payload } => {
            let artifact = invoice::qr_svg(payload).map_err(|error| error.to_string())?;
            let svg = String::from_utf8(artifact.bytes).map_err(|error| error.to_string())?;
            json!({
                "svg": svg,
                "outputSha256": artifact.output.sha256,
            })
        }
        WorkerUtilityOp::VerifyEvidence { input } => {
            let bytes = read_bytes(input)?;
            let verified = evidence::verify(&bytes, evidence::Verification::Unsigned)
                .map_err(|error| error.to_string())?;
            serde_json::to_value(verified).map_err(|error| error.to_string())?
        }
        WorkerUtilityOp::Recurrence { rules, max_results } => {
            let expanded = calendar::expand_recurrence(rules, *max_results)
                .map_err(|error| error.to_string())?;
            let completeness = match expanded.completeness {
                calendar::Completeness::Complete => "complete",
                calendar::Completeness::Limited => "limited",
            };
            let occurrences: Vec<String> = expanded
                .occurrences
                .iter()
                .map(ToString::to_string)
                .collect();
            json!({
                "occurrences": occurrences,
                "completeness": completeness,
            })
        }
    };
    Ok((
        serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?,
        true,
    ))
}

pub(crate) fn execute(args: &WorkerArgs) -> Result<(String, bool), String> {
    match &args.command {
        WorkerCommand::Parse(parse_args) => execute_parse(parse_args),
        WorkerCommand::Media(media_args) => execute_media(media_args),
        WorkerCommand::Utility(utility_args) => execute_utility(utility_args),
    }
}
