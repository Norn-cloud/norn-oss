pub(crate) fn assert_hegel(cases: u64, property: impl FnMut(norn_testkit::hegel::TestCase)) {
    norn_testkit::assert_hegel(cases, property);
}

#[allow(
    unused_macros,
    unused_imports,
    reason = "shared oracle macro used by selected test targets"
)]
macro_rules! assert_oracle {
    ($input:expr, $observed:expr, $model:expr $(,)?) => {
        assert_eq!($observed, $model, "oracle divergence for {:?}", $input)
    };
}
#[allow(
    unused_imports,
    reason = "shared oracle macro used by selected test targets"
)]
pub(crate) use assert_oracle;
