#![doc = " Pure frame-preservation decision core for induction obligations."]
#![doc = ""]
#![doc = " Standalone Verus-verified core with zero external crate imports. Models"]
#![doc = " writer target matching across subtype/interface inheritance (`is_subtype_or_equal`)"]
#![doc = " and open/unresolved write-all writers (`WriteTargetKind`), proving that"]
#![doc = " whenever [`frame_preservation_holds`] returns `true`, no open writer exists"]
#![doc = " and no writer matching the law's subject (or any subtype/interface"]
#![doc = " implementation) can modify any field in `law_reads_mask`."]
#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[doc = " Inheritance/interface relation between a writer target type and a law subject."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum TypeRelation {
    #[doc = " Identical object type or interface name."]
    Same,
    #[doc = " Subtype/supertype `is_a` lineage overlap."]
    Lineage,
    #[doc = " Shared interface implementation overlap."]
    Interface,
    #[doc = " Resolved types with no overlap."]
    Disjoint,
}

#[doc = " Summary of whether any open or matching writer exists for one law."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum WriterCoverage {
    #[doc = " No writer in the inventory matches the law's subject or is open."]
    NoneMatching,
    #[doc = " At least one closed writer matches the law's subject and none are open."]
    ClosedMatching,
    #[doc = " At least one open/unresolved or whole-object matching writer exists."]
    HasOpenWriter,
}

#[doc = " Classification of the object types and fields a writer may touch relative"]
#[doc = " to one law's subject type."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum WriteTargetKind {
    #[doc = " Closed writer targeting a resolved type with a known 64-bit field mask."]
    ClosedExact {
        #[doc = " Whether the writer's target overlaps the law's subject via equality,"]
        #[doc = " subtype lineage, or interface implementation."]
        is_subtype_or_equal: bool,
        #[doc = " Bitmask of fields modified on existing instances by this writer."]
        writes_mask: u64,
    },
    #[doc = " Closed writer targeting a resolved type whose effect may touch any field."]
    ClosedWholeObject {
        #[doc = " Whether the writer's target overlaps the law's subject via equality,"]
        #[doc = " subtype lineage, or interface implementation."]
        is_subtype_or_equal: bool,
    },
    #[doc = " Undecodable, unresolved, or opaque writer that may modify any field of"]
    #[doc = " any object type."]
    OpenWriteAll,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn subtype_or_equal_spec(relation: TypeRelation) -> bool {
        match relation {
            TypeRelation::Same | TypeRelation::Lineage | TypeRelation::Interface => true,
            TypeRelation::Disjoint => false,
        }
    }

    spec fn coverage_has_open(coverage: WriterCoverage) -> bool {
        match coverage {
            WriterCoverage::HasOpenWriter => true,
            WriterCoverage::NoneMatching | WriterCoverage::ClosedMatching => false,
        }
    }

    spec fn coverage_has_matching(coverage: WriterCoverage) -> bool {
        match coverage {
            WriterCoverage::NoneMatching => false,
            WriterCoverage::ClosedMatching | WriterCoverage::HasOpenWriter => true,
        }
    }

    spec fn writer_matches_subject_spec(target: WriteTargetKind) -> bool {
        match target {
            WriteTargetKind::ClosedExact { is_subtype_or_equal, .. } => is_subtype_or_equal,
            WriteTargetKind::ClosedWholeObject { is_subtype_or_equal } => is_subtype_or_equal,
            WriteTargetKind::OpenWriteAll => true,
        }
    }

    spec fn writer_is_open_spec(target: WriteTargetKind) -> bool {
        match target {
            WriteTargetKind::ClosedExact { .. } => false,
            WriteTargetKind::ClosedWholeObject { is_subtype_or_equal } => is_subtype_or_equal,
            WriteTargetKind::OpenWriteAll => true,
        }
    }

    spec fn writer_effective_mask_spec(target: WriteTargetKind) -> u64 {
        match target {
            WriteTargetKind::ClosedExact { is_subtype_or_equal: true, writes_mask } => writes_mask,
            WriteTargetKind::ClosedExact { is_subtype_or_equal: false, .. } => 0u64,
            WriteTargetKind::ClosedWholeObject { is_subtype_or_equal: false } => 0u64,
            WriteTargetKind::ClosedWholeObject { is_subtype_or_equal: true } => u64::MAX,
            WriteTargetKind::OpenWriteAll => u64::MAX,
        }
    }

    spec fn mask_contains_field(mask: u64, field_bit: u64) -> bool {
        field_bit < 64u64 && ((mask & (1u64 << field_bit)) != 0u64)
    }

    spec fn frame_preservation_spec(
        law_reads_mask: u64,
        writer_writes_mask: u64,
        has_open_writer: bool,
        has_matching_writer: bool,
    ) -> bool {
        !has_open_writer
            && (!has_matching_writer || ((law_reads_mask & writer_writes_mask) == 0u64))
    }

    #[verifier::verify]
    proof fn subtype_or_equal_reflexive()
        ensures
            subtype_or_equal_spec(TypeRelation::Same),
    {}

    #[verifier::verify]
    proof fn union_mask_subsumes_parts(a: u64, b: u64)
        ensures
            (a | (a | b)) == (a | b),
            (b | (a | b)) == (a | b),
    {
        assert((a | (a | b)) == (a | b) && (b | (a | b)) == (a | b)) by (bit_vector);
    }

    #[verifier::verify]
    proof fn open_writer_blocks_frame(
        law_reads_mask: u64,
        writer_writes_mask: u64,
        has_matching_writer: bool,
    )
        ensures
            !frame_preservation_spec(law_reads_mask, writer_writes_mask, true, has_matching_writer),
    {}

    #[verifier::verify]
    proof fn frame_disjointness_sound(
        law_reads_mask: u64,
        writer_writes_mask: u64,
        has_open_writer: bool,
        has_matching_writer: bool,
        target: WriteTargetKind,
        field_bit: u64,
    )
        requires
            frame_preservation_spec(
                law_reads_mask,
                writer_writes_mask,
                has_open_writer,
                has_matching_writer,
            ),
            writer_is_open_spec(target) ==> has_open_writer,
            writer_matches_subject_spec(target) ==> has_matching_writer,
            writer_matches_subject_spec(target)
                ==> (writer_effective_mask_spec(target) | writer_writes_mask) == writer_writes_mask,
            field_bit < 64u64,
            mask_contains_field(law_reads_mask, field_bit),
        ensures
            !has_open_writer,
            !writer_is_open_spec(target),
            !(writer_matches_subject_spec(target)
                && mask_contains_field(writer_effective_mask_spec(target), field_bit)),
    {
        if writer_matches_subject_spec(target) {
            let w = writer_effective_mask_spec(target);
            assert(
                ((law_reads_mask & writer_writes_mask) == 0u64
                    && (w | writer_writes_mask) == writer_writes_mask
                    && field_bit < 64u64
                    && ((law_reads_mask & (1u64 << field_bit)) != 0u64))
                    ==> ((w & (1u64 << field_bit)) == 0u64)
            ) by (bit_vector);
        }
    }
}

