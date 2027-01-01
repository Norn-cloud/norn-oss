use std::collections::BTreeSet;

use norn_ir::ObjectTypeName;
use norn_ir::quantity_ledger::QuantityRequest;

use super::bind::{claim_key, legacy_family_claim_keys};
use crate::QuantityFenceMode;
use crate::action_commit::ActionReferenceReads;
use crate::action_commit::v2_commit::V2Admitted;
use crate::cell_host::{
    BoundedFact, CellCommit, CellHost, CommitError, CommitReceipt, DueTimer, FactKey, FactState,
    FactVersion, JsonObject, LinkKey, LinkMarkingsLookup, LinkReadTarget, LinkState, Observed,
    OwnedRowsCommitProof, Performed, SerializationLane,
};
use crate::commit::{CanonicalKey, CommitModel};
use crate::decision_commit::TypeCatalog;
use crate::predicate_read::{PredicateActionRead, PredicateObject, PredicateQuery};
use crate::receipt_binding::{ReceiptBinding, ReceiptBindingError, ReceiptReference};

pub(super) struct Vacant<'a, 'c, H: ?Sized> {
    host: &'a H,
    catalog: &'a TypeCatalog<'c>,
    ids: BTreeSet<CanonicalKey>,
    claims: BTreeSet<FactKey>,
    reached: bool,
}

impl<'a, 'c, H: CellHost + ?Sized> Vacant<'a, 'c, H> {
    pub(super) fn new(
        host: &'a H,
        catalog: &'a TypeCatalog<'c>,
        keys: impl IntoIterator<Item = FactKey>,
    ) -> Self {
        let model = CommitModel::new(catalog);
        let ids: BTreeSet<_> = keys
            .into_iter()
            .filter_map(|key| model.try_canonical_key(&key))
            .collect();
        let claims = ids
            .iter()
            .flat_map(|id| {
                legacy_family_claim_keys(catalog, id)
                    .into_iter()
                    .chain([claim_key(id)])
            })
            .collect();
        Self {
            host,
            catalog,
            ids,
            claims,
            reached: false,
        }
    }

    pub(super) const fn reached(&self) -> bool {
        self.reached
    }

    fn hides(&self, key: &FactKey) -> bool {
        self.claims.contains(key)
            || CommitModel::new(self.catalog)
                .try_canonical_key(key)
                .is_some_and(|id| self.ids.contains(&id))
    }

    const fn nothing() -> BoundedFact {
        BoundedFact {
            concrete_type: None,
            state: FactState {
                version: FactVersion(0),
                values: None,
            },
        }
    }
}

impl<H: CellHost + ?Sized> CellHost for Vacant<'_, '_, H> {
    type Event = H::Event;
    type Command = H::Command;
    type Input = H::Input;
    type Error = H::Error;

    fn load(&self, key: &FactKey) -> Result<FactState, Self::Error> {
        if self.hides(key) {
            return Ok(FactState::default());
        }
        self.host.load(key)
    }

    fn supports_reference_reads(&self) -> bool {
        self.host.supports_reference_reads()
    }

    fn supports_projected_read(&self, object_type: &ObjectTypeName, properties: &[&str]) -> bool {
        self.host.supports_projected_read(object_type, properties)
    }

