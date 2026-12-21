use super::{Op, Options, assert_err_at, expect_ok};

const NUMERIC: &str = include_str!("../../../../tests/fixtures/v2/dx/numeric.ts");
const PATH: &str = "/bank/rate.ts";
const WRITE: &str = "bank.charge_fee.write.account.balance";

fn reading(source: &str, reference: &str) -> String {
    assert_eq!(source.matches("balance * feeRate").count(), 1);
    source.replace(
        "balance * feeRate",
        &format!("balance * E.readSetting({reference})"),
    )
}

#[test]
fn action_reads_the_declared_setting_key_in_either_module_order() -> Result<(), String> {
    let source = reading(NUMERIC, "feeRate");
    let (header, rest) = source
        .split_once("export const feeRate")
        .ok_or("fee rate")?;
    let (rate, body) = rest.split_once("export const floor").ok_or("floor")?;
    let consumer = format!(
        "import {{ E, Norn, T }} from \"@norn/authoring/v2\"\nimport {{ bank, feeRate }} from \"./fees\"\nexport const floor{body}"
    );
    let provider = format!("{header}export const feeRate{rate}");
    let separate = ("/bank/fees.ts", provider.as_str());
    let account = (PATH, consumer.as_str());
    for roots in [
        vec![(PATH, source.as_str())],
        vec![account, separate],
        vec![separate, account],
    ] {
        let output = expect_ok(&roots, &Options::default());
        let program = output.core_programs.get(WRITE).ok_or("missing fee rule")?;
        assert!(program.body.lets.iter().any(|binding| matches!(
            &binding.op, Op::ReadSetting { key, as_of: None } if key == "bank.fee_rate"
        )));
        assert!(!program.body.lets.iter().any(|binding| matches!(
            &binding.op, Op::Const { value: norn_ir::v2::core::Literal::Decimal(rate) } if rate.0 == "0.0150"
        )));
    }
    Ok(())
}

#[test]
fn action_only_reads_module_settings_and_cannot_capture_a_local() {
    let request = reading(NUMERIC, "feeRate");
    let shadowed = request
        .replace(
            "decide: (ctx) => ({ write:",
            "decide: (ctx) => { const feeRate = 1; return { write:",
        )
        .replace("} } }),", "} } } },");
    for (name, source) in [
        ("property", reading(NUMERIC, "ctx.account.balance")),
        ("object", reading(NUMERIC, "Account")),
        ("literal", reading(NUMERIC, "1")),
        ("local", shadowed),
        (
            "law",
            NUMERIC.replace("balance >= floor", "balance >= E.readSetting(floor)"),
        ),
    ] {
        assert_err_at(&[(PATH, &source)], "NORN-V2-SETTING", PATH, name);
    }
}
