mod exact;
mod fields;
mod forecast;
mod how_long;
mod optimise;
mod search;
mod table;
mod unusual;
mod variance;

use norn_ir::v2::analysis::{AnalysisBlocker, AnalysisGoal, AnalysisResult, Method};
use norn_ir::v2::view::ViewIrV2;
use serde_json::{Map, Value};

pub use fields::fields;

pub type Row = Map<String, Value>;

pub fn evaluate(
    goal: &AnalysisGoal,
    view: &ViewIrV2,
    rows: &[Row],
) -> Result<AnalysisResult, AnalysisBlocker> {
    match goal {
        AnalysisGoal::Optimise(goal) => {
            optimise::evaluate(goal, view, rows).map(AnalysisResult::Optimise)
        }
        AnalysisGoal::Forecast(goal) => {
            forecast::evaluate(goal, view, rows).map(AnalysisResult::Forecast)
        }
        AnalysisGoal::Unusual(goal) => {
            unusual::evaluate(goal, view, rows).map(AnalysisResult::Unusual)
        }
        AnalysisGoal::Variance(goal) => {
            variance::evaluate(goal, view, rows).map(AnalysisResult::Variance)
        }
        AnalysisGoal::HowLong(goal) => {
            how_long::evaluate(goal, view, rows).map(AnalysisResult::HowLong)
        }
        AnalysisGoal::Process(_) => Err(AnalysisBlocker::HistoryUnavailable),
    }
}

#[must_use]
pub fn method(goal: &AnalysisGoal) -> Method {
    let (name, estimate) = match goal {
        AnalysisGoal::Optimise(_) => ("whole-number-search", false),
        AnalysisGoal::Forecast(_) => ("separate-period-forecast", true),
        AnalysisGoal::Unusual(_) => ("median-distance", true),
        AnalysisGoal::Variance(_) => ("exact-difference", false),
        AnalysisGoal::HowLong(_) => ("kaplan-meier", true),
        AnalysisGoal::Process(_) => ("committed-paths", false),
    };
    Method {
        name: name.to_owned(),
        version: 1,
        estimate,
    }
}
