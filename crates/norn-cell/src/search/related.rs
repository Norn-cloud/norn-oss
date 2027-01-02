use super::types::SearchHit;
use super::visibility_core::closer_meaning;

pub const MEANING_ONE: i16 = i16::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldMeaning<'a> {
    Missing,
    Refused,
    Vector(&'a [i16]),
}

#[derive(Debug, Clone, Copy)]
pub struct ReadableText<'a> {
    pub object_type: &'a str,
    pub object_id: &'a str,
    pub version: u64,
    pub meaning: HeldMeaning<'a>,
}

impl ReadableText<'_> {
    fn is(&self, hit: &SearchHit) -> bool {
        (self.object_type, self.object_id) == (hit.object_type.as_str(), hit.object_id.as_str())
    }

    fn precedes(&self, other: &Self) -> bool {
        (self.object_type, self.object_id) < (other.object_type, other.object_id)
    }
}

fn closeness(left: &[i16], right: &[i16]) -> i64 {
    left.iter().zip(right).fold(0_i64, |sum, (a, b)| {
        sum.saturating_add(i64::from(i32::from(*a).saturating_mul(i32::from(*b))))
    })
}

fn shown(score: i64) -> f64 {
    let one = i64::from(MEANING_ONE);
    let rounded = i32::try_from(score.div_euclid(one)).unwrap_or(i32::MAX);
    f64::from(rounded) / f64::from(MEANING_ONE)
}

#[must_use]
pub fn related<'a>(
    asked: &[i16],
    floor: i64,
    most: usize,
    readable: impl IntoIterator<Item = ReadableText<'a>>,
    found: &[SearchHit],
) -> Option<Vec<SearchHit>> {
    let mut best: Vec<(i64, ReadableText<'a>)> = Vec::new();
    for text in readable {
        let vector = match text.meaning {
            HeldMeaning::Vector(vector) if vector.len() == asked.len() => vector,
            HeldMeaning::Refused => continue,
            HeldMeaning::Missing | HeldMeaning::Vector(_) => return None,
        };
        if found.iter().any(|hit| text.is(hit)) {
            continue;
        }
        let score = closeness(asked, vector);
        let after = |(kept, other): &(i64, ReadableText<'a>)| {
            closer_meaning(score, floor, Some(*kept), text.precedes(other))
        };
        if !closer_meaning(score, floor, None, true) {
            continue;
        }
        let at = best.iter().position(after).unwrap_or(best.len());
        if at < most {
            best.insert(at, (score, text));
            best.truncate(most);
        }
    }
    Some(
        best.into_iter()
            .map(|(score, text)| SearchHit {
                object_type: text.object_type.to_owned(),
                object_id: text.object_id.to_owned(),
                version: text.version,
                score: shown(score),
                snippet: None,
            })
            .collect(),
    )
}
