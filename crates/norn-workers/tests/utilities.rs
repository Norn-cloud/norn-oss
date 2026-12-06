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
fn pii_join_keys_ignore_display_separators_and_arabic_digits() {
    let key = [73_u8; 32];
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
    assert_eq!(
        pii::scrub("4111 1111 1111 1111 43", Treatment::Redact)
            .expect("PAN followed by a number")
            .text,
        "[Pan] 43",
    );
    assert!(!tokenized.text.contains("4111 1111 1111 1111"));
    assert_eq!(
        pii::scrub("4111 1111 1111 1112", Treatment::Redact)
            .expect("invalid PAN")
            .findings,
        [],
    );
    assert_eq!(
        pii::scrub("4111111111111111", Treatment::Redact)
            .expect("redaction")
            .text,
        "[Pan]"
    );
}

#[test]
fn solve_exact_groups_and_subset_amounts() {
    let line = |id: &str, amount| Line {
        id: id.into(),
        amount,
    };
    let invoices = [
        line("i1", 31),
        line("i2", 53),
        line("i3", 17),
        line("i4", 7),
        line("i5", 72),
    ];
    let payments = [
        line("p1", 27),
        line("p2", 57),
        line("p3", 10),
        line("p4", 7),
        line("p5", 72),
        line("p6", 7),
    ];
    let report = reconcile::reconcile(&invoices, &payments, 0).expect("reconciliation");
    assert_eq!(report.optimality.matched_minor_units, 180);
    assert_eq!(report.optimality.groups, 4);
    assert_eq!(report.net_variance, 0);
    assert_eq!(report.unmatched_invoices, []);
    assert!(
        report
            .matches
            .iter()
            .any(|group| group.invoices.len() == 2 && group.payments.len() == 2)
    );
    assert!(
        report
            .matches
            .iter()
            .any(|group| group.invoices.len() == 1 && group.payments.len() == 2)
    );
    let reversed: Vec<_> = invoices.iter().rev().cloned().collect();
    assert_eq!(
        reconcile::reconcile(&reversed, &payments, 0).expect("same sorted model"),
        report
    );

    let amounts = [line("a", 9), line("b", 6), line("c", 5)];
    for (target, total) in [(0, 0), (12, 11), (15, 15), (30, 20)] {
        let subset = reconcile::subset_sum(&amounts, target).expect("subset");
        assert_eq!(subset.amount, total);
        assert_eq!(subset.residual, u64::from(target).saturating_sub(total));
    }
}

#[test]
fn pack_is_reproducible_and_rejects_modified_members() {
    let key = SigningKey::from_bytes(&[11; 32]);
    let verifying_key = key.verifying_key();
    let members = [
        Member {
            name: "z.txt".into(),
            bytes: b"one".to_vec(),
        },
        Member {
            name: "a.txt".into(),
            bytes: b"two".to_vec(),
        },
    ];
    let reversed = [
        members.last().expect("second artifact").clone(),
        members.first().expect("first artifact").clone(),
    ];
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
        .push(0);
    let tampered = archive::pack(&altered, ArchiveFormat::Zip).expect("modified ZIP");
    assert!(evidence::verify(&tampered.bytes, Verification::Ed25519(&verifying_key)).is_err());
    let unsigned = evidence::pack(&members, Signing::Unsigned).expect("unsigned ZIP");
    assert!(evidence::verify(&unsigned.bytes, Verification::Unsigned).is_ok());
    assert!(evidence::verify(&unsigned.bytes, Verification::Ed25519(&verifying_key)).is_err());
}

#[test]
fn bilingual_rank_vat_date_and_qr() {
    let index = Index::new([
        Entity {
            id: "1",
            name: "المورد ١٢ / Blue Parts",
        },
        Entity {
            id: "2",
            name: "Blue Cars",
        },
        Entity {
            id: "3",
            name: "Unrelated",
        },
    ])
    .expect("index");
    assert_eq!(
        index
            .rank("المورد 12 Blue Parts", 5)
            .first()
            .expect("rank")
            .id,
        "1"
    );
    assert_eq!(
        invoice::vat(1005, 1000, Rounding::HalfEven).expect("half even"),
        100
    );
    assert_eq!(
        invoice::vat(-1005, 1000, Rounding::HalfUp).expect("half up"),
        -101
    );

    let date = Date::new(2025, 3, 1).expect("Gregorian date");
    let hijri = HijriDate::from_gregorian(date).expect("Hijri date");
    assert_eq!(
        hijri,
        HijriDate {
            year: 1446,
            month: 9,
            day: 1
        }
    );
    assert_eq!(hijri.to_gregorian().expect("round trip"), date);
    let calendar = BusinessCalendar {
        weekend: vec![Weekday::Friday, Weekday::Saturday],
        holidays: BTreeSet::new(),
    };
    assert_eq!(
        calendar
            .add_business_days(date, 1)
            .expect("next business day")
            .to_string(),
        "2025-03-02"
    );
    let occurrences =
        calendar::expand_recurrence("DTSTART:20250301T090000Z\nRRULE:FREQ=MONTHLY;COUNT=3", 3)
            .expect("recurrence");
    assert_eq!(occurrences.occurrences.len(), 3);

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
}

#[test]
fn report_escapes_text_and_marks_arabic_as_rtl() {
    let output = render::report(
        &Report {
            title: Bilingual {
                en: "<script>".to_owned(),
                ar: "فاتورة".to_owned(),
            },
            rows: vec![ReportRow {
                label: Bilingual {
                    en: "Total".to_owned(),
                    ar: "الإجمالي".to_owned(),
                },
                value: Bilingual {
                    en: "10.00".to_owned(),
                    ar: "١٠٫٠٠".to_owned(),
                },
            }],
        },
        Format::Html,
    )
    .expect("invoice HTML");
    let html = String::from_utf8(output.bytes).expect("UTF-8");
    assert!(html.contains("&lt;script&gt;"));
    assert!(html.contains("lang=\"ar\" dir=\"rtl\">فاتورة"));
}
