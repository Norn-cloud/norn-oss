#![doc = module_path!()]

use std::collections::BTreeSet;
use std::io::Write as _;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use norn_api::http_server::install_post_quantum_tls_provider;
use norn_cell_rivet::config::parse_scope_pair;
use norn_cell_rivet::fork_host::{ForkHost as _, ForkRequest, HomeSigner, RivetForkHost, Swept};
use serde::{Deserialize, Serialize};

const USAGE: &str = "norn-homes SETTINGS key | sweep | watch | list ORG/ENV | fork ORG/ENV WORLD CREATOR [KEEP_UNTIL_MS] | discard ORG/ENV WORLD";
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    endpoint: String,
    namespace: Option<String>,
    token: Option<String>,
    deployment: String,
    signing_key: String,
}

impl Settings {
    fn read(path: &str) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("read {path}"))?;
        serde_json::from_str(&text).with_context(|| format!("{path} is not a settings file"))
    }

    fn signer(&self) -> Result<HomeSigner> {
        HomeSigner::new(self.deployment.clone(), &self.signing_key)
    }

    fn host(self) -> Result<RivetForkHost> {
        let signer = self.signer()?;
        RivetForkHost::connect(&self.endpoint, self.namespace, self.token, signer)
    }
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
    let (path, words) = words.split_first().context(USAGE)?;
    let settings = Settings::read(path)?;
    match words {
        ["key"] => say(&settings.signer()?.public_key()),
        ["sweep"] => {
            let swept = settings.host()?.sweep(&mut BTreeSet::new()).await?;
            report(&swept)?;
            if swept.failed.is_empty() {
                Ok(())
            } else {
                bail!("{} cells or forks failed", swept.failed.len())
            }
        }
        ["watch"] => watch(&settings.host()?).await,
        ["list", cell] => show(&settings.host()?.status(&scope(cell)?).await?),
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
            show(&settings.host()?.fork(&request).await?)
        }
        ["discard", cell, world] => show(&settings.host()?.discard(&scope(cell)?, world).await?),
        _ => bail!("{USAGE}"),
    }
}
