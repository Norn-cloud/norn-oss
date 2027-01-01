use std::collections::BTreeSet;
use std::convert::Infallible;
use std::error::Error;

use norn_ir::{ObjectTypeDef, ObjectTypeName};
use norn_testkit::finite::check_oracle;
use serde_json::{from_value, json};

use crate::cell_host::{
    CellCommit, CommitError, Consumed, FactKey, FactVersion, JsonObject, LinkKey, LinkMutation,
    LinkWrite,
};
use crate::commit::{CommitModel, CommitView, Proposed};
use crate::decision_commit::TypeCatalog;

const NOTE: &str = "stock.Note";

struct Answering {
    target: Option<bool>,
    source: Option<bool>,
}

impl CommitView for Answering {
    type Error = Infallible;

    fn pending(&self, _: &Consumed) -> Result<bool, Infallible> {
        Ok(true)
    }

    fn version(&self, _: &FactKey) -> Result<FactVersion, Infallible> {
        Ok(FactVersion(1))
    }

    fn concrete(&self, _: &FactKey) -> Result<Option<ObjectTypeName>, Infallible> {
        Ok(Some(ObjectTypeName(NOTE.to_owned())))
    }

    fn has_link_target(
        &self,
        _: &FactKey,
        _: &str,
        _: &BTreeSet<FactKey>,
    ) -> Result<Option<bool>, Infallible> {
        Ok(self.target)
    }

    fn has_link_source(
        &self,
        _: &ObjectTypeName,
        _: &FactKey,
        _: &str,
        _: &BTreeSet<FactKey>,
    ) -> Result<Option<bool>, Infallible> {
        Ok(self.source)
    }
}

#[test]
fn a_link_with_a_limit_is_saved_only_when_its_stored_links_are_known_to_allow_it()
-> Result<(), Box<dyn Error>> {
    let told = [Some(false), Some(true), None];
    let domain = [(false, false), (false, true), (true, false), (true, true)]
        .into_iter()
        .flat_map(|limits| {
            told.into_iter()
                .flat_map(move |target| told.map(|source| (limits, target, source)))
        });
    check_oracle(domain, |((to_one, from_one), target, source)| {
        let side = |one: bool| if one { "one" } else { "many" };
        let note: ObjectTypeDef = from_value(json!({"name": NOTE, "properties": [],
            "links": [{"id": "corrects", "target": NOTE,
                "cardinality": {"to": side(to_one), "from": side(from_one)}}]}))?;
        let catalog = TypeCatalog::new([&note].into_iter());
        let commit: CellCommit<(), (), ()> = CellCommit {
            links: vec![LinkWrite {
                key: LinkKey::new(FactKey::new(NOTE, "a"), "corrects", FactKey::new(NOTE, "x")),
                expected: FactVersion::ABSENT,
                mutation: LinkMutation::Add {
                    values: JsonObject::new(),
                },
            }],
            ..CellCommit::empty()
        };
        let checked = Proposed::new(&commit)
            .authorize(None, None)
            .and_then(|held| held.check(&CommitModel::new(&catalog), &Answering { target, source }))
            .map(|_| ());
        let asked = to_one.then_some(target).into_iter();
        let mut asked = asked.chain(from_one.then_some(source));
        let case = format!("{to_one} {from_one} {target:?} {source:?} {checked:?}");
        match asked.find(|told| *told != Some(false)) {
            None => assert!(checked.is_ok(), "{case}"),
            Some(Some(_)) => assert!(
                matches!(checked, Err(CommitError::LinkCardinality { .. })),
                "{case}"
            ),
            Some(None) => assert!(
                matches!(checked, Err(CommitError::TraversalLimitExceeded { .. })),
                "{case}"
            ),
        }
        Ok(())
    })
}
