use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rivetkit::{Actor, Ctx};
use serde::{Deserialize, Serialize};

use crate::fork_registry::valid_creator;
use crate::home::{HomeTrust, sealed, trust};

const DOMAIN: &[u8] = b"norn.work-fence/1";
pub(crate) const WORK_FENCE_PATH: &str = "/_norn/work:fence";
const FRESH_MS: u64 = 10 * 60 * 1_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct WorkFence`"]
pub struct WorkFence {
    #[doc = "`pub deployment: String`"]
    pub deployment: String,
    #[doc = "`pub namespace: String`"]
    pub namespace: String,
    #[doc = "`pub actor_id: String`"]
    pub actor_id: String,
    #[doc = "`pub operator: String`"]
    pub operator: String,
    #[doc = "`pub asked_ms: u64`"]
    pub asked_ms: u64,
    #[doc = "`pub signature: String`"]
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct WorkFenced`"]
pub struct WorkFenced {
    #[doc = "`pub format: String`"]
    pub format: String,
    #[doc = "`pub fenced: u64`"]
    pub fenced: u64,
}

impl WorkFence {
    #[must_use]
    #[doc = "`pub fn message(&self) -> Vec<u8>`"]
    pub fn message(&self) -> Vec<u8> {
        sealed(&[
            DOMAIN,
            self.deployment.as_bytes(),
            self.namespace.as_bytes(),
            self.actor_id.as_bytes(),
            self.operator.as_bytes(),
            &self.asked_ms.to_be_bytes(),
        ])
    }

    fn admitted(&self, trust: &HomeTrust, (namespace, actor_id): (&str, &str), now: u64) -> bool {
        let signature = STANDARD.decode(&self.signature).unwrap_or_default();
        self.deployment == trust.deployment()
            && self.namespace == namespace
            && self.actor_id == actor_id
            && valid_creator(&self.operator)
            && self.asked_ms.abs_diff(now) <= FRESH_MS
            && trust.signed(&self.message(), &signature)
    }
}

pub(crate) fn ordered<A: Actor>(ctx: &Ctx<A>, raw: &[u8], now: u64) -> Option<WorkFence> {
    let order: WorkFence = serde_json::from_slice(raw).ok()?;
    order
        .admitted(trust()?, (ctx.namespace(), ctx.actor_id()), now)
        .then_some(order)
}

pub(crate) fn fenced(count: u64) -> WorkFenced {
    WorkFenced {
        format: "norn/work-fence@1".to_owned(),
        fenced: count,
    }
}

pub(crate) async fn has_work<A: Actor>(ctx: &Ctx<A>) -> Result<bool> {
    crate::home::has_table(ctx, "_norn_external_work").await
}

#[cfg(test)]
mod laws {
    use anyhow::{Context as _, Result, ensure};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ed25519_dalek::{Signer as _, SigningKey};

    use super::{FRESH_MS, WorkFence};
    use crate::home::HomeTrust;

    const NOW: u64 = 1_800_000_000_000;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Flaw {
        None,
        Deployment,
        Namespace,
        Actor,
        Operator,
        Old,
        Early,
        Changed,
        Key,
    }

    #[test]
    fn only_a_fresh_order_for_this_cell_by_its_operator_is_taken() -> Result<()> {
        let key = SigningKey::from_bytes(&[9_u8; 32]);
        let public = STANDARD.encode(key.verifying_key().to_bytes());
        let trust = HomeTrust::from_lookup(|name| match name {
            "NORN_HOME_DEPLOYMENT" => Some("prod".to_owned()),
            "NORN_HOME_KEYS" => Some(public.clone()),
            _ => None,
        })?
        .context("test trust")?;
        let flaws = [
            Flaw::None,
            Flaw::Deployment,
            Flaw::Namespace,
            Flaw::Actor,
            Flaw::Operator,
            Flaw::Old,
            Flaw::Early,
            Flaw::Changed,
            Flaw::Key,
        ];
        crate::check_oracle(flaws, |flaw| {
            let named =
                |flawed: Flaw, right: &str| if flaw == flawed { "other" } else { right }.to_owned();
            let late = FRESH_MS.saturating_add(1);
            let mut order = WorkFence {
                deployment: named(Flaw::Deployment, "prod"),
                namespace: named(Flaw::Namespace, "default"),
                actor_id: named(Flaw::Actor, "cell-1"),
                operator: if flaw == Flaw::Operator {
                    ""
                } else {
                    "operator-1"
                }
                .to_owned(),
                asked_ms: match flaw {
                    Flaw::Old => NOW.saturating_sub(late),
                    Flaw::Early => NOW.saturating_add(late),
                    Flaw::None
                    | Flaw::Deployment
                    | Flaw::Namespace
                    | Flaw::Actor
                    | Flaw::Operator
                    | Flaw::Changed
                    | Flaw::Key => NOW.saturating_sub(FRESH_MS),
                },
                signature: String::new(),
            };
            let signer = if flaw == Flaw::Key {
                SigningKey::from_bytes(&[8_u8; 32])
            } else {
                key.clone()
            };
            order.signature = STANDARD.encode(signer.sign(&order.message()).to_bytes());
            if flaw == Flaw::Changed {
                order.operator.push('x');
            }
            let taken = order.admitted(&trust, ("default", "cell-1"), NOW);
            ensure!(taken == (flaw == Flaw::None), "{flaw:?}");
            Ok(())
        })
    }
}
