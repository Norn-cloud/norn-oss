use norn_cell::engine::SqlEngine;
use sha2::{Digest as _, Sha256};

use super::{CellRuntime, HttpResponse};
use crate::host::Standing;
use crate::policy::LocalActor;
use crate::principal::AttrValue;
use crate::scope::CellScope;
use crate::uploads::hex;

pub const DISCLOSURE_AUTHORITY_HEADER: &str = "x-norn-disclosure-authority";

const DOMAIN: &[u8] = b"norn.disclosure-authority.v1";

pub(super) struct Opening(Option<[u8; 32]>);

impl Opening {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn new() -> Self {
        let mut mark = [0_u8; 32];
        Self(
            crate::actions::v2::entropy(&mut mark)
                .is_ok()
                .then_some(mark),
        )
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) const fn new() -> Self {
        Self(None)
    }
}

struct Inputs<'a> {
    opening: &'a [u8; 32],
    actor: &'a LocalActor,
    scope: &'a CellScope,
    cell_id: &'a str,
    head: &'a (u64, String),
    model: u64,
    policy: &'a (u64, String),
    day: Option<&'a str>,
}

struct Encoder(Sha256);

impl Encoder {
    fn number(&mut self, value: u64) {
        self.0.update(value.to_le_bytes());
    }

    fn count(&mut self, value: usize) -> Option<()> {
        self.number(u64::try_from(value).ok()?);
        Some(())
    }

    fn flag(&mut self, value: bool) {
        self.0.update([u8::from(value)]);
    }

    fn text(&mut self, value: &str) -> Option<()> {
        self.count(value.len())?;
        self.0.update(value.as_bytes());
        Some(())
    }

    fn optional(&mut self, value: Option<&str>) -> Option<()> {
        self.flag(value.is_some());
        value.map_or(Some(()), |value| self.text(value))
    }

    fn attribute(&mut self, value: &AttrValue) -> Option<()> {
        match value {
            AttrValue::Bool(value) => {
                self.text("bool")?;
                self.flag(*value);
            }
            AttrValue::Long(value) => {
                self.text("long")?;
                self.0.update(value.to_le_bytes());
            }
            AttrValue::String(value) => {
                self.text("string")?;
                self.text(value)?;
            }
            AttrValue::Set(values) => {
                self.text("set")?;
                self.count(values.len())?;
                for value in values {
                    self.attribute(value)?;
                }
            }
            AttrValue::Entity(_) | AttrValue::Record(_) => return None,
        }
        Some(())
    }
}

fn digest(inputs: &Inputs<'_>) -> Option<String> {
    let Inputs {
        opening,
        actor,
        scope,
        cell_id,
        head,
        model,
        policy,
        day,
    } = inputs;
    let LocalActor {
        user_id,
        actor_kind,
        roles,
        represents,
        attributes,
        auth_method,
        responsible,
        verified,
    } = actor;
    let CellScope {
        org_id,
        environment_id,
    } = scope;
    let mut out = Encoder(Sha256::new());
    out.0.update(DOMAIN);
    out.0.update(opening);
    out.text(user_id)?;
    out.text(actor_kind.as_str())?;
    out.count(roles.len())?;
    for role in roles {
        out.text(role)?;
    }
    out.flag(represents.is_some());
    if let Some(represented) = represents {
        let norn_ir::entitlement::ObjectRef { object_type, key } = represented;
        out.text(object_type.as_str())?;
        out.text(key)?;
    }
    out.count(attributes.len())?;
    for (name, value) in attributes {
        out.text(name)?;
        out.attribute(value)?;
    }
    out.optional(auth_method.as_deref())?;
    out.optional(responsible.as_deref())?;
    out.flag(*verified);
    out.text(org_id)?;
    out.text(environment_id)?;
    out.text(cell_id)?;
    out.number(head.0);
    out.text(&head.1)?;
    out.number(*model);
    out.number(policy.0);
    out.text(&policy.1)?;
    out.optional(*day)?;
    Some(hex(&out.0.finalize()))
}

impl<E: SqlEngine> CellRuntime<E> {
    pub(super) fn disclosure_authority(&self, actor: &LocalActor) -> Option<String> {
        if !actor.verified {
            return None;
        }
        let opening = self.opening.0.as_ref()?;
        let _epoch = self.host.definition_read().ok()?;
        let cell = self.host.cell().ok()?;
        let day = match self.host.standing(&cell, actor).ok()? {
            Standing::Emergency => return None,
            Standing::Open => None,
            Standing::Member(day) => Some(day),
        };
        let owner = cell.owner();
        digest(&Inputs {
            opening,
            actor,
            scope: self.scope(),
            cell_id: owner.cell_id().ok()??.as_str(),
            head: &owner.ledger_head().ok()??,
            model: owner.read().active_definitions_version().ok()??,
            policy: &self.host.authorizer.authority_identity()?,
            day: day.as_deref(),
        })
    }
}

