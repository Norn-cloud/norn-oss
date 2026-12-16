#![doc = " Minimal mapping page types retained for host API compatibility."]

use crate::MappingOutcome;

#[doc = " Outcome of attempting to commit a captured mapping page."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageAttempt {
    Consumed,
    Landed(Vec<(String, MappingOutcome)>),
    Refused(Vec<String>),
}

#[doc = " Captured mapping page result."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedPage {
    #[doc = " Captured page rows and whether each was new."]
    pub pages: Vec<(String, bool)>,
    #[doc = " Per-record inbox rows in page order."]
    pub records: Vec<String>,
}
