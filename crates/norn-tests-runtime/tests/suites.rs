#[path = "../../norn-authoring/tests/suites.rs"]
mod norn_authoring;
#[path = "../../norn-testkit/tests/suites.rs"]
mod norn_testkit;

#[cfg(feature = "native")]
mod review_journey;

#[cfg(feature = "native")]
mod capacity_journey;

#[cfg(feature = "native")]
mod presentation;

#[cfg(feature = "native")]
mod temporal_views;

#[cfg(feature = "native")]
mod avg_views;
