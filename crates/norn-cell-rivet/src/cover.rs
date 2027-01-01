use anyhow::Result;
use norn_api::HttpRequest;
use norn_api::route_table::{RouteEffect, effect, installing};

use crate::access::{ADMISSION, PROJECTIONS};
use crate::alarm::Covered;
use crate::fork_entry::FORK_ACCESS;

pub(crate) struct Ready<'a>(&'a HttpRequest);

impl<'a> Ready<'a> {
    pub(crate) const fn request(&self) -> &'a HttpRequest {
        self.0
    }
}

pub(crate) fn may_save(method: &str, path: &str) -> bool {
    !matches!(
        (method, path),
        ("POST", PROJECTIONS | FORK_ACCESS) | ("GET", ADMISSION)
    ) && effect(method, path) != Some(RouteEffect::Reads)
}

pub(crate) fn ready(
    request: &HttpRequest,
    needs_timers: impl FnOnce() -> Option<bool>,
    guard: impl FnOnce() -> Result<Covered>,
) -> Result<Ready<'_>> {
    let (method, path) = (&request.method, &request.path);
    if installing(method, path).is_some()
        || (may_save(method, path) && needs_timers().unwrap_or(true))
    {
        let _covered = guard()?;
    }
    Ok(Ready(request))
}

#[cfg(test)]
mod laws {
    use std::cell::Cell;
    use std::collections::BTreeMap;

    use anyhow::{anyhow, ensure};
    use norn_api::route_table::ROUTE_TABLE;

    use super::*;

    #[test]
    fn every_request_that_may_leave_a_timer_is_guarded_and_no_read_is() -> Result<()> {
        let known = ROUTE_TABLE.iter().map(|route| {
            let reads = route.effect == RouteEffect::Reads;
            (route.method, route.template, reads)
        });
        let others = [
            ("POST", PROJECTIONS, true),
            ("POST", FORK_ACCESS, true),
            ("GET", ADMISSION, true),
            ("POST", "/v9/unknown", false),
            ("DELETE", PROJECTIONS, false),
        ];
        crate::check_oracle(known.chain(others), |(method, path, reads)| {
            let request = HttpRequest {
                method: method.to_owned(),
                path: path.to_owned(),
                query: String::new(),
                headers: BTreeMap::new(),
                body: String::new(),
            };
            let installs = path.ends_with("definitions:apply");
            for needs in [None, Some(false), Some(true)] {
                let guarded = Cell::new(false);
                let refused = ready(
                    &request,
                    || needs,
                    || {
                        guarded.set(true);
                        Err(anyhow!("not stored"))
                    },
                )
                .is_err();
                let wanted = installs || (!reads && needs != Some(false));
                ensure!(
                    guarded.get() == wanted && refused == wanted,
                    "{method} {path} with timers {needs:?}: guarded {}, refused {refused}",
                    guarded.get()
                );
            }
            anyhow::Ok(())
        })
    }
}
