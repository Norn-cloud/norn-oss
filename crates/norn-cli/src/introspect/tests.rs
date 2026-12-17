use super::steward::{StewardLedger, StewardOverride, StewardStatus};
use super::{analyze, analyze_with_steward, from_delimited, from_sqlite};
use norn_api::{SqliteColumn, SqliteForeignKey, SqliteSample, SqliteTable};
use serde_json::{Value, json};
use std::fmt::Write as _;

fn report_json(report: super::v2::V2Report) -> Value {
    serde_json::to_value(report).expect("serialize v2 report")
}

fn find_col<'a>(doc: &'a Value, dataset: &str, col_name: &str) -> &'a Value {
    doc["datasets"]
        .as_array()
        .expect("datasets")
        .iter()
        .find(|d| d["dataset"] == dataset)
        .expect("dataset")
        .get("columns")
        .and_then(Value::as_array)
        .expect("columns")
        .iter()
        .find(|c| c["name"] == col_name)
        .expect("column")
}

#[test]
fn dirty_column_majority_infers_type_and_quarantines_outlier() {
    let mut csv = String::from("id,amount\n");
    for i in 1_u32..=20 {
        writeln!(csv, "R{i},{}", i.saturating_mul(10)).expect("write row");
    }
    writeln!(csv, "R21,TBD").expect("write outlier row");

    let sample = from_delimited("invoices", &csv, ',').expect("parse csv");
    let report = analyze("billing", vec![sample]).expect("analyze");
    let ts = report.typescript.clone();
    let doc = report_json(report);

    let amount = find_col(&doc, "invoices", "amount");
    assert_eq!(amount["kind"], "int");
    assert_eq!(amount["typeOutlierRows"], 1);
    assert_eq!(amount["sampleOutlierValues"], json!(["TBD"]));

    let quarantine = doc["quarantine"].as_array().expect("quarantine");
    let outlier = quarantine
        .iter()
        .find(|q| q["reason"] == "type_outlier")
        .expect("type_outlier quarantine entry");
    assert_eq!(outlier["dataset"], "invoices");
    assert_eq!(outlier["rows"], 1);
    assert_eq!(outlier["rowIds"], json!(["R21"]));
    assert!(
        ts.contains("export const QuarantineRow") && ts.contains("type_outlier"),
        "expected QuarantineRow with type_outlier in emitted TS:\n{ts}"
    );

    let mut small = String::from("id,amount\n");
    for i in 1_u32..=10 {
        writeln!(small, "S{i},{i}").expect("write row");
    }
    writeln!(small, "S11,TBD").expect("write outlier");
    let small_sample = from_delimited("small_invoices", &small, ',').expect("parse small csv");
    let small_doc = report_json(analyze("billing", vec![small_sample]).expect("analyze small"));
    let small_amount = find_col(&small_doc, "small_invoices", "amount");
    assert_eq!(small_amount["kind"], "text");
    assert_eq!(small_amount["typeOutlierRows"], 0);

    let mut dec_csv = String::from("id,qty\n");
    for i in 1_u32..=20 {
        writeln!(dec_csv, "Q{i},{}", i.saturating_mul(10)).expect("write int row");
    }
    writeln!(dec_csv, "Q21,12.50").expect("write decimal outlier");
    let dec_sample = from_delimited("quantities", &dec_csv, ',').expect("parse dec outlier csv");
    let dec_doc = report_json(analyze("billing", vec![dec_sample]).expect("analyze dec outlier"));
    let qty = find_col(&dec_doc, "quantities", "qty");
    assert_eq!(qty["kind"], "int");
    assert_eq!(qty["typeOutlierRows"], 1);
    assert_eq!(qty["sampleOutlierValues"], json!(["12.50"]));
    assert_eq!(
        qty["numericStats"],
        json!({
            "min": "10",
            "max": "200",
            "median": "105",
            "p95": "190"
        })
    );
}

