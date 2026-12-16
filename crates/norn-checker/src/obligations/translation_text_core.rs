#![doc = " Text-format checks for translation lowering."]
#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[doc = " Text domains supported by both translation lowering and runtime validation."]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum TextDomain {
    Plain,
    Uuid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum TextFormatTag {
    Uuid,
    Email,
    Uri,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn domain_contains(domain: TextDomain, is_uuid: bool) -> bool {
        match domain {
            TextDomain::Plain => true,
            TextDomain::Uuid => is_uuid,
        }
    }

    spec fn domain_subset(source: TextDomain, target: TextDomain) -> bool {
        forall |is_uuid: bool| domain_contains(source, is_uuid) ==> domain_contains(target, is_uuid)
    }

    proof fn text_format_subset_reflexive(domain: TextDomain)
        ensures domain_subset(domain, domain),
    {}

    proof fn text_format_subset_transitive(a: TextDomain, b: TextDomain, c: TextDomain)
        requires domain_subset(a, b), domain_subset(b, c),
        ensures domain_subset(a, c),
    {
        assert forall |is_uuid: bool| domain_contains(a, is_uuid) implies domain_contains(c, is_uuid) by {
            assert(domain_contains(b, is_uuid));
        }
    }

    proof fn text_format_subset_antisymmetric(a: TextDomain, b: TextDomain)
        requires domain_subset(a, b), domain_subset(b, a),
        ensures a == b,
    {
        assert(domain_contains(a, false) == domain_contains(b, false));
    }

    proof fn plain_never_subset_of_uuid()
        ensures !domain_subset(TextDomain::Plain, TextDomain::Uuid),
    {
        assert(domain_contains(TextDomain::Plain, false));
        assert(!domain_contains(TextDomain::Uuid, false));
    }
}

#[doc = " Whether every string in the source domain is valid in the target domain."]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("domain_subset")]
    r <==> (forall |is_uuid: bool| domain_contains(source, is_uuid) ==> domain_contains(target, is_uuid)),
))]
pub(crate) const fn text_format_subset(source: TextDomain, target: TextDomain) -> bool {
    match (source, target) {
        (TextDomain::Plain, TextDomain::Uuid) => {
            #[cfg(verus_keep_ghost)]
            proof! { plain_never_subset_of_uuid(); }
            false
        }
        (TextDomain::Plain, TextDomain::Plain)
        | (TextDomain::Uuid, TextDomain::Plain | TextDomain::Uuid) => true,
    }
}

#[doc = " Select the domain represented by the translation model, if one exists."]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("modeled_text_domain")]
    r == match format {
        None => Some(TextDomain::Plain),
        Some(TextFormatTag::Uuid) => Some(TextDomain::Uuid),
        Some(TextFormatTag::Email | TextFormatTag::Uri) => None,
    },
))]
pub(crate) const fn modeled_text_domain(format: Option<TextFormatTag>) -> Option<TextDomain> {
    match format {
        None => Some(TextDomain::Plain),
        Some(TextFormatTag::Uuid) => Some(TextDomain::Uuid),
        Some(TextFormatTag::Email | TextFormatTag::Uri) => None,
    }
}
