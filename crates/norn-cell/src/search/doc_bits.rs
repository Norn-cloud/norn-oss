use super::bits_core::{has_bit, in_both, in_either, with_bit};
use super::scoring::u64_to_f64;

const WORD_BITS: usize = 64;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DocBits {
    words: Vec<u64>,
    docs: usize,
}

fn place(ordinal: u32) -> Option<(usize, u64)> {
    let ordinal = usize::try_from(ordinal).ok()?;
    let bit = u64::try_from(ordinal % WORD_BITS).ok()?;
    Some((ordinal / WORD_BITS, bit))
}

fn ones(words: impl Iterator<Item = u64>) -> u64 {
    words.fold(0, |sum, word| {
        sum.saturating_add(u64::from(word.count_ones()))
    })
}

impl DocBits {
    pub(crate) fn new(docs: usize) -> Self {
        Self {
            words: vec![0; docs.div_ceil(WORD_BITS)],
            docs,
        }
    }

    pub(crate) fn set(&mut self, ordinal: u32) {
        let inside = usize::try_from(ordinal).is_ok_and(|ordinal| ordinal < self.docs);
        if let Some((word, bit)) = place(ordinal).filter(|_| inside)
            && let Some(word) = self.words.get_mut(word)
        {
            *word = with_bit(*word, bit);
        }
    }

    pub(crate) fn contains(&self, ordinal: u32) -> bool {
        place(ordinal)
            .and_then(|(word, bit)| self.words.get(word).map(|word| has_bit(*word, bit)))
            .unwrap_or(false)
    }

    pub(crate) fn count(&self) -> u64 {
        ones(self.words.iter().copied())
    }

    pub(crate) fn count_shared(&self, other: &Self) -> u64 {
        ones(
            self.words
                .iter()
                .zip(&other.words)
                .map(|(a, b)| in_both(*a, *b)),
        )
    }

    pub(crate) fn add(&mut self, other: &Self) {
        for (to, from) in self.words.iter_mut().zip(&other.words) {
            *to = in_either(*to, *from);
        }
    }

    pub(crate) fn keep(&mut self, other: &Self) {
        self.words
            .resize(other.words.len().min(self.words.len()), 0);
        for (to, from) in self.words.iter_mut().zip(&other.words) {
            *to = in_both(*to, *from);
        }
    }

    pub(crate) fn sum_of(&self, values: &[u32]) -> u64 {
        self.words
            .iter()
            .zip(values.chunks(WORD_BITS))
            .fold(0, |sum, (word, values)| {
                let mut left = *word;
                let mut sum = sum;
                while left != 0 {
                    let at = usize::try_from(left.trailing_zeros()).unwrap_or(WORD_BITS);
                    sum = sum.saturating_add(u64::from(values.get(at).copied().unwrap_or(0)));
                    left &= left.wrapping_sub(1);
                }
                sum
            })
    }

    pub(crate) const fn size(&self) -> usize {
        self.words.len().saturating_mul(size_of::<u64>())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CorpusStats {
    pub(crate) n_auth: u64,
    pub(crate) avgdl: f64,
}

impl CorpusStats {
    pub(crate) fn measure<'a>(
        segments: impl IntoIterator<Item = (&'a DocBits, &'a [u32])>,
    ) -> Self {
        let (mut n_auth, mut tokens) = (0_u64, 0_u64);
        for (allowed, doc_lens) in segments {
            n_auth = n_auth.saturating_add(allowed.count());
            tokens = tokens.saturating_add(allowed.sum_of(doc_lens));
        }
        let avgdl = if n_auth == 0 || tokens == 0 {
            1.0
        } else {
            (u64_to_f64(tokens) / u64_to_f64(n_auth)).max(1.0)
        };
        Self { n_auth, avgdl }
    }
}