pub(super) fn with_authority(
    mut response: HttpResponse,
    authority: Option<String>,
) -> HttpResponse {
    if let Some(authority) = authority {
        response
            .headers
            .push((DISCLOSURE_AUTHORITY_HEADER.to_owned(), authority));
    }
    response
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::collections::BTreeMap;

    use hegel::generators as gs;
    use norn_ir::ObjectTypeName;
    use norn_ir::entitlement::ObjectRef;
    use norn_kernel::authz::ActorKind;

    use super::{AttrValue, CellScope, Inputs, LocalActor, digest};

    #[derive(Clone, PartialEq)]
    struct Case {
        opening: [u8; 32],
        actor: LocalActor,
        scope: CellScope,
        cell_id: String,
        head: (u64, String),
        model: u64,
        policy: (u64, String),
        day: Option<String>,
    }

    fn named(case: &Case) -> Option<String> {
        digest(&Inputs {
            opening: &case.opening,
            actor: &case.actor,
            scope: &case.scope,
            cell_id: &case.cell_id,
            head: &case.head,
            model: case.model,
            policy: &case.policy,
            day: case.day.as_deref(),
        })
    }

    #[hegel::test(crate::hegel_cases(400))]
    fn two_authorities_share_a_digest_only_when_every_input_is_equal(tc: hegel::TestCase) {
        let text = || {
            tc.draw(gs::sampled_from(vec![
                "", "a", "ab", "b", "\u{e9}", "e\u{301}", "a\0b",
            ]))
            .to_owned()
        };
        let number = || tc.draw(crate::ints(0_u64, 2));
        let optional = || (number() > 0).then(&text);
        let texts = || (0..number()).map(|_| text()).collect::<Vec<_>>();
        let attribute = || match tc.draw(crate::ints(0_u8, 3)) {
            0 => AttrValue::Bool(number() > 0),
            1 => AttrValue::Long(i64::try_from(number()).unwrap_or_default()),
            2 => AttrValue::String(text()),
            _ => AttrValue::Set(texts().into_iter().map(AttrValue::String).collect()),
        };
        let attributes =
            || -> BTreeMap<_, _> { (0..number()).map(|_| (text(), attribute())).collect() };
        let represents = || {
            (number() > 0).then(|| ObjectRef {
                object_type: ObjectTypeName(text()),
                key: text(),
            })
        };
        let kind = || {
            tc.draw(gs::sampled_from(vec![
                ActorKind::User,
                ActorKind::Agent,
                ActorKind::System,
                ActorKind::Service,
            ]))
        };
        let before = Case {
            opening: [u8::try_from(number()).unwrap_or_default(); 32],
            actor: LocalActor {
                user_id: text(),
                actor_kind: kind(),
                roles: texts(),
                represents: represents(),
                attributes: attributes(),
                auth_method: optional(),
                responsible: optional(),
                verified: number() > 0,
            },
            scope: CellScope {
                org_id: text(),
                environment_id: text(),
            },
            cell_id: text(),
            head: (number(), text()),
            model: number(),
            policy: (number(), text()),
            day: optional(),
        };
        assert!(named(&before).is_some());
        assert_eq!(named(&before), named(&before.clone()));
        for changed in 0..18_u8 {
            let mut after = before.clone();
            match changed {
                0 => after.opening[31] = after.opening[31].wrapping_add(1),
                1 => after.actor.user_id = text(),
                2 => after.actor.actor_kind = kind(),
                3 => after.actor.roles = texts(),
                4 => after.actor.represents = represents(),
                5 => after.actor.attributes = attributes(),
                6 => after.actor.auth_method = optional(),
                7 => after.actor.responsible = optional(),
                8 => after.actor.verified = !after.actor.verified,
                9 => after.scope.org_id = text(),
                10 => after.scope.environment_id = text(),
                11 => after.cell_id = text(),
                12 => after.head.0 = number(),
                13 => after.head.1 = text(),
                14 => after.model = number(),
                15 => after.policy.0 = number(),
                16 => after.policy.1 = text(),
                _ => after.day = optional(),
            }
            assert_eq!(
                named(&before) == named(&after),
                before == after,
                "input {changed}"
            );
        }
    }
}
