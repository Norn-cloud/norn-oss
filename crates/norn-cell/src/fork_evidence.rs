use norn_ir::RuntimeValue;

use crate::codec::hash_json;
use crate::error::CellError;
use crate::export::ExportRecord;
use crate::read::entry_hash_with_pin;
use crate::store::{MAIN_WORLD, Receipt, ReceiptBody};

pub fn verify_main_receipt(receipt: &Receipt) -> Result<(), CellError> {
    if receipt.body.fork_pin.is_some() || receipt.body.world != MAIN_WORLD {
        return Err(CellError::ForkEvidenceForbidden);
    }
    let body_json = serde_json::to_value(&receipt.body)?;
    if hash_json(&body_json)? != receipt.hash {
        return Err(CellError::LedgerCorrupt {
            seq: receipt.body.commit_seq,
            reason: "receipt hash does not verify".to_owned(),
        });
    }
    Ok(())
}

pub fn refuse_fork_bound_export_record(record: &ExportRecord) -> Result<(), CellError> {
    if record.receipt.body.fork_pin.is_some() || record.receipt.body.world != MAIN_WORLD {
        return Err(CellError::ForkEvidenceForbidden);
    }
    Ok(())
}

pub fn verify_main_export_record(record: &ExportRecord) -> Result<(), CellError> {
    refuse_fork_bound_export_record(record)?;
    verify_main_receipt(&record.receipt)
}

pub(crate) fn receipt_entry_hash_ok(
    receipt: &ReceiptBody,
    seq: u64,
    event: &RuntimeValue,
    prev: &str,
    expected_hash: &str,
) -> Result<bool, CellError> {
    Ok(entry_hash_with_pin(
        seq,
        receipt.commit_seq,
        &receipt.world,
        event,
        prev,
        receipt.fork_pin.as_ref(),
    )? == expected_hash)
}

pub(crate) fn verify_receipt_fork_binding(
    store_pin: Option<&crate::fork::ForkPin>,
    body: &ReceiptBody,
) -> Result<(), CellError> {
    let corrupt = |reason: &str| CellError::LedgerCorrupt {
        seq: body.commit_seq,
        reason: reason.to_owned(),
    };
    if let Some(commit_pin) = &body.fork_pin {
        let Some(pin) = store_pin else {
            return Err(CellError::ForkEvidenceForbidden);
        };
        if commit_pin.world.is_empty()
            || commit_pin.world == MAIN_WORLD
            || commit_pin.world == commit_pin.parent
            || commit_pin.main_horizon > commit_pin.base.commits
            || body.commit_seq <= commit_pin.main_horizon
        {
            return Err(corrupt("invalid fork pin bound into receipt"));
        }
        if body.commit_seq <= pin.main_horizon {
            return Err(corrupt("main-horizon receipt carries a fork pin"));
        }
        if commit_pin.main_horizon != pin.main_horizon {
            return Err(corrupt("fork receipt left main at another commit"));
        }
        if body.world != MAIN_WORLD {
            return Err(corrupt("fork receipt names a world other than main"));
        }
        if body.commit_seq > pin.base.commits && commit_pin != pin {
            return Err(corrupt("fork receipt does not match store fork pin"));
        }
    } else if store_pin.is_some_and(|pin| body.commit_seq > pin.main_horizon) {
        return Err(corrupt("fork receipt is missing its fork pin"));
    }
    let fork = body.fork_pin.as_ref().map(|pin| &pin.world);
    if body
        .written
        .iter()
        .any(|row| row.fork_world.as_ref() != fork)
    {
        return Err(corrupt("receipt row names another fork"));
    }
    Ok(())
}

pub(crate) fn verify_receipt_fork_lineage(
    previous: Option<&crate::fork::ForkPin>,
    head: (u64, &str),
    body: &ReceiptBody,
) -> Result<(), CellError> {
    let Some(pin) = body.fork_pin.as_ref() else {
        return Ok(());
    };
    let starts_here = pin.base.commits.checked_add(1) == Some(body.commit_seq)
        && (pin.base.seq, pin.base.hash.as_str()) == head;
    if previous == Some(pin) || starts_here {
        return Ok(());
    }
    Err(CellError::LedgerCorrupt {
        seq: body.commit_seq,
        reason: "fork receipt does not keep its fork's pin".to_owned(),
    })
}
