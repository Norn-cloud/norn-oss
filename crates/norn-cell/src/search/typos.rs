use std::mem::swap;

const ONE_EDIT_FROM: usize = 4;
const TWO_EDITS_FROM: usize = 8;

#[derive(Debug)]
pub(crate) struct Speller {
    letters: Vec<char>,
    limit: usize,
    term: Vec<char>,
    before_last: Vec<usize>,
    last: Vec<usize>,
    row: Vec<usize>,
}

fn at(row: &[usize], place: usize) -> usize {
    row.get(place).copied().unwrap_or(usize::MAX)
}

impl Speller {
    pub(crate) fn new(word: &str) -> Option<Self> {
        let letters: Vec<char> = word.chars().collect();
        let limit = match letters.len() {
            ..ONE_EDIT_FROM => return None,
            ONE_EDIT_FROM..TWO_EDITS_FROM => 1,
            TWO_EDITS_FROM.. => 2,
        };
        (!letters.iter().copied().any(char::is_numeric)).then(|| Self {
            letters,
            limit,
            term: Vec::new(),
            before_last: Vec::new(),
            last: Vec::new(),
            row: Vec::new(),
        })
    }

    pub(crate) fn opening(&self) -> String {
        self.letters.iter().take(1).collect()
    }

    pub(crate) fn edits(&mut self, term: &str) -> Option<usize> {
        self.term.clear();
        self.term.extend(term.chars());
        if self.term.len().abs_diff(self.letters.len()) > self.limit
            || self.term.first() != self.letters.first()
            || self.term.iter().copied().any(char::is_numeric)
        {
            return None;
        }
        self.last.clear();
        self.last.extend(0..=self.term.len());
        let mut above: Option<char> = None;
        for (down, letter) in (1_usize..).zip(&self.letters) {
            self.row.clear();
            self.row.push(down);
            let mut lowest = down;
            let mut left = down;
            let mut before: Option<char> = None;
            for (across, other) in self.term.iter().enumerate() {
                let changed = usize::from(letter != other);
                let mut best = at(&self.last, across)
                    .saturating_add(changed)
                    .min(at(&self.last, across.saturating_add(1)).saturating_add(1))
                    .min(left.saturating_add(1));
                if before == Some(*letter)
                    && above == Some(*other)
                    && let Some(two_back) = across.checked_sub(1)
                {
                    best = best.min(at(&self.before_last, two_back).saturating_add(1));
                }
                self.row.push(best);
                lowest = lowest.min(best);
                left = best;
                before = Some(*other);
            }
            if lowest > self.limit {
                return None;
            }
            above = Some(*letter);
            swap(&mut self.before_last, &mut self.last);
            swap(&mut self.last, &mut self.row);
        }
        self.last
            .last()
            .copied()
            .filter(|edits| (1..=self.limit).contains(edits))
    }
}

#[cfg(test)]
mod laws {
    use norn_testkit::finite::check_property;

    use super::Speller;

    fn reference(word: &[char], term: &[char]) -> usize {
        let ([rest @ .., a], [others @ .., b]) = (word, term) else {
            return word.len().max(term.len());
        };
        let one_more = |edits: usize| edits.saturating_add(1);
        let mut best = one_more(reference(rest, term))
            .min(one_more(reference(word, others)))
            .min(reference(rest, others).saturating_add(usize::from(a != b)));
        if let ([rest @ .., c], [others @ .., d]) = (rest, others)
            && a == d
            && b == c
        {
            best = best.min(one_more(reference(rest, others)));
        }
        best
    }

    fn texts(longest: usize) -> Vec<Vec<char>> {
        let mut out = vec![Vec::new()];
        let mut from = 0;
        for _ in 0..longest {
            let upto = out.len();
            for at in from..upto {
                for letter in ['a', 'ب', 'c'] {
                    let mut longer = out[at].clone();
                    longer.push(letter);
                    out.push(longer);
                }
            }
            from = upto;
        }
        out
    }

    #[test]
    fn edits_are_counted_exactly_for_every_short_pair() {
        let terms = texts(5);
        let words = terms.iter().filter(|word| word.len() == 4);
        check_property(words, |word| {
            let text: String = word.iter().collect();
            let mut speller = Speller::new(&text).unwrap();
            for term in &terms {
                let wanted = (term.first() == word.first())
                    .then(|| reference(word, term))
                    .filter(|edits| *edits == 1);
                let term: String = term.iter().collect();
                assert_eq!(speller.edits(&term), wanted, "{text} {term}");
            }
        });
    }

    #[test]
    fn a_long_word_allows_two_edits() {
        let long = |text: &[char]| -> Vec<char> { "abcd".chars().chain(text.to_vec()).collect() };
        let terms: Vec<_> = texts(4).iter().map(|text| long(text)).collect();
        let words = terms.iter().filter(|word| word.len() == 8);
        check_property(words, |word| {
            let text: String = word.iter().collect();
            let mut speller = Speller::new(&text).unwrap();
            for term in &terms {
                let wanted =
                    Some(reference(&word[4..], &term[4..])).filter(|edits| (1..=2).contains(edits));
                let term: String = term.iter().collect();
                assert_eq!(speller.edits(&term), wanted, "{text} {term}");
            }
        });
    }

    #[test]
    fn short_words_and_numbers_are_taken_as_written() {
        check_property(
            ["", "abc", "شحن", "po1042", "فاتورة٧", "2027"],
            |word| {
                assert!(Speller::new(word).is_none(), "{word}");
            },
        );
        let mut speller = Speller::new("pumps").unwrap();
        assert_eq!(speller.edits("pump5"), None);
        assert_eq!(speller.edits("pumsp"), Some(1));
        assert_eq!(speller.edits("pumps"), None);
    }
}
