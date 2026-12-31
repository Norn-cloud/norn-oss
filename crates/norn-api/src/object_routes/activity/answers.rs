use std::collections::BTreeMap;

const MAX_ANSWERS: usize = 50_000;
const MAX_KEY_BYTES: usize = 4_194_304;

pub(crate) struct Answers {
    kept: BTreeMap<String, BTreeMap<String, bool>>,
    entries: usize,
    bytes: usize,
    #[cfg(test)]
    pub(crate) reused: [u64; 2],
    #[cfg(test)]
    pub(crate) declined: u64,
}

impl Default for Answers {
    fn default() -> Self {
        Self::within(MAX_ANSWERS, MAX_KEY_BYTES)
    }
}

impl Answers {
    pub(crate) const fn within(entries: usize, bytes: usize) -> Self {
        Self {
            kept: BTreeMap::new(),
            entries,
            bytes,
            #[cfg(test)]
            reused: [0; 2],
            #[cfg(test)]
            declined: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn holds_any(&self) -> bool {
        !self.kept.is_empty()
    }

    pub(super) fn get(&mut self, object_type: &str, id: &str) -> Option<bool> {
        let answer = self.kept.get(object_type)?.get(id).copied()?;
        #[cfg(test)]
        if let Some(times) = self.reused.get_mut(usize::from(answer)) {
            *times = times.saturating_add(1);
        }
        Some(answer)
    }

    pub(super) fn keep(&mut self, object_type: &str, id: &str, answer: bool) {
        let key = object_type.len().saturating_add(id.len());
        let left = self.entries.checked_sub(1).zip(self.bytes.checked_sub(key));
        let Some((entries, bytes)) = left else {
            #[cfg(test)]
            {
                self.declined = self.declined.saturating_add(1);
            }
            return;
        };
        (self.entries, self.bytes) = (entries, bytes);
        self.kept
            .entry(object_type.to_owned())
            .or_default()
            .insert(id.to_owned(), answer);
    }
}
