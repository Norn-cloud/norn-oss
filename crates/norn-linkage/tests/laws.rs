use norn_linkage::{
    Comparison, FieldOutcome, FieldRule, KeyNormalizer, MAX_EDIT_CHARS, MAX_INPUT_BYTES,
    MAX_WEIGHT, MatchProfile, Record, blocking_key, normalize_e164_phone, normalize_email,
    normalize_email_mailbox, normalize_iban, normalize_name, normalize_tax_id, score_pair,
};
use norn_testkit::assert_hegel;
use norn_testkit::hegel::{TestCase, generators as gs};

const FIELDS: [&str; 5] = ["tax", "mail", "phone", "name", "alias"];
const VALUES: [&str; 13] = [
    "123-456-789",
    "123456789",
    "987654321",
    "A@Example.test",
    "a@example.test",
    "010 1234 5678",
    "+201012345678",
    "محمد علي",
    "Mohamed Aly",
    "Mohamed Ali",
    "أحمد",
    "Ahmed",
    "?",
];
const MIXED: &str = "محمدأإآٱىیةعabchxYZ'-.@+() 0129٤٥۷é\u{0640}\u{064B}\u{0651}\u{200F}\t🙂";
const MARKS: [char; 4] = ['\u{0640}', '\u{064E}', '\u{0651}', '\u{200F}'];
const NAMES: [(&str, &str); 24] = [
    ("محمد", "Mohamed"),
    ("أحمد", "Ahmed"),
    ("النور", "Al-Noor"),
    ("حسين", "Hussein"),
    ("خالد", "Khaled"),
    ("نجيب", "Naguib"),
    ("فاطمة", "Fatima"),
    ("صلاح", "Salah"),
    ("عبد الرحمن", "Abdelrahman"),
    ("عبدالله", "Abdullah"),
    ("مصطفى", "Mostafa"),
    ("إبراهيم", "Ibrahim"),
    ("شريف", "Sherif"),
    ("مروان", "Marwan"),
    ("علاء الدين", "Alaa El-Din"),
    ("عثمان", "Othman"),
    ("جمال", "Jamal"),
    ("السيد", "Elsayed"),
    ("هيثم", "Haitham"),
    ("غادة", "Ghada"),
    ("ياسر", "Yasser"),
    ("بطرس", "Boutros"),
    ("فيكتور", "Victor"),
    ("زينب", "Zeinab"),
];

fn wild(tc: &TestCase) -> String {
    if tc.draw(gs::booleans()) {
        tc.draw(gs::text().max_size(24))
    } else {
        tc.draw(gs::text().alphabet(MIXED).max_size(24))
    }
}

fn hard(normalizer: KeyNormalizer) -> Comparison {
    Comparison::ExactHardKey { normalizer }
}

fn phone() -> KeyNormalizer {
    KeyNormalizer::Phone {
        default_country_code: "20".to_owned(),
    }
}

fn levenshtein(min_similarity_permille: u16) -> Comparison {
    Comparison::NormalizedLevenshtein {
        min_similarity_permille,
    }
}

fn drawn_profile(tc: &TestCase) -> MatchProfile {
    let permille = tc.draw(gs::integers::<u16>().min_value(1).max_value(1_000));
    let optional = [
        ("tax", hard(KeyNormalizer::TaxId)),
        ("mail", hard(KeyNormalizer::Email)),
        ("phone", hard(phone())),
        ("name", Comparison::PhoneticKey),
        ("alias", levenshtein(permille)),
    ];
    let mut fields = Vec::new();
    for (field, comparison) in optional {
        if tc.draw(gs::booleans()) {
            fields.push(drawn_rule(tc, field, comparison));
        }
    }
    fields.push(drawn_rule(tc, "name", Comparison::NormalizedText));
    MatchProfile {
        fields,
        auto_review_threshold: tc.draw(gs::integers::<i64>().min_value(1).max_value(5_000)),
        hard_key_conflict_blocks: tc.draw(gs::booleans()),
    }
}

