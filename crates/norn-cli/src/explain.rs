#![doc = " Native presentation of diagnostic and law-honesty explanation (`norn explain`)."]
use clap::Args;
use std::path::PathBuf;

#[derive(Debug, Args)]
pub(crate) struct ExplainArgs {
    #[doc = " Subject kind (`diagnostic`, `action`, `law`, `concept`) or a dotted diagnostic code."]
    pub(crate) kind: String,
    #[doc = " Subject identifier or diagnostic code (optional when `kind` is a dotted diagnostic code)."]
    pub(crate) id: Option<String>,
    #[doc = " A JSON artifact array or directory of artifact envelopes."]
    #[arg(long)]
    pub(crate) defs: Option<PathBuf>,
    #[doc = " Installed base layer artifact JSON file, directory, or `std`/`foundation` (repeatable)."]
    #[arg(long)]
    pub(crate) base: Vec<PathBuf>,
    #[command(flatten)]
    pub(crate) foundation: crate::authoring::base_packs::FoundationArgs,
    #[doc = " Installed base, registry and tenant checker context."]
    #[arg(long)]
    pub(crate) context: Option<PathBuf>,
    #[arg(long, value_parser = ["text", "json"], default_value = "text")]
    pub(crate) format: String,
    #[command(flatten)]
    pub(crate) translation: ExplainTranslation,
    #[doc = " Show uncapped details."]
    #[arg(long)]
    pub(crate) verbose: bool,
}

#[derive(Debug, Args)]
pub(crate) struct ExplainTranslation {
    #[doc = " BCP 47 tag resolved by the supplied reviewed wording map."]
    #[arg(long, requires = "wording")]
    pub(crate) locale: Option<String>,
    #[doc = " JSON array of typed, reviewed requirement values."]
    #[arg(long, requires = "locale")]
    pub(crate) wording: Option<PathBuf>,
}

#[doc = " Execute `norn explain` for diagnostic codes (or report retired v1 explain kinds)."]
pub(crate) fn execute(args: &ExplainArgs) -> Result<(String, bool), String> {
    if args.kind == "diagnostic" {
        let code = args.id.as_deref().ok_or_else(|| {
            "missing diagnostic code: usage `norn explain diagnostic <CODE>`".to_owned()
        })?;
        return crate::explain_support::execute_diagnostic(code, &args.format);
    }
    if args.id.is_none() && crate::explain_support::looks_like_diagnostic_code(&args.kind) {
        return crate::explain_support::execute_diagnostic(&args.kind, &args.format);
    }
    Err(format!(
        "explain `{}` is retired; use `norn explain diagnostic <CODE>` or `norn check --source`",
        args.kind
    ))
}
