use std::io::Read as _;
use std::path::PathBuf;

use clap::Args;
use norn_api::runtime::drive::DriveHost;
use norn_authoring::{EnvelopeOptions, v2};
use serde_json::value::{RawValue, to_raw_value};

use super::{CommandOutput, DEFAULT_BIND, parse_bind, prepare_data_dir};

#[derive(Debug, Args)]
pub(super) struct DriveArgs {
    #[arg(long)]
    org: String,
    #[arg(long)]
    env: String,
    #[arg(long)]
    data_dir: PathBuf,
    #[arg(long)]
    config: PathBuf,
    #[arg(long)]
    client_secret_file: PathBuf,
    #[arg(long, default_value = DEFAULT_BIND)]
    bind: String,
}

fn artifacts(org: &str, env: &str) -> Result<Vec<Box<RawValue>>, String> {
    let v2::Outcome::Ok(output) = v2::compile_source(
        "drive.ts",
        include_str!("drive.ts"),
        &v2::Options::default(),
    )
    .map_err(|error| error.to_string())?
    else {
        return Err("cannot compile the drive approval workflow".into());
    };
    let options = EnvelopeOptions {
        scope: [
            ("orgId".to_owned(), org.to_owned()),
            ("environmentId".to_owned(), env.to_owned()),
        ]
        .into(),
        source_path: "drive.ts".into(),
        registry_package_path: None,
    };
    v2::envelopes(&output, &options)?
        .iter()
        .map(|value| to_raw_value(value).map_err(|error| error.to_string()))
        .collect()
}

fn run(args: &DriveArgs) -> Result<(), String> {
    let addr = parse_bind(&args.bind, false)?;
    let scope = super::super::local_scope(&args.org, &args.env);
    let mut config = Vec::new();
    std::fs::File::open(&args.config)
        .and_then(|file| file.take(65_537).read_to_end(&mut config))
        .map_err(|error| error.to_string())?;
    if config.len() > 65_536 {
        return Err("drive configuration exceeds 64 KiB".into());
    }
    let app = artifacts(&args.org, &args.env)?;
    let db = prepare_data_dir(&args.data_dir)?;
    DriveHost::open(&db, &scope, &config, &args.client_secret_file, &app)?.serve(addr)
}

pub(super) fn execute(args: &DriveArgs) -> CommandOutput {
    match run(args) {
        Ok(()) => CommandOutput::ok(String::new()),
        Err(message) => CommandOutput::usage_or_io_error(&message),
    }
}

#[test]
fn the_enterprise_fixture_matches_the_installed_workflow() -> Result<(), Box<dyn std::error::Error>>
{
    let expected: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../norn-api/tests/fixtures/drive.generated.json"
    ))?;
    assert_eq!(
        serde_json::to_value(artifacts("org_demo", "dev")?)?,
        expected
    );
    Ok(())
}
