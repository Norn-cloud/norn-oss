use crate::normalize::normalize_name;

const ARTICLES: [&str; 3] = ["ال", "al", "el"];
const SERVANT_OF: [&str; 5] = ["عبدال", "abdel", "abdul", "abdal", "abdol"];
const SERVANT_KEY: &str = "bd";
const VOWELS_ONLY_KEY: &str = "a";
const UNNAMED_WORDS: [&str; 18] = [
    "ال",
    "al",
    "el",
    "شركه",
    "الشركه",
    "موسسه",
    "مجموعه",
    "company",
    "co",
    "corp",
    "corporation",
    "establishment",
    "est",
    "group",
    "inc",
    "limited",
    "llc",
    "ltd",
];

fn digraph(letter: char, next: Option<char>) -> Option<char> {
    if next != Some('h') {
        return None;
    }
    match letter {
        'k' => Some('x'),
        'g' => Some('g'),
        's' | 'c' => Some('c'),
        't' => Some('t'),
        'p' => Some('f'),
        _ => None,
    }
}

fn sound(letter: char, next: Option<char>, initial: bool) -> Option<char> {
    let class = match letter {
        'a' | 'e' | 'i' | 'o' | 'u' | 'æ' | 'ø' | 'œ' | 'ə' | 'ı' | 'ا' | 'ع' | 'ء' => {
            return None;
        }
        'w' | 'و' => return initial.then_some('w'),
        'y' | 'ي' => return initial.then_some('y'),
        'c' if matches!(next, Some('e' | 'i' | 'y')) => 's',
        'b' | 'p' | 'ب' | 'پ' => 'b',
        'c' | 'k' | 'q' | 'ك' | 'ق' => 'k',
        't' | 'þ' | 'ت' | 'ط' | 'ث' => 't',
        'g' | 'j' | 'ج' | 'غ' | 'گ' => 'g',
        'h' | 'ح' | 'ه' => 'h',
        'خ' => 'x',
        'd' | 'đ' | 'ð' | 'د' | 'ض' => 'd',
        'ر' => 'r',
        'z' | 'ز' | 'ذ' | 'ظ' | 'ژ' => 'z',
        's' | 'x' | 'ß' | 'س' | 'ص' => 's',
        'ش' | 'چ' => 'c',
        'f' | 'v' | 'ف' | 'ڤ' => 'f',
        'l' | 'ł' | 'ل' => 'l',
        'م' => 'm',
        'ن' => 'n',
        other => other,
    };
    Some(class)
}

fn consonants(word: &str) -> String {
    let mut letters = word.chars().peekable();
    let mut skeleton = String::new();
    let mut initial = true;
    while let Some(letter) = letters.next() {
        let next = letters.peek().copied();
        if let Some(joined) = digraph(letter, next) {
            letters.next();
            skeleton.push(joined);
        } else {
            if letter == 'x' {
                skeleton.push('k');
            }
            skeleton.extend(sound(letter, next, initial));
        }
        initial = false;
    }
    skeleton
}

fn word_key(word: &str) -> String {
    let skeleton = ARTICLES
        .iter()
        .find_map(|article| word.strip_prefix(*article))
        .map(consonants)
        .filter(|bare| bare.chars().nth(1).is_some())
        .unwrap_or_else(|| consonants(word));
    let mut key = String::new();
    for letter in skeleton.chars() {
        if !key.ends_with(letter) {
            key.push(letter);
        }
    }
    let audible = key.trim_end_matches('h');
    if audible.is_empty() {
        return VOWELS_ONLY_KEY.to_owned();
    }
    audible.to_owned()
}

fn joined_keys<'a>(words: impl Iterator<Item = &'a str>) -> String {
    let mut keys = Vec::new();
    for word in words {
        let servant_of = SERVANT_OF
            .iter()
            .find_map(|prefix| word.strip_prefix(*prefix));
        if servant_of.is_some() {
            keys.push(SERVANT_KEY.to_owned());
        }
        let rest = servant_of.unwrap_or(word);
        if !rest.is_empty() {
            keys.push(word_key(rest));
        }
    }
    keys.join(" ")
}

pub(crate) fn blocking_key_normalized(name: &str) -> String {
    let named = joined_keys(name.split(' ').filter(|word| !UNNAMED_WORDS.contains(word)));
    if named.is_empty() {
        return joined_keys(name.split(' '));
    }
    named
}

#[must_use]
pub fn blocking_key(raw: &str) -> Option<String> {
    let name = normalize_name(raw)?;
    Some(blocking_key_normalized(&name))
}