fn drawn_rule(tc: &TestCase, field: &str, comparison: Comparison) -> FieldRule {
    let weight = || tc.draw(gs::integers::<i32>().min_value(0).max_value(MAX_WEIGHT));
    FieldRule {
        field: field.to_owned(),
        comparison,
        agree_weight: weight(),
        disagree_weight: weight().saturating_neg(),
    }
}

fn drawn_record(tc: &TestCase) -> Record {
    let mut record = Record::new();
    for field in FIELDS {
        let value = match tc.draw(gs::integers::<u8>().max_value(5)) {
            0 => continue,
            1 => None,
            2 => Some(wild(tc)),
            _ => Some(tc.draw(gs::sampled_from(VALUES.to_vec())).to_owned()),
        };
        record.insert(field.to_owned(), value);
    }
    record
}

fn reference_distance(left: &[char], right: &[char]) -> usize {
    match (left, right) {
        ([], rest) | (rest, []) => rest.len(),
        ([first, left_rest @ ..], [second, right_rest @ ..]) => {
            let kept = reference_distance(left_rest, right_rest);
            if first == second {
                return kept;
            }
            kept.min(reference_distance(left, right_rest))
                .min(reference_distance(left_rest, right))
                .saturating_add(1)
        }
    }
}

#[test]
fn score_is_symmetric() {
    assert_hegel(128, |tc| {
        let profile = drawn_profile(&tc).admit().unwrap();
        let (left, right) = (drawn_record(&tc), drawn_record(&tc));
        assert_eq!(
            score_pair(&profile, &left, &right),
            score_pair(&profile, &right, &left)
        );
        let own = score_pair(&profile, &left, &left);
        assert!(!own.hard_key_disagreed);
        assert!(own.total_score >= 0);
    });
}

#[test]
fn score_is_deterministic() {
    assert_hegel(128, |tc| {
        let authored = drawn_profile(&tc);
        let turns = tc.draw(gs::integers::<usize>().max_value(authored.fields.len()));
        let mut reordered = authored.clone();
        reordered.fields.rotate_left(turns);
        reordered.fields.reverse();
        let json = serde_json::to_string(&authored).unwrap();
        let decoded: MatchProfile = serde_json::from_str(&json).unwrap();
        let mut stricter = authored.clone();
        stricter.auto_review_threshold = authored.auto_review_threshold.saturating_add(1);

        let profile = authored.admit().unwrap();
        let reordered = reordered.admit().unwrap();
        assert_eq!(profile, reordered);
        assert_eq!(profile, decoded.admit().unwrap());
        assert_ne!(profile.digest(), stricter.admit().unwrap().digest());

        let (left, right) = (drawn_record(&tc), drawn_record(&tc));
        let pair = score_pair(&profile, &left, &right);
        assert_eq!(pair, score_pair(&profile, &left, &right));
        assert_eq!(pair, score_pair(&reordered, &left, &right));
        assert_eq!(pair.profile_digest, profile.digest());
        let weights = pair.fields.iter().map(|scored| scored.weight);
        let total: i64 = weights.map(i64::from).sum();
        assert_eq!(pair.total_score, total);
        let blocked = profile.profile().hard_key_conflict_blocks && pair.hard_key_disagreed;
        assert_eq!(
            profile.proposes_review(&pair),
            total >= profile.profile().auto_review_threshold && !blocked
        );
    });
}

#[test]
fn hidden_equals_missing() {
    assert_hegel(128, |tc| {
        let profile = drawn_profile(&tc).admit().unwrap();
        let (left, right) = (drawn_record(&tc), drawn_record(&tc));
        let field = tc.draw(gs::sampled_from(FIELDS.to_vec()));
        let mut hidden = left.clone();
        hidden.insert(field.to_owned(), None);
        let mut absent = left;
        absent.remove(field);
        let pair = score_pair(&profile, &absent, &right);
        assert_eq!(pair, score_pair(&profile, &hidden, &right));
        for scored in pair.fields.iter().filter(|scored| scored.field == field) {
            assert_eq!((scored.outcome, scored.weight), (FieldOutcome::Missing, 0));
        }
        hidden.insert("unlisted".to_owned(), Some(wild(&tc)));
        assert_eq!(pair, score_pair(&profile, &hidden, &right));
    });
}

