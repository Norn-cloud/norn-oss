#![doc = " A `store` body, current or from a cell replaying a pre-law store."]

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::value::RawValue;

use super::{
    LandRequest, LandResponse, LandedFile, LoadRequest, LoadResponse, RESIDUE_PAGE_ROWS,
    StoreRequest, StoredObject, ValidRange,
};

#[derive(Deserialize)]
#[serde(try_from = "Box<RawValue>")]
pub struct StoreBody {
    request: StoreRequest,
    legacy: bool,
}

impl StoreBody {
    #[must_use]
    pub const fn request(&self) -> &StoreRequest {
        &self.request
    }
    #[must_use]
    pub const fn is_legacy(&self) -> bool {
        self.legacy
    }
}

impl TryFrom<Box<RawValue>> for StoreBody {
    type Error = serde_json::Error;
    fn try_from(body: Box<RawValue>) -> Result<Self, Self::Error> {
        match serde_json::from_str(body.get()) {
            Ok(request) => Ok(Self {
                request,
                legacy: false,
            }),
            Err(error) => legacy_store_request(&body)
                .map(|request| Self {
                    request,
                    legacy: true,
                })
                .map_err(|_old| error),
        }
    }
}

macro_rules! legacy_dto {
    ($( $(#[serde($($s:meta),+)])? struct $n:ident { $( $(#[$fm:meta])* $f:ident : $t:ty ),* $(,)? } )*) => {$(
        #[derive(Deserialize)]
        $(#[serde($($s),+)])?
        struct $n { $( $(#[$fm])* $f: $t ),* }
    )*};
}

legacy_dto! {
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct LegacyLanding { load: LoadRequest, pins: crate::dataset_manifest::ManifestPins, #[serde(default)] landing: String, #[serde(default)] attempt: String }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct LegacyLandingAnswer { landing: String, attempt: String, load: LoadResponse, data: LandedFile, held: LandedFile, valid_time: Vec<ValidRange>, stored: Option<String> }
    #[serde(deny_unknown_fields)]
    struct LegacyStore { land: LegacyLanding, landed: LegacyLandingAnswer, data: StoredObject, held: StoredObject }
}

impl From<LegacyLandingAnswer> for LandResponse {
    fn from(old: LegacyLandingAnswer) -> Self {
        Self {
            landing: old.landing,
            attempt: old.attempt,
            load: old.load,
            data: Some(old.data),
            held: Some(old.held),
            valid_time: old.valid_time,
            stored: old.stored,
            findings: BTreeMap::new(),
            held_by_rules: 0,
            residue_total: 0,
            residue: Vec::new(),
        }
    }
}

#[doc = " Decode a legacy landing answer payload into a [`LandResponse`]."]
pub fn legacy_land_response(raw: &RawValue) -> serde_json::Result<LandResponse> {
    serde_json::from_str::<LegacyLandingAnswer>(raw.get()).map(Into::into)
}

#[doc = " Decode a legacy store request payload into a [`StoreRequest`]."]
pub fn legacy_store_request(raw: &RawValue) -> serde_json::Result<StoreRequest> {
    let old: LegacyStore = serde_json::from_str(raw.get())?;
    Ok(StoreRequest {
        land: LandRequest {
            load: old.land.load,
            pins: old.land.pins,
            landing: old.land.landing,
            attempt: old.land.attempt,
            checks: Vec::new(),
            residue_page: RESIDUE_PAGE_ROWS,
        },
        landed: old.landed.into(),
        data: old.data,
        held: old.held,
    })
}
