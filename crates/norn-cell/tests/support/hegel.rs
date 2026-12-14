use std::ops::{Range, RangeInclusive};

pub(crate) use norn_testkit::hegel::TestCase;
pub(crate) use norn_testkit::hegel::generators as gs;
use norn_testkit::hegel::generators::PrintableGenerator;
use norn_testkit::hegel::{Database, HealthCheck, Hegel, Settings};

pub(crate) fn cases(count: u64) -> Settings {
    Settings::new()
        .test_cases(count)
        .database(Database::Disabled)
        .derandomize(true)
        .suppress_health_check([
            HealthCheck::TooSlow,
            HealthCheck::TestCasesTooLarge,
            HealthCheck::LargeInitialTestCase,
        ])
}

#[track_caller]
pub(crate) fn assert_hegel(count: u64, property: impl FnMut(TestCase)) {
    Hegel::new(property).settings(cases(count)).run();
}

#[allow(
    unused_macros,
    reason = "only the integration suites compare against an oracle"
)]
macro_rules! assert_oracle {
    ($input:expr, $observed:expr, $model:expr $(,)?) => {
        assert_eq!($observed, $model, "oracle divergence for {:?}", $input)
    };
}
#[allow(
    unused_imports,
    reason = "only the integration suites compare against an oracle"
)]
pub(crate) use assert_oracle;

pub(crate) trait Draw<V> {
    fn draw_from(&self, tc: &TestCase) -> V;
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "strategies are built inline at each draw site"
)]
pub(crate) fn draw<V, D: Draw<V>>(tc: &TestCase, strategy: D) -> V {
    strategy.draw_from(tc)
}

pub(crate) fn text(pattern: &str) -> gs::RegexGenerator {
    gs::from_regex(pattern).fullmatch(true)
}

impl Draw<String> for &str {
    fn draw_from(&self, tc: &TestCase) -> String {
        tc.draw(text(self))
    }
}

pub(crate) struct Gen<G>(pub(crate) G);

impl<T, G: PrintableGenerator<T>> Draw<T> for Gen<G> {
    fn draw_from(&self, tc: &TestCase) -> T {
        tc.draw(&self.0)
    }
}

pub(crate) struct With<F>(pub(crate) F);

impl<T, F: Fn(&TestCase) -> T> Draw<T> for With<F> {
    fn draw_from(&self, tc: &TestCase) -> T {
        (self.0)(tc)
    }
}

pub(crate) struct VecOf<D, L>(pub(crate) D, pub(crate) L);

impl<V, D: Draw<V>, L: Draw<usize>> Draw<Vec<V>> for VecOf<D, L> {
    fn draw_from(&self, tc: &TestCase) -> Vec<V> {
        let len = self.1.draw_from(tc);
        (0..len).map(|_| self.0.draw_from(tc)).collect()
    }
}

pub(crate) struct OptionOf<D>(pub(crate) D);

impl<V, D: Draw<V>> Draw<Option<V>> for OptionOf<D> {
    fn draw_from(&self, tc: &TestCase) -> Option<V> {
        tc.draw(gs::booleans()).then(|| self.0.draw_from(tc))
    }
}

macro_rules! integer_ranges {
    ($($int:ty),*) => {$(
        impl Draw<$int> for Range<$int> {
            fn draw_from(&self, tc: &TestCase) -> $int {
                assert!(self.start < self.end, "empty range");
                tc.draw(
                    gs::integers::<$int>()
                        .min_value(self.start)
                        .max_value(self.end.saturating_sub(1)),
                )
            }
        }
        impl Draw<$int> for RangeInclusive<$int> {
            fn draw_from(&self, tc: &TestCase) -> $int {
                tc.draw(
                    gs::integers::<$int>()
                        .min_value(*self.start())
                        .max_value(*self.end()),
                )
            }
        }
    )*};
}

integer_ranges!(
    u8, u16, u32, u64, usize, i8, i16, i32, i64, isize, u128, i128
);

macro_rules! tuple_draws {
    ($(($name:ident, $value:ident)),+) => {
        impl<$($name: Draw<$value>, $value),+> Draw<($($value,)+)> for ($($name,)+) {
            #[allow(non_snake_case, reason = "tuple fields named by their type parameters")]
            fn draw_from(&self, tc: &TestCase) -> ($($value,)+) {
                let ($($name,)+) = self;
                ($($name.draw_from(tc),)+)
            }
        }
    };
}

tuple_draws!((A, VA));
tuple_draws!((A, VA), (B, VB));
tuple_draws!((A, VA), (B, VB), (C, VC));
tuple_draws!((A, VA), (B, VB), (C, VC), (D, VD));
tuple_draws!((A, VA), (B, VB), (C, VC), (D, VD), (E, VE));
tuple_draws!((A, VA), (B, VB), (C, VC), (D, VD), (E, VE), (F, VF));
tuple_draws!(
    (A, VA),
    (B, VB),
    (C, VC),
    (D, VD),
    (E, VE),
    (F, VF),
    (G, VG)
);
tuple_draws!(
    (A, VA),
    (B, VB),
    (C, VC),
    (D, VD),
    (E, VE),
    (F, VF),
    (G, VG),
    (H, VH)
);
