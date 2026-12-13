use std::collections::BTreeSet;

use ed25519_dalek::SigningKey;
use hegel::generators as gs;
use jiff::civil::{Date, Weekday};
use norn_workers::media::archive::{self, ArchiveFormat as AF, Member};
use norn_workers::utilities::calendar::{self, BusinessCalendar, HijriDate};
use norn_workers::utilities::entity::{Entity, Index};
use norn_workers::utilities::evidence::{self, Signing, Verification};
use norn_workers::utilities::invoice::{self, QrInvoice, Rounding};
use norn_workers::utilities::pii::{self, Kind as K, Treatment};
use norn_workers::utilities::reconcile::{self, Line};
use norn_workers::utilities::render::{self, Bilingual, Format, Report, ReportRow};

#[hegel::test(crate::hegel_cases(16))]
fn pii_join_keys_ignore_display_separators_and_arabic_digits(tc: hegel::TestCase) {
    let key: [u8; 32] = tc.draw(gs::arrays(gs::integers::<u8>()));
    let suffix = tc.draw(gs::from_regex("[a-z]{1,16}"));
    let txt = "a@b.test +1-212-555-0101, 4111 1111 1111 1111, GB82 WEST 1234 5698 7654 32. SSN: 123-45-6789";
    let scrub = |s: &str| pii::scrub(s, Treatment::Tokenize(&key)).expect("tok");
    let tok = scrub(txt);
    assert_eq!(tok, scrub(txt));
    let kinds: Vec<_> = tok.findings.iter().map(|f| f.kind).collect();
    assert_eq!(kinds, [K::Email, K::Phone, K::Pan, K::Iban, K::NationalId]);
    let (pan, iban) = (&tok.findings[2], &tok.findings[3]);
    assert_eq!(scrub("٤١١١١١١١١١١١١١١١").findings[0].join_key, pan.join_key);
    assert!(iban.replacement.parse::<iban::Iban>().is_ok());
    assert!(!tok.text.contains("4111 1111 1111 1111"));
    let raw = format!("{suffix} 4111 1111 1111 1111 5555 5555 5555 4444");
    let red = pii::scrub(&raw, Treatment::Redact).expect("redact").text;
    assert_eq!(red, format!("{suffix} [Pan] [Pan]"));
}

#[hegel::test(crate::hegel_cases(16))]
fn solve_exact_groups_and_subset_amounts(tc: hegel::TestCase) {
    let target = tc.draw(crate::ints::<u32>(0, 31));
    let scale = tc.draw(crate::ints::<u32>(1, 99));
    let mk = |(id, n): (&str, u32)| Line {
        id: id.into(),
        amount: n.saturating_mul(scale),
    };
    let inv = [("i1", 31), ("i2", 53), ("i3", 17), ("i4", 7), ("i5", 72)].map(mk);
    let raw_pay = [
        ("p1", 27),
        ("p2", 57),
        ("p3", 10),
        ("p4", 7),
        ("p5", 72),
        ("p6", 7),
    ];
    let pay = raw_pay.map(mk);
    let rep = reconcile::reconcile(&inv, &pay, 0).expect("reconcile");
    let opt = (rep.optimality.matched_minor_units, rep.optimality.groups);
    assert_eq!(opt, (u64::from(scale).saturating_mul(180), 4));
    assert_eq!((rep.net_variance, rep.unmatched_invoices.len()), (0, 0));
    let rev: Vec<_> = inv.iter().rev().cloned().collect();
    assert_eq!(reconcile::reconcile(&rev, &pay, 0).expect("rev"), rep);
    let amts = [("a", 9), ("b", 6), ("c", 5)].map(mk);
    let tgt = target.saturating_mul(scale);
    let sum_of = |m: usize| -> u32 {
        (0..3)
            .filter(|i| m & (1 << i) != 0)
            .map(|i| amts[i].amount)
            .sum()
    };
    let best = (0..8).map(sum_of).filter(|v| *v <= tgt).max().unwrap_or(0);
    let sub = reconcile::subset_sum(&amts, tgt).expect("subset");
    let want = (u64::from(best), u64::from(tgt.saturating_sub(best)));
    assert_eq!((sub.amount, sub.residual), want);
}

#[hegel::test(crate::hegel_cases(16))]
fn pack_is_reproducible_and_rejects_modified_members(tc: hegel::TestCase) {
    let seed: [u8; 32] = tc.draw(gs::arrays(gs::integers::<u8>()));
    let byte = tc.draw(gs::integers::<u8>());
    let key = SigningKey::from_bytes(&seed);
    let (vk, sgn) = (key.verifying_key(), Signing::Ed25519(&key));
    let ver = Verification::Ed25519(&vk);
    let mk = |(name, b): (&str, &[u8])| Member {
        name: name.into(),
        bytes: b.to_vec(),
    };
    let mem = [("z.txt", b"one".as_slice()), ("a.txt", b"two")].map(mk);
    let rev: Vec<_> = mem.iter().rev().cloned().collect();
    let signed = evidence::pack(&mem, sgn).expect("pack");
    assert_eq!(evidence::pack(&rev, sgn).expect("rev"), signed);
    assert!(evidence::verify(&signed.bytes, ver).is_ok());
    let mut alt = archive::unpack(&signed.bytes, AF::Zip).expect("u").value;
    alt.iter_mut()
        .find(|m| m.name == "z.txt")
        .expect("m")
        .bytes
        .push(byte);
    let bad = archive::pack(&alt, AF::Zip).expect("bad");
    assert!(evidence::verify(&bad.bytes, ver).is_err());
    let plain = evidence::pack(&mem, Signing::Unsigned).expect("unsigned");
    assert!(evidence::verify(&plain.bytes, Verification::Unsigned).is_ok());
    assert!(evidence::verify(&plain.bytes, ver).is_err());
}