#[test]
fn column_profile_tracks_ratios_top_k_and_exact_numeric_stats() {
    let csv = "\
id,tier,price
1,gold,10.00
2,gold,10.00
3,gold,10.01
4,silver,10.01
5,silver,20.00
6,bronze,30.00
7,platinum,40.00
8,diamond,50.00
9,amber,60.00
10,,70.00
";
    let sample = from_delimited("catalog", csv, ',').expect("parse csv");
    let doc = report_json(analyze("shop", vec![sample]).expect("analyze"));

    let tier = find_col(&doc, "catalog", "tier");
    assert_eq!(tier["presentRows"], 9);
    assert_eq!(tier["nullRows"], 1);
    let null_rate = tier["nullRate"].as_f64().expect("nullRate");
    assert!((null_rate - 0.1).abs() < 1e-9, "null_rate={null_rate}");
    let distinct_ratio = tier["distinctRatio"].as_f64().expect("distinctRatio");
    assert!(
        (distinct_ratio - (6.0 / 9.0)).abs() < 1e-9,
        "distinct_ratio={distinct_ratio}"
    );
    let top_values = tier["topValues"].as_array().expect("topValues");
    assert_eq!(top_values.len(), 5);
    assert_eq!(top_values[0], json!({"value": "gold", "count": 3}));
    assert_eq!(top_values[1], json!({"value": "silver", "count": 2}));
    assert_eq!(top_values[2], json!({"value": "amber", "count": 1}));
    assert_eq!(top_values[3], json!({"value": "bronze", "count": 1}));
    assert_eq!(top_values[4], json!({"value": "diamond", "count": 1}));

    let price = find_col(&doc, "catalog", "price");
    assert_eq!(price["kind"], "decimal");
    assert_eq!(
        price["numericStats"],
        json!({
            "min": "10.00",
            "max": "70.00",
            "median": "25.00",
            "p95": "70.00"
        })
    );

    let mid_csv = "id,val\n1,10.00\n2,10.01\n";
    let mid_sample = from_delimited("mid", mid_csv, ',').expect("parse mid");
    let mid_doc = report_json(analyze("shop", vec![mid_sample]).expect("analyze mid"));
    let val = find_col(&mid_doc, "mid", "val");
    assert_eq!(val["numericStats"]["median"], "10.005");
}

#[test]
fn multi_format_dates_ambiguous_refusal_mixed_shapes_and_value_formats() {
    let csv = "\
id,iso_d,compact_d,slash_ymd,slash_mdy,slash_dmy,ambig_d,mixed_d,bad_year,ts_frac,ext_uuid,ext_ulid,display_price
1,2024-01-15,20240115,2024/01/15,01/15/2024,15/01/2024,01/02/2024,2024-01-15,0000-01-01,2024-01-15T10:30:45.123456Z,550e8400-e29b-41d4-a716-446655440000,01ARZ3NDEKTSV4RRFFQ69G5FAV,\"$1,234.50\"
2,2024-02-28,20240228,2024/02/28,02/28/2024,28/02/2024,03/04/2024,01/15/2024,9999-12-31,2024-02-28T11:00:00.5+02:00,6ba7b810-9dad-11d1-80b4-00c04fd430c8,01BX5ZZKBKACTAV9WEVGEMMVRZ,\"-$42.00\"
3,2024-03-04,20240304,2024/03/04,03/04/2024,04/03/2024,05/06/2024,2024/03/04,0001-05-05,2024-03-04 12:15:30.000000001Z,6ba7b811-9dad-11d1-80b4-00c04fd430c8,01BX5ZZKBKACTAV9WEVGEMMVS0,\"$500.00\"
";
    let sample = from_delimited("events", csv, ',').expect("parse csv");
    let doc = report_json(analyze("ops", vec![sample]).expect("analyze"));

    assert_eq!(find_col(&doc, "events", "iso_d")["kind"], "date");
    assert_eq!(find_col(&doc, "events", "iso_d")["dateFormat"], "iso_ymd");

    assert_eq!(find_col(&doc, "events", "compact_d")["kind"], "date");
    assert_eq!(
        find_col(&doc, "events", "compact_d")["dateFormat"],
        "compact_ymd"
    );

    assert_eq!(find_col(&doc, "events", "slash_ymd")["kind"], "date");
    assert_eq!(
        find_col(&doc, "events", "slash_ymd")["dateFormat"],
        "slash_ymd"
    );

    assert_eq!(find_col(&doc, "events", "slash_mdy")["kind"], "date");
    assert_eq!(
        find_col(&doc, "events", "slash_mdy")["dateFormat"],
        "slash_mdy"
    );

    assert_eq!(find_col(&doc, "events", "slash_dmy")["kind"], "date");
    assert_eq!(
        find_col(&doc, "events", "slash_dmy")["dateFormat"],
        "slash_dmy"
    );

    assert_eq!(find_col(&doc, "events", "ts_frac")["kind"], "instant");
    assert_eq!(find_col(&doc, "events", "ts_frac")["dateFormat"], "rfc3339");

    let ambig = find_col(&doc, "events", "ambig_d");
    assert_eq!(ambig["kind"], "text");
    assert_eq!(ambig["ambiguousDateFormat"], true);

    let mixed = find_col(&doc, "events", "mixed_d");
    assert_eq!(mixed["kind"], "text");
    assert_eq!(mixed["mixedDateFormats"], true);

    let bad_year = find_col(&doc, "events", "bad_year");
    assert_eq!(bad_year["kind"], "text");

    assert_eq!(find_col(&doc, "events", "ext_uuid")["valueFormat"], "uuid");
    assert_eq!(find_col(&doc, "events", "ext_ulid")["valueFormat"], "ulid");
    let display_price = find_col(&doc, "events", "display_price");
    assert_eq!(display_price["valueFormat"], "currency_amount");
    assert_eq!(display_price["detectedCurrencySymbol"], "$");
    assert_eq!(display_price["numericStats"]["min"], "-42.00");
    assert_eq!(display_price["numericStats"]["max"], "1234.50");
}

