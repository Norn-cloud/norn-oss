#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Grant {
    Hidden,
    Population,
    Values,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Presentation {
    Omit,
    CountQuarantine,
    Withhold,
    Project,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn authority(occurrence: bool, values: bool) -> Grant {
        if !occurrence { Grant::Hidden } else if values { Grant::Values } else { Grant::Population }
    }

    pub(crate) closed spec fn composed_authority(
        row_population: bool, row_values: bool,
        source_population: bool, source_values: bool,
    ) -> Grant {
        if !row_population || !source_population {
            Grant::Hidden
        } else if row_values && source_values {
            Grant::Values
        } else {
            Grant::Population
        }
    }

    pub(crate) closed spec fn permits(grant: Grant, evidence: bool, held: bool, outcome: Presentation) -> bool {
        match outcome {
            Presentation::Omit => !evidence || grant == Grant::Hidden
                || (grant == Grant::Population && held),
            Presentation::CountQuarantine => evidence && held && grant == Grant::Values,
            Presentation::Withhold => evidence && !held && grant == Grant::Population,
            Presentation::Project => evidence && !held && grant == Grant::Values,
        }
    }

    #[verifier::verify]
    pub(crate) proof fn composition_is_complete(
        row_population: bool, row_values: bool,
        source_population: bool, source_values: bool,
    )
        ensures
            (composed_authority(row_population, row_values, source_population, source_values) == Grant::Hidden)
                <==> (!row_population || !source_population),
            (composed_authority(row_population, row_values, source_population, source_values) == Grant::Values)
                <==> (row_population && row_values && source_population && source_values),
            (composed_authority(row_population, row_values, source_population, source_values) == Grant::Population)
                <==> (row_population && source_population && !(row_values && source_values)),
            composed_authority(row_population, row_values, source_population, source_values)
                == authority(row_population && source_population, row_values && source_values),
    {}

    #[verifier::verify]
    pub(crate) proof fn observable_cases(
        occurrence: bool, values: bool, evidence: bool, held: bool, result: Presentation,
    )
        ensures permits(authority(occurrence, values), evidence, held, result) <==>
            match result {
                Presentation::Omit => !evidence || !occurrence || (!values && held),
                Presentation::CountQuarantine => evidence && occurrence && values && held,
                Presentation::Withhold => evidence && occurrence && !values && !held,
                Presentation::Project => evidence && occurrence && values && !held,
            },
    {}

    #[verifier::verify]
    proof fn hidden_presence_has_one_observation(
        left: Presentation, right: Presentation,
        left_held: bool, right_held: bool,
        left_values: bool, right_values: bool,
        left_evidence: bool, right_evidence: bool,
    )
        requires
            permits(authority(false, left_values), left_evidence, left_held, left),
            permits(authority(false, right_values), right_evidence, right_held, right),
        ensures left == right, left == Presentation::Omit,
    {}

    #[verifier::verify]
    proof fn lost_or_stale_evidence_hides_counts_and_values(
        grant: Grant, held: bool, outcome: Presentation,
    )
        requires permits(grant, false, held, outcome),
        ensures outcome == Presentation::Omit,
    {}

    #[verifier::verify]
    proof fn revocation_removes_projection(
        occurrence: bool, held: bool, evidence: bool, outcome: Presentation,
    )
        requires permits(authority(occurrence, false), evidence, held, outcome),
        ensures outcome != Presentation::Project, outcome != Presentation::CountQuarantine,
    {}

    #[verifier::verify]
    proof fn authorized_rows_are_available(outcome: Presentation)
        requires permits(authority(true, true), true, false, outcome),
        ensures outcome == Presentation::Project,
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == authority(occurrence, values),
))]
pub(crate) const fn grant(occurrence: bool, values: bool) -> Grant {
    if !occurrence {
        Grant::Hidden
    } else if values {
        Grant::Values
    } else {
        Grant::Population
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == composed_authority(row_population, row_values, source_population, source_values),
    r == authority(row_population && source_population, row_values && source_values),
))]
pub(crate) const fn compose(
    row_population: bool,
    row_values: bool,
    source_population: bool,
    source_values: bool,
) -> Grant {
    if !row_population || !source_population {
        Grant::Hidden
    } else if row_values && source_values {
        Grant::Values
    } else {
        Grant::Population
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    permits(access, evidence, held, r),
))]
pub(crate) const fn decide(access: Grant, evidence: bool, held: bool) -> Presentation {
    if !evidence {
        return Presentation::Omit;
    }
    match (access, held) {
        (Grant::Hidden, _) | (Grant::Population, true) => Presentation::Omit,
        (Grant::Population, false) => Presentation::Withhold,
        (Grant::Values, true) => Presentation::CountQuarantine,
        (Grant::Values, false) => Presentation::Project,
    }
}
