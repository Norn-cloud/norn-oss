use serde::Serialize;
use std::fmt::Write;

#[derive(Serialize)]
pub(super) struct JourneyView {
    pub(super) revision: String,
    pub(super) dirty_paths: usize,
    pub(super) identity: Identity,
    pub(super) observer_description: String,
    pub(super) requirement: Requirement,
    pub(super) host: Host,
    pub(super) dispatch: Dispatch,
    pub(super) candidate_units: Vec<CandidateUnit>,
    pub(super) open_domains: Vec<OpenDomain>,
    pub(super) open_handoffs: Vec<String>,
    pub(super) correspondence: &'static str,
}

#[derive(Serialize)]
pub(super) struct Identity {
    pub(super) feature: String,
    pub(super) entry: String,
    pub(super) profile: String,
    pub(super) observer: String,
    pub(super) status: &'static str,
}

#[derive(Serialize)]
pub(super) struct Requirement {
    pub(super) role: String,
    pub(super) when: String,
    pub(super) success: String,
    pub(super) forbidden: String,
}

#[derive(Serialize)]
pub(super) struct Host {
    pub(super) name: String,
    pub(super) target: String,
    pub(super) assumptions: Vec<String>,
}

#[derive(Serialize)]
pub(super) struct Dispatch {
    pub(super) route: Option<String>,
    pub(super) evidence: &'static str,
    pub(super) locations: Vec<String>,
}

#[derive(Serialize)]
pub(super) struct CandidateUnit {
    pub(super) id: String,
    pub(super) evidence: &'static str,
    pub(super) executable_contracts: Vec<String>,
    pub(super) theorem_statements: Vec<String>,
    pub(super) relevance: &'static str,
}

#[derive(Serialize)]
pub(super) struct OpenDomain {
    pub(super) name: String,
    pub(super) gap: String,
}

impl JourneyView {
    pub(super) fn render(&self, json: bool) -> Result<String, String> {
        if json {
            return serde_json::to_string_pretty(self).map_err(|error| error.to_string());
        }
        let mut output = String::new();
        self.render_identity(&mut output)?;
        self.render_dispatch(&mut output)?;
        self.render_status(&mut output)?;
        Ok(output)
    }

    fn render_identity(&self, output: &mut String) -> Result<(), String> {
        writeln!(
            output,
            "Journey {} | {} | {} | {}",
            self.identity.feature,
            self.identity.entry,
            self.identity.profile,
            self.identity.observer
        )
        .map_err(|error| error.to_string())?;
        writeln!(output, "Observer: {}", self.observer_description)
            .map_err(|error| error.to_string())?;
        writeln!(output, "Status: {}", self.identity.status).map_err(|error| error.to_string())?;
        writeln!(
            output,
            "Requirement: {} when {}",
            self.requirement.role, self.requirement.when
        )
        .map_err(|error| error.to_string())?;
        writeln!(output, "Expected: {}", self.requirement.success)
            .map_err(|error| error.to_string())?;
        writeln!(output, "Forbidden: {}", self.requirement.forbidden)
            .map_err(|error| error.to_string())?;
        let assumptions = self.host.assumptions.join(", ");
        writeln!(
            output,
            "Host: {} ({}) with assumptions {}",
            self.host.name, self.host.target, assumptions
        )
        .map_err(|error| error.to_string())
    }

    fn render_dispatch(&self, output: &mut String) -> Result<(), String> {
        let route = self
            .dispatch
            .route
            .as_deref()
            .unwrap_or("not an HTTP route");
        let locations = if self.dispatch.locations.is_empty() {
            "none inventoried".to_owned()
        } else {
            self.dispatch.locations.join(", ")
        };
        writeln!(
            output,
            "Entry evidence: {route} [{}] {locations}",
            self.dispatch.evidence
        )
        .map_err(|error| error.to_string())
    }

    fn render_status(&self, output: &mut String) -> Result<(), String> {
        let mut by_status = std::collections::BTreeMap::<&str, usize>::new();
        let contract_count: usize = self
            .candidate_units
            .iter()
            .map(|unit| unit.executable_contracts.len())
            .sum();
        let theorem_count: usize = self
            .candidate_units
            .iter()
            .map(|unit| unit.theorem_statements.len())
            .sum();
        for unit in &self.candidate_units {
            let count = by_status.entry(unit.evidence).or_default();
            *count = count
                .checked_add(1)
                .ok_or_else(|| "candidate unit count overflow".to_owned())?;
        }
        let statuses = by_status
            .iter()
            .map(|(status, count)| format!("{status} {count}"))
            .collect::<Vec<_>>()
            .join(", ");
        let domains = self
            .open_domains
            .iter()
            .map(|domain| domain.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(
            output,
            "Candidate units {} [{}] with {} executable contracts and {theorem_count} named theorems. Full list in --json",
            self.candidate_units.len(),
            statuses,
            contract_count
        )
        .map_err(|error| error.to_string())?;
        writeln!(output, "Open domains: {domains}").map_err(|error| error.to_string())?;
        writeln!(output, "Open handoffs: {}", self.open_handoffs.join(", "))
            .map_err(|error| error.to_string())?;
        writeln!(
            output,
            "Source: {} with {} modified paths",
            self.revision, self.dirty_paths
        )
        .map_err(|error| error.to_string())?;
        writeln!(
            output,
            "Entry paths show where the interface is declared. Runtime dispatch remains open."
        )
        .map_err(|error| error.to_string())?;
        writeln!(
            output,
            "Unit evidence is not joined to this runtime journey"
        )
        .map_err(|error| error.to_string())?;
        writeln!(output, "Correspondence: {}", self.correspondence)
            .map_err(|error| error.to_string())
    }
}
