use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::error::Error;

use norn_ir::{InterfaceDef, ObjectTypeDef, ObjectTypeName};
use norn_testkit::finite::check_oracle;
use serde_json::{from_value, json};

use crate::cell_host::{
    CellCommit, CommitError, Consumed, FactKey, FactVersion, JsonObject, LinkKey, LinkMutation,
    LinkWrite,
};
use crate::commit::{CommitModel, CommitView, Proposed};
use crate::decision_commit::TypeCatalog;

const NOTE: &str = "stock.Note";
const MEMO: &str = "stock.Memo";

struct Answering {
    target: Option<bool>,
    source: Option<bool>,
    stored: &'static str,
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
        limited: &[ObjectTypeName],
        _: &FactKey,
        _: &str,
        _: &BTreeSet<FactKey>,
    ) -> Result<Option<bool>, Infallible> {
        let asked = limited.iter().any(|held| held.as_str() == self.stored);
        Ok(if asked { self.source } else { Some(false) })
    }
}

fn saved(catalog: &TypeCatalog<'_>, view: &Answering) -> Result<(), CommitError<Infallible>> {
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
    Proposed::new(&commit)
        .authorize(None, None)
        .and_then(|held| held.check(&CommitModel::new(catalog), view))
        .map(|_| ())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    Not,
    OnTheType,
    Separately,
}

#[test]
fn a_limit_counts_for_an_interface_stated_on_the_type_or_separately() -> Result<(), Box<dyn Error>>
{
    let ways = [Held::Not, Held::OnTheType, Held::Separately];
    let domain = ways
        .into_iter()
        .flat_map(|note| ways.map(|memo| (note, memo)));
    check_oracle(domain, |(note, memo)| {
        let corrects = |from: &str| {
            json!([{"id": "corrects", "target": NOTE,
                "cardinality": {"to": "many", "from": from}}])
        };
        let written: InterfaceDef =
            from_value(json!({"name": "stock.Written", "links": corrects("one")}))?;
        let mut types = Vec::<ObjectTypeDef>::new();
        let mut separately = BTreeMap::new();
        for (name, held) in [(NOTE, note), (MEMO, memo)] {
            let on_the_type: &[&str] = if held == Held::OnTheType {
                &["stock.Written"]
            } else {
                &[]
            };
            types.push(from_value(json!({"name": name, "properties": [],
                "implements": on_the_type, "links": corrects("many")}))?);
            if held == Held::Separately {
                separately.insert(name.to_owned(), BTreeSet::from([written.name.clone()]));
            }
        }
        let catalog = TypeCatalog::new(&types)
            .with_interfaces([&written])
            .with_stated_interfaces(&separately);
        let checked = saved(
            &catalog,
            &Answering {
                target: Some(false),
                source: Some(true),
                stored: MEMO,
            },
        );
        let case = format!("{note:?} {memo:?} {checked:?}");
        if note == Held::Not || memo == Held::Not {
            assert!(checked.is_ok(), "{case}");
        } else {
            assert!(
                matches!(checked, Err(CommitError::LinkCardinality { .. })),
                "{case}"
            );
        }
        Ok(())
    })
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
        let catalog = TypeCatalog::new([&note]);
        let checked = saved(
            &catalog,
            &Answering {
                target,
                source,
                stored: NOTE,
            },
        );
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