#[test]
fn dense_integer_coincidence_guard_and_schema_twin_isolation() {
    let mut users_csv = String::from("id,name\n");
    for i in 1_u32..=25 {
        writeln!(users_csv, "{i},user_{i}").expect("write user");
    }
    let mut tickets_csv = String::from("id,user_id,priority_code,rank_no\n");
    for i in 1_u32..=10 {
        let priority = i.checked_rem(3).unwrap_or(0).saturating_add(1);
        let rank = i.checked_rem(5).unwrap_or(0).saturating_add(1);
        writeln!(tickets_csv, "{i},{i},{priority},{rank}").expect("write ticket");
    }

    let old_orders_csv = "id,label\nO1,a\nO2,b\nO3,c\n";
    let new_orders_csv = "id,label\nO1,a\nO2,b\nO3,c\n";
    let orders_v1_csv = "id,label\nV1,a\nV2,b\nV3,c\n";
    let orders_v2_csv = "id,label\nV1,a\nV2,b\nV3,c\n";
    let items_v1_csv = "id,order_id\nI1,V1\nI2,V2\nI3,V3\n";
    let items_v2_csv = "id,order_id\nI1,V1\nI2,V2\nI3,V3\n";

    let samples = vec![
        from_delimited("users", &users_csv, ',').expect("users"),
        from_delimited("tickets", &tickets_csv, ',').expect("tickets"),
        from_delimited("old_orders", old_orders_csv, ',').expect("old_orders"),
        from_delimited("new_orders", new_orders_csv, ',').expect("new_orders"),
        from_delimited("orders_v1", orders_v1_csv, ',').expect("orders_v1"),
        from_delimited("orders_v2", orders_v2_csv, ',').expect("orders_v2"),
        from_delimited("order_items_v1", items_v1_csv, ',').expect("items_v1"),
        from_delimited("order_items_v2", items_v2_csv, ',').expect("items_v2"),
    ];
    let doc = report_json(analyze("crm", samples).expect("analyze"));
    let links = doc["links"].as_array().expect("links");

    let user_link = links
        .iter()
        .find(|l| l["dataset"] == "tickets" && l["column"] == "user_id")
        .expect("tickets.user_id should link to users.id");
    assert_eq!(user_link["target"], "users");
    assert_eq!(user_link["evidence"]["method"], "name_and_value");
    assert_eq!(user_link["evidence"]["coincidenceChecked"], true);
    assert_eq!(user_link["evidence"]["maxFanout"], 1);
    assert_eq!(user_link["evidence"]["orphanRows"], 0);

    assert!(
        !links.iter().any(|l| l["dataset"] == "tickets"
            && (l["column"] == "priority_code" || l["column"] == "rank_no")),
        "dense integer coincidence guard failed to reject status/rank codes: {links:?}"
    );

    assert!(
        !links.iter().any(
            |l| (l["dataset"] == "old_orders" && l["target"] == "new_orders")
                || (l["dataset"] == "new_orders" && l["target"] == "old_orders")
                || (l["dataset"] == "orders_v1" && l["target"] == "orders_v2")
                || (l["dataset"] == "orders_v2" && l["target"] == "orders_v1")
        ),
        "schema twins must never cross-link: {links:?}"
    );

    let v1_link = links
        .iter()
        .find(|l| l["dataset"] == "order_items_v1" && l["column"] == "order_id")
        .expect("order_items_v1.order_id link");
    assert_eq!(v1_link["target"], "orders_v1");

    let v2_link = links
        .iter()
        .find(|l| l["dataset"] == "order_items_v2" && l["column"] == "order_id")
        .expect("order_items_v2.order_id link");
    assert_eq!(v2_link["target"], "orders_v2");
}

