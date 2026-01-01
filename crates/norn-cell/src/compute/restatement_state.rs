//! OUTPUT-ATOMIC: finite selection kernel, separate from SQL durability.
macro_rules! define_phase {
    ($($variant:ident),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(super) enum Phase {
            $($variant,)+
        }

        #[cfg(test)]
        impl Phase {
            const ALL: &'static [Self] = &[$(Self::$variant,)+];
        }
    };
}

define_phase!(Building, Ready, Approved, Active);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Selection {
    Previous,
    Candidate,
}
/// Approval never selects a candidate; only activation can expose it.
pub(super) const fn select(phase: Phase, previous: bool, candidate: bool) -> Option<Selection> {
    match phase {
        Phase::Active if candidate => Some(Selection::Candidate),
        Phase::Building | Phase::Ready | Phase::Approved if previous => Some(Selection::Previous),
        Phase::Building | Phase::Ready | Phase::Approved | Phase::Active => None,
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_does_not_publish_and_absence_refuses_all_sixteen_states() {
        let mut checked = 0_usize;
        for &phase in Phase::ALL {
            for previous in [false, true] {
                for candidate in [false, true] {
                    let selected = select(phase, previous, candidate);
                    match phase {
                        Phase::Active => {
                            assert_eq!(selected == Some(Selection::Candidate), candidate);
                            assert_ne!(selected, Some(Selection::Previous));
                        }
                        Phase::Building | Phase::Ready | Phase::Approved => {
                            assert_ne!(selected, Some(Selection::Candidate));
                            assert_eq!(selected == Some(Selection::Previous), previous);
                        }
                    }
                    checked = checked.saturating_add(1);
                }
            }
        }
        assert_eq!(checked, 16);
    }

    proptest::proptest! {
        #[test]
        fn only_activation_exposes_a_present_candidate(phase in proptest::sample::select(Phase::ALL.to_vec()),previous in proptest::bool::ANY,candidate in proptest::bool::ANY) {
            let chosen=select(phase,previous,candidate);
            proptest::prop_assert_eq!(chosen==Some(Selection::Candidate),phase==Phase::Active && candidate);
            proptest::prop_assert_eq!(chosen==Some(Selection::Previous),phase!=Phase::Active && previous);
        }
    }
}
