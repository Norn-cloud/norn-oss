use std::collections::BTreeMap;

use norn_core::TurnFuel;
use norn_ir::SliceDeclaration;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::{Graph, ResolvedTypes};
use super::{
    Analysis, BindingMode, CoreType, Prepared, Program, ResourceBinding, Result, Row, Shape,
    Subject, array, at, induction, linked,
};
use crate::obligations::exact_commitment;
use crate::v2_ext::decode;

pub(super) struct Dependency<'a> {
    link: linked::Link<'a>,
    shape: Shape,
    samples: Vec<Row>,
    binding: [u8; 32],
}

impl<'a> Dependency<'a> {
    pub(super) fn resolve(
        subject: &Subject<'a>,
        graph: &Graph<'_>,
        types: &ResolvedTypes<'_, '_>,
        fuel: &mut TurnFuel,
    ) -> Analysis<Option<Self>> {
        let Some(link) = linked::inspect(subject)? else {
            return Ok(None);
        };
        let target = graph
            .subjects
            .get(link.target)
            .ok_or("missing link target")?;
        if link.target == subject.name
            || linked::inspect(target)?.is_some()
            || subject
                .ancestors
                .iter()
                .any(|a| at(a, "/objectType/name") == target.name)
            || target
                .ancestors
                .iter()
                .any(|a| at(a, "/objectType/name") == subject.name)
        {
            return Err("required links need an independent single-record target".into());
        }
        let effective = types.get(target.name).copied();
        let prepared = Prepared::load(target, effective, None)?;
        let (_, samples) = induction::analyze(target, &prepared, effective, None, fuel)
            .map_err(|why| why.writer(link.target))?;
        if samples.is_empty() {
            return Err("missing concrete pinned record".into());
        }
        Ok(Some(Self {
            link,
            shape: prepared.shape,
            samples,
            binding: induction::binding(target)?,
        }))
    }

    pub(super) fn rows(&self) -> &[Row] {
        &self.samples
    }

    pub(super) fn bind(&self, local: [u8; 32]) -> [u8; 32] {
        Sha256::new()
            .chain_update(b"norn.typed-pinned-writer/1")
            .chain_update(local)
            .chain_update(self.binding)
            .finalize()
            .into()
    }

    pub(super) fn evidence(&self) -> Result<Value> {
        let digest = exact_commitment(b"norn.typed-pinned-record/1", &[&self.binding])
            .map_err(|why| why.to_string())?;
        Ok(json!({"objectType":self.link.target,"link":self.link.name,"bindingDigest":digest}))
    }
}

pub(super) struct Site<'a> {
    pub(super) primary: &'a ResourceBinding,
    peers: BTreeMap<&'a str, &'a Shape>,
    slice: Vec<SliceDeclaration>,
}

impl<'a> Site<'a> {
    pub(super) fn select(
        name: &str,
        action: &Value,
        bindings: &'a [ResourceBinding],
        peer: Option<&'a Dependency<'_>>,
    ) -> Result<Self> {
        if let [primary] = bindings {
            if action.get("linkWrites").is_some()
                || primary.object_type.0 != name
                || primary.mode == BindingMode::Consume
                || (peer.is_some() && primary.mode != BindingMode::Pin)
                || array(at(action, "/slice")).iter().any(|item| {
                    at(item, "/key").as_str() != Some("triggerObject")
                        || at(item, "/name").as_str() != Some(primary.name.as_str())
                        || at(item, "/objectType").as_str() != Some(name)
                        || item.get("optional").is_some_and(|v| v != false)
                })
            {
                return Err("need a single direct constructor or update".to_owned());
            }
            return Ok(Self {
                primary,
                peers: BTreeMap::new(),
                slice: Vec::new(),
            });
        }
        let Some(peer) = peer else {
            return Err("multiple or absent row bindings".to_owned());
        };
        let (primary, pinned, slice) = linked::bindings(name, peer.link, action, bindings)?;
        Ok(Self {
            primary,
            peers: BTreeMap::from([(pinned.name.as_str(), &peer.shape)]),
            slice,
        })
    }

    pub(super) fn program(
        &self,
        value: &Value,
        inputs: &Shape,
        row: &Shape,
        target: &CoreType,
    ) -> Result<Program> {
        if self.peers.is_empty() {
            return Program::for_write(
                value,
                &self.primary.name,
                &self.primary.object_type.0,
                inputs,
                row,
                target,
            );
        }
        Program::for_proposal(
            decode(value)?,
            &self.slice,
            std::slice::from_ref(self.primary),
            &self.peers,
            inputs,
            row,
            target,
        )
    }
}
