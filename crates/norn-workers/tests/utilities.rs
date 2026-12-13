use hegel::generators as gs;
use std::collections::BTreeSet;

use ed25519_dalek::SigningKey;
use jiff::civil::{Date, Weekday};
use norn_workers::{
    media::archive::{self, ArchiveFormat, Member},
    utilities::{
        calendar::{self, BusinessCalendar, HijriDate},
        entity::{Entity, Index},
        evidence::{self, Signing, Verification},
        invoice::{self, QrInvoice, Rounding},
        pii::{self, Kind as K, Treatment},
        reconcile::{self, Line},
        render::{self, Bilingual, Format, Report, ReportRow},
    },
};

#[hegel::test(crate::hegel_cases(16))]
fn pii_join_keys_ignore_display_separators_and_arabic_digits(tc: hegel::TestCase) {
    let key: [u8; 32] = tc.draw(gs::arrays(gs::integers::<u8>()));
    let suffix = tc.draw(gs::from_regex("[a-z]{1,16}"));
    let input = "a@b.test +1-212-555-0101, 4111 1111 1111 1111, GB82 WEST 1234 5698 7654 32. SSN: 123-45-6789";
    let scrub = |text: &str| pii::scrub(text, Treatment::Tokenize(&key)).expect("tokenization");
    let tokenized = scrub(input);
    assert_eq!(tokenized, scrub(input));
    let kinds: Vec<_> = tokenized.findings.iter().map(|found| found.kind).collect();
    assert_eq!(kinds, [K::Email, K::Phone, K::Pan, K::Iban, K::NationalId]);
    let (pan, iban) = (&tokenized.findings[2], &tokenized.findings[3]);
    assert_eq!(scrub("٤١١١١١١١١١١١١١١١").findings[0].join_key, pan.join_key);
    assert!(iban.replacement.parse::<iban::Iban>().is_ok());
    assert!(!tokenized.text.contains("4111 1111 1111 1111"));
    let raw = format!("{suffix} 4111 1111 1111 1111 5555 5555 5555 4444");
    let redacted = pii::scrub(&raw, Treatment::Redact).expect("redaction");
    assert_eq!(redacted.text, format!("{suffix} [Pan] [Pan]"));
}

#[hegel::test(crate::hegel_cases(16))]
fn solve_exact_groups_and_subset_amounts(tc: hegel::TestCase) {
    let target = tc.draw(crate::ints::<u32>(0, 31));
    let scale = tc.draw(crate::ints::<u32>(1, 99));
    let line = |(id, amount): (&str, u32)| Line {
        id: id.into(),
        amount: amount.saturating_mul(scale),
    };
    let invoices = [("i1", 31), ("i2", 53), ("i3", 17), ("i4", 7), ("i5", 72)].map(line);
    let payments = [
        ("p1", 27),
        ("p2", 57),
        ("p3", 10),
        ("p4", 7),
        ("p5", 72),
        ("p6", 7),
    ]
    .map(line);
    let report = reconcile::reconcile(&invoices, &payments, 0).expect("reconciliation");
    let optimality = (
        report.optimality.matched_minor_units,
        report.optimality.groups,
    );
    assert_eq!(optimality, (u64::from(scale).saturating_mul(180), 4));
    assert_eq!(
        (report.net_variance, report.unmatched_invoices.len()),
        (0, 0)
    );
    let reversed: Vec<_> = invoices.iter().rev().cloned().collect();
    let again = reconcile::reconcile(&reversed, &payments, 0).expect("same sorted model");
    assert_eq!(again, report);
    let amounts = [("a", 9), ("b", 6), ("c", 5)].map(line);
    let target = target.saturating_mul(scale);
    let total = (0..8)
        .map(|mask| {
            amounts
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << *i) != 0)
                .map(|(_, v)| v.amount)
                .sum::<u32>()
        })
        .filter(|v| *v <= target)
        .max()
        .unwrap_or_default();
    let subset = reconcile::subset_sum(&amounts, target).expect("subset");
    assert_eq!(subset.amount, u64::from(total));
    assert_eq!(subset.residual, u64::from(target.saturating_sub(total)));
}

#[hegel::test(crate::hegel_cases(16))]
fn pack_is_reproducible_and_rejects_modified_members(tc: hegel::TestCase) {
    let seed: [u8; 32] = tc.draw(gs::arrays(gs::integers::<u8>()));
    let byte = tc.draw(gs::integers::<u8>());
    let key = SigningKey::from_bytes(&seed);
    let verifying_key = key.verifying_key();
    let members = [("z.txt", b"one"), ("a.txt", b"two")].map(|(name, bytes)| Member {
        name: name.into(),
        bytes: bytes.to_vec(),
    });
    let reversed: Vec<_> = members.iter().rev().cloned().collect();
    let signed = evidence::pack(&members, Signing::Ed25519(&key)).expect("signed ZIP");
    let reordered = evidence::pack(&reversed, Signing::Ed25519(&key)).expect("reordered ZIP");
    assert_eq!(reordered, signed);
    assert!(evidence::verify(&signed.bytes, Verification::Ed25519(&verifying_key)).is_ok());
    let unpacked = archive::unpack(&signed.bytes, ArchiveFormat::Zip).expect("read pack");
    let mut altered = unpacked.value;
    let member = altered.iter_mut().find(|member| member.name == "z.txt");
    member.expect("artifact").bytes.push(byte);
    let tampered = archive::pack(&altered, ArchiveFormat::Zip).expect("modified ZIP");
    assert!(evidence::verify(&tampered.bytes, Verification::Ed25519(&verifying_key)).is_err());
    let unsigned = evidence::pack(&members, Signing::Unsigned).expect("unsigned ZIP");
    assert!(evidence::verify(&unsigned.bytes, Verification::Unsigned).is_ok());
    assert!(evidence::verify(&unsigned.bytes, Verification::Ed25519(&verifying_key)).is_err());
}