fn sqlite_col(name: &str, ty: &str, pk_pos: u32) -> SqliteColumn {
    SqliteColumn {
        name: name.to_owned(),
        native_type: ty.to_owned(),
        not_null: true,
        primary_key_position: pk_pos,
        sample_nulls: 0,
    }
}

fn str_row(cells: &[&str]) -> Vec<Option<String>> {
    cells.iter().map(|s| Some((*s).to_owned())).collect()
}

fn sqlite_customers_and_orders() -> (super::SampleTable, super::SampleTable) {
    let customers = from_sqlite(SqliteSample {
        table: SqliteTable {
            name: "customers".to_owned(),
            ddl: String::new(),
            columns: vec![
                sqlite_col("tenant_id", "TEXT", 1),
                sqlite_col("id", "TEXT", 2),
                sqlite_col("name", "TEXT", 0),
            ],
            foreign_keys: Vec::new(),
            sample_rows: 2,
        },
        rows: vec![
            str_row(&["T1", "C1", "Acme"]),
            str_row(&["T1", "C2", "Beta"]),
        ],
        truncated: false,
    });
    let orders = from_sqlite(SqliteSample {
        table: SqliteTable {
            name: "orders".to_owned(),
            ddl: String::new(),
            columns: vec![
                sqlite_col("id", "TEXT", 1),
                sqlite_col("tenant_id", "TEXT", 0),
                sqlite_col("customer_id", "TEXT", 0),
                sqlite_col("total", "INTEGER", 0),
            ],
            foreign_keys: vec![SqliteForeignKey {
                target: "customers".to_owned(),
                columns: vec![
                    ("tenant_id".to_owned(), Some("tenant_id".to_owned())),
                    ("customer_id".to_owned(), Some("id".to_owned())),
                ],
            }],
            sample_rows: 4,
        },
        rows: vec![
            str_row(&["O1", "T1", "C1", "100"]),
            str_row(&["O2", "T1", "C1", "200"]),
            str_row(&["O3", "T1", "C1", "300"]),
            str_row(&["O4", "T1", "C2", "400"]),
        ],
        truncated: false,
    });
    (customers, orders)
}

#[test]
fn composite_sqlite_fk_preservation() {
    let (customers, orders) = sqlite_customers_and_orders();
    assert_eq!(orders.declared_refs.len(), 1);
    assert_eq!(
        orders.declared_refs[0].columns,
        vec!["tenant_id", "customer_id"]
    );

    let doc = report_json(analyze("saas", vec![customers, orders]).expect("analyze"));
    let composite = doc["links"]
        .as_array()
        .expect("links")
        .iter()
        .find(|l| l["dataset"] == "orders" && l["composite"] == true)
        .expect("composite FK must be preserved");
    assert_eq!(composite["columns"], json!(["tenant_id", "customer_id"]));
    assert_eq!(composite["targetColumns"], json!(["tenant_id", "id"]));
    assert_eq!(composite["evidence"]["method"], "declared_composite");
    assert_eq!(composite["evidence"]["maxFanout"], 3);
    assert_eq!(composite["evidence"]["p95Fanout"], 3);
    assert_eq!(composite["evidence"]["orphanRows"], 0);
}

#[test]
fn junction_table_detection() {
    let (customers, orders) = sqlite_customers_and_orders();
    let users =
        from_delimited("users", "id,name\nU1,Ada\nU2,Grace\nU3,Linus\n", ',').expect("users");
    let roles = from_delimited(
        "roles",
        "id,name\nR1,admin\nR2,editor\nR3,viewer\nR4,auditor\n",
        ',',
    )
    .expect("roles");
    let user_roles = from_delimited(
        "user_roles",
        "\
user_id,role_id,assigned_at
U1,R1,2024-01-01
U1,R2,2024-01-02
U1,R3,2024-01-03
U1,R4,2024-01-04
U2,R1,2024-01-05
U3,R2,2024-01-06
",
        ',',
    )
    .expect("user_roles");

    let doc = report_json(
        analyze("saas", vec![customers, orders, users, roles, user_roles]).expect("analyze"),
    );
    let junctions = doc["junctionTables"].as_array().expect("junctionTables");
    let ur = junctions
        .iter()
        .find(|j| j["dataset"] == "user_roles")
        .expect("user_roles must be detected as M:N junction table");
    assert_eq!(ur["foreignKeyColumns"], json!(["user_id", "role_id"]));
    assert_eq!(ur["targets"], json!(["roles", "users"]));
    assert_eq!(ur["metadataColumns"], json!(["assigned_at"]));
    assert_eq!(ur["maxFanout"], 4);
    assert!(
        !junctions.iter().any(|j| j["dataset"] == "orders"),
        "orders fact table must not be misclassified as a junction table"
    );
}

