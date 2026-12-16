#![doc = " Minimal mapping outcome types retained for host API compatibility."]

macro_rules! outcome_types { ($($item:item)*) => {$($item)*}; }

outcome_types! {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum MappingOutcome { Landed, AlreadyLanded, Quarantined(Vec<QuarantineReason>) }
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    pub struct QuarantineFieldMismatch { pub field: Option<String>, pub value: Option<String>, pub expected: Option<String> }
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    pub struct QuarantineReason {
        pub code: String, pub map: Option<String>, pub field_mismatch: Option<QuarantineFieldMismatch>,
        pub reason: String, pub detail: Option<String>,
    }
}
