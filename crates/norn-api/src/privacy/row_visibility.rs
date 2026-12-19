#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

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

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Disclosure<I, V, M> {
    Quarantined,
    Withheld(I),
    Projected(I, V, M),
}

pub(crate) type Candidate<I, V, M> = (Grant, bool, I, V, Option<M>);

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct RowIdentity {
    pub(crate) object_type: String,
    pub(crate) id: String,
    pub(crate) scope: String,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct RowValues<V> {
    pub(crate) version: u64,
    pub(crate) values: V,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct RowEvidence<M> {
    pub(crate) object_type: String,
    pub(crate) id: String,
    pub(crate) scope: String,
    pub(crate) version: u64,
    pub(crate) held: bool,
    pub(crate) occurrence: bool,
    pub(crate) markings: Option<M>,
}

pub(crate) type PendingRow<V> = (bool, RowIdentity, RowValues<V>);
pub(crate) type BoundRow<V, M> = Candidate<RowIdentity, RowValues<V>, M>;
pub(crate) type PublicRow<V, M> = Disclosure<RowIdentity, RowValues<V>, M>;

#[cfg(test)]
mod tests;

#[cfg(verus_keep_ghost)]
verus! {

    pub(crate) closed spec fn matching_row<V, M>(row: PendingRow<V>, facts: RowEvidence<M>) -> bool {
        row.2.version > 0 && row.2.version == facts.version
            && row.1.object_type@ == facts.object_type@
            && row.1.id@ == facts.id@
            && row.1.scope@ == facts.scope@
    }

    pub(crate) closed spec fn bound_row<V, M>(row: PendingRow<V>, facts: RowEvidence<M>) -> BoundRow<V, M> {
        (authority(facts.occurrence, row.0), facts.held, row.1, row.2, facts.markings)
    }

    pub(crate) closed spec fn aligned<V, M>(rows: Seq<PendingRow<V>>, evidence: Seq<RowEvidence<M>>) -> bool {
        rows.len() == evidence.len()
            && forall |i: int| 0 <= i < rows.len() ==> #[trigger] matching_row(rows[i], evidence[i])
    }

    pub(crate) closed spec fn joined<V, M>(
        rows: Seq<PendingRow<V>>, evidence: Seq<RowEvidence<M>>,
    ) -> Seq<BoundRow<V, M>> {
        Seq::new(rows.len(), |i: int| bound_row(rows[i], evidence[i]))
    }

    #[verifier::verify]
    proof fn split_last_pair<V, M>(rows: Seq<PendingRow<V>>, evidence: Seq<RowEvidence<M>>)
        requires rows.len() == evidence.len(), rows.len() > 0,
        ensures
            aligned(rows, evidence) == (aligned(rows.drop_last(), evidence.drop_last())
                && matching_row(rows.last(), evidence.last())),
            joined(rows, evidence) == joined(rows.drop_last(), evidence.drop_last())
                + seq![bound_row(rows.last(), evidence.last())],
    {
        let n = rows.len() - 1;
        assert(rows.last() == rows[n]);
        assert(evidence.last() == evidence[n]);
        if aligned(rows, evidence) {
            assert(matching_row(rows[n], evidence[n]));
            assert forall |i: int| 0 <= i < rows.drop_last().len()
                implies #[trigger] matching_row(rows.drop_last()[i], evidence.drop_last()[i]) by {
                assert(matching_row(rows[i], evidence[i]));
            }
            assert(aligned(rows.drop_last(), evidence.drop_last()));
        } else if aligned(rows.drop_last(), evidence.drop_last()) && matching_row(rows.last(), evidence.last()) {
            assert forall |i: int| 0 <= i < rows.len()
                implies #[trigger] matching_row(rows[i], evidence[i]) by {
                if i < n {
                    assert(matching_row(rows.drop_last()[i], evidence.drop_last()[i]));
                } else {
                    assert(i == n);
                }
            }
            assert(aligned(rows, evidence));
        }
        let prefix = joined(rows.drop_last(), evidence.drop_last());
        let last = bound_row(rows.last(), evidence.last());
        assert(joined(rows, evidence) =~= prefix + seq![last]) by {
            assert forall |i: int| 0 <= i < rows.len()
                implies #[trigger] joined(rows, evidence)[i] == (prefix + seq![last])[i] by {
                if i < n {
                    assert(prefix[i] == bound_row(rows[i], evidence[i]));
                } else {
                    assert(i == n);
                }
            }
        }
    }

    pub(crate) closed spec fn released<I, V, M>(
        access: Grant, held: bool, identity: I, value: V, markings: Option<M>,
    ) -> Option<Disclosure<I, V, M>> {
        match markings {
            None => None,
            Some(m) => match access {
                Grant::Hidden => None,
                Grant::Population => if held { None } else { Some(Disclosure::Withheld(identity)) },
                Grant::Values => if held { Some(Disclosure::Quarantined) } else {
                    Some(Disclosure::Projected(identity, value, m))
                },
            },
        }
    }

    #[verifier::verify]
    pub(crate) proof fn release_cases<I, V, M>(
        occurrence: bool, values: bool, evidence: bool, held: bool,
        identity: I, value: V, markings: M,
    )
        ensures released(authority(occurrence, values), held, identity, value,
                if evidence { Some(markings) } else { None }) ==
            if !occurrence || !evidence || (!values && held) {
                None
            } else if held {
                Some(Disclosure::Quarantined)
            } else if !values {
                Some(Disclosure::Withheld(identity))
            } else {
                Some(Disclosure::Projected(identity, value, markings))
            },
    {}

    spec fn absent<I, V, M>(row: Candidate<I, V, M>) -> bool {
        row.4.is_none() || row.0 == Grant::Hidden || (row.1 && row.0 != Grant::Values)
    }

    spec fn same_disclosure<I, V, M>(left: Candidate<I, V, M>, right: Candidate<I, V, M>) -> bool {
        if left.1 || right.1 {
            left.1 == right.1
        } else {
            left.0 == right.0 && left.2 == right.2
                && (left.0 == Grant::Values ==> left.3 == right.3 && left.4 == right.4)
        }
    }

    spec fn same_public_history<I, V, M>(
        left: Seq<Candidate<I, V, M>>, right: Seq<Candidate<I, V, M>>,
    ) -> bool
        decreases left.len() + right.len(),
    {
        if left.len() > 0 && absent(left[0]) {
            same_public_history(left.drop_first(), right)
        } else if right.len() > 0 && absent(right[0]) {
            same_public_history(left, right.drop_first())
        } else if left.len() == 0 || right.len() == 0 {
            left.len() == right.len()
        } else {
            same_disclosure(left[0], right[0])
                && same_public_history(left.drop_first(), right.drop_first())
        }
    }

    spec fn payload<I, V, M>(row: Candidate<I, V, M>) -> Option<Disclosure<I, V, M>> {
        released(row.0, row.1, row.2, row.3, row.4)
    }

    pub(crate) closed spec fn public_rows<I, V, M>(rows: Seq<Candidate<I, V, M>>) -> Seq<Disclosure<I, V, M>>
        decreases rows.len(),
    {
        if rows.len() == 0 {
            Seq::empty()
        } else {
            let tail = public_rows(rows.drop_first());
            match payload(rows[0]) {
                None => tail,
                Some(row) => seq![row] + tail,
            }
        }
    }

    #[verifier::verify]
    proof fn public_head<I, V, M>(rows: Seq<Candidate<I, V, M>>)
        requires rows.len() > 0,
        ensures
            absent(rows[0]) ==> public_rows(rows) == public_rows(rows.drop_first()),
            !absent(rows[0]) ==> payload(rows[0]).is_some()
                && public_rows(rows).len() > 0
                && public_rows(rows)[0] == payload(rows[0]).unwrap()
                && public_rows(rows).drop_first() == public_rows(rows.drop_first())
                && public_rows(rows) == seq![payload(rows[0]).unwrap()] + public_rows(rows.drop_first()),
    {
        let row = rows[0];
        let tail = public_rows(rows.drop_first());
        assert(payload(row).is_none() == absent(row));
        if let Some(head) = payload(row) {
            assert(public_rows(rows) == seq![head] + tail);
            assert(public_rows(rows).drop_first() =~= tail);
        }
    }

    #[verifier::verify]
    proof fn same_visible_payload<I, V, M>(left: Candidate<I, V, M>, right: Candidate<I, V, M>)
        requires !absent(left), !absent(right),
        ensures (payload(left) == payload(right)) <==> same_disclosure(left, right),
    {}

    #[verifier::verify]
    proof fn public_rows_are_exactly_the_permitted_history<I, V, M>(
        left: Seq<Candidate<I, V, M>>, right: Seq<Candidate<I, V, M>>,
    )
        ensures (public_rows(left) == public_rows(right)) <==> same_public_history(left, right),
        decreases left.len() + right.len(),
    {
        if left.len() > 0 { public_head(left); }
        if right.len() > 0 { public_head(right); }
        if left.len() > 0 && absent(left[0]) {
            public_rows_are_exactly_the_permitted_history(left.drop_first(), right);
        } else if right.len() > 0 && absent(right[0]) {
            public_rows_are_exactly_the_permitted_history(left, right.drop_first());
        } else if left.len() > 0 && right.len() > 0 {
            same_visible_payload(left[0], right[0]);
            public_rows_are_exactly_the_permitted_history(left.drop_first(), right.drop_first());
            if public_rows(left) == public_rows(right) {
                assert(payload(left[0]).unwrap() == payload(right[0]).unwrap());
                assert(public_rows(left.drop_first()) == public_rows(right.drop_first()));
            }
            if same_public_history(left, right) {
                assert(same_disclosure(left[0], right[0]));
                assert(payload(left[0]) == payload(right[0]));
                assert(same_public_history(left.drop_first(), right.drop_first()));
                assert(public_rows(left.drop_first()) == public_rows(right.drop_first()));
                assert(public_rows(left) == public_rows(right));
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    (result is Some) == matching_row((values, identity, payload), evidence),
    result matches Some(row) ==> row == bound_row((values, identity, payload), evidence),
))]
pub(crate) fn bind_row<V, M>(
    values: bool,
    identity: RowIdentity,
    payload: RowValues<V>,
    evidence: RowEvidence<M>,
) -> Option<BoundRow<V, M>> {
    if payload.version > 0
        && payload.version == evidence.version
        && identity.object_type == evidence.object_type
        && identity.id == evidence.id
        && identity.scope == evidence.scope
    {
        Some((
            grant(evidence.occurrence, values),
            evidence.held,
            identity,
            payload,
            evidence.markings,
        ))
    } else {
        None
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    (result is Some) == aligned(rows@, evidence@),
    result matches Some(output) ==> output@ == public_rows(joined(rows@, evidence@)),
))]
pub(crate) fn disclose_matching_rows<V, M>(
    rows: Vec<PendingRow<V>>,
    evidence: Vec<RowEvidence<M>>,
) -> Option<Vec<PublicRow<V, M>>> {
    if rows.len() != evidence.len() {
        return None;
    }
    let mut remaining = rows;
    let mut remaining_facts = evidence;
    let mut prepared: Vec<BoundRow<V, M>> = Vec::with_capacity(remaining.len());
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            remaining@.len() == remaining_facts@.len(),
            aligned(rows@, evidence@) == aligned(remaining@, remaining_facts@),
            joined(rows@, evidence@) == joined(remaining@, remaining_facts@) + prepared@.reverse(),
        decreases remaining.len(),
    ))]
    while !remaining.is_empty() {
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost previous = remaining@;
            let ghost prior_evidence = remaining_facts@;
            let ghost suffix = prepared@;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            split_last_pair(previous, prior_evidence);
        }
        let (values, identity, payload) = remaining.pop()?;
        let item = remaining_facts.pop()?;
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(remaining@ =~= previous.drop_last());
            assert(remaining_facts@ =~= prior_evidence.drop_last());
            assert(previous.last() == (values, identity, payload));
            assert(prior_evidence.last() == item);
        }
        let Some(row) = bind_row(values, identity, payload, item) else {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(!matching_row(previous.last(), prior_evidence.last()));
                assert(!aligned(previous, prior_evidence));
                assert(!aligned(rows@, evidence@));
            }
            return None;
        };
        prepared.push(row);
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(row == bound_row(previous.last(), prior_evidence.last()));
            assert(prepared@.reverse() =~= seq![row] + suffix.reverse());
            assert(joined(previous, prior_evidence) == joined(remaining@, remaining_facts@) + seq![row]);
            assert(joined(previous, prior_evidence) + suffix.reverse()
                =~= joined(remaining@, remaining_facts@) + prepared@.reverse());
        }
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(aligned(remaining@, remaining_facts@));
        assert(joined(remaining@, remaining_facts@).len() == 0);
        assert(prepared@.reverse() =~= joined(rows@, evidence@));
    }
    Some(disclose_reversed_rows(prepared))
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures result@ == public_rows(rows@.reverse())))]
pub(crate) fn disclose_reversed_rows<I, V, M>(
    mut rows: Vec<Candidate<I, V, M>>,
) -> Vec<Disclosure<I, V, M>> {
    #[cfg(verus_keep_ghost)]
    proof_decl! {
        let ghost original = rows@;
    }
    let mut result = Vec::with_capacity(rows.len());
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            result@ + public_rows(rows@.reverse()) == public_rows(original.reverse()),
        decreases rows.len(),
    ))]
    while !rows.is_empty() {
        #[cfg(verus_keep_ghost)]
        proof_decl! {
            let ghost old_remaining = rows@;
            let ghost old_result = result@;
        }
        let Some((access, held, identity, value, markings)) = rows.pop() else {
            return result;
        };
        let disclosure = disclose(access, held, identity, value, markings);
        if let Some(row) = disclosure {
            result.push(row);
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            let candidate = old_remaining.reverse()[0];
            assert(candidate == (access, held, identity, value, markings));
            assert(old_remaining.reverse().drop_first() =~= rows@.reverse());
            public_head(old_remaining.reverse());
            if payload(candidate).is_some() {
                assert(public_rows(old_remaining.reverse())
                    == seq![payload(candidate).unwrap()] + public_rows(rows@.reverse()));
                assert(result@ =~= old_result + seq![payload(candidate).unwrap()]);
            } else {
                assert(public_rows(old_remaining.reverse()) == public_rows(rows@.reverse()));
                assert(result@ =~= old_result);
            }
            assert(old_result + public_rows(old_remaining.reverse()) == public_rows(original.reverse()));
            assert(result@ + public_rows(rows@.reverse()) =~= old_result + public_rows(old_remaining.reverse()));
        }
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(public_rows(rows@.reverse()).len() == 0);
        assert(result@ =~= public_rows(original.reverse()));
    }
    result
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == released(access, held, identity, value, markings),
))]
pub(crate) fn disclose<I, V, M>(
    access: Grant,
    held: bool,
    identity: I,
    value: V,
    markings: Option<M>,
) -> Option<Disclosure<I, V, M>> {
    match (decide(access, markings.is_some(), held), markings) {
        (Presentation::CountQuarantine, _) => Some(Disclosure::Quarantined),
        (Presentation::Withhold, _) => Some(Disclosure::Withheld(identity)),
        (Presentation::Project, Some(m)) => Some(Disclosure::Projected(identity, value, m)),
        _ => None,
    }
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn authority(occurrence: bool, values: bool) -> Grant {
        if !occurrence { Grant::Hidden } else if values { Grant::Values } else { Grant::Population }
    }

    pub(crate) closed spec fn composed_authority(row: Grant, source: Grant) -> Grant {
        if row == Grant::Hidden || source == Grant::Hidden {
            Grant::Hidden
        } else if row == Grant::Values && source == Grant::Values {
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
            (composed_authority(authority(row_population, row_values), authority(source_population, source_values)) == Grant::Hidden)
                <==> (!row_population || !source_population),
            (composed_authority(authority(row_population, row_values), authority(source_population, source_values)) == Grant::Values)
                <==> (row_population && row_values && source_population && source_values),
            (composed_authority(authority(row_population, row_values), authority(source_population, source_values)) == Grant::Population)
                <==> (row_population && source_population && !(row_values && source_values)),
            composed_authority(authority(row_population, row_values), authority(source_population, source_values))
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
    r == composed_authority(row, source),
))]
pub(crate) const fn compose(row: Grant, source: Grant) -> Grant {
    if matches!(row, Grant::Hidden) || matches!(source, Grant::Hidden) {
        Grant::Hidden
    } else if matches!(row, Grant::Values) && matches!(source, Grant::Values) {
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
