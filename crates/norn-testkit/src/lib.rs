#![doc = " `norn-testkit`: shared property-test harness and reference cell host (dev-only)."]

pub mod cell_host;
pub mod dpor;
pub mod finite {
    pub fn check_property<T>(domain: impl IntoIterator<Item = T>, law: impl FnMut(T)) {
        let mut cases = domain.into_iter().peekable();
        assert!(cases.peek().is_some(), "empty property domain");
        cases.for_each(law);
    }

    pub fn check_oracle<T, E>(
        domain: impl IntoIterator<Item = T>,
        law: impl FnMut(T) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut cases = domain.into_iter().peekable();
        assert!(cases.peek().is_some(), "empty oracle domain");
        cases.try_for_each(law)
    }
}
mod runner;

pub use runner::{
    Coverage, DEFAULT_CASES, DEFAULT_SEED, Failure, Settings, TestProfile, assert_hegel,
    effective_cases, hegel_settings,
};

#[doc = " Property and stateful tests powered by Hegel."]
pub use hegel;
#[doc = " Golden snapshot assertions for test suites."]
pub use insta;
