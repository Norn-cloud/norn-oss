//! File and web extraction with source provenance.

pub mod email;
pub mod html;
pub mod office;
pub mod pdf;
pub mod schema;
pub mod table;
pub mod text;

use serde::{Deserialize, Serialize};

use crate::EvidenceProvenance;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Attachment {
    pub name: String,
    pub media_type: String,
    pub evidence: EvidenceProvenance,
}
