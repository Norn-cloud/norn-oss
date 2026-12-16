#![doc = " PRINCIPAL-INPUT-1: a request never supplies the principal."]
#![doc = ""]
#![doc = " A decision reads the acting principal only through the inputs it declares,"]
#![doc = " and the host resolves those from the verified principal and the PDP. The"]
#![doc = " decide input member that carries them is `principal`, so a body that"]
#![doc = " submits a member of that name (at its top level, or at the top level of"]
#![doc = " an action's `input`) is refused with a 400 at the member's JSON pointer,"]
#![doc = " before anything is decoded or read. A deeper business field of the same"]
#![doc = " name is not the reserved member and is left alone."]

const DECIDE_PRINCIPAL_MEMBER: &str = "principal";
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

use crate::refusal::{Refusal, RefusalDiagnostic, codes};

#[doc = " The refusal of a submitted `principal` member at `pointer`."]
#[must_use]
pub fn principal_member_refused(pointer: &str) -> Refusal {
    let message = "the principal is resolved by the host and is never accepted from a request";
    let mut refusal = Refusal::invalid(message);
    refusal.diagnostics = vec![RefusalDiagnostic::error(
        codes::INVALID_REQUEST,
        message,
        pointer,
    )];
    refusal
}

#[doc = " Refuse a JSON object `body` that submits `principal` at its top level"]
#[doc = " or, when `nested` names a member that is itself an object (an action's"]
#[doc = " `input`), at that member's top level. A body that is not a JSON object is"]
#[doc = " left to the caller's own decoder."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " `request.invalid` (400) with the member's pointer."]
pub fn refuse_principal_member(body: &str, nested: Option<&str>) -> Result<(), Refusal> {
    let mut deserializer = serde_json::Deserializer::from_str(body);
    let Ok((top_found, nested_found)) = TopPrincipalSeed { nested }.deserialize(&mut deserializer)
    else {
        return Ok(());
    };
    if deserializer.end().is_err() {
        return Ok(());
    }
    if top_found {
        return Err(principal_member_refused(&format!(
            "/{DECIDE_PRINCIPAL_MEMBER}"
        )));
    }
    if nested_found && let Some(nested) = nested {
        return Err(principal_member_refused(&format!(
            "/{nested}/{DECIDE_PRINCIPAL_MEMBER}"
        )));
    }
    Ok(())
}

struct TopPrincipalSeed<'a> {
    nested: Option<&'a str>,
}

impl<'de> DeserializeSeed<'de> for TopPrincipalSeed<'_> {
    type Value = (bool, bool);

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct TopVisitor<'a> {
            nested: Option<&'a str>,
        }
        impl<'de> Visitor<'de> for TopVisitor<'_> {
            type Value = (bool, bool);
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a JSON object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut top_found = false;
                let mut nested_found = false;
                while let Some(key) = map.next_key::<String>()? {
                    if key == DECIDE_PRINCIPAL_MEMBER {
                        map.next_value::<IgnoredAny>()?;
                        top_found = true;
                    } else if self.nested == Some(key.as_str()) {
                        if map.next_value_seed(NestedPrincipalSeed)? {
                            nested_found = true;
                        }
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok((top_found, nested_found))
            }
        }
        deserializer.deserialize_map(TopVisitor {
            nested: self.nested,
        })
    }
}

struct NestedPrincipalSeed;

impl<'de> DeserializeSeed<'de> for NestedPrincipalSeed {
    type Value = bool;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct NestedVisitor;
        impl<'de> Visitor<'de> for NestedVisitor {
            type Value = bool;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("any JSON value")
            }
            fn visit_bool<E>(self, _v: bool) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_i64<E>(self, _v: i64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_u64<E>(self, _v: u64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_f64<E>(self, _v: f64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_str<E>(self, _v: &str) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_unit<E>(self) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<bool, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(false)
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
                let mut found = false;
                while let Some(key) = map.next_key::<String>()? {
                    map.next_value::<IgnoredAny>()?;
                    if key == DECIDE_PRINCIPAL_MEMBER {
                        found = true;
                    }
                }
                Ok(found)
            }
        }
        deserializer.deserialize_any(NestedVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::generators as gs;

    fn pointer(refusal: &Refusal) -> Option<&str> {
        refusal
            .diagnostics
            .first()
            .and_then(|diagnostic| diagnostic.span.as_ref())
            .map(|span| span.pointer.as_str())
    }

    #[hegel::test(crate::hegel_cases(256))]
    fn only_reserved_paths_refuse_without_echoing_input(tc: hegel::TestCase) {
        use serde_json::json;
        let top = tc.draw(gs::booleans());
        let nested = tc.draw(gs::booleans());
        let inspect = tc.draw(gs::booleans());
        let trailing = tc.draw(gs::booleans());
        let secret = tc.draw(gs::from_regex("private_[a-z]{12}"));
        let array = tc.draw(gs::booleans());
        let mut input = json!({"loan":{"principal":secret}});
        if nested {
            input["principal"] = json!({"actor":secret});
        }
        let mut body = json!({"input":if array { json!([input]) } else { input }});
        if top {
            body["principal"] = json!(secret);
        }
        let text = body.to_string() + if trailing { "!" } else { "" };
        let expected = if trailing {
            None
        } else if top {
            Some("/principal")
        } else if inspect && nested && !array {
            Some("/input/principal")
        } else {
            None
        };
        let result = refuse_principal_member(&text, inspect.then_some("input"));
        assert_eq!(result.is_err(), expected.is_some());
        if let Err(err) = result {
            assert_eq!(
                (err.status, err.code.as_str(), pointer(&err)),
                (400, codes::INVALID_REQUEST, expected)
            );
            assert!(!serde_json::to_string(&err).expect("wire").contains(&secret));
        }
    }
}
