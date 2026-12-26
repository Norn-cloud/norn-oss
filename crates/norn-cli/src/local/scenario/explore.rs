use std::path::Path;

use clap::Args;

use super::TestArgs;
use crate::authoring::CommandOutput;

#[doc = " Compatibility stub keeping `norn test` scenario arguments compiling."]
#[derive(Debug, Args, Default)]
pub(crate) struct ExploreArgs {
    #[arg(long, hide = true)]
    pub(crate) explore: Option<String>,
}

pub(crate) fn execute_explore_test(
    _args: &TestArgs,
    _boundary_root: Option<&Path>,
) -> CommandOutput {
    CommandOutput::usage_or_io_error("`norn test --explore` has been removed")
}
