#![doc = module_path!()]

use std::io::Write as _;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use norn_api::http_server::install_post_quantum_tls_provider;
use norn_cell_rivet::config::parse_scope_pair;
use norn_cell_rivet::fork_host::{
    FencedCells, ForkHost as _, ForkRequest, HostSettings, Known, Rehomed, RivetForkHost, Swept,
};
use norn_cell_rivet::home::written;
use serde::Serialize;

const USAGE: &str = "norn-homes SETTINGS key | sweep | watch | list ORG/ENV | fork ORG/ENV WORLD CREATOR [KEEP_UNTIL_MS] | discard ORG/ENV WORLD | rehome OLD_DEPLOYMENT [ORG/ENV] [--apply] | fence-work OPERATOR [ORG/ENV] [--apply]";
const EVERY: Duration = Duration::from_secs(5);

fn say(line: &str) -> Result<()> {
    writeln!(std::io::stdout().lock(), "{line}")?;
    Ok(())
}

fn show(value: &impl Serialize) -> Result<()> {
    say(&written(value)?)
}

fn report(swept: &Swept) -> Result<()> {
    for (what, names) in [
        ("certified", &swept.certified),
        ("finished", &swept.finished),
        ("nobody asked for", &swept.unasked),
        ("source is gone", &swept.orphaned),
        ("lost", &swept.lost),
        ("failed", &swept.failed),
    ] {
        for name in names {
            say(&format!("{what}: {name}"))?;
        }
    }
    Ok(())
}

fn report_rehomed(told: &Rehomed) -> Result<()> {
    for (what, names) in [
        ("would rehome", &told.planned),
        ("rehomed", &told.moved),
        ("already certified", &told.standing),
        ("another name", &told.elsewhere),
        ("skipped", &told.skipped),
        ("failed", &told.failed),
    ] {
        for name in names {
            say(&format!("{what}: {name}"))?;
        }
    }
    if !told.failed.is_empty() {
        bail!("{} cells or forks failed", told.failed.len())
    }
    let matched = !told.planned.is_empty() || !told.moved.is_empty();
    if !matched && (told.standing.is_empty() || !told.elsewhere.is_empty()) {
        bail!("nothing here holds a certificate from that deployment")
    }
    Ok(())
}

fn report_fenced(told: &FencedCells) -> Result<()> {
    for (what, names) in [
        ("would fence", &told.planned),
        ("fenced", &told.fenced),
        ("failed", &told.failed),
    ] {
        for name in names {
            say(&format!("{what}: {name}"))?;
        }
    }
    if !told.failed.is_empty() {
        bail!("{} cells failed", told.failed.len())
    }
    if told.planned.is_empty() && told.fenced.is_empty() {
        bail!("there is no such cell")
    }
    Ok(())
}

async fn watch(host: &RivetForkHost, mut known: Known) -> Result<()> {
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
    let settings = HostSettings::read(path)?;
    match words {
        ["key"] => say(&settings.signer()?.public_key()),
        ["sweep"] => {
            let swept = settings.host()?.sweep(&mut Known::default()).await?;
            report(&swept)?;
            if swept.failed.is_empty() {
                Ok(())
            } else {
                bail!("{} cells or forks failed", swept.failed.len())
            }
        }
        ["watch"] => {
            let known = settings.known();
            watch(&settings.host()?, known).await
        }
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
        [order @ ("rehome" | "fence-work"), who, rest @ ..] => {
            let (only, apply) = match rest {
                [] => (None, false),
                ["--apply"] => (None, true),
                [cell] => (Some(scope(cell)?), false),
                [cell, "--apply"] => (Some(scope(cell)?), true),
                _ => bail!("{USAGE}"),
            };
            let host = settings.host()?;
            if *order == "rehome" {
                say(&format!("from {who} to {}", host.place()))?;
                report_rehomed(&host.rehome(who, only.as_ref(), apply).await?)
            } else {
                say(&format!("in {}", host.place()))?;
                report_fenced(&host.fence_work(who, only.as_ref(), apply).await?)
            }
        }
        ["discard", cell, world] => match settings.host()?.discard(&scope(cell)?, world).await? {
            Some(fork) => show(&fork),
            None => say(&format!("discarded: {cell}#{world}")),
        },
        _ => bail!("{USAGE}"),
    }
}