    fn load_reference(
        &self,
        key: &FactKey,
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, Self::Error> {
        if self.hides(key) {
            return Ok(Some(Self::nothing()));
        }
        self.host.load_reference(key, max_bytes)
    }

    fn load_projected(
        &self,
        key: &FactKey,
        properties: &[&str],
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, Self::Error> {
        if self.hides(key) {
            return Ok(Some(Self::nothing()));
        }
        self.host.load_projected(key, properties, max_bytes)
    }

    fn load_bounded(
        &self,
        key: &FactKey,
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, Self::Error> {
        if self.hides(key) {
            return Ok(Some(Self::nothing()));
        }
        self.host.load_bounded(key, max_bytes)
    }

    fn resolve_accepted_receipt(
        &self,
        reference: &ReceiptReference,
        manifest: &norn_ir::function::Digest,
    ) -> Result<Option<ReceiptBinding<JsonObject>>, ReceiptBindingError<Self::Error>> {
        self.host.resolve_accepted_receipt(reference, manifest)
    }

    fn load_link(&self, key: &LinkKey) -> Result<LinkState, Self::Error> {
        if self.hides(&key.source) || self.hides(&key.target) {
            return Ok(LinkState::default());
        }
        self.host.load_link(key)
    }

    fn read_link_targets(
        &self,
        source: &FactKey,
        link: &str,
        max_targets: usize,
        max_key_bytes: u64,
    ) -> Result<Option<Vec<LinkReadTarget>>, Self::Error> {
        if self.hides(source) {
            return Ok(Some(Vec::new()));
        }
        let mut targets = self
            .host
            .read_link_targets(source, link, max_targets, max_key_bytes)?;
        if let Some(targets) = &mut targets {
            targets.retain(|target| !self.hides(&target.key.target));
        }
        Ok(targets)
    }

    fn read_link_sources(
        &self,
        target: &FactKey,
        held: (&ObjectTypeName, &str),
        max_sources: usize,
        max_key_bytes: u64,
    ) -> Result<Option<Vec<LinkReadTarget>>, Self::Error> {
        if self.hides(target) {
            return Ok(Some(Vec::new()));
        }
        let mut sources = self
            .host
            .read_link_sources(target, held, max_sources, max_key_bytes)?;
        if let Some(sources) = &mut sources {
            sources.retain(|source| !self.hides(&source.key.source));
        }
        Ok(sources)
    }

    fn read_predicate(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        max_bytes: u64,
    ) -> Result<Option<Vec<PredicateObject>>, Self::Error> {
        let mut found = self
            .host
            .read_predicate(predicate, max_members, max_bytes)?;
        if let Some(found) = &mut found {
            found.retain(|object| !self.hides(&object.key));
        }
        Ok(found)
    }

    fn read_predicate_for_action(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        max_bytes: u64,
        authorize: &mut dyn FnMut(&PredicateObject) -> bool,
    ) -> Result<PredicateActionRead, Self::Error> {
        let read = self.host.read_predicate_for_action(
            predicate,
            max_members,
            max_bytes,
            &mut |object| self.hides(&object.key) || authorize(object),
        )?;
        Ok(match read {
            PredicateActionRead::Admitted(mut found) => {
                found.retain(|object| !self.hides(&object.key));
                PredicateActionRead::Admitted(found)
            }
            PredicateActionRead::Concealed => PredicateActionRead::Concealed,
        })
    }

    fn fact_property_markings(
        &self,
        key: &FactKey,
        version: FactVersion,
        properties: Option<&[&str]>,
    ) -> Result<Option<BTreeSet<String>>, Self::Error> {
        if self.hides(key) {
            return Ok(Some(BTreeSet::new()));
        }
        self.host.fact_property_markings(key, version, properties)
    }

    fn supports_v2_commit(&self) -> bool {
        self.host.supports_v2_commit()
    }

    fn link_markings(&self, key: &LinkKey) -> Result<LinkMarkingsLookup, Self::Error> {
        if self.hides(&key.source) || self.hides(&key.target) {
            return Ok(LinkMarkingsLookup::Known(BTreeSet::new()));
        }
        self.host.link_markings(key)
    }

    fn stores_link_markings(&self, key: &LinkKey) -> Result<bool, Self::Error> {
        self.host.stores_link_markings(key)
    }

    fn refuses_for_good(&self, error: &Self::Error) -> bool {
        self.host.refuses_for_good(error)
    }

    fn commit(
        &mut self,
        _commit: CellCommit<Self::Event, Self::Command, Self::Input>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        self.reached = true;
        Err(CommitError::IdentityReuse)
    }

    fn commit_v2(
        &mut self,
        _commit: CellCommit<Self::Event, Self::Command, Self::Input>,
        _admitted: &V2Admitted,
        _stamp: Option<crate::CreatorStampProof>,
        _references: Option<ActionReferenceReads>,
        _quantity: Option<(&QuantityRequest, &str, QuantityFenceMode)>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        self.reached = true;
        Err(CommitError::IdentityReuse)
    }

    fn commit_v2_owned_rows(
        &mut self,
        _commit: CellCommit<Self::Event, Self::Command, Self::Input>,
        _admitted: &V2Admitted,
        _references: Option<ActionReferenceReads>,
        _proof: OwnedRowsCommitProof,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        self.reached = true;
        Err(CommitError::IdentityReuse)
    }

    fn perform(&mut self) -> Result<Option<Performed<Self::Input>>, Self::Error> {
        Ok(None)
    }

    fn observe(&mut self) -> Result<Option<Observed<Self::Input>>, Self::Error> {
        Ok(None)
    }

    fn clock(&mut self) -> Result<Option<DueTimer<Self::Input>>, Self::Error> {
        Ok(None)
    }

    fn serialize_by(&self, key: &FactKey) -> SerializationLane {
        self.host.serialize_by(key)
    }

    fn publish(&mut self, _receipt: &CommitReceipt) -> Result<(), Self::Error> {
        Ok(())
    }
}