const STEWARD_CUSTOMERS_CSV: &str = "id,name\nC1,Acme\nC2,Beta\nC3,Gamma\n";
const STEWARD_ORDERS_V1_CSV: &str = "\
id,customer_id,amount,note
O1,C1,100,first
O2,C2,200,second
O3,C3,300,third
";

fn steward_v1_samples() -> Vec<super::SampleTable> {
    vec![
        from_delimited("customers", STEWARD_CUSTOMERS_CSV, ',').expect("c"),
        from_delimited("orders", STEWARD_ORDERS_V1_CSV, ',').expect("o1"),
    ]
}

fn certify_steward_ledger(ledger: &mut StewardLedger) {
    let link_id = "link:orders.customer_id->customers.id";
    let law_id = "law:orders.order_amount_non_negative";
    let note_col_id = "column:orders.note";
    let name_col_id = "column:customers.name";

    let link = ledger.entries.get_mut(link_id).expect("link");
    link.status = StewardStatus::Current;
    link.reviewer = Some("alice".to_owned());
    link.rationale = Some("verified primary account relationship".to_owned());
    link.description = Some("Owning customer account".to_owned());

    let law = ledger.entries.get_mut(law_id).expect("law");
    law.status = StewardStatus::Current;
    law.reviewer = Some("alice".to_owned());
    law.description = Some("Order amounts cannot be negative".to_owned());

    let note = ledger.entries.get_mut(note_col_id).expect("note");
    note.status = StewardStatus::Overridden;
    note.reviewer = Some("bob".to_owned());
    note.rationale = Some("human-maintained billing memo".to_owned());
    note.description = Some("Billing memo".to_owned());
    note.override_spec = Some(StewardOverride {
        description: Some("Steward-certified billing memo".to_owned()),
        enforce: None,
        expression: None,
        type_override: None,
    });

    let name = ledger.entries.get_mut(name_col_id).expect("name");
    name.status = StewardStatus::Rejected;
    name.reviewer = Some("carol".to_owned());
    name.rationale = Some("superseded by canonical display label".to_owned());
}

#[test]
fn steward_sidecar_certification_and_canonical_roundtrip() {
    let run1 = analyze_with_steward("acme", steward_v1_samples(), None).expect("run 1");
    assert!(
        !run1.typescript.contains("T.link("),
        "pending link must not emit active T.link:\n{}",
        run1.typescript
    );
    assert!(
        !run1.typescript.contains("Norn.law("),
        "pending law must not emit active Norn.law:\n{}",
        run1.typescript
    );

    let mut ledger = run1.steward.expect("steward ledger");
    certify_steward_ledger(&mut ledger);
    let serialized = ledger.to_canonical_json().expect("serialize ledger");
    let reloaded = StewardLedger::from_json_str(&serialized).expect("reload ledger");
    assert_eq!(reloaded, ledger);

    let run2 = analyze_with_steward("acme", steward_v1_samples(), Some(reloaded)).expect("run 2");
    assert!(
        run2.typescript
            .contains("T.link(\"acme.Customer\", \"one\")"),
        "certified link must emit T.link:\n{}",
        run2.typescript
    );
    assert!(
        run2.typescript.contains("Norn.law(domain"),
        "certified law must emit Norn.law:\n{}",
        run2.typescript
    );
    assert!(
        run2.typescript.contains("Steward-certified billing memo"),
        "certified override description must appear in emitted TS:\n{}",
        run2.typescript
    );
    let ledger2 = run2.steward.expect("ledger 2");
    assert_eq!(
        ledger2.entries["link:orders.customer_id->customers.id"].status,
        StewardStatus::Current
    );
    assert_eq!(
        ledger2.entries["law:orders.order_amount_non_negative"].status,
        StewardStatus::Current
    );
    assert_eq!(
        ledger2.entries["column:orders.note"].status,
        StewardStatus::Overridden
    );
    assert_eq!(
        ledger2.entries["column:customers.name"].status,
        StewardStatus::Rejected
    );
}

