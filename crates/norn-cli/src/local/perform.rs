use std::path::PathBuf;

use clap::Args;
use norn_api::actions::{ActionAnswer, ActionQuery};
use norn_api::local_cell::LocalActor;
use norn_ir::RuntimeValue;

use crate::authoring::CommandOutput;

use super::pack::PackInput;
use super::{boot_local_cell, format_refusal};

const PERFORM_AFTER_HELP: &str = concat!(
    "Runs one governed action against a local cell through the same admission, checker, kernel and access rules as `norn dev`.\n",
    "With --db the cell is a SQLite file shared with `norn dev --db`; without it the cell is in memory and discarded.\n",
    "Example:\n",
    "  norn perform roster.week.open --source roster.ts --org org_demo --env dev --db roster.db \\\n",
    "    --actor planner-1 --role member --idempotency-key open-w49 --input '{\"week_id\": \"w49\"}'\n",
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

impl PerformArgs {
    fn caller(&self) -> Option<LocalActor> {
        LocalActor::asserted(&self.actor, self.roles.clone())
    }
}

pub(super) fn encode_action_body(
    input: &RuntimeValue,
    idempotency_key: &str,
) -> Result<String, String> {
    let mut body = input
        .as_object()
        .cloned()
        .ok_or("the action input must be a JSON object")?;
    let key = RuntimeValue::String(idempotency_key.to_owned());
    if body.insert("idempotencyKey".to_owned(), key).is_some() {
        return Err("the action input must not contain idempotencyKey".to_owned());
    }
    let bytes = RuntimeValue::Object(body)
        .canonical_json()
        .map_err(|error| error.to_string())?;
    String::from_utf8(bytes).map_err(|error| error.to_string())
}

pub(crate) fn execute_perform(args: &PerformArgs) -> CommandOutput {
    let Some(actor) = args.caller() else {
        return CommandOutput::usage_or_io_error("invalid actor or roles");
    };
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

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    #[test]
    fn perform_preserves_unverified_service_identity() -> Result<(), Box<dyn std::error::Error>> {
        let crate::Command::Perform(mut args) = crate::Cli::try_parse_from([
            "norn",
            "perform",
            "desk.open",
            "--actor",
            "service:x",
            "--role",
            "member",
            "--org",
            "one",
            "--env",
            "dev",
            "--input",
            "{}",
            "--idempotency-key",
            "open",
        ])?
        .command
        else {
            return Err("expected perform".into());
        };
        let actor = args.caller().ok_or("service rejected")?;
        assert_eq!(actor.user_id, "service:x");
        assert_eq!(actor.actor_kind.as_str(), "service");
        assert!(!actor.verified);
        for id in ["service:", "service:norn.timer", "agent:x", "system:x"] {
            args.actor = id.to_owned();
            assert!(args.caller().is_none());
        }
        Ok(())
    }
}