#[test]
fn invalid_needs_two_disclosed_values() {
    assert_hegel(128, |tc| {
        let profile = drawn_profile(&tc).admit().unwrap();
        let (left, right) = (drawn_record(&tc), drawn_record(&tc));
        let text = |record: &Record| record.get("name").cloned().flatten();
        let expected = match (text(&left), text(&right)) {
            (Some(left), Some(right)) => {
                normalize_name(&left).is_none() || normalize_name(&right).is_none()
            }
            _ => false,
        };
        let pair = score_pair(&profile, &left, &right);
        for scored in pair.fields.iter().filter(|scored| scored.field == "name") {
            assert_eq!(scored.outcome == FieldOutcome::Invalid, expected);
        }

        let oversized = "7".repeat(MAX_INPUT_BYTES.saturating_add(1));
        let unusable = tc.draw(gs::sampled_from(vec!["", "?", oversized.as_str()]));
        let filled = |value: Option<&str>| -> Record {
            FIELDS
                .into_iter()
                .map(|field| (field.to_owned(), value.map(str::to_owned)))
                .collect()
        };
        let broken = filled(Some(unusable));
        let other = filled(Some(&wild(&tc)));
        for (against, outcome) in [
            (&other, FieldOutcome::Invalid),
            (&broken, FieldOutcome::Invalid),
            (&filled(None), FieldOutcome::Missing),
            (&Record::new(), FieldOutcome::Missing),
        ] {
            let pair = score_pair(&profile, &broken, against);
            assert_eq!(pair, score_pair(&profile, against, &broken));
            assert!(pair.fields.iter().all(|scored| scored.outcome == outcome));
            assert_eq!(pair.total_score, 0);
            assert!(!pair.hard_key_agreed && !pair.hard_key_disagreed);
        }
    });
}

#[test]
fn evidence_never_repeats_a_value() {
    assert_hegel(64, |tc| {
        let profile = drawn_profile(&tc).admit().unwrap();
        let record = || -> Record {
            let secret = format!("QZ{}QZ", tc.draw(gs::integers::<u32>().max_value(3)));
            FIELDS
                .into_iter()
                .map(|field| (field.to_owned(), Some(secret.clone())))
                .collect()
        };
        let pair = score_pair(&profile, &record(), &record());
        let evidence = serde_json::to_string(&pair).unwrap();
        assert!(!evidence.to_ascii_lowercase().contains("qz"));
    });
}

#[test]
fn edit_similarity_matches_the_recursive_definition() {
    assert_hegel(256, |tc| {
        let permille = tc.draw(gs::integers::<u16>().min_value(1).max_value(1_000));
        let profile = MatchProfile {
            fields: vec![drawn_rule(&tc, "alias", levenshtein(permille))],
            auto_review_threshold: 1,
            hard_key_conflict_blocks: true,
        };
        let profile = profile.admit().unwrap();
        let outcome = |left: &str, right: &str| {
            let record = |text: &str| Record::from([("alias".to_owned(), Some(text.to_owned()))]);
            score_pair(&profile, &record(left), &record(right)).fields[0].outcome
        };
        let word = || tc.draw(gs::text().alphabet("bcd").min_size(1).max_size(6));
        let (left, right) = (word(), word());
        let letters = |text: &str| text.chars().collect::<Vec<_>>();
        let distance = reference_distance(&letters(&left), &letters(&right));
        let longest = left.len().max(right.len());
        let allowed = 1_000_usize.saturating_sub(usize::from(permille));
        let expected = if distance.saturating_mul(1_000) <= longest.saturating_mul(allowed) {
            FieldOutcome::Agree
        } else {
            FieldOutcome::Disagree
        };
        assert_eq!(outcome(&left, &right), expected);

        let long = "b".repeat(MAX_EDIT_CHARS.saturating_add(left.len()));
        assert_eq!(outcome(&long, &long), FieldOutcome::Agree);
        assert_eq!(outcome(&long, &format!("{long}c")), FieldOutcome::Disagree);
    });
}