#[test]
fn steward_sidecar_drift_invalidation_and_override_preservation() {
    let run1 = analyze_with_steward("acme", steward_v1_samples(), None).expect("run 1");
    let mut ledger = run1.steward.expect("steward ledger");
    let link_id = "link:orders.customer_id->customers.id";
    let law_id = "law:orders.order_amount_non_negative";
    let note_col_id = "column:orders.note";
    let name_col_id = "column:customers.name";
    let original_link_origin = ledger.entries[link_id].machine_origin.clone();
    let original_note_origin = ledger.entries[note_col_id].machine_origin.clone();
    certify_steward_ledger(&mut ledger);

    let orders_drifted_csv = "\
id,amount,note
O1,one-hundred,first
O2,two-hundred,second
O3,three-hundred,third
";
    let run3 = analyze_with_steward(
        "acme",
        vec![
            from_delimited("customers", STEWARD_CUSTOMERS_CSV, ',').expect("c"),
            from_delimited("orders", orders_drifted_csv, ',').expect("o_drifted"),
        ],
        Some(ledger),
    )
    .expect("run 3");

    assert!(!run3.typescript.contains("T.link("));
    assert!(!run3.typescript.contains("Norn.law("));

    let ledger3 = run3.steward.expect("ledger 3");
    let drifted_link = &ledger3.entries[link_id];
    assert_eq!(drifted_link.status, StewardStatus::Incompatible);
    assert!(
        drifted_link
            .incompatibility_reason
            .as_deref()
            .is_some_and(|r| r.contains("orders.customer_id") && r.contains("dropped")),
        "expected dropped column drift reason: {:?}",
        drifted_link.incompatibility_reason
    );
    assert_eq!(drifted_link.reviewer.as_deref(), Some("alice"));
    assert_eq!(
        drifted_link.description.as_deref(),
        Some("Owning customer account")
    );
    assert_eq!(drifted_link.machine_origin, original_link_origin);

    let drifted_law = &ledger3.entries[law_id];
    assert_eq!(drifted_law.status, StewardStatus::Incompatible);
    assert!(
        drifted_law
            .incompatibility_reason
            .as_deref()
            .is_some_and(|r| r.contains("orders.amount") && r.contains("retyped")),
        "expected retyped column drift reason: {:?}",
        drifted_law.incompatibility_reason
    );
    assert_eq!(
        drifted_law.description.as_deref(),
        Some("Order amounts cannot be negative")
    );

    let preserved_note = &ledger3.entries[note_col_id];
    assert_eq!(preserved_note.status, StewardStatus::Overridden);
    assert_eq!(preserved_note.reviewer.as_deref(), Some("bob"));
    assert_eq!(
        preserved_note.rationale.as_deref(),
        Some("human-maintained billing memo")
    );
    assert_eq!(
        preserved_note
            .override_spec
            .as_ref()
            .and_then(|s| s.description.as_deref()),
        Some("Steward-certified billing memo")
    );
    assert_eq!(preserved_note.machine_origin, original_note_origin);

    let preserved_rejected = &ledger3.entries[name_col_id];
    assert_eq!(preserved_rejected.status, StewardStatus::Rejected);
    assert_eq!(preserved_rejected.reviewer.as_deref(), Some("carol"));
    assert_eq!(
        preserved_rejected.rationale.as_deref(),
        Some("superseded by canonical display label")
    );
}