#[hegel::test(crate::hegel_cases(16))]
fn bilingual_rank_vat_date_and_qr(tc: hegel::TestCase) {
    let n = tc.draw(crate::ints::<i64>(1, 9999));
    let day = tc.draw(crate::ints::<i8>(1, 27));
    let count = tc.draw(crate::ints::<usize>(1, 3));
    let tag = tc.draw(gs::from_regex("[a-z]{1,12}"));
    let sup = format!("المورد ١٢ / Blue Parts {tag}");
    let idx = Index::new(
        [("1", sup.as_str()), ("2", "Blue Cars"), ("3", "Unrelated")]
            .map(|(id, name)| Entity { id, name }),
    )
    .expect("index");
    let q = format!("المورد 12 Blue Parts {tag}");
    assert_eq!(idx.rank(&q, 5)[0].id, "1");
    let net = n.saturating_mul(10).saturating_add(5);
    let even = invoice::vat(net, 1000, Rounding::HalfEven).expect("even");
    let up = invoice::vat(net.saturating_neg(), 1000, Rounding::HalfUp).expect("up");
    let want = (
        n.saturating_add(n % 2),
        n.saturating_neg().saturating_sub(1),
    );
    assert_eq!((even, up), want);
    let date = Date::new(2025, 3, day).expect("date");
    let hijri = HijriDate::from_gregorian(date).expect("h");
    assert_eq!(hijri.to_gregorian().expect("g"), date);
    let weekend = vec![Weekday::Friday, Weekday::Saturday];
    let cal = BusinessCalendar {
        weekend,
        holidays: BTreeSet::new(),
    };
    let mut next = date.tomorrow().expect("next");
    while cal.weekend.contains(&next.weekday()) {
        next = next.tomorrow().expect("next");
    }
    assert_eq!(cal.add_business_days(date, 1).expect("bday"), next);
    let rule = format!("DTSTART:20250301T090000Z\nRRULE:FREQ=MONTHLY;COUNT={count}");
    let plain = calendar::expand_recurrence(&rule, 3).expect("rec");
    let rdate = format!("{rule}\nRDATE:20250301T090000Z");
    let ov = calendar::expand_recurrence(&rdate, 3).expect("ov");
    assert_eq!(plain.occurrences.len(), count);
    assert_eq!(ov.occurrences, plain.occurrences);
    assert_eq!(ov.completeness, calendar::Completeness::Complete);
    let seller = format!("متجر {tag}");
    let inv = QrInvoice {
        seller: &seller,
        vat_number: "300000000000003",
        issued_at: "2025-03-01T10:00:00Z".parse().expect("iso"),
        gross_total: "11.50",
        vat_total: "1.50",
    };
    let qr = inv.encode(&[]).expect("tlv");
    let tags = invoice::decode_tlv(&qr).expect("dec");
    assert_eq!(tags[0].value, seller.as_bytes());
    assert_eq!(invoice::encode_tlv(&tags).expect("re"), qr);
    let svg = invoice::qr_svg(&qr).expect("svg").bytes;
    assert!(svg.starts_with(b"<?xml"));
}

#[hegel::test(crate::hegel_cases(16))]
fn report_html_escapes_every_text_and_marks_arabic_as_rtl(tc: hegel::TestCase) {
    let text = || gs::from_regex(r#"[a-z<>&"' فاتورة١٠]{0,12}"#);
    let pair = || hegel::tuples!(text(), text());
    let title = tc.draw(pair());
    let rows = tc.draw(gs::vecs(hegel::tuples!(pair(), pair())).max_size(4));
    let bi = |(en, ar): &(String, String), blank: bool| Bilingual {
        en: if blank { String::new() } else { en.clone() },
        ar: if blank { String::new() } else { ar.clone() },
    };
    let html = |blank: bool| {
        let rows = rows.iter().map(|(l, v)| ReportRow {
            label: bi(l, blank),
            value: bi(v, blank),
        });
        let rep = Report {
            title: bi(&title, blank),
            rows: rows.collect(),
        };
        String::from_utf8(render::report(&rep, Format::Html).expect("html").bytes).expect("utf8")
    };
    let (filled, blank) = (html(false), html(true));
    assert_eq!(filled.matches('<').count(), blank.matches('<').count());
    assert_eq!(filled.matches('>').count(), blank.matches('>').count());
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&#39;")
    };
    for (en, ar) in std::iter::once(&title).chain(rows.iter().flat_map(|(l, v)| [l, v])) {
        assert!(filled.contains(&format!("lang=\"en\" dir=\"ltr\">{}</bdi>", esc(en))));
        assert!(filled.contains(&format!("lang=\"ar\" dir=\"rtl\">{}</bdi>", esc(ar))));
    }
}