#[test]
fn unsound_profiles_are_refused() {
    assert_hegel(64, |tc| {
        let sound = drawn_profile(&tc);
        let refused = |change: fn(&mut MatchProfile)| {
            let mut changed = sound.clone();
            change(&mut changed);
            changed.admit().is_err()
        };
        assert!(refused(|p| p.fields.clear()));
        assert!(refused(|p| p.fields.extend_from_within(..)));
        assert!(refused(|p| p.auto_review_threshold = 0));
        assert!(refused(|p| p.fields[0].field.clear()));
        assert!(refused(|p| p.fields[0].agree_weight = -1));
        assert!(refused(|p| p.fields[0].disagree_weight = 1));
        assert!(refused(|p| p.fields[0].comparison = levenshtein(0)));
        assert!(sound.admit().is_ok());
    });
}

#[test]
fn normalizers_are_idempotent_and_utf8_safe() {
    let normalizers: [fn(&str) -> Option<String>; 6] = [
        normalize_tax_id,
        normalize_email,
        normalize_email_mailbox,
        normalize_iban,
        normalize_name,
        |raw| normalize_e164_phone(raw, "20"),
    ];
    assert_hegel(256, |tc| {
        let digits = tc.draw(gs::text().alphabet("+0123456789٠١٢٣ -()").max_size(20));
        for raw in [wild(&tc), tc.draw(gs::emails()), digits] {
            for normalize in normalizers {
                if let Some(once) = normalize(&raw) {
                    assert_eq!(normalize(&once).as_ref(), Some(&once), "{raw:?}");
                }
            }
            assert_eq!(normalize_e164_phone(&raw, &raw), None);
        }
    });
}

#[test]
fn placeholder_and_oversized_values_are_refused() {
    assert_hegel(64, |tc| {
        let digit = tc.draw(gs::integers::<u8>().max_value(9)).to_string();
        let count = tc.draw(gs::integers::<usize>().min_value(5).max_value(20));
        let repeated = digit.repeat(count);
        assert_eq!(normalize_tax_id(&repeated), None);
        assert_eq!(normalize_tax_id(&format!("{digit}-{repeated}")), None);
        let tax_id = format!("{repeated}A");
        assert_eq!(normalize_tax_id(&tax_id), Some(tax_id.clone()));

        let padding = " ".repeat(MAX_INPUT_BYTES.saturating_sub(tax_id.len()));
        let padded = format!("{tax_id}{padding}");
        assert_eq!(normalize_tax_id(&padded), Some(tax_id));
        assert!(normalize_name(&padded).is_some());
        let oversized = format!("{padded} ");
        assert_eq!(normalize_tax_id(&oversized), None);
        assert_eq!(normalize_name(&oversized), None);
        assert_eq!(blocking_key(&oversized), None);
        let expanding = "\u{FDFA}".repeat(MAX_INPUT_BYTES.div_euclid(4));
        assert_eq!(normalize_name(&expanding), None);

        let blank = " ".repeat(MAX_INPUT_BYTES);
        for valid in ["a@example.test", "DE89370400440532013000"] {
            assert!(normalize_email(valid).is_some() || normalize_iban(valid).is_some());
            let oversized = format!("{valid}{blank}");
            assert_eq!(normalize_email(&oversized), None);
            assert_eq!(normalize_iban(&oversized), None);
        }
        let phone = format!("+201012345678{blank}");
        assert_eq!(normalize_e164_phone(&phone, "20"), None);
    });
}

