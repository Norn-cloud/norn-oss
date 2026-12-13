use norn_testkit::hegel::generators as gs;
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
        pii::{self, Kind, Treatment},
        reconcile::{self, Line},
        render::{self, Bilingual, Format, Report, ReportRow},
    },
};

#[test]
#[rustfmt::skip]
fn pii_join_keys_ignore_display_separators_and_arabic_digits() {
    assert_hegel(16, |tc| {
        let key: [u8; 32] = tc.draw(gs::arrays(gs::integers::<u8>()));
        let suffix = tc.draw(gs::from_regex("[a-z]{1,16}"));
    let input = "a@b.test +1-212-555-0101, 4111 1111 1111 1111, GB82 WEST 1234 5698 7654 32. SSN: 123-45-6789";
    let tokenized = pii::scrub(input, Treatment::Tokenize(&key)).expect("tokenization");
    let repeated = pii::scrub(input, Treatment::Tokenize(&key)).expect("same key");
    assert_eq!(tokenized, repeated);
    let kinds: Vec<_> = tokenized
        .findings
        .iter()
        .map(|finding| finding.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            Kind::Email,
            Kind::Phone,
            Kind::Pan,
            Kind::Iban,
            Kind::NationalId
        ]
    );
    let normalized = pii::scrub("٤١١١١١١١١١١١١١١١", Treatment::Tokenize(&key)).expect("Arabic PAN");
    let pan = tokenized
        .findings
        .iter()
        .find(|finding| finding.kind == Kind::Pan)
        .expect("PAN");
    assert_eq!(
        normalized.findings.first().expect("joined PAN").join_key,
        pan.join_key
    );
    let iban = tokenized
        .findings
        .iter()
        .find(|finding| finding.kind == Kind::Iban)
        .expect("IBAN");
    assert!(iban.replacement.parse::<iban::Iban>().is_ok());
    assert!(!tokenized.text.contains("4111 1111 1111 1111"));
    let raw = format!("{suffix} 4111 1111 1111 1111 5555 5555 5555 4444");
    assert_eq!(pii::scrub(&raw, Treatment::Redact).expect("redaction").text,format!("{suffix} [Pan] [Pan]"));
    });
}

#[test]
#[rustfmt::skip]
fn solve_exact_groups_and_subset_amounts() {
    assert_hegel(16, |tc| {
        let target = tc.draw(gs::integers::<u32>().min_value(0).max_value(31));
        let scale = tc.draw(gs::integers::<u32>().min_value(1).max_value(99));
    let line = |id: &str, amount:u32| Line {
        id: id.into(),
        amount: amount.saturating_mul(scale),
    };
    let invoices = [("i1", 31), ("i2", 53), ("i3", 17), ("i4", 7), ("i5", 72)]
        .map(|(id, amount)| line(id, amount));
    let payments = ["p1", "p2", "p3", "p4", "p5", "p6"]
        .into_iter()
        .zip([27, 57, 10, 7, 72, 7])
        .map(|(id, amount)| line(id, amount))
        .collect::<Vec<_>>();
    let report = reconcile::reconcile(&invoices, &payments, 0).expect("reconciliation");
    assert_eq!(report.optimality.matched_minor_units, u64::from(scale).saturating_mul(180));
    assert_eq!(report.optimality.groups, 4);
    assert_eq!(report.net_variance, 0);
    assert_eq!(report.unmatched_invoices, []);
    let group_sizes: BTreeSet<_> = report
        .matches
        .iter()
        .map(|group| (group.invoices.len(), group.payments.len()))
        .collect();
    assert!(group_sizes.contains(&(2, 2)) && group_sizes.contains(&(1, 2)));
    let reversed: Vec<_> = invoices.iter().rev().cloned().collect();
    assert_eq!(
        reconcile::reconcile(&reversed, &payments, 0).expect("same sorted model"),
        report
    );

    let amounts = [line("a", 9), line("b", 6), line("c", 5)];
    let target = target.saturating_mul(scale);
    let total = (0..8).map(|mask| amounts.iter().enumerate().filter(|(i,_)| mask & (1 << *i) != 0).map(|(_,v)|v.amount).sum::<u32>()).filter(|v|*v<=target).max().unwrap_or_default();
    let subset = reconcile::subset_sum(&amounts, target).expect("subset");
    assert_eq!(subset.amount, u64::from(total));
    assert_eq!(subset.residual, u64::from(target.saturating_sub(total)));
    });
}

#[test]
#[rustfmt::skip]
fn pack_is_reproducible_and_rejects_modified_members() {
    assert_hegel(16, |tc| {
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
    assert_eq!(
        evidence::pack(&reversed, Signing::Ed25519(&key)).expect("reordered ZIP"),
        signed
    );
    assert!(evidence::verify(&signed.bytes, Verification::Ed25519(&verifying_key)).is_ok());
    let mut altered = archive::unpack(&signed.bytes, ArchiveFormat::Zip)
        .expect("read pack")
        .value;
    altered
        .iter_mut()
        .find(|member| member.name == "z.txt")
        .expect("artifact")
        .bytes
        .push(byte);
    let tampered = archive::pack(&altered, ArchiveFormat::Zip).expect("modified ZIP");
    assert!(evidence::verify(&tampered.bytes, Verification::Ed25519(&verifying_key)).is_err());
    let unsigned = evidence::pack(&members, Signing::Unsigned).expect("unsigned ZIP");
    assert!(evidence::verify(&unsigned.bytes, Verification::Unsigned).is_ok());
    assert!(evidence::verify(&unsigned.bytes, Verification::Ed25519(&verifying_key)).is_err());
    });
}

