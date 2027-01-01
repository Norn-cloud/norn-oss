use std::collections::BTreeSet;

use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::is_combining_mark;

const ARTICLE: &str = "ال";
const STEM_CHARS: usize = 3;

const fn silent(symbol: char) -> bool {
    matches!(symbol,
        '\u{0300}'..='\u{036f}'
        | '\u{0610}'..='\u{061a}'
        | '\u{0640}'
        | '\u{064b}'..='\u{065f}'
        | '\u{0670}'
        | '\u{06d6}'..='\u{06dc}'
        | '\u{06df}'..='\u{06e4}'
        | '\u{06e7}'..='\u{06e8}'
        | '\u{06ea}'..='\u{06ed}'
        | '\u{200c}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2066}'..='\u{2069}')
}

const fn one_spelling(symbol: char) -> char {
    match symbol {
        'ς' => 'σ',
        'ٱ' => 'ا',
        'ى' | 'ی' => 'ي',
        'ة' => 'ه',
        'ک' => 'ك',
        '٠' | '۰' => '0',
        '١' | '۱' => '1',
        '٢' | '۲' => '2',
        '٣' | '۳' => '3',
        '٤' | '۴' => '4',
        '٥' | '۵' => '5',
        '٦' | '۶' => '6',
        '٧' | '۷' => '7',
        '٨' | '۸' => '8',
        '٩' | '۹' => '9',
        other => other,
    }
}

#[must_use]
pub fn fold(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    text.nfkd()
        .flat_map(char::to_lowercase)
        .nfkd()
        .filter(|symbol| !silent(*symbol))
        .map(one_spelling)
        .collect::<String>()
        .replace('ß', "ss")
}

fn without_article(word: &str) -> &str {
    word.strip_prefix(ARTICLE)
        .filter(|stem| stem.chars().nth(STEM_CHARS.saturating_sub(1)).is_some())
        .unwrap_or(word)
}

#[must_use]
pub fn tokenize(text: &str) -> Vec<String> {
    fold(text)
        .split(|symbol: char| !symbol.is_alphanumeric() && !is_combining_mark(symbol))
        .filter(|word| !word.is_empty())
        .map(|word| without_article(word).to_owned())
        .collect()
}

#[must_use]
pub fn extract_trigrams(text: &str) -> BTreeSet<[u8; 3]> {
    fold(text)
        .as_bytes()
        .windows(3)
        .filter_map(|window| window.try_into().ok())
        .collect()
}

#[cfg(test)]
mod laws {
    use norn_testkit::finite::check_property;

    use super::*;

    #[test]
    fn folding_a_folded_character_changes_nothing() {
        check_property('\0'..=char::MAX, |symbol| {
            let once = fold(&symbol.to_string());
            assert_eq!(fold(&once), once, "{symbol:?}");
            assert!(!once.chars().any(silent), "{symbol:?}");
        });
    }

    #[test]
    fn every_spelling_of_a_word_gives_the_same_tokens() {
        let letters: Vec<char> = ('ا'..='غ').chain('ف'..='ي').collect();
        let spellings = |letter: char| -> &'static [&'static str] {
            match letter {
                'ا' => &["ا", "أ", "إ", "آ", "ٱ", "ا\u{654}", "اـ", "اَ"],
                'ي' => &["ي", "ى", "ی", "ئ", "يـ", "يّ"],
                'ه' => &["ه", "ة", "هـ", "هُ"],
                'ك' => &["ك", "ک", "كْ"],
                'و' => &["و", "ؤ", "وً"],
                _ => &[],
            }
        };
        let words = letters.iter().flat_map(|first| {
            letters
                .iter()
                .map(move |second| [*first, 'م', *second, 'ل'])
        });
        check_property(words, |word| {
            let plain: String = word.iter().collect();
            let wanted = tokenize(&plain);
            assert_eq!(wanted.len(), 1, "{plain}");
            for (at, letter) in word.iter().enumerate() {
                for spelling in spellings(*letter) {
                    let varied: String = word
                        .iter()
                        .enumerate()
                        .map(|(place, letter)| {
                            if place == at {
                                (*spelling).to_owned()
                            } else {
                                letter.to_string()
                            }
                        })
                        .collect();
                    assert_eq!(tokenize(&varied), wanted, "{varied} for {plain}");
                    assert_eq!(fold(&varied), fold(&plain), "{varied} for {plain}");
                }
            }
            if !fold(&plain).starts_with(ARTICLE) {
                assert_eq!(tokenize(&format!("ال{plain}")), wanted, "{plain}");
            }
        });
    }

    #[test]
    fn a_contained_text_shares_every_trigram() {
        let texts = [
            "Crème BRÛLÉE",
            "الطَّلَب رقم ١٢٣",
            "ﬁnal ﷺ Straße",
            "Ⅷ أمرُ الشراء",
        ];
        let parts = texts.iter().flat_map(|text| {
            let starts = text.char_indices().map(|(at, _)| at);
            starts.flat_map(move |from| {
                let ends = text
                    .char_indices()
                    .map(|(at, symbol)| at + symbol.len_utf8());
                ends.filter(move |to| *to > from)
                    .map(move |to| (*text, from, to))
            })
        });
        check_property(parts, |(text, from, to)| {
            let Some(part) = text.get(from..to) else {
                return;
            };
            if fold(text).contains(&fold(part)) {
                assert!(
                    extract_trigrams(part).is_subset(&extract_trigrams(text)),
                    "{part}"
                );
            }
        });
    }
}