#[test]
fn pii_marked_columns_redact_sample_values_and_keep_aggregates() {
    let mut csv = String::from("id,email,phone,ssn,dob\n");
    let emails = ["alice@example.com", "bob@example.com", "carol@example.com"];
    for i in 1_u32..=20 {
        let idx = usize::try_from(i.checked_rem(3).unwrap_or(0)).unwrap_or(0);
        let email = emails[idx];
        writeln!(
            csv,
            "C{i},{email},+1-555-010-{i:04},123-45-{:04},1990-01-{i:02}",
            6700_u32.saturating_add(i)
        )
        .expect("write pii row");
    }
    writeln!(csv, "C21,,+1-555-010-0021,123-45-6721,1990-01-XX").expect("write outlier row");

    let sample = from_delimited("contacts", &csv, ',').expect("parse pii csv");
    let report = analyze("crm", vec![sample]).expect("analyze pii");
    let ts = report.typescript.clone();
    let doc = report_json(report);

    for name in ["email", "phone", "ssn", "dob"] {
        let col = find_col(&doc, "contacts", name);
        assert!(
            col.get("topValues").is_none(),
            "PII column {name} leaked topValues: {col}"
        );
        assert!(
            col.get("sampleOutlierValues").is_none(),
            "PII column {name} leaked sampleOutlierValues: {col}"
        );
        assert!(
            col.get("literals").is_none(),
            "PII column {name} leaked literals: {col}"
        );
    }

    let email = find_col(&doc, "contacts", "email");
    assert_eq!(email["nullRows"], 1);
    assert!(email["nullRate"].as_f64().expect("nullRate") > 0.0);
    assert!(email["distinctRatio"].as_f64().expect("distinctRatio") > 0.0);

    let dob = find_col(&doc, "contacts", "dob");
    assert_eq!(dob["kind"], "date");
    assert_eq!(dob["typeOutlierRows"], 1);

    let markings = doc["markings"].as_array().expect("markings");
    for name in ["email", "phone", "ssn", "dob"] {
        assert!(
            markings
                .iter()
                .any(|m| m["column"] == name && m["category"] == "pii"),
            "expected pii marking for {name}: {markings:?}"
        );
    }

    let raw_json = serde_json::to_string(&doc).expect("serialize doc");
    for secret in [
        "alice@example.com",
        "+1-555-010-0001",
        "123-45-6701",
        "1990-01-XX",
    ] {
        assert!(
            !raw_json.contains(secret),
            "raw PII {secret} leaked in JSON report"
        );
        assert!(
            !ts.contains(secret),
            "raw PII {secret} leaked in emitted TS"
        );
    }
}

#[test]
fn contradictory_slash_dates_fail_closed_under_majority() {
    let mut csv = String::from("id,order_date\n");
    for i in 1_u32..=37 {
        writeln!(csv, "A{i},01/02/2024").expect("write ambiguous date");
    }
    writeln!(csv, "M1,01/15/2024").expect("write mdy 1");
    writeln!(csv, "M2,02/28/2024").expect("write mdy 2");
    writeln!(csv, "D1,15/01/2024").expect("write dmy 1");

    let sample = from_delimited("orders", &csv, ',').expect("parse dates csv");
    let doc = report_json(analyze("ops", vec![sample]).expect("analyze dates"));
    let col = find_col(&doc, "orders", "order_date");
    assert_eq!(col["kind"], "text");
    assert_eq!(col["mixedDateFormats"], true);
    assert!(
        col.get("dateFormat").is_none(),
        "contradictory slash dates must not resolve a dateFormat: {col}"
    );
}

#[test]
fn untagged_child_links_to_live_parent_not_archive_or_old_twins() {
    let orders_csv = "id,label\nO1,a\nO2,b\nO3,c\n";
    let items_csv = "id,order_id\nI1,O1\nI2,O2\nI3,O3\n";
    let samples = vec![
        from_delimited("archive_orders", orders_csv, ',').expect("archive_orders"),
        from_delimited("old_orders", orders_csv, ',').expect("old_orders"),
        from_delimited("order_items", items_csv, ',').expect("order_items"),
        from_delimited("orders", orders_csv, ',').expect("orders"),
    ];
    let doc = report_json(analyze("shop", samples).expect("analyze"));
    let links = doc["links"].as_array().expect("links");
    let item_link = links
        .iter()
        .find(|l| l["dataset"] == "order_items" && l["column"] == "order_id")
        .expect("order_items.order_id link");
    assert_eq!(
        item_link["target"], "orders",
        "live child must link to live orders, never archive_orders or old_orders: {links:?}"
    );

    let with_new = vec![
        from_delimited("new_orders", orders_csv, ',').expect("new_orders"),
        from_delimited("order_items", items_csv, ',').expect("order_items"),
        from_delimited("orders", orders_csv, ',').expect("orders"),
    ];
    let doc_new = report_json(analyze("shop", with_new).expect("analyze with new_orders"));
    let link_new = doc_new["links"]
        .as_array()
        .expect("links")
        .iter()
        .find(|l| l["dataset"] == "order_items" && l["column"] == "order_id")
        .expect("order_items.order_id link with new_orders");
    assert_eq!(link_new["target"], "orders");
}

