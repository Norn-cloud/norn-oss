use std::ops::{Deref, DerefMut};
use std::sync::MutexGuard;

use norn_cell::engine::SqlEngine;

use super::{ActionCell, door::Door};
use crate::refusal::Refusal;

pub(crate) struct CellGuard<'a, E: SqlEngine> {
    held: MutexGuard<'a, Option<ActionCell<E>>>,
    door: &'a Door,
}

impl<'a, E: SqlEngine> CellGuard<'a, E> {
    pub(super) fn taken(
        held: MutexGuard<'a, Option<ActionCell<E>>>,
        door: &'a Door,
    ) -> Result<Self, Refusal> {
        let cell = held
            .as_ref()
            .ok_or_else(|| Refusal::host("the cell is unavailable"))?;
        cell.owner().refuse_writes(door.reads());
        cell.owner().keep_one_view(true);
        Ok(Self { held, door })
    }
}

impl<E: SqlEngine> Drop for CellGuard<'_, E> {
    fn drop(&mut self) {
        if let Some(cell) = self.held.as_ref() {
            self.door.follow(cell);
            cell.owner().keep_one_view(false);
        }
    }
}

impl<E: SqlEngine> Deref for CellGuard<'_, E> {
    type Target = ActionCell<E>;
    fn deref(&self) -> &ActionCell<E> {
        self.held
            .as_ref()
            .unwrap_or_else(|| unreachable!("a cell guard always holds the cell"))
    }
}

impl<E: SqlEngine> DerefMut for CellGuard<'_, E> {
    fn deref_mut(&mut self) -> &mut ActionCell<E> {
        self.held
            .as_mut()
            .unwrap_or_else(|| unreachable!("a cell guard always holds the cell"))
    }
}
