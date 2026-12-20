use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[doc = " Locale-keyed user-facing text."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct LocaleText(pub BTreeMap<String, String>);

#[doc = " User-facing text in a Widget UX contract: a source message, or locale-keyed text."]
#[doc = ""]
#[doc = " A message is shaped as GT shapes one: its source text, an optional context that tells"]
#[doc = " two uses of one text apart, and a stable id, [`message_id`] of both. A host draws it through its"]
#[doc = " translations, keyed by the id, and falls back to the source text. The checker refuses an id"]
#[doc = " that is not the hash of its text and context, so no id is hand-written or left stale."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum WidgetText {
    #[doc = " `{ \"msg\": { \"id\", \"source\", \"context\"? } }`."]
    Message(WidgetMessageText),
    #[doc = " `{ \"<locale>\": \"<text>\", … }`."]
    Locales(LocaleText),
}

#[doc = " The wire form of a message: one member, `msg`, so no locale map can be read as one."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetMessageText {
    #[doc = " The message."]
    pub msg: WidgetMessage,
}

crate::members::ir_types! {
    #[doc = " One source message."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct WidgetMessage {
        #[doc = " [`message_id`] of `source` and `context`."]
        pub id: String,
        #[doc = " The text as written, in the contract's source language."]
        pub source: String,
        #[doc = " What tells this use of the text apart from another use of the same text."]
        opt pub context: String,
    }
}

impl WidgetText {
    #[must_use]
    pub fn entries(&self) -> Vec<(&str, &str)> {
        match self {
            Self::Message(text) => vec![("source", text.msg.source.as_str())],
            Self::Locales(text) => text
                .0
                .iter()
                .map(|(locale, value)| (locale.as_str(), value.as_str()))
                .collect(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Message(_) => false,
            Self::Locales(text) => text.0.is_empty(),
        }
    }

    #[must_use]
    pub fn is_blank(&self) -> bool {
        self.is_empty()
            || self
                .entries()
                .iter()
                .any(|(_, text)| text.trim().is_empty())
    }
}

#[must_use]
pub fn message_id(source: &str, context: Option<&str>) -> Option<String> {
    let hash = crate::i18n_core::message_id_hash(source.as_bytes(), context.map(str::as_bytes))?;
    let bytes = crate::i18n_core::format_message_id_bytes(hash);
    String::from_utf8(bytes).ok()
}
