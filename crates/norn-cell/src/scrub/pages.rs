//! Shared immutable page chains for scrub cursors.

/// Immutable pages shared by the live cursor and its staged wake. Appending
/// only allocates the new page; abandoning a wake releases only its pages.
#[cfg_attr(test, derive(Debug))]
pub(crate) struct ScrubPages<T>(Option<std::sync::Arc<ScrubPage<T>>>);

#[cfg_attr(test, derive(Debug))]
struct ScrubPage<T> {
    values: Vec<T>,
    previous: ScrubPages<T>,
}

impl<T> Default for ScrubPages<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T> Clone for ScrubPages<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Drop for ScrubPages<T> {
    fn drop(&mut self) {
        // Release an unshared chain iteratively, including very long records.
        let mut page = self.0.take();
        while let Some(owned) = page.and_then(std::sync::Arc::into_inner) {
            let mut previous = owned.previous;
            page = previous.0.take();
        }
    }
}

impl<T> ScrubPages<T> {
    pub(crate) fn push(&mut self, values: Vec<T>) {
        if !values.is_empty() {
            let previous = std::mem::take(self);
            self.0 = Some(std::sync::Arc::new(ScrubPage { values, previous }));
        }
    }

    pub(crate) fn last(&self) -> Option<&T> {
        self.0.as_ref()?.values.last()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &T> {
        let mut pages = Vec::new();
        let mut page = self.0.as_deref();
        while let Some(current) = page {
            pages.push(current.values.as_slice());
            page = current.previous.0.as_deref();
        }
        pages.into_iter().rev().flatten()
    }
}
