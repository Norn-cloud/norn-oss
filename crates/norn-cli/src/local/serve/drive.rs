use std::path::PathBuf;

use clap::Args;
use norn_api::runtime::drive::DriveHost;
use norn_authoring::{EnvelopeOptions, v2};
use serde_json::value::{RawValue, to_raw_value};

use super::{DEFAULT_BIND, parse_bind, prepare_data_dir};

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

pub(super) fn run(args: &DriveArgs) -> Result<(), String> {
    let addr = parse_bind(&args.bind, false)?;
    let scope = super::super::local_scope(&args.org, &args.env);
    let app = artifacts(&args.org, &args.env)?;
    let db = prepare_data_dir(&args.data_dir)?;
    let host = DriveHost::open(&db, &scope, &args.config, &args.client_secret_file, &app)?;
    if host.has_timers_it_does_not_run() {
        super::log(
            "this server does not run timed actions; they stay waiting in the store until norn serve opens it",
        );
    }
    #[cfg(unix)]
    {
        let shutdown = host.shutdown_handle();
        super::signals::on_signal(
            || super::log("restart norn serve drive to reload the application credential"),
            move || shutdown.notify_one(),
        )?;
    }
    host.serve(addr, |bound| {
        super::log(&format!("norn serve drive listening on http://{bound}"));
    })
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
