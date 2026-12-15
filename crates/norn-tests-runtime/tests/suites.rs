//! Consolidated integration test binary for runtime, IO, `DataFusion`, authoring, and worker crates.

#[path = "../../norn-authoring/tests/suites.rs"]
mod norn_authoring;
#[path = "../../norn-intake-gateway/tests/e2e_intake.rs"]
mod norn_intake_gateway;
#[path = "../../norn-kpi-bench/tests/suites.rs"]
mod norn_kpi_bench;
#[path = "../../norn-olap-datafusion/tests/suites.rs"]
mod norn_olap_datafusion;
use norn_olap_datafusion::{hegel_support, suites};
#[path = "../../norn-testkit/tests/suites.rs"]
mod norn_testkit;
#[path = "../../norn-workers/tests/suites.rs"]
mod norn_workers;
