use std::path::PathBuf;

use clap::Args;
use norn_api::actions::{ActionAnswer, ActionQuery};
use norn_api::local_cell::LocalActor;
use norn_ir::RuntimeValue;

use crate::authoring::CommandOutput;

use super::pack::PackInput;
use super::scenario::encode_action_body;
use super::{boot_local_cell, format_refusal};

const PERFORM_AFTER_HELP: &str = concat!(
    "Runs one governed action against a local cell through the same admission, checker, kernel and access rules as `norn dev` and `norn test`.\n",
    "With --db the cell is a SQLite file shared with `norn dev --db`; without it the cell is in memory and discarded.\n",
    "Example:\n",
    "  norn perform roster.week.open --source roster.ts --org org_demo --env dev --db roster.db \\\n",
    "    --actor planner-1 --role member --idempotency-key open-w49 --input '{\"week_id\": \"w49\"}'\n",
    "Function receipts (solver results) are retained through `norn test` scenarios: see the retain_function_receipt step in `norn test --schema`.",
);

#[derive(Debug, Args)]
#[command(after_help = PERFORM_AFTER_HELP)]
pub(crate) struct PerformArgs {
    #[arg(help = "Action id to perform.")]
    pub(crate) action: String,
    #[arg(long, help = "Action input as a JSON object.")]
    pub(crate) input: String,
    #[arg(
        long,
        help = "Idempotency key; repeating a call with the same key replays its receipt."
    )]
    pub(crate) idempotency_key: String,
    #[arg(long, help = "Caller user id.")]
    pub(crate) actor: String,
    #[arg(
        long = "role",
        required = true,
        help = "Caller role (repeatable); the pack's access rules decide what it may do."
    )]
    pub(crate) roles: Vec<String>,
    #[arg(long, help = "Organization scope (`scope.orgId`).")]
    pub(crate) org: String,
    #[arg(long, help = "Environment scope (`scope.environmentId`).")]
    pub(crate) env: String,
    #[arg(
        long,
        help = "SQLite cell file to open or create; in memory when omitted."
    )]
    pub(crate) db: Option<PathBuf>,
    #[command(flatten)]
    pub(crate) pack: PerformPack,
    #[arg(long, help = "Logical clock in epoch milliseconds for the call.")]
    pub(crate) clock_ms: Option<u64>,
}

#[derive(Debug, Args)]
pub(crate) struct PerformPack {
    #[arg(
        long,
        conflicts_with = "artifacts",
        help = "Authoring source (`.ts` file or directory) installed before the call."
    )]
    pub(crate) source: Option<PathBuf>,
    #[arg(
        long,
        conflicts_with = "source",
        help = "Compiled JSON artifact file or directory installed before the call."
    )]
    pub(crate) artifacts: Option<PathBuf>,
    #[arg(
        long = "base",
        help = "Base pack(s) (or `std`/`foundation`) installed before the app pack."
    )]
    pub(crate) base: Vec<PathBuf>,
    #[command(flatten)]
    pub(crate) foundation: crate::authoring::base_packs::FoundationArgs,
}

pub(crate) fn execute_perform(args: &PerformArgs) -> CommandOutput {
    let input = match RuntimeValue::from_json_text(&args.input) {
        Ok(input) if input.as_object().is_some() => input,
        Ok(_not_object) => {
            return CommandOutput::usage_or_io_error("--input must be a JSON object");
        }
        Err(err) => {
            return CommandOutput::usage_or_io_error(&format!("--input is not valid JSON: {err}"));
        }
    };
    let body = match encode_action_body(&input, &args.idempotency_key) {
        Ok(body) => body,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    let pack = match (&args.pack.source, &args.pack.artifacts) {
        (Some(source), _) => Some(PackInput::Source(source.clone())),
        (None, Some(artifacts)) => Some(PackInput::Artifacts(artifacts.clone())),
        (None, None) => None,
    };
    let effective_base = crate::authoring::base_packs::expand_foundation_base(
        args.pack.foundation.foundation,
        &args.pack.base,
    );
    let cell = match boot_local_cell(
        &args.org,
        &args.env,
        args.clock_ms,
        args.db.as_deref(),
        &effective_base,
        pack.as_ref(),
    ) {
        Ok(cell) => cell,
        Err(failure) => return failure.into_output(),
    };
    let query = ActionQuery {
        org_id: Some(args.org.clone()),
        environment_id: Some(args.env.clone()),
        version: None,
    };
    let actor = LocalActor::new(args.actor.clone(), args.roles.clone());
    let rendered = match cell.call_action(&query, Some(&actor), &args.action, &body) {
        Ok(ActionAnswer::Receipt(receipt)) => serde_json::to_string_pretty(&receipt),
        Ok(ActionAnswer::Pending(pending)) => serde_json::to_string_pretty(&pending),
        Err(refusal) => return CommandOutput::refused(format_refusal(&refusal)),
    };
    match rendered {
        Ok(text) => CommandOutput::ok(text),
        Err(err) => CommandOutput::usage_or_io_error(&err.to_string()),
    }
}
