use norn_ir::{MembershipRoot, RuntimeObject};
use serde_json::json;

const YEARS: [u32; 12] = [0, 1, 4, 100, 400, 1900, 1999, 2000, 2023, 2024, 2100, 9999];

const fn exists(year: u32, month: u32, day: u32) -> bool {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let last = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    };
    year > 0 && day > 0 && day <= last
}

fn spelled() -> Vec<(String, bool)> {
    let mut spelled = Vec::new();
    for year in YEARS {
        for month in 0..=13 {
            for day in 0..=32 {
                let text = format!("{year:04}-{month:02}-{day:02}");
                spelled.push((text, exists(year, month, day)));
            }
        }
    }
    for wrong in [
        "",
        "today",
        "2024-1-1",
        "2024-01-1",
        "2024/01/01",
        "+024-01-01",
        " 2024-01-01",
        "2024-01-01 ",
        "20240101",
        "2024-01-01T00:00:00Z",
        "２０２４-01-01",
    ] {
        spelled.push((wrong.to_owned(), false));
    }
    spelled
}

#[test]
fn a_record_counts_only_with_days_of_the_calendar() -> Result<(), Box<dyn std::error::Error>> {
    let root: MembershipRoot = serde_json::from_value(json!({
        "membershipVersion": "0.1", "objectType": "yard.Worker", "subject": "person",
        "status": "status", "active": ["active"], "from": "starts", "until": "ends",
        "timezone": "UTC", "keepers": {"property": "role", "anyOf": ["keeper"]},
        "withoutRecord": []
    }))?;
    let caller = "user:ada";
    let record = |starts: Option<&str>, ends: Option<&str>| -> RuntimeObject {
        [
            ("person", Some(caller)),
            ("role", Some("keeper")),
            ("status", Some("active")),
            ("starts", starts),
            ("ends", ends),
        ]
        .into_iter()
        .filter_map(|(name, value)| Some((name.to_owned(), value?.into())))
        .collect()
    };
    let (first, last) = ("0001-01-01", "9999-12-31");
    let open = record(None, None);
    for (day, exists) in spelled() {
        let starting = record(Some(&day), None);
        let ending = record(None, Some(&day));
        assert_eq!(root.admits(&starting, caller, last), exists, "{day:?}");
        assert_eq!(root.keeps(&starting, last), exists, "{day:?}");
        assert_eq!(root.admits(&ending, caller, first), exists, "{day:?}");
        assert!(!root.keeps(&ending, first), "{day:?}");
        assert_eq!(root.admits(&open, caller, &day), exists, "{day:?}");
        assert_eq!(root.keeps(&open, &day), exists, "{day:?}");
    }
    Ok(())
}
