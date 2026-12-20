use std::collections::BTreeMap;
use std::io::Write as _;

use anyhow::{Context as _, Result, ensure};
use norn_cell_rivet::crdt_seal::{
    CrdtSealError, LORO_WIRE_MAGIC, MAX_STATE_VECTOR_BYTES, decode_loro_state_vector,
    encode_loro_state_vector,
};
use serde::Deserialize;

use super::{demo_scope, make_search_doc, search_test_build_config};

#[path = "pages.rs"]
mod pages;
#[path = "publication.rs"]
mod publication;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Campaign {
    seed: u64,
    histories: u32,
    frames: u32,
}

fn draw(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut x = *state;
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn shuffle<T>(items: &mut [T], seed: &mut u64) {
    for count in (2..=items.len()).rev() {
        let pick = usize::try_from(draw(seed))
            .unwrap_or_default()
            .checked_rem(count)
            .unwrap_or_default();
        items.swap(pick, count.saturating_sub(1));
    }
}

fn frame(seed: u64, index: u32) -> Result<bool> {
    let mut state = seed.wrapping_add(u64::from(index));
    let frontier: BTreeMap<_, _> = (0..=draw(&mut state) & 7)
        .map(|_| (draw(&mut state), draw(&mut state)))
        .collect();
    let mut bytes = encode_loro_state_vector(&frontier);
    ensure!(decode_loro_state_vector(&bytes)? == frontier);
    let position = usize::try_from(draw(&mut state))?
        .checked_rem(bytes.len())
        .context("empty encoding")?;
    let kind = index & 7;
    match kind {
        0 => bytes.truncate(position.max(1)),
        1 => bytes.push(0xff),
        2 | 5 => {
            bytes.clear();
            if kind == 5 {
                bytes.extend_from_slice(LORO_WIRE_MAGIC);
            }
            let size = usize::try_from(draw(&mut state) & 127)?.saturating_add(1);
            for _ in 0..size.div_ceil(8) {
                bytes.extend_from_slice(&draw(&mut state).to_le_bytes());
            }
            bytes.truncate(if kind == 5 {
                size.saturating_add(LORO_WIRE_MAGIC.len())
            } else {
                size
            });
        }
        3 => {
            *bytes.get_mut(position).context("frame position")? ^=
                1_u8.rotate_left(u32::try_from(draw(&mut state) & 7)?);
        }
        4 => bytes
            .splice(..LORO_WIRE_MAGIC.len(), *b"NLR0")
            .for_each(drop),
        6 => bytes.extend_from_slice(b"  "),
        _ => {
            bytes = [
                LORO_WIRE_MAGIC.as_slice(),
                format!(
                    r#"{{"version":2,"frontier":{}}}"#,
                    serde_json::to_string(&frontier)?
                )
                .as_bytes(),
            ]
            .concat();
        }
    }
    let decoded = decode_loro_state_vector(&bytes);
    if kind == 6 {
        ensure!(decoded? == frontier);
        return Ok(true);
    }
    if let Ok(actual) = decoded {
        ensure!(matches!(kind, 2 | 3 | 5), "unexpectedly accepted {bytes:?}");
        ensure!(decode_loro_state_vector(&encode_loro_state_vector(&actual))? == actual);
        return Ok(true);
    }
    Ok(false)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "read campaign seed on stdin"]
async fn actor_histories() -> Result<()> {
    let campaign: Campaign = serde_json::from_reader(std::io::stdin().lock())?;
    ensure!((1..=128).contains(&campaign.histories) && (8..=100_000).contains(&campaign.frames));
    let rows = publication::Projections::default();
    let fixture = rows.clone();
    let app = axum::Router::new().fallback(move |request| {
        let fixture = fixture.clone();
        super::serve_cell(request, move |id, role| fixture.note(id, role))
    });
    let services = norn_cell_rivet::services::StorageServices {
        analytics: false,
        search: true,
        git: false,
    };
    let (_, server, issue) = super::signed::install(app, services).await?;
    let mut pages = 0_u32;
    let mut publications = 0_u32;
    for index in 0..campaign.histories {
        let seed = campaign.seed.wrapping_add(u64::from(index));
        pages = pages
            .checked_add(
                pages::exercise(seed)
                    .await
                    .with_context(|| format!("{campaign:?} pages history {index}"))?,
            )
            .context("page count")?;
        publications = publications
            .checked_add(
                publication::exercise(seed, &rows, &issue)
                    .await
                    .with_context(|| format!("{campaign:?} manifest history {index}"))?,
            )
            .context("manifest count")?;
    }
    server.abort();
    ensure!(decode_loro_state_vector(&[])?.is_empty());
    ensure!(matches!(
        decode_loro_state_vector(&vec![0; MAX_STATE_VECTOR_BYTES.saturating_add(1)]),
        Err(CrdtSealError::PayloadTooLarge)
    ));
    let mut accepted = 0_u32;
    let mut rejected = 0_u32;
    for index in 0..campaign.frames {
        if frame(campaign.seed, index).with_context(|| format!("{campaign:?} frame {index}"))? {
            accepted = accepted.saturating_add(1);
        } else {
            rejected = rejected.saturating_add(1);
        }
    }
    ensure!(accepted >= campaign.frames / 8 && rejected >= campaign.frames / 2);
    let coverage = serde_json::json!({"seed":campaign.seed,"pages":pages,"publications":publications,"accepted":accepted,"rejected":rejected});
    writeln!(std::io::stderr().lock(), "RIVET_COVERAGE {coverage}")?;
    Ok(())
}
