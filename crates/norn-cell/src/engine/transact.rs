#![doc = " Shared transaction glue of callback-style hosts (`Transact`, TXN-ATOMIC-1)."]

use crate::CellError;

pub trait Transact {
    type Thrown;

    #[doc = " Runs `callback` synchronously inside one transaction: commits when it"]
    fn transaction_sync<F: FnMut() -> Result<(), Self::Thrown>>(
        &self,
        callback: &mut F,
    ) -> Result<(), Self::Thrown>;

    fn rollback_marker(&self) -> Self::Thrown;

    fn is_rollback_marker(&self, thrown: &Self::Thrown) -> bool;

    fn callback_reused(&self) -> Self::Thrown;

    fn engine_error(&self, thrown: &Self::Thrown) -> CellError;
}

struct Active<'a>(&'a std::cell::Cell<bool>);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

#[doc = " [`SqlEngine::transaction`](super::SqlEngine::transaction) over a"]
pub fn run_transaction<H: Transact, T, X: From<CellError>>(
    host: &H,
    active: &std::cell::Cell<bool>,
    f: impl FnOnce() -> Result<T, X>,
) -> Result<T, X> {
    if active.replace(true) {
        return Err(CellError::Engine("nested transaction refused".into()).into());
    }
    let _active = Active(active);
    let mut operation = Some(f);
    let mut output = None;
    let mut callback = || -> Result<(), H::Thrown> {
        let Some(f) = operation.take() else {
            return Err(host.callback_reused());
        };
        let result = f();
        let failed = result.is_err();
        output = Some(result);
        if failed {
            Err(host.rollback_marker())
        } else {
            Ok(())
        }
    };
    let result = host.transaction_sync(&mut callback);
    match (result, output) {
        (Err(thrown), Some(Err(refusal))) if host.is_rollback_marker(&thrown) => Err(refusal),
        (Err(thrown), _) => Err(host.engine_error(&thrown).into()),
        (Ok(()), Some(Ok(value))) => Ok(value),
        (Ok(()), None | Some(Err(_))) => {
            Err(CellError::Engine("transaction callback/rollback missing".into()).into())
        }
    }
}
