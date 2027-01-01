#![doc = module_path!()]

use std::collections::BTreeSet;
use std::io::Write as _;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use norn_api::http_server::install_post_quantum_tls_provider;
use norn_cell_rivet::config::parse_scope_pair;
use norn_cell_rivet::fork_host::{ForkHost as _, ForkRequest, HomeSigner, RivetForkHost, Swept};
use serde::Serialize;

const USAGE: &str = "norn-homes key | sweep | watch | list ORG/ENV | fork ORG/ENV WORLD CREATOR [KEEP_UNTIL_MS] | discard ORG/ENV WORLD";
const EVERY: Duration = Duration::from_secs(5);

fn say(line: &str) -> Result<()> {
    writeln!(std::io::stdout().lock(), "{line}")?;
    Ok(())
}

fn show(value: &impl Serialize) -> Result<()> {
    say(&serde_json::to_string(value)?)
}

fn report(swept: &Swept) -> Result<()> {
    for (what, names) in [
        ("certified", &swept.certified),
        ("finished", &swept.finished),
        ("nobody asked for", &swept.unasked),
        ("lost", &swept.lost),
        ("failed", &swept.failed),
    ] {
        for name in names {
            say(&format!("{what}: {name}"))?;
        }
    }
    Ok(())
}

fn setting(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

fn signer() -> Result<HomeSigner> {
    let path = setting("NORN_HOME_SIGNING_KEY_FILE")
        .context("NORN_HOME_SIGNING_KEY_FILE names the signing key's file")?;
    let secret = std::fs::read_to_string(&path).with_context(|| format!("read {path}"))?;
    let deployment =
        setting("NORN_HOME_DEPLOYMENT").context("NORN_HOME_DEPLOYMENT names this engine")?;
    HomeSigner::new(deployment, &secret)
}

fn host() -> Result<RivetForkHost> {
    let endpoint = setting("RIVET_ENDPOINT").context("RIVET_ENDPOINT names the engine")?;
    RivetForkHost::connect(
        &endpoint,
        setting("RIVET_NAMESPACE"),
        setting("RIVET_TOKEN"),
        signer()?,
    )
}

async fn watch(host: &RivetForkHost) -> Result<()> {
    let mut known = BTreeSet::new();
    loop {
        match host.sweep(&mut known).await {
            Ok(swept) => report(&swept)?,
            Err(error) => say(&format!("failed: {error:#}"))?,
        }
        tokio::time::sleep(EVERY).await;
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    install_post_quantum_tls_provider();
    let words: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let scope = |raw: &str| parse_scope_pair(raw).map_err(anyhow::Error::msg);
    match words.as_slice() {
        ["key"] => say(&signer()?.public_key()),
        ["sweep"] => {
            let swept = host()?.sweep(&mut BTreeSet::new()).await?;
            report(&swept)?;
            if swept.failed.is_empty() {
                Ok(())
            } else {
                bail!("{} cells or forks failed", swept.failed.len())
            }
        }
        ["watch"] => watch(&host()?).await,
        ["list", cell] => show(&host()?.status(&scope(cell)?).await?),
        ["fork", cell, world, creator, keep @ ..] if keep.len() <= 1 => {
            let keep_until_ms = keep
                .first()
                .map(|at| {
                    at.parse()
                        .context("KEEP_UNTIL_MS is a time in milliseconds")
                })
                .transpose()?;
            let request = ForkRequest {
                scope: scope(cell)?,
                world: (*world).to_owned(),
                creator: (*creator).to_owned(),
                keep_until_ms,
            };
            show(&host()?.fork(&request).await?)
        }
        ["discard", cell, world] => show(&host()?.discard(&scope(cell)?, world).await?),
        _ => bail!("{USAGE}"),
    }
}
