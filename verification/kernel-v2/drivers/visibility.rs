use super::super::policy::{LocalObjectAccess, with_authority};
use super::*;
use crate::object_links::{VisibleLinkFilter, visible_links_touching};
#[path = "stream.rs"]
mod spock;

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
    let docs = reveal_documents()?;
    let cell = open_cell(&docs)?;
    let public = open_cell(&docs)?;
    let lead = actor("lead", &["cleared", "admin", "member"]);
    let staff = actor("staff", &["admin", "member"]);
    let hidden = actor("guest", &[]);
    let mut visible = true;
    let mut cleared = false;
    let mut rows = 0_usize;
    spock::record(|action, args| {
        let seed = |world: &LocalCell, id: &str| {
            call_in(
                world,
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
                seed(&cell, id)?;
                seed(&public, id)?;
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
                seed(&cell, "child")?;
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
                for world in [&public, &cell] {
                    call_in(
                        world,
                        &lead,
                        "demo.link",
                        &id,
                        json!({"item_id":id,"active":true,"parent_id":"parent"}),
                    )
                    .map_err(rerr)?;
                }
            }
            "hide" => visible = false,
            "reveal" => {
                let req = crate::privacy::NornRevealRequest {
                    property: "email".into(),
                    purpose: Some("audit".into()),
                    idempotency_key: "reveal".into(),
                    expected_version: None,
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
        let viewer = if visible { &staff } else { &hidden };
        assert_eq!(page(&public, viewer, 1)?, page(&cell, viewer, 1)?);
        let limit = if visible { low } else { 0 };
        assert_eq!(page(&cell, viewer, 1)?, (limit.min(1), limit > 1));
        Ok(json!({"rows":rows,"low":low,"high":high,"visible":visible,"cleared":cleared}))
    })
}
