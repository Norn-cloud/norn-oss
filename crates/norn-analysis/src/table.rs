use norn_ir::v2::analysis::{AnalysisBlocker, Measured};
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::view::{ViewColumn, ViewIrV2};
use serde_json::Value;

use crate::Row;
use crate::exact::Exact;

pub(crate) struct Table<'a> {
    pub(crate) view: &'a ViewIrV2,
    pub(crate) rows: &'a [Row],
}

pub(crate) struct Column {
    pub(crate) scale: u8,
    pub(crate) values: Vec<i128>,
}

fn unwrap(ty: &CoreType) -> &CoreType {
    if let CoreType::Option { inner } = ty {
        inner
    } else {
        ty
    }
}

impl<'a> Table<'a> {
    pub(crate) fn new(
        view: &'a ViewIrV2,
        rows: &'a [Row],
        population: &str,
    ) -> Result<Self, AnalysisBlocker> {
        if view.from.0 != population {
            return Err(AnalysisBlocker::PopulationMismatch);
        }
        Ok(Self { view, rows })
    }

    pub(crate) fn column(&self, name: &str) -> Result<&'a ViewColumn, AnalysisBlocker> {
        self.view
            .select
            .iter()
            .find(|column| column.name == name)
            .ok_or(AnalysisBlocker::MissingColumn)
    }

    pub(crate) fn numbers(&self, name: &str) -> Result<Column, AnalysisBlocker> {
        let scale = match unwrap(&self.column(name)?.ty) {
            CoreType::Int(_) => 0,
            CoreType::Decimal(ty) => ty.scale,
            CoreType::Quantity(ty) => ty.amount.scale,
            CoreType::Bool
            | CoreType::Currency
            | CoreType::Text { .. }
            | CoreType::Enum { .. }
            | CoreType::Instant
            | CoreType::Date
            | CoreType::Duration
            | CoreType::Option { .. }
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt => return Err(AnalysisBlocker::InvalidGoal),
        };
        let values = self
            .rows
            .iter()
            .map(|row| {
                row.get(name)
                    .and_then(Exact::cell)
                    .and_then(|value| value.at(scale))
                    .ok_or(AnalysisBlocker::InvalidValue)
            })
            .collect::<Result<_, _>>()?;
        Ok(Column { scale, values })
    }

    pub(crate) fn whole(&self, name: &str) -> Result<Vec<i64>, AnalysisBlocker> {
        let column = self.numbers(name)?;
        if column.scale != 0 {
            return Err(AnalysisBlocker::InvalidGoal);
        }
        column
            .values
            .into_iter()
            .map(|value| i64::try_from(value).map_err(|_error| AnalysisBlocker::TooLarge))
            .collect()
    }

    pub(crate) fn optional_whole(&self, name: &str) -> Result<Vec<Option<i64>>, AnalysisBlocker> {
        if !matches!(unwrap(&self.column(name)?.ty), CoreType::Int(_)) {
            return Err(AnalysisBlocker::InvalidGoal);
        }
        self.rows
            .iter()
            .map(|row| match row.get(name) {
                None | Some(Value::Null) => Ok(None),
                Some(value) => value
                    .as_i64()
                    .map(Some)
                    .ok_or(AnalysisBlocker::InvalidValue),
            })
            .collect()
    }

    pub(crate) fn text(&self, name: &str) -> Result<Vec<String>, AnalysisBlocker> {
        self.column(name)?;
        self.rows
            .iter()
            .map(|row| match row.get(name) {
                Some(Value::String(text)) => Ok(text.clone()),
                Some(Value::Number(number)) => Ok(number.to_string()),
                Some(Value::Bool(flag)) => Ok(flag.to_string()),
                Some(Value::Null | Value::Array(_) | Value::Object(_)) | None => {
                    Err(AnalysisBlocker::InvalidValue)
                }
            })
            .collect()
    }

    pub(crate) fn measured(
        &self,
        names: &[&str],
        currency: Option<&str>,
    ) -> Result<Measured, AnalysisBlocker> {
        let mut unit = None;
        let mut money = None;
        for name in names {
            let column = self.column(name)?;
            let found = if let CoreType::Quantity(quantity) = unwrap(&column.ty) {
                Some(quantity.unit.clone())
            } else {
                None
            };
            if *unit.get_or_insert_with(|| found.clone()) != found {
                return Err(AnalysisBlocker::MixedUnits);
            }
            let priced = column.currency_source.is_some();
            if *money.get_or_insert(priced) != priced {
                return Err(AnalysisBlocker::MixedCurrencies);
            }
        }
        let currency = match (money.unwrap_or(false), currency) {
            (true, None) => return Err(AnalysisBlocker::MissingCurrency),
            (_, None) => None,
            (_, Some(name)) => {
                if !matches!(unwrap(&self.column(name)?.ty), CoreType::Currency) {
                    return Err(AnalysisBlocker::MissingCurrency);
                }
                let mut codes = self.text(name)?.into_iter();
                let first = codes.next();
                if codes.any(|code| Some(&code) != first.as_ref()) {
                    return Err(AnalysisBlocker::MixedCurrencies);
                }
                first
            }
        };
        Ok(Measured {
            unit: unit.flatten(),
            currency,
        })
    }
}