#[test]
#[rustfmt::skip]
fn bilingual_rank_vat_date_and_qr() {
    assert_hegel(16, |tc| {
        let n = tc.draw(gs::integers::<i64>().min_value(1).max_value(9999));
        let day = tc.draw(gs::integers::<i8>().min_value(1).max_value(27));
    let entities = [
        ("1", "المورد ١٢ / Blue Parts"),
        ("2", "Blue Cars"),
        ("3", "Unrelated"),
    ];
    let index = Index::new(entities.map(|(id, name)| Entity { id, name })).expect("index");
    let ranked = index.rank("المورد 12 Blue Parts", 5);
    assert_eq!(ranked.first().expect("rank").id, "1");
    let net = n.saturating_mul(10).saturating_add(5);
    assert_eq!(invoice::vat(net,1000,Rounding::HalfEven).expect("even"), n.saturating_add(n%2));
    assert_eq!(invoice::vat(net.saturating_neg(),1000,Rounding::HalfUp).expect("up"), n.saturating_neg().saturating_sub(1));
    let date = Date::new(2025,3,day).expect("date");
    let hijri = HijriDate::from_gregorian(date).expect("Hijri date");
    assert_eq!(hijri.to_gregorian().expect("round trip"), date);
    let calendar = BusinessCalendar {
        weekend: vec![Weekday::Friday, Weekday::Saturday],
        holidays: BTreeSet::new(),
    };
    let mut next = date.tomorrow().expect("next");
    while calendar.weekend.contains(&next.weekday()) { next = next.tomorrow().expect("next"); }
    assert_eq!(calendar.add_business_days(date,1).expect("next business day"),next);
    let occurrences =
        calendar::expand_recurrence("DTSTART:20250301T090000Z\nRRULE:FREQ=MONTHLY;COUNT=3", 3)
            .expect("recurrence");
    assert_eq!(occurrences.occurrences.len(), 3);
    let overlap = calendar::expand_recurrence(
        "DTSTART:20250301T090000Z\nRRULE:FREQ=MONTHLY;COUNT=3\nRDATE:20250301T090000Z",
        3,
    )
    .expect("overlap");
    assert_eq!(overlap.occurrences, occurrences.occurrences);
    assert_eq!(overlap.completeness, calendar::Completeness::Complete);
    let dates = calendar::expand_recurrence("DTSTART:20250301T090000Z\nRDATE:20250401T090000Z", 2)
        .expect("DTSTART and RDATE");
    assert_eq!(
        Some(dates.occurrences.as_slice()),
        occurrences.occurrences.get(..2)
    );

    let invoice = QrInvoice {
        seller: "متجر",
        vat_number: "300000000000003",
        issued_at: "2025-03-01T10:00:00Z".parse().expect("ISO time"),
        gross_total: "11.50",
        vat_total: "1.50",
    };
    let qr = invoice.encode(&[]).expect("invoice TLV");
    let tags = invoice::decode_tlv(&qr).expect("decoded QR");
    assert_eq!(tags.first().expect("seller tag").value, "متجر".as_bytes());
    assert_eq!(invoice::encode_tlv(&tags).expect("re-encoded QR"), qr);
    assert!(
        invoice::qr_svg(&qr)
            .expect("QR symbol")
            .bytes
            .starts_with(b"<?xml")
    );
    });
}

#[test]
#[rustfmt::skip]
fn report_escapes_text_and_marks_arabic_as_rtl() {
    assert_hegel(16, |tc| {
        let tag = tc.draw(gs::from_regex("[a-z]{1,12}"));
    let bilingual = |en: &str, ar: &str| Bilingual {
        en: en.into(),
        ar: ar.into(),
    };
    let report = Report {
        title: bilingual(&format!("<{tag}>"), "فاتورة"),
        rows: vec![ReportRow {
            label: bilingual("Total", "الإجمالي"),
            value: bilingual("10.00", "١٠٫٠٠"),
        }],
    };
    let output = render::report(&report, Format::Html).expect("invoice HTML");
    let html = String::from_utf8(output.bytes).expect("UTF-8");
    assert!(html.contains(&format!("&lt;{tag}&gt;")));
    assert!(html.contains("lang=\"ar\" dir=\"rtl\">فاتورة"));
    });
}

fn assert_hegel(cases: u64, property: impl FnMut(norn_testkit::hegel::TestCase)) {
    use norn_testkit::hegel::{Database, HealthCheck, Hegel, Settings};
    let settings = Settings::new()
        .test_cases(cases)
        .database(Database::Disabled);
    Hegel::new(property)
        .settings(settings.suppress_health_check([HealthCheck::TooSlow]))
        .run();
}
