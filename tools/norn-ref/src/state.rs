use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};

use crate::catalog::Catalog;
use crate::laws::{self, Offsets};
use crate::store::Rows;
use crate::{Fault, Result, action, array, calendar, decode, optional, string};

fn digest(domain: &str, data: &Json) -> String {
    let mut hash = Sha256::new();
    hash.update(domain.as_bytes());
    hash.update([0]);
    hash.update(data.to_string().as_bytes());
    format!("{:x}", hash.finalize())
}

fn state_hash(rows: &Rows, offsets: &Offsets) -> String {
    digest("state/v1", &json!({"rows":rows,"offsets":offsets}))
}

pub(crate) fn replay(request: &Json, fuel: &mut u64) -> Result<Json> {
    let catalog = Catalog::load(&request["pack"])?;
    let mut rows: Rows = optional(request, "rows")?;
    let offsets: Offsets = optional(request, "offsets")?;
    let today = request
        .get("today")
        .map(|s| calendar::date(string(s)?))
        .transpose()?;
    for (name, instances) in &mut rows {
        let obj = catalog.object(name)?;
        for row in instances.values_mut() {
            for (key, raw) in &mut row.values {
                let prop = obj.properties.get(key).ok_or(Fault::Code("property"))?;
                *raw = prop.ty.read(raw)?.wire();
            }
        }
    }
    laws::check(&catalog, &rows, &offsets, today, fuel)?;
    let mut head = digest("genesis/v1", &json!(state_hash(&rows, &offsets)));
    let mut receipts = Vec::new();
    let mut refusals = Vec::new();
    for (index, step) in array(&request["steps"])?.iter().enumerate() {
        let call = &step["call"];
        let on = call
            .get("today")
            .map(|s| calendar::date(string(s)?))
            .transpose()?
            .or(today);
        let result = action::apply(&catalog, &rows, call, on, fuel).and_then(|next| {
            laws::check(&catalog, &next, &offsets, on, fuel)?;
            Ok(next)
        });
        let expected = step.get("expectRefusal").map(string).transpose()?;
        match (result, expected) {
            (Err(error), Some(wanted)) if error.code() == wanted => {
                refusals.push(json!({"step":index,"code":wanted}));
            }
            (Err(error), _) => return Err(error),
            (Ok(_), Some(_)) => return Err(Fault::Code("expected-refusal")),
            (Ok(next), None) => {
                let body = json!({
                    "previous":head, "call":call, "postState":state_hash(&next,&offsets),
                    "sequence":receipts.len() + 1, "today":on.map(calendar::format_date)
                });
                head = digest("receipt/v1", &body);
                receipts.push(json!({"body":body,"hash":head}));
                rows = next;
            }
        }
    }
    if let Some(expected) = request.get("receipts")
        && decode::<Vec<Json>>(expected)? != receipts
    {
        return Err(Fault::Code("receipt-mismatch"));
    }
    if let Some(expected) = request.get("head")
        && string(expected)? != head
    {
        return Err(Fault::Code("receipt-mismatch"));
    }
    Ok(
        json!({"postState":state_hash(&rows,&offsets),"rows":rows,"head":head,
              "receipts":receipts,"refusals":refusals}),
    )
}