#[test]
fn drifted_overridden_steward_entries_fail_closed_on_emission() {
    let customers_v1 = "customer_code,name\n101,Acme\n102,Beta\n103,Gamma\n";
    let orders_v1 = "id,customer_code,amount\nO1,101,100\nO2,102,200\nO3,103,300\n";
    let run1 = analyze_with_steward(
        "acme",
        vec![
            from_delimited("customers", customers_v1, ',').expect("c1"),
            from_delimited("orders", orders_v1, ',').expect("o1"),
        ],
        None,
    )
    .expect("run 1");

    let mut ledger = run1.steward.expect("ledger 1");
    let link_id = "link:orders.customer_code->customers.customer_code";
    let law_id = "law:orders.order_amount_non_negative";
    let link_override = StewardOverride {
        description: Some("Steward-overridden link".to_owned()),
        enforce: Some(true),
        expression: None,
        type_override: None,
    };
    let law_override = StewardOverride {
        description: Some("Steward-overridden law".to_owned()),
        enforce: Some(true),
        expression: Some("row.amount > E.int(0)".to_owned()),
        type_override: None,
    };
    {
        let e = ledger.entries.get_mut(link_id).expect("link entry");
        e.status = StewardStatus::Overridden;
        e.override_spec = Some(link_override.clone());
    }
    {
        let e = ledger.entries.get_mut(law_id).expect("law entry");
        e.status = StewardStatus::Overridden;
        e.override_spec = Some(law_override.clone());
    }

    let customers_v2 = "customer_code,name\nC101,Acme\nC102,Beta\nC103,Gamma\n";
    let orders_v2 = "id,customer_code,amount\nO1,C101,100.50\nO2,C102,200.50\nO3,C103,300.50\n";
    let run2 = analyze_with_steward(
        "acme",
        vec![
            from_delimited("customers", customers_v2, ',').expect("c2"),
            from_delimited("orders", orders_v2, ',').expect("o2"),
        ],
        Some(ledger),
    )
    .expect("run 2");

    assert!(!run2.typescript.contains("T.link("));
    assert!(!run2.typescript.contains("Norn.law("));

    let ledger2 = run2.steward.expect("ledger 2");
    assert_eq!(ledger2.entries[link_id].status, StewardStatus::Overridden);
    assert_eq!(ledger2.entries[link_id].override_spec, Some(link_override));
    assert!(ledger2.entries[link_id].incompatibility_reason.is_some());
    assert_eq!(ledger2.entries[law_id].status, StewardStatus::Overridden);
    assert_eq!(ledger2.entries[law_id].override_spec, Some(law_override));
    assert!(ledger2.entries[law_id].incompatibility_reason.is_some());

    let link = run2
        .links
        .iter()
        .find(|l| l.dataset == "orders" && l.column == "customer_code")
        .expect("re-discovered link");
    assert!(!ledger2.link_is_active(link));
    let law = run2
        .laws
        .iter()
        .find(|l| l.dataset == "orders" && l.id == "order_amount_non_negative")
        .expect("re-mined law");
    assert!(!ledger2.law_is_active(law));
}

#[test]
fn sensitive_keys_propagate_and_do_not_grant_reveal() -> Result<(), String> {
    let mut people = from_delimited("people", "id\nfirst@example.test\nB\nC\nD\n", ',')?;
    people.declared_key = vec!["id".into()];
    let mut visits = from_delimited(
        "visits",
        "id,person_id\n1,B\n2,C\n3,D\n4,private-key\n",
        ',',
    )?;
    visits.declared_refs.push(super::sample::DeclaredRef {
        columns: vec!["person_id".into()],
        target: "people".into(),
        target_columns: vec![Some("id".into())],
    });
    let report = analyze("example", vec![people, visits])?;
    assert!(!report.typescript.contains("reveal:"));
    assert!(!report.typescript.contains("from: People,"));
    assert!(!report.typescript.contains("from: Visit,"));
    let doc = report_json(report);
    let text = doc.to_string();
    assert!(!text.contains("first@example.test"));
    assert!(!text.contains("private-key"));
    assert!(doc["markings"].as_array().is_some_and(|items| {
        items
            .iter()
            .any(|m| m["column"] == "person_id" && m["detector"] == "linked_key")
    }));
    Ok(())
}

#[test]
fn numeric_storage_does_not_authorize_summing_ratios() -> Result<(), String> {
    let ratios = from_delimited("ratios", "id,rate\na,1\nb,2\nc,3\n", ',')?;
    let draft = analyze("example", vec![ratios])?;
    assert!(draft.typescript.contains("Agg.count("));
    assert!(!draft.typescript.contains("Agg.sum("));
    Ok(())
}
