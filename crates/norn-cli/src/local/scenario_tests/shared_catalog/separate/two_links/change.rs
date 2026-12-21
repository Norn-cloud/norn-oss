use super::{
    NOTE_BODY, ROOT_ORDERS, Result, assert_two_links, check_with_catalog, replace_once,
    two_links_dispatch,
};

const NOTE_INPUT: &str = "note: Request.properties.note";
const CODE_INPUT: &str =
    "category_code: Request.properties.category_code, note: Request.properties.note";

fn change_dispatch(input: &str, mismatch: Option<&str>, write: &str) -> String {
    let mut source = two_links_dispatch();
    let (refusals, extra) = match mismatch {
        Some(guard) => {
            source = replace_once(
                &source,
                "export const openRequest = ",
                "export const WrongCategory = Norn.refusal(dispatch, { code: \"wrong_category\" })\nexport const openRequest = ",
            );
            (
                "InactiveCategory, WrongCategory",
                format!(", Norn.refuseIf({guard}, WrongCategory)"),
            )
        }
        None => ("InactiveCategory", String::new()),
    };
    let body = format!(
        r#"pins: {{ request: Request, category: "catalog.Classification", replacement: "catalog.Classification" }}, refusal: [{refusals}], input: {{ {input} }}, decide: (ctx) => ({{ refuse: [Norn.refuseIf(!ctx.category.active, InactiveCategory), Norn.refuseIf(!ctx.replacement.active, InactiveCategory){extra}], write: {{ request: {{ {write}category: ctx.replacement }} }} }})"#
    );
    replace_once(&source, NOTE_BODY, &body)
}

#[test]
fn replacing_category_link_proves_both_laws_in_both_orders() -> Result<()> {
    let cases = [
        change_dispatch(
            NOTE_INPUT,
            None,
            "category_code: ctx.replacement.code, note: ctx.input.note, ",
        ),
        change_dispatch(
            CODE_INPUT,
            Some("ctx.input.category_code !== ctx.replacement.code"),
            "category_code: ctx.input.category_code, note: ctx.input.note, ",
        ),
    ];
    for source in cases {
        let mut prior = None;
        for roots in ROOT_ORDERS {
            let rep = check_with_catalog(&roots, &source)?;
            let cur = assert_two_links(&rep, true, true)?;
            assert!(cur.iter().all(Option::is_some));
            assert_eq!(prior.get_or_insert_with(|| cur.clone()), &cur);
        }
    }
    Ok(())
}

#[test]
fn unsafe_category_link_replacements_drop_only_category_claim() -> Result<()> {
    let cases = [
        change_dispatch(
            NOTE_INPUT,
            None,
            "category_code: ctx.category.code, note: ctx.input.note, ",
        ),
        change_dispatch(
            NOTE_INPUT,
            None,
            "category_code: ctx.replacement.scheme, note: ctx.input.note, ",
        ),
        change_dispatch(NOTE_INPUT, None, "note: ctx.input.note, "),
        change_dispatch(
            CODE_INPUT,
            None,
            "category_code: ctx.input.category_code, note: ctx.input.note, ",
        ),
        change_dispatch(
            CODE_INPUT,
            Some("ctx.input.category_code !== ctx.category.code"),
            "category_code: ctx.input.category_code, note: ctx.input.note, ",
        ),
    ];
    for source in cases {
        let rep = check_with_catalog(&ROOT_ORDERS[0], &source)?;
        let cur = assert_two_links(&rep, false, true)?;
        assert_eq!(cur.each_ref().map(Option::is_some), [false, true]);
    }
    Ok(())
}
