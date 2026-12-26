use std::collections::{BTreeMap, BTreeSet};

use norn_cell::Model;
use norn_cell::search::{LiveQuery, Meaning, search_terms, search_words};
use norn_ir::labels::{ResolvedLabel, resolve, resolve_glossary};
use norn_ir::{ActionRoot, ArtifactEnvelope, ArtifactKind, GlossaryMode, LabelTarget};
use serde::Serialize;

use crate::actions::timers::primary_binding;
use crate::label_routes::label_layers;
use crate::view_routes::ViewIndex;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CatalogHit {
    Object { object_type: String },
    View { view_id: String },
    Action { action_id: String },
    Goal { goal_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Named {
    Type {
        object_type: String,
    },
    Value {
        object_type: String,
        property: String,
        value: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Interpreted {
    text: String,
    meanings: Vec<Named>,
}

type Phrase = Vec<String>;

struct Phrases<T> {
    known: BTreeMap<Phrase, BTreeSet<T>>,
    longest: usize,
}

impl<T> Default for Phrases<T> {
    fn default() -> Self {
        Self {
            known: BTreeMap::new(),
            longest: 0,
        }
    }
}

impl<T: Clone + Ord> Phrases<T> {
    fn name(&mut self, text: &str, meaning: T) {
        self.add(search_words(text), [meaning]);
    }

    fn add(&mut self, phrase: Phrase, meanings: impl IntoIterator<Item = T>) {
        if phrase.is_empty() {
            return;
        }
        self.longest = self.longest.max(phrase.len());
        self.known.entry(phrase).or_default().extend(meanings);
    }

    fn translate(&mut self, renderings: &[Phrase]) {
        let mut translated = Vec::new();
        for (phrase, meanings) in &self.known {
            for from in renderings {
                for to in renderings.iter().filter(|to| *to != from) {
                    if let Some(other) = replaced(phrase, from, to) {
                        translated.push((other, meanings.clone()));
                    }
                }
            }
        }
        for (phrase, meanings) in translated {
            self.add(phrase, meanings);
        }
    }

    fn longest_at(&self, words: &[String], admits: &dyn Fn(&T) -> bool) -> Option<(usize, Vec<T>)> {
        (1..=self.longest.min(words.len())).rev().find_map(|size| {
            let known = self.known.get(words.get(..size)?)?;
            let open = known
                .iter()
                .filter(|meaning| admits(meaning))
                .cloned()
                .collect::<Vec<_>>();
            (known.is_empty() || !open.is_empty()).then_some((size, open))
        })
    }

    fn bytes(&self) -> usize {
        self.known
            .iter()
            .map(|(phrase, meanings)| {
                phrase
                    .iter()
                    .map(|word| word.len().saturating_add(32))
                    .sum::<usize>()
                    .saturating_add(meanings.len().saturating_mul(128))
            })
            .sum()
    }
}

fn replaced(phrase: &[String], from: &[String], to: &[String]) -> Option<Phrase> {
    let at = phrase
        .windows(from.len().max(1))
        .position(|window| window == from)?;
    let end = at.checked_add(from.len())?;
    Some([phrase.get(..at)?, to, phrase.get(end..)?].concat())
}

fn spoken(id: &str) -> String {
    let local = id.rsplit('.').next().unwrap_or(id);
    let mut text = String::with_capacity(local.len());
    let mut lower = false;
    for symbol in local.chars() {
        if symbol.is_uppercase() && lower {
            text.push(' ');
        }
        lower = symbol.is_lowercase() || symbol.is_numeric();
        text.push(if symbol.is_alphanumeric() {
            symbol
        } else {
            ' '
        });
    }
    text
}

fn forms(label: &ResolvedLabel) -> impl Iterator<Item = &str> {
    let plural = label.plural.iter().flat_map(|plural| {
        [
            &plural.numbered.zero,
            &plural.numbered.one,
            &plural.numbered.two,
            &plural.remaining.few,
            &plural.remaining.many,
            &plural.remaining.other,
        ]
    });
    std::iter::once(&label.label)
        .chain(&label.aliases)
        .chain(plural.flatten())
        .map(String::as_str)
}

pub(crate) struct NamedAction {
    pub(crate) root: ActionRoot,
    pub(crate) object_type: String,
}

#[derive(Default)]
pub(crate) struct SearchLexicon {
    records: Phrases<Named>,
    catalog: Phrases<CatalogHit>,
    actions: BTreeMap<String, NamedAction>,
}

pub(crate) struct ResolvedQuery {
    pub(crate) wanted: LiveQuery,
    pub(crate) interpretation: Vec<Interpreted>,
    pub(crate) catalog: BTreeSet<CatalogHit>,
}

impl SearchLexicon {
    pub(crate) fn build(
        model: &Model,
        canonical_set: &str,
        artifacts: &[ArtifactEnvelope],
        views: &ViewIndex,
    ) -> Self {
        let mut lexicon = Self::default();
        for object in model.object_types() {
            let name = object.name.as_str();
            if !name.starts_with("norn.") {
                lexicon.name_type(&spoken(name), name);
            }
        }
        for view_id in views.view_ids() {
            let view = CatalogHit::View {
                view_id: view_id.to_owned(),
            };
            lexicon.catalog.name(&spoken(view_id), view);
        }
        for goal_id in views.goal_ids() {
            let goal = CatalogHit::Goal {
                goal_id: goal_id.to_owned(),
            };
            lexicon.catalog.name(&spoken(goal_id), goal);
        }
        for artifact in artifacts {
            if artifact.kind() == ArtifactKind::Action
                && let Ok(root) = artifact.payload.to_json_value().decode::<ActionRoot>()
                && let Some(target) = primary_binding(&root)
            {
                let action = CatalogHit::Action {
                    action_id: root.action_id.clone(),
                };
                if let Some(title) = &root.title {
                    lexicon.catalog.name(title, action.clone());
                }
                lexicon.catalog.name(&spoken(&root.action_id), action);
                lexicon.actions.insert(
                    root.action_id.clone(),
                    NamedAction {
                        root,
                        object_type: target.object_type.0,
                    },
                );
            }
        }
        lexicon.add_labels(canonical_set);
        lexicon
    }

    fn name_type(&mut self, text: &str, object_type: &str) {
        self.records.name(
            text,
            Named::Type {
                object_type: object_type.to_owned(),
            },
        );
        self.catalog.name(
            text,
            CatalogHit::Object {
                object_type: object_type.to_owned(),
            },
        );
    }

    fn add_labels(&mut self, canonical_set: &str) {
        let layers = label_layers(canonical_set)
            .unwrap_or_default()
            .into_iter()
            .map(|(_, _, _, root)| root)
            .collect::<Vec<_>>();
        for (target, locales) in resolve(&layers) {
            for form in locales.values().flat_map(forms) {
                match &target {
                    LabelTarget::ObjectType { object_type } => self.name_type(form, object_type),
                    LabelTarget::EnumValue {
                        object_type,
                        property,
                        value,
                    } => self.records.name(
                        form,
                        Named::Value {
                            object_type: object_type.clone(),
                            property: property.clone(),
                            value: value.clone(),
                        },
                    ),
                    LabelTarget::Action { action_id } => self.catalog.name(
                        form,
                        CatalogHit::Action {
                            action_id: action_id.clone(),
                        },
                    ),
                    LabelTarget::Property { .. }
                    | LabelTarget::Rule { .. }
                    | LabelTarget::Law { .. }
                    | LabelTarget::Page { .. }
                    | LabelTarget::UiString { .. }
                    | LabelTarget::Refusal { .. } => {}
                }
            }
        }
        for lock in resolve_glossary(&layers) {
            let term = search_words(&lock.term);
            match lock.mode {
                GlossaryMode::DoNotTranslate => self.records.add(term, []),
                GlossaryMode::Fixed { by_locale } => {
                    let renderings = by_locale
                        .values()
                        .map(|text| search_words(text))
                        .chain([term])
                        .filter(|phrase| !phrase.is_empty())
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect::<Vec<_>>();
                    self.records.translate(&renderings);
                    self.catalog.translate(&renderings);
                }
            }
        }
    }

    pub(crate) fn action(&self, action_id: &str) -> Option<&NamedAction> {
        self.actions.get(action_id)
    }

    pub(crate) fn estimated_bytes(&self) -> usize {
        self.records
            .bytes()
            .saturating_add(self.catalog.bytes())
            .saturating_add(self.actions.len().saturating_mul(4_096))
    }

    pub(crate) fn resolve(
        &self,
        text: &str,
        admits: &dyn Fn(&Named) -> bool,
        lists: &dyn Fn(&CatalogHit) -> bool,
    ) -> ResolvedQuery {
        let words = search_words(text);
        let terms = search_terms(text);
        let mut resolved = ResolvedQuery {
            wanted: LiveQuery::default(),
            interpretation: Vec::new(),
            catalog: BTreeSet::new(),
        };
        let (mut words_left, mut terms_left) = (words.as_slice(), terms.as_slice());
        while !words_left.is_empty() {
            let (size, named) = self
                .records
                .longest_at(words_left, admits)
                .unwrap_or_else(|| (1, Vec::new()));
            let (phrase, rest) = words_left.split_at(size);
            let (literal, later) = terms_left.split_at(size.min(terms_left.len()));
            let mut slot = named.iter().map(meaning).collect::<Vec<_>>();
            slot.push(Meaning::Text(literal.to_vec()));
            resolved.wanted.slots.push(slot);
            resolved.interpretation.push(Interpreted {
                text: phrase.join(" "),
                meanings: named,
            });
            (words_left, terms_left) = (rest, later);
        }
        let mut words_left = words.as_slice();
        while let Some((_, after)) = words_left.split_first() {
            words_left = match self.catalog.longest_at(words_left, lists) {
                Some((size, hits)) => {
                    resolved.catalog.extend(hits);
                    words_left.split_at(size).1
                }
                None => after,
            };
        }
        resolved
    }
}

fn meaning(named: &Named) -> Meaning {
    match named {
        Named::Type { object_type } => Meaning::Type {
            object_type: object_type.clone(),
        },
        Named::Value {
            object_type,
            property,
            value,
        } => Meaning::Value {
            object_type: object_type.clone(),
            property: property.clone(),
            value: value.clone(),
        },
    }
}