#[test]
fn spelling_variants_normalize_alike() {
    assert_hegel(128, |tc| {
        let drawn = tc.draw(gs::integers::<u32>().max_value(99_999_999));
        let subscriber = format!("{drawn:08}");
        let expected = Some(format!("+2010{subscriber}"));
        let arabic: String = format!("010{subscriber}")
            .chars()
            .zip(std::iter::repeat("٠١٢٣٤٥٦٧٨٩"))
            .filter_map(|(digit, zeros)| {
                let value = usize::try_from(digit.to_digit(10)?).ok()?;
                zeros.chars().nth(value)
            })
            .collect();
        for raw in [
            format!("010{subscriber}"),
            format!("10{subscriber}"),
            format!("2010{subscriber}"),
            format!("0020 10-{subscriber}"),
            format!("+20 (10) {subscriber}"),
            format!("+20 (0)10 {subscriber}"),
            format!("(0020) (0) 10-{subscriber}"),
            arabic,
        ] {
            assert_eq!(normalize_e164_phone(&raw, "20"), expected, "{raw:?}");
        }
        let bare = normalize_e164_phone(&format!("20{subscriber}"), "20");
        assert_eq!(bare, Some(format!("+2020{subscriber}")));

        let (name, _) = tc.draw(gs::sampled_from(NAMES.to_vec()));
        let mark = tc.draw(gs::sampled_from(MARKS.to_vec()));
        let alef = tc.draw(gs::sampled_from(vec!['ا', 'أ', 'إ', 'آ', 'ٱ']));
        let marked: String = name.chars().flat_map(|letter| [letter, mark]).collect();
        let respelled = marked
            .replace(['ا', 'أ', 'إ'], &alef.to_string())
            .replace('ى', "ي")
            .replace('ة', "ه");
        assert_eq!(normalize_name(&respelled), normalize_name(name));
    });
}

#[test]
fn arabic_latin_blocking_key_links_transliterations() {
    assert_hegel(256, |tc| {
        let (first, second) = (
            tc.draw(gs::sampled_from(NAMES.to_vec())),
            tc.draw(gs::sampled_from(NAMES.to_vec())),
        );
        assert_eq!(
            blocking_key(first.0) == blocking_key(second.1),
            first == second
        );
        let arabic = blocking_key(&format!("شركة {} {}", first.0, second.0));
        let latin = format!("{} {} Company", first.1, second.1);
        assert!(arabic.is_some());
        assert_eq!(arabic, blocking_key(&latin));
        assert_eq!(arabic, blocking_key(&latin.to_uppercase()));

        let raw = wild(&tc);
        let key = blocking_key(&raw);
        assert_eq!(key.is_some(), normalize_name(&raw).is_some());
        assert!(key.is_none_or(|key| !key.is_empty()));
    });
}

#[test]
fn iban_checksum_rejects_single_digit_tamper() {
    assert_hegel(64, |tc| {
        let country = tc.draw(gs::sampled_from(vec!["DE", "EG", "FR", "GB"]));
        let account = tc.draw(gs::text().alphabet("0129AXZ").min_size(11).max_size(30));
        let remainder = |check: &str| {
            let digits: String = format!("{account}{country}{check}")
                .chars()
                .filter_map(|letter| letter.to_digit(36))
                .map(|value| value.to_string())
                .collect();
            digits.as_bytes().chunks(7).fold(0_u64, |carry, chunk| {
                let chunk = std::str::from_utf8(chunk).unwrap();
                format!("{carry}{chunk}").parse::<u64>().unwrap() % 97
            })
        };
        let accepted: Vec<String> = (0..=99)
            .map(|check| format!("{check:02}"))
            .filter(|check| normalize_iban(&format!("{country}{check}{account}")).is_some())
            .collect();
        assert_eq!(accepted.len(), 1);
        assert_eq!(remainder(&accepted[0]), 1);

        let valid = format!("{country}{}{account}", accepted[0]);
        let spaced: String = valid.chars().flat_map(|letter| [letter, ' ']).collect();
        assert_eq!(normalize_iban(&spaced.to_lowercase()), Some(valid.clone()));
        for (place, original) in valid.char_indices() {
            if !original.is_ascii_digit() {
                continue;
            }
            for digit in ('0'..='9').filter(|digit| *digit != original) {
                let mut tampered = valid.clone();
                tampered.replace_range(place..=place, &digit.to_string());
                assert_eq!(normalize_iban(&tampered), None, "{tampered}");
            }
        }
    });
}
