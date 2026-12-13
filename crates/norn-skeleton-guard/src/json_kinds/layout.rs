use norn_canonical::{canonical_json_pretty, canonicalize_json, parse_json_tokens};

pub(super) fn stable(bytes: &[u8]) -> Result<bool, String> {
    let tree = parse_json_tokens(bytes).map_err(|err| err.to_string())?;
    let body = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    if canonicalize_json(bytes).is_ok_and(|norn1| norn1 == body) {
        return Ok(true);
    }
    Ok(canonical_json_pretty(&tree).as_bytes() == bytes)
}

#[cfg(test)]
mod tests {
    use hegel::generators::{self as gs, Generator as _};
    use hegel::{Hegel, Settings};
    use norn_canonical::{JsonValue, canonical_json_pretty, parse_json_tokens, serialize};

    #[test]
    fn canonical_layouts_are_stable() {
        Hegel::new(|tc| {
            let leaf = hegel::one_of![
                gs::just(JsonValue::Null),
                gs::booleans().map(JsonValue::Bool),
                gs::sampled_from(&["0", "-1", "1.25", "1e3", "-2.50e-2"])
                    .map(|number| JsonValue::Number(number.to_owned())),
                gs::text().max_size(7).map(JsonValue::String),
            ];
            let value = tc.draw(
                gs::recursive(leaf, |inner| {
                    hegel::one_of![
                        gs::vecs(inner.clone()).max_size(3).map(JsonValue::Array),
                        gs::btree_maps(gs::text().max_size(5), inner)
                            .max_size(3)
                            .map(JsonValue::Object),
                    ]
                })
                .max_depth(3),
            );
            let norn1 = serialize(&value).expect("serialize generated JSON");
            let pretty = canonical_json_pretty(&parse_json_tokens(&norn1).expect("parse Norn1"));
            assert_eq!(super::stable(&norn1), Ok(true));
            assert_eq!(super::stable(pretty.as_bytes()), Ok(true));
            let trimmed = pretty.trim_end().as_bytes();
            assert_eq!(super::stable(trimmed), Ok(trimmed == norn1.as_slice()));
            assert_eq!(super::stable(format!(" {pretty}").as_bytes()), Ok(false));
        })
        .settings(Settings::new().test_cases(256))
        .run();
    }
}
