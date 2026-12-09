use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value as Json;

use crate::ir::Setting;
use crate::value::Ty;
use crate::{Fault, Result, array, decode, string};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Object {
    pub name: String,
    pub properties: BTreeMap<String, Property>,
    #[serde(default)]
    pub markings: Vec<String>,
    #[serde(default)]
    pub unique: Vec<Vec<String>>,
    #[serde(default)]
    pub links: BTreeMap<String, Link>,
    #[serde(default)]
    pub invariants: Vec<Json>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Property {
    #[serde(rename = "type")]
    pub ty: Ty,
    #[serde(default)]
    pub markings: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Link {
    pub target: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Interval {
    pub object_type: String,
    #[serde(default)]
    pub partition_by: Vec<String>,
    pub start: String,
    pub end: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Ledger {
    pub id: String,
    pub object_type: String,
    pub property: String,
    pub unit: Option<String>,
    pub negative: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Catalog {
    pub objects: BTreeMap<String, Object>,
    pub actions: BTreeMap<String, Json>,
    pub views: BTreeMap<String, Json>,
    pub access: BTreeMap<String, Json>,
    pub ledgers: BTreeMap<String, Ledger>,
    pub intervals: Vec<Interval>,
    pub settings: Vec<Setting>,
    pub laws: BTreeMap<String, Vec<Json>>,
    pub markings: BTreeMap<String, Json>,
}

fn insert<T>(map: &mut BTreeMap<String, T>, id: String, value: T) -> Result<()> {
    if map.insert(id, value).is_some() {
        return Err(Fault::Code("duplicate-definition"));
    }
    Ok(())
}

impl Catalog {
    pub fn load(pack: &Json) -> Result<Self> {
        let mut catalog = Self::default();
        if let Some(defs) = pack.get("definitions") {
            for def in array(defs)? {
                catalog.add(string(&def["kind"])?, &def["payload"])?;
            }
        } else {
            for envelope in array(pack)? {
                catalog.envelope(&envelope["payload"])?;
            }
        }
        Ok(catalog)
    }

    fn envelope(&mut self, payload: &Json) -> Result<()> {
        for marking in crate::items(payload, "markings")? {
            insert(
                &mut self.markings,
                string(&marking["id"])?.into(),
                marking.clone(),
            )?;
        }
        let Some(ext) = payload.pointer("/extensions/norn.v2~11.0.0") else {
            return Ok(());
        };
        if let Some(key) = payload.get("settingKey") {
            let mut s = payload.clone();
            s["key"] = key.clone();
            s["type"] = ext["type"].clone();
            self.add("setting", &s)?;
        }
        for kind in ["object", "action", "access"] {
            if let Some(v) = ext.get(kind) {
                self.add(kind, v)?;
            }
        }
        for (field, kind) in [
            ("ledgers", "ledger"),
            ("noOverlap", "no-overlap"),
            ("views", "view"),
            ("laws", "law"),
        ] {
            for v in crate::items(ext, field)? {
                self.add(kind, v)?;
            }
        }
        Ok(())
    }

    fn add(&mut self, kind: &str, data: &Json) -> Result<()> {
        match kind {
            "object" => {
                let v: Object = decode(data)?;
                insert(&mut self.objects, v.name.clone(), v)
            }
            "action" => {
                let contract = &data["contract"];
                if contract["actionVersion"] != "2" {
                    return Err(Fault::Code("action-version"));
                }
                insert(
                    &mut self.actions,
                    string(&contract["actionId"])?.into(),
                    data.clone(),
                )
            }
            "ledger" => {
                let v: Ledger = decode(data)?;
                insert(&mut self.ledgers, v.id.clone(), v)
            }
            "law" => {
                let kind = string(&data["slice"][0]["objectType"])?;
                self.laws.entry(kind.into()).or_default().push(data.clone());
                Ok(())
            }
            "access" => insert(
                &mut self.access,
                string(&data["policyId"])?.into(),
                data.clone(),
            ),
            "view" => insert(
                &mut self.views,
                string(&data["viewId"])?.into(),
                data.clone(),
            ),
            "no-overlap" => {
                self.intervals.push(decode(data)?);
                Ok(())
            }
            "setting" => {
                self.settings.push(decode(data)?);
                Ok(())
            }
            "domain" | "refusal" | "rule" => Ok(()),
            _ => Err(Fault::Code("definition-kind")),
        }
    }

    pub fn object(&self, name: &str) -> Result<&Object> {
        self.objects.get(name).ok_or(Fault::Code("unknown-type"))
    }
}