#[hegel::test(crate::hegel_cases(16))]
fn bilingual_rank_vat_date_and_qr(tc: hegel::TestCase) {
    let n = tc.draw(crate::ints::<i64>(1, 9999));
    let day = tc.draw(crate::ints::<i8>(1, 27));
    let count = tc.draw(crate::ints::<usize>(1, 3));
    let tag = tc.draw(gs::from_regex("[a-z]{1,12}"));
    let supplier = format!("المورد ١٢ / Blue Parts {tag}");
    let names = [
        ("1", supplier.as_str()),
        ("2", "Blue Cars"),
        ("3", "Unrelated"),
    ];
    let index = Index::new(names.map(|(id, name)| Entity { id, name })).expect("index");
    assert_eq!(
        index.rank(&format!("المورد 12 Blue Parts {tag}"), 5)[0].id,
        "1"
    );
    let net = n.saturating_mul(10).saturating_add(5);
    let even = invoice::vat(net, 1000, Rounding::HalfEven).expect("even");
    let up = invoice::vat(net.saturating_neg(), 1000, Rounding::HalfUp).expect("up");
    assert_eq!(
        (even, up),
        (
            n.saturating_add(n % 2),
            n.saturating_neg().saturating_sub(1)
        )
    );
    let date = Date::new(2025, 3, day).expect("date");
    let hijri = HijriDate::from_gregorian(date).expect("Hijri date");
    assert_eq!(hijri.to_gregorian().expect("round trip"), date);
    let weekend = vec![Weekday::Friday, Weekday::Saturday];
    let calendar = BusinessCalendar {
        weekend,
        holidays: BTreeSet::new(),
    };
    let mut next = date.tomorrow().expect("next");
    while calendar.weekend.contains(&next.weekday()) {
        next = next.tomorrow().expect("next");
    }
    let business = calendar
        .add_business_days(date, 1)
        .expect("next business day");
    assert_eq!(business, next);
    let rule = format!("DTSTART:20250301T090000Z\nRRULE:FREQ=MONTHLY;COUNT={count}");
    let plain = calendar::expand_recurrence(&rule, 3).expect("recurrence");
    let overlap = format!("{rule}\nRDATE:20250301T090000Z");
    let overlap = calendar::expand_recurrence(&overlap, 3).expect("overlap");
    assert_eq!(plain.occurrences.len(), count);
    assert_eq!(overlap.occurrences, plain.occurrences);
    assert_eq!(overlap.completeness, calendar::Completeness::Complete);
    let seller = format!("متجر {tag}");
    let invoice = QrInvoice {
        seller: &seller,
        vat_number: "300000000000003",
        issued_at: "2025-03-01T10:00:00Z".parse().expect("ISO time"),
        gross_total: "11.50",
        vat_total: "1.50",
    };
    let qr = invoice.encode(&[]).expect("invoice TLV");
    let tags = invoice::decode_tlv(&qr).expect("decoded QR");
    assert_eq!(tags[0].value, seller.as_bytes());
    assert_eq!(invoice::encode_tlv(&tags).expect("re-encoded QR"), qr);
    let svg = invoice::qr_svg(&qr).expect("QR symbol");
    assert!(svg.bytes.starts_with(b"<?xml"));
}

#[hegel::test(crate::hegel_cases(16))]
fn report_html_escapes_every_text_and_marks_arabic_as_rtl(tc: hegel::TestCase) {
    let text = || gs::from_regex(r#"[a-z<>&"' فاتورة١٠]{0,12}"#);
    let title = tc.draw(hegel::tuples!(text(), text()));
    let pair = || hegel::tuples!(text(), text());
    let rows = tc.draw(gs::vecs(hegel::tuples!(pair(), pair())).max_size(4));
    let pick = |(en, ar): &(String, String), blank: bool| Bilingual {
        en: if blank { String::new() } else { en.clone() },
        ar: if blank { String::new() } else { ar.clone() },
    };
    let html = |blank: bool| {
        let report = Report {
            title: pick(&title, blank),
            rows: rows
                .iter()
                .map(|(label, value)| ReportRow {
                    label: pick(label, blank),
                    value: pick(value, blank),
                })
                .collect(),
        };
        let output = render::report(&report, Format::Html).expect("report HTML");
        String::from_utf8(output.bytes).expect("UTF-8")
    };
    let (filled, blank) = (html(false), html(true));
    let markup = |doc: &str| (doc.matches('<').count(), doc.matches('>').count());
    assert_eq!(markup(&filled), markup(&blank));
    let escape = |raw: &str| {
        raw.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&#39;")
    };
    let cells = rows.iter().flat_map(|(label, value)| [label, value]);
    for (en, ar) in std::iter::once(&title).chain(cells) {
        assert!(filled.contains(&format!("lang=\"en\" dir=\"ltr\">{}</bdi>", escape(en))));
        assert!(filled.contains(&format!("lang=\"ar\" dir=\"rtl\">{}</bdi>", escape(ar))));
    }
}