#[doc = " Whether `relation` denotes equality, subtype lineage, or interface overlap."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("subtype_or_equal")]
    r == subtype_or_equal_spec(relation),
))]
pub(crate) const fn is_subtype_or_equal(relation: TypeRelation) -> bool {
    match relation {
        TypeRelation::Same | TypeRelation::Lineage | TypeRelation::Interface => true,
        TypeRelation::Disjoint => false,
    }
}

#[doc = " Whether `target` can affect instances of the law's subject type."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("writer_matches_subject")]
    r == writer_matches_subject_spec(target),
))]
pub(crate) const fn writer_matches_subject(target: WriteTargetKind) -> bool {
    match target {
        WriteTargetKind::ClosedExact {
            is_subtype_or_equal,
            ..
        }
        | WriteTargetKind::ClosedWholeObject {
            is_subtype_or_equal,
        } => is_subtype_or_equal,
        WriteTargetKind::OpenWriteAll => true,
    }
}

#[doc = " Whether `target` acts as an open/unresolved writer for the law's subject."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("writer_is_open")]
    r == writer_is_open_spec(target),
))]
pub(crate) const fn writer_is_open(target: WriteTargetKind) -> bool {
    match target {
        WriteTargetKind::ClosedExact { .. } => false,
        WriteTargetKind::ClosedWholeObject {
            is_subtype_or_equal,
        } => is_subtype_or_equal,
        WriteTargetKind::OpenWriteAll => true,
    }
}

#[doc = " Effective bitmask of fields modified by `target` on instances of the law's"]
#[doc = " subject type."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("writer_effective_mask")]
    r == writer_effective_mask_spec(target),
))]
pub(crate) const fn writer_effective_mask(target: WriteTargetKind) -> u64 {
    match target {
        WriteTargetKind::ClosedExact {
            is_subtype_or_equal: true,
            writes_mask,
        } => writes_mask,
        WriteTargetKind::ClosedExact {
            is_subtype_or_equal: false,
            ..
        }
        | WriteTargetKind::ClosedWholeObject {
            is_subtype_or_equal: false,
        } => 0_u64,
        WriteTargetKind::ClosedWholeObject {
            is_subtype_or_equal: true,
        }
        | WriteTargetKind::OpenWriteAll => u64::MAX,
    }
}

#[doc = " Decide whether frame preservation holds for a law with read mask"]
#[doc = " `law_reads_mask` against the accumulated writer coverage and write mask."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("frame_preservation")]
    r == frame_preservation_spec(
        law_reads_mask,
        writer_writes_mask,
        coverage_has_open(coverage),
        coverage_has_matching(coverage),
    ),
))]
pub(crate) const fn frame_preservation_holds(
    law_reads_mask: u64,
    writer_writes_mask: u64,
    coverage: WriterCoverage,
) -> bool {
    match coverage {
        WriterCoverage::HasOpenWriter => false,
        WriterCoverage::NoneMatching => true,
        WriterCoverage::ClosedMatching => (law_reads_mask & writer_writes_mask) == 0_u64,
    }
}
