use crate::MappingOutcome;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageAttempt {
    Consumed,
    Landed(Vec<(String, MappingOutcome)>),
    Refused(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedPage {
    pub pages: Vec<(String, bool)>,
    pub records: Vec<String>,
}
