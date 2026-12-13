//! Canonical signed integer encodings for evidence and typed programs.
use serde::{Deserialize, Deserializer, Serializer};
pub(crate) fn schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type": "string", "pattern": format!("^(0|{}|-{})(?![\\s\\S])",
            magnitude(i64::MAX.unsigned_abs()), magnitude(i64::MIN.unsigned_abs()))})
}
pub(crate) fn serialize<S: Serializer>(value: &i64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&value.to_string())
}
pub(crate) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    let text = String::deserialize(deserializer)?;
    let value: i64 = text.parse().map_err(serde::de::Error::custom)?;
    if value.to_string() != text {
        return Err(serde::de::Error::custom("canonical integer text required"));
    }
    Ok(value)
}
fn magnitude(maximum: u64) -> String {
    let digits = maximum.to_string();
    let mut alternatives = vec![
        format!("[1-9][0-9]{{0,{}}}", digits.len().saturating_sub(2)),
        digits.clone(),
    ];
    let mut prefix = String::new();
    for (index, digit) in digits.bytes().enumerate() {
        let lower = if index == 0 { b'1' } else { b'0' };
        if digit > lower {
            alternatives.push(format!(
                "{}[{}-{}][0-9]{{{}}}",
                prefix,
                char::from(lower),
                char::from(digit.saturating_sub(1)),
                digits.len().saturating_sub(index).saturating_sub(1)
            ));
        }
        prefix.push(char::from(digit));
    }
    format!("({})", alternatives.join("|"))
}

/// The envelope's binary64 JSON tree cannot preserve every i64. Each value has
/// one representation. Safe integers use numbers and wider integers use decimal text.
pub(crate) mod exact {
    use serde::{Deserialize, Deserializer, Serializer};
    const SAFE: i64 = 9_007_199_254_740_991;

    pub(crate) fn serialize<S: Serializer>(value: &i64, serializer: S) -> Result<S::Ok, S::Error> {
        if (-SAFE..=SAFE).contains(value) {
            serializer.serialize_i64(*value)
        } else {
            super::serialize(value, serializer)
        }
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Number(i64),
            Text(String),
        }
        match Wire::deserialize(deserializer)? {
            Wire::Number(n) if (-SAFE..=SAFE).contains(&n) => Ok(n),
            Wire::Text(text) => {
                let n: i64 = text.parse().map_err(serde::de::Error::custom)?;
                if (-SAFE..=SAFE).contains(&n) || text != n.to_string() {
                    return Err(serde::de::Error::custom(
                        "expected a canonical wide integer",
                    ));
                }
                Ok(n)
            }
            Wire::Number(_) => Err(serde::de::Error::custom(
                "wide integers require canonical decimal text",
            )),
        }
    }

    pub(crate) struct CoreInteger;
    impl schemars::JsonSchema for CoreInteger {
        fn schema_name() -> std::borrow::Cow<'static, str> {
            "CoreInteger".into()
        }
        fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
            let small = format!(
                r"^-?(0|{})(?![\s\S])",
                super::magnitude(SAFE.unsigned_abs())
            );
            let text = super::schema(generator);
            schemars::json_schema!({"oneOf":[
                {"type":"integer","minimum":(-SAFE),"maximum":SAFE},
                {"allOf":[text, {"not":{"pattern":small}}]}
            ]})
        }
    }
}
