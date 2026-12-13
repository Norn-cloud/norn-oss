use super::super::policy::{LocalObjectAccess, with_authority};
use super::*;
use crate::object_links::{VisibleLinkFilter, visible_links_touching};
#[path = "stream.rs"]
mod stream;

fn page(cell: &LocalCell, who: &LocalActor, limit: usize) -> TestResult<(usize, bool)> {
    let (version, snapshot) = cell.prepare_read().map_err(rerr)?;
    let host = &cell.host;
    let acc = LocalObjectAccess {
        snapshot: Arc::clone(&snapshot),
        host,
        version,
    };
    let vis = with_authority(Some(who), &cell.policies, &snapshot, || {
        visible_links_touching(
            (host, &acc, &who.user_id),
            ("demo.Item", "parent"),
            norn_cell::read::LinkDirection::In,
            limit,
            &mut None,
            VisibleLinkFilter::default(),
        )
    })
    .map_err(rerr)?;
    Ok((vis.items.len(), vis.has_more))
}

#[test]
fn trace_visibility() -> TestResult {
    let cell = open_cell(&reveal_documents()?)?;
    let lead = actor("lead", &["cleared", "admin", "member"]);
    let staff = actor("staff", &["admin", "member"]);
    let hidden = actor("guest", &[]);
    let mut visible = true;
    let mut cleared = false;
    let mut rows = 0_usize;
    stream::record(|action, args| {
        let seed = |id: &str| {
            call_in(
                &cell,
                &lead,
                "demo.seed",
                &format!("s-{id}"),
                json!({"item_id":id,"active":true,"email":"secret@example.test"}),
            )
            .map_err(rerr)
        };
        match action {
            "row" => {
                let id = if rows == 0 { "parent" } else { "other" };
                seed(id)?;
                let held = cell.host.cell().map_err(rerr)?;
                assert!(
                    held.owner()
                        .read()
                        .object("main", "demo.Item", id)?
                        .is_some()
                );
                rows = rows.saturating_add(1);
            }
            "link" if args.get(0) == Some(&json!(true)) => {
                seed("child")?;
                call_in(
                    &cell,
                    &lead,
                    "demo.attach_cleared",
                    "att-1",
                    json!({"item_id":"child","parent_id":"parent"}),
                )
                .map_err(rerr)?;
            }
            "link" => {
                let id = format!("pub-{}", page(&cell, &staff, 4)?.0);
                call_in(
                    &cell,
                    &lead,
                    "demo.link",
                    &id,
                    json!({"item_id":id,"active":true,"parent_id":"parent"}),
                )
                .map_err(rerr)?;
            }
            "hide" => visible = false,
            "reveal" => {
                let req = crate::privacy::NornRevealRequest {
                    property: "email".into(),
                    purpose: Some("audit".into()),
                    idempotency_key: "reveal".into(),
                };
                let reply = cell
                    .reveal_object_property(
                        &scope_query(),
                        Some(&lead),
                        "demo.Item",
                        "parent",
                        &req,
                    )
                    .map_err(rerr)?;
                cleared = reply.receipt.markings == ["pii.contact"];
            }
            "init" | "populate" | "add" | "widen" | "tighten" => (),
            _ => return Err(action.to_owned().into()),
        }
        let low = page(&cell, &staff, 4)?.0;
        let high = page(&cell, &lead, 4)?
            .0
            .checked_sub(low)
            .ok_or("visibility")?;
        let limit = if visible { low } else { 0 };
        assert_eq!(
            page(&cell, if visible { &staff } else { &hidden }, 1)?,
            (limit.min(1), limit > 1)
        );
        Ok(json!({"rows":rows,"low":low,"high":high,"visible":visible,"cleared":cleared}))
    })
}
