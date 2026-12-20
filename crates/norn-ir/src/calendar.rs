#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn is_leap_year(year: int) -> bool {
        year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
    }

    pub open spec fn days_in_month(year: int, month: int) -> int {
        if month == 2 {
            if is_leap_year(year) { 29 } else { 28 }
        } else if month == 4 || month == 6 || month == 9 || month == 11 {
            30
        } else {
            31
        }
    }

    pub open spec fn is_valid_civil(year: int, month: int, day: int) -> bool {
        1 <= month && month <= 12 && 1 <= day && day <= days_in_month(year, month)
    }

    pub open spec fn next_civil_date(year: int, month: int, day: int) -> (int, int, int) {
        if day < days_in_month(year, month) {
            (year, month, day + 1)
        } else if month < 12 {
            (year, month + 1, 1)
        } else {
            (year + 1, 1, 1)
        }
    }

    pub open spec fn fits_i64(x: int) -> bool {
        i64::MIN as int <= x && x <= i64::MAX as int
    }

    pub open spec fn fits_u32(x: int) -> bool {
        0 <= x && x <= u32::MAX as int
    }

    pub open spec fn days_from_civil_spec(year: int, month: int, day: int) -> int {
        let y = if month <= 2 { year - 1 } else { year };
        let era = y / 400;
        let yoe = y % 400;
        let m_shifted = if month > 2 { month - 3 } else { month + 9 };
        let doy = (m_shifted * 153 + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    pub open spec fn civil_from_days_spec(days: int) -> (int, int, int) {
        let z = days + 719_468;
        let era = z / 146_097;
        let doe = z % 146_097;
        let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (yoe * 365 + yoe / 4 - yoe / 100);
        let mp = (doy * 5 + 2) / 153;
        let day = doy - (mp * 153 + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + if month <= 2 { 1int } else { 0int };
        (year, month, day)
    }

    pub open spec fn days_from_civil_checked_spec(year: i64, month: u32, day: u32) -> Option<i64> {
        let y_opt = if month <= 2 {
            if fits_i64(year as int - 1) { Some(year as int - 1) } else { None }
        } else {
            Some(year as int)
        };
        match y_opt {
            None => None,
            Some(y) => {
                let era = y / 400;
                let yoe = y % 400;
                let m = month as int;
                let m_shifted = if month > 2 { m - 3 } else { m + 9 };
                let s1 = m_shifted * 153;
                let s2 = s1 + 2;
                let s3 = s2 / 5 + day as int;
                let doy = s3 - 1;
                let e1 = yoe * 365;
                let e2 = e1 + yoe / 4;
                let e3 = e2 - yoe / 100;
                let doe = e3 + doy;
                let r1 = era * 146_097;
                let r2 = r1 + doe;
                let r3 = r2 - 719_468;
                if fits_i64(m_shifted)
                    && fits_i64(s1) && fits_i64(s2) && fits_i64(s3) && fits_i64(doy)
                    && fits_i64(e1) && fits_i64(e2) && fits_i64(e3) && fits_i64(doe)
                    && fits_i64(r1) && fits_i64(r2) && fits_i64(r3)
                {
                    Some(r3 as i64)
                } else {
                    None
                }
            }
        }
    }

    pub open spec fn civil_from_days_checked_spec(days: i64) -> Option<(i64, u32, u32)> {
        let z = days as int + 719_468;
        if !fits_i64(z) {
            None
        } else {
            let era = z / 146_097;
            let doe = z % 146_097;
            let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
            let doy = doe - (yoe * 365 + yoe / 4 - yoe / 100);
            let mp = (doy * 5 + 2) / 153;
            let day = doy - (mp * 153 + 2) / 5 + 1;
            let month = if mp < 10 { mp + 3 } else { mp - 9 };
            let era_years = era * 400;
            let y_base = yoe + era_years;
            let year = y_base + if month <= 2 { 1int } else { 0int };
            if fits_i64(era_years) && fits_i64(y_base) && fits_i64(year)
                && fits_u32(month) && fits_u32(day)
            {
                Some((year as i64, month as u32, day as u32))
            } else {
                None
            }
        }
    }

    proof fn lemma_yoe_leap(year: int, month: int)
        requires 1 <= month && month <= 12,
        ensures ({
            let y = if month <= 2 { year - 1 } else { year };
            let yoe = y % 400;
            is_leap_year(year) <==> (if month <= 2 {
                (yoe == 399) || (yoe % 4 == 3 && yoe % 100 != 99)
            } else {
                yoe % 4 == 0 && (yoe % 100 != 0 || yoe == 0)
            })
        }),
    {
        let y = if month <= 2 { year - 1 } else { year };
        let era = y / 400;
        let yoe = y % 400;
        assert(y == era * 400 + yoe && 0 <= yoe < 400) by (nonlinear_arith)
            requires era == y / 400, yoe == y % 400;
        if month <= 2 {
            assert(year == era * 400 + yoe + 1);
            assert(year % 4 == (yoe + 1) % 4) by (nonlinear_arith)
                requires year == era * 400 + yoe + 1;
            assert(year % 100 == (yoe + 1) % 100) by (nonlinear_arith)
                requires year == era * 400 + yoe + 1;
            assert(year % 400 == (yoe + 1) % 400) by (nonlinear_arith)
                requires year == era * 400 + yoe + 1;
        } else {
            assert(year % 4 == yoe % 4) by (nonlinear_arith)
                requires year == era * 400 + yoe;
            assert(year % 100 == yoe % 100) by (nonlinear_arith)
                requires year == era * 400 + yoe;
            assert(year % 400 == yoe % 400) by (nonlinear_arith)
                requires year == era * 400 + yoe;
        }
    }

    proof fn lemma_doy_range(year: int, month: int, day: int)
        requires is_valid_civil(year, month, day),
        ensures ({
            let y = if month <= 2 { year - 1 } else { year };
            let yoe = y % 400;
            let m_shifted = if month > 2 { month - 3 } else { month + 9 };
            let doy = (m_shifted * 153 + 2) / 5 + day - 1;
            let yoe_is_leap = (yoe % 4 == 3 && yoe % 100 != 99) || yoe == 399;
            0 <= m_shifted && m_shifted <= 11
                && 0 <= doy
                && doy < (if yoe_is_leap { 366int } else { 365int })
                && (doy * 5 + 2) / 153 == m_shifted
                && doy - (m_shifted * 153 + 2) / 5 + 1 == day
        }),
    {
        lemma_yoe_leap(year, month);
    }

    proof fn lemma_doe_inverse(yoe: int, doy: int)
        requires
            0 <= yoe && yoe < 400,
            0 <= doy,
            doy < (if (yoe % 4 == 3 && yoe % 100 != 99) || yoe == 399 { 366int } else { 365int }),
        ensures ({
            let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
            0 <= doe && doe < 146_097
                && (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365 == yoe
                && doe - (yoe * 365 + yoe / 4 - yoe / 100) == doy
        }),
    {
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        assert(0 <= doe && doe < 146_097) by (nonlinear_arith)
            requires
                0 <= yoe && yoe < 400,
                0 <= doy,
                doy < (if (yoe % 4 == 3 && yoe % 100 != 99) || yoe == 399 { 366int } else { 365int }),
                doe == yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let q4 = yoe / 4;
        let r4 = yoe % 4;
        let q100 = yoe / 100;
        let r100 = yoe % 100;
        assert(yoe == 4 * q4 + r4 && 0 <= r4 < 4) by (nonlinear_arith)
            requires q4 == yoe / 4, r4 == yoe % 4;
        assert(yoe == 100 * q100 + r100 && 0 <= r100 < 100) by (nonlinear_arith)
            requires q100 == yoe / 100, r100 == yoe % 100;
        let adj = doe - doe / 1_460 + doe / 36_524 - doe / 146_096;
        assert(yoe * 365 <= adj && adj < (yoe + 1) * 365) by (nonlinear_arith)
            requires
                0 <= yoe && yoe < 400,
                0 <= doy,
                doy < (if (yoe % 4 == 3 && yoe % 100 != 99) || yoe == 399 { 366int } else { 365int }),
                yoe == 4 * q4 + r4 && 0 <= r4 < 4,
                yoe == 100 * q100 + r100 && 0 <= r100 < 100,
                doe == yoe * 365 + q4 - q100 + doy,
                adj == doe - doe / 1_460 + doe / 36_524 - doe / 146_096;
        assert(adj / 365 == yoe) by (nonlinear_arith)
            requires yoe * 365 <= adj && adj < (yoe + 1) * 365;
    }

    pub proof fn civil_epoch_and_zero_anchors()
        ensures
            days_from_civil_spec(1970, 1, 1) == 0,
            days_from_civil_spec(0, 1, 1) == -719_528,
            days_from_civil_checked_spec(1970, 1, 1) == Some(0_i64),
            days_from_civil_checked_spec(0, 1, 1) == Some(-719_528_i64),
            civil_from_days_spec(0) == (1970_int, 1_int, 1_int),
            civil_from_days_spec(-719_528) == (0_int, 1_int, 1_int),
            civil_from_days_checked_spec(0_i64) == Some((1970_i64, 1_u32, 1_u32)),
            civil_from_days_checked_spec(-719_528_i64) == Some((0_i64, 1_u32, 1_u32)),
    {}

    pub proof fn next_civil_date_advances_days_by_one(year: int, month: int, day: int)
        requires is_valid_civil(year, month, day),
        ensures ({
            let next = next_civil_date(year, month, day);
            is_valid_civil(next.0, next.1, next.2)
                && days_from_civil_spec(next.0, next.1, next.2)
                    == days_from_civil_spec(year, month, day) + 1
        }),
    {
        lemma_yoe_leap(year, month);
        let next = next_civil_date(year, month, day);
        lemma_yoe_leap(next.0, next.1);
        if day < days_in_month(year, month) {
            assert(days_from_civil_spec(next.0, next.1, next.2)
                == days_from_civil_spec(year, month, day) + 1);
        } else if month == 2 {
            let y1 = year - 1;
            let era1 = y1 / 400;
            let yoe1 = y1 % 400;
            assert(y1 == era1 * 400 + yoe1 && 0 <= yoe1 < 400) by (nonlinear_arith)
                requires era1 == y1 / 400, yoe1 == y1 % 400;
            assert(year == era1 * 400 + yoe1 + 1);
            if yoe1 == 399 {
                assert(year / 400 == era1 + 1 && year % 400 == 0) by (nonlinear_arith)
                    requires year == era1 * 400 + 400;
                assert(days_from_civil_spec(next.0, next.1, next.2)
                    == days_from_civil_spec(year, month, day) + 1);
            } else {
                assert(year / 400 == era1 && year % 400 == yoe1 + 1) by (nonlinear_arith)
                    requires year == era1 * 400 + yoe1 + 1 && 0 <= yoe1 < 399;
                assert((yoe1 + 1) / 4 - yoe1 / 4 == if yoe1 % 4 == 3 { 1_int } else { 0_int })
                    by (nonlinear_arith)
                    requires 0 <= yoe1 < 399;
                assert((yoe1 + 1) / 100 - yoe1 / 100 == if yoe1 % 100 == 99 { 1_int } else { 0_int })
                    by (nonlinear_arith)
                    requires 0 <= yoe1 < 399;
                assert(days_from_civil_spec(next.0, next.1, next.2)
                    == days_from_civil_spec(year, month, day) + 1);
            }
        } else {
            assert(days_from_civil_spec(next.0, next.1, next.2)
                == days_from_civil_spec(year, month, day) + 1);
        }
    }

    pub proof fn civil_days_roundtrip(year: int, month: int, day: int)
        requires is_valid_civil(year, month, day),
        ensures civil_from_days_spec(days_from_civil_spec(year, month, day)) == (year, month, day),
    {
        lemma_doy_range(year, month, day);
        let y = if month <= 2 { year - 1 } else { year };
        let era = y / 400;
        let yoe = y % 400;
        let m_shifted = if month > 2 { month - 3 } else { month + 9 };
        let doy = (m_shifted * 153 + 2) / 5 + day - 1;
        lemma_doe_inverse(yoe, doy);
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let z = era * 146_097 + doe;
        assert(days_from_civil_spec(year, month, day) + 719_468 == z);
        assert(z / 146_097 == era && z % 146_097 == doe) by (nonlinear_arith)
            requires z == era * 146_097 + doe && 0 <= doe < 146_097;
        assert(y == era * 400 + yoe) by (nonlinear_arith)
            requires era == y / 400 && yoe == y % 400;
    }

    pub proof fn days_civil_roundtrip(days: int)
        ensures ({
            let c = civil_from_days_spec(days);
            is_valid_civil(c.0, c.1, c.2) && days_from_civil_spec(c.0, c.1, c.2) == days
        }),
    {
        let z = days + 719_468;
        let era = z / 146_097;
        let doe = z % 146_097;
        assert(z == era * 146_097 + doe && 0 <= doe < 146_097) by (nonlinear_arith)
            requires era == z / 146_097, doe == z % 146_097;
        let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
        let start = yoe * 365 + yoe / 4 - yoe / 100;
        let doy = doe - start;
        let yoe_is_leap = (yoe % 4 == 3 && yoe % 100 != 99) || yoe == 399;
        assert(
            0 <= yoe && yoe < 400
                && 0 <= doy
                && doy < (if yoe_is_leap { 366int } else { 365int })
        ) by (nonlinear_arith)
            requires
                0 <= doe && doe < 146_097,
                yoe == (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365,
                start == yoe * 365 + yoe / 4 - yoe / 100,
                doy == doe - start,
                yoe_is_leap == ((yoe % 4 == 3 && yoe % 100 != 99) || yoe == 399);
        let mp = (doy * 5 + 2) / 153;
        let day = doy - (mp * 153 + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + if month <= 2 { 1int } else { 0int };
        assert(0 <= mp && mp <= 11) by (nonlinear_arith)
            requires 0 <= doy && doy < 366 && mp == (doy * 5 + 2) / 153;
        let y = if month <= 2 { year - 1 } else { year };
        assert(y == era * 400 + yoe);
        assert(y / 400 == era && y % 400 == yoe) by (nonlinear_arith)
            requires y == era * 400 + yoe && 0 <= yoe < 400;
        lemma_yoe_leap(year, month);
        assert(is_valid_civil(year, month, day));
        assert(days_from_civil_spec(year, month, day) == days);
    }

    pub proof fn calendar_overflow_boundaries()
        ensures
            days_from_civil_checked_spec(i64::MIN, 1, 1) is None,
            days_from_civil_checked_spec(i64::MAX, 12, 31) is None,
            civil_from_days_checked_spec(i64::MAX) is None,
    {
        assert((i64::MAX as int) / 400 * 146_097 > i64::MAX as int) by (nonlinear_arith);
    }

    pub proof fn four_digit_years_never_overflow(year: i64, month: u32, day: u32)
        requires
            0 <= year && year <= 9_999,
            is_valid_civil(year as int, month as int, day as int),
        ensures ({
            let d = days_from_civil_spec(year as int, month as int, day as int);
            days_from_civil_checked_spec(year, month, day) == Some(d as i64)
                && fits_i64(d)
                && civil_from_days_checked_spec(d as i64) == Some((year, month, day))
        }),
    {
        civil_days_roundtrip(year as int, month as int, day as int);
        lemma_doy_range(year as int, month as int, day as int);
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires d >= 2,
    ensures
        r.0 as int == (a as int) / (d as int),
        r.1 as int == (a as int) % (d as int),
        0 <= r.1 && r.1 < d,
))]
fn div_rem_euclid(a: i64, d: i64) -> (i64, i64) {
    let Some(q0) = a.checked_div(d) else {
        return (0_i64, 0_i64);
    };
    #[cfg(verus_keep_ghost)]
    proof! {
        let a_i = a as int;
        let d_i = d as int;
        if a_i >= 0 {
            assert(q0 as int == a_i / d_i);
            assert(
                a_i == (q0 as int) * d_i + (a_i % d_i)
                    && 0 <= a_i % d_i
                    && (a_i % d_i) < d_i
                    && 0 <= (q0 as int) * d_i
                    && (q0 as int) * d_i <= a_i
            ) by (nonlinear_arith)
                requires d_i >= 2, a_i >= 0, q0 as int == a_i / d_i;
        } else {
            let neg_a = -a_i;
            assert(q0 as int == -(neg_a / d_i));
            assert(
                neg_a == (neg_a / d_i) * d_i + (neg_a % d_i)
                    && 0 <= neg_a % d_i
                    && (neg_a % d_i) < d_i
                    && a_i <= (q0 as int) * d_i
                    && (q0 as int) * d_i <= 0
                    && q0 as int >= -(neg_a / 2)
            ) by (nonlinear_arith)
                requires
                    d_i >= 2,
                    neg_a == -a_i,
                    neg_a > 0,
                    q0 as int == -(neg_a / d_i);
        }
    }
    let Some(prod) = q0.checked_mul(d) else {
        return (0_i64, 0_i64);
    };
    let Some(r0) = a.checked_sub(prod) else {
        return (0_i64, 0_i64);
    };
    #[cfg(verus_keep_ghost)]
    proof! {
        let a_i = a as int;
        let d_i = d as int;
        if a_i >= 0 {
            assert(r0 as int == a_i % d_i);
        } else {
            let neg_a = -a_i;
            assert(
                a_i == (q0 as int) * d_i + (r0 as int)
                    && -d_i < (r0 as int)
                    && (r0 as int) <= 0
            ) by (nonlinear_arith)
                requires
                    d_i >= 2,
                    neg_a == -a_i,
                    neg_a == (neg_a / d_i) * d_i + (neg_a % d_i),
                    0 <= neg_a % d_i && (neg_a % d_i) < d_i,
                    q0 as int == -(neg_a / d_i),
                    prod as int == (q0 as int) * d_i,
                    r0 as int == a_i - (prod as int);
        }
    }
    if r0 < 0_i64 {
        let Some(q) = q0.checked_sub(1_i64) else {
            return (0_i64, 0_i64);
        };
        let Some(r) = r0.checked_add(d) else {
            return (0_i64, 0_i64);
        };
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(a as int == (q as int) * (d as int) + (r as int)) by (nonlinear_arith)
                requires
                    d >= 2,
                    a as int == (q0 as int) * (d as int) + (r0 as int),
                    q as int == (q0 as int) - 1,
                    r as int == (r0 as int) + (d as int);
            assert(0 <= r as int && (r as int) < d as int);
            assert((a as int) / (d as int) == q as int && (a as int) % (d as int) == r as int)
                by (nonlinear_arith)
                requires
                    d >= 2,
                    a as int == (q as int) * (d as int) + (r as int),
                    0 <= r as int && (r as int) < d as int;
        }
        (q, r)
    } else {
        #[cfg(verus_keep_ghost)]
        proof! {
            assert((a as int) / (d as int) == q0 as int && (a as int) % (d as int) == r0 as int)
                by (nonlinear_arith)
                requires
                    d >= 2,
                    a as int == (q0 as int) * (d as int) + (r0 as int),
                    0 <= r0 as int && (r0 as int) < d as int;
        }
        (q0, r0)
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == days_from_civil_checked_spec(year, month, day),
    0 <= year && year <= 9_999 && is_valid_civil(year as int, month as int, day as int) ==>
        result == Some(days_from_civil_spec(year as int, month as int, day as int) as i64),
))]
pub fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    #[cfg(verus_keep_ghost)]
    proof! {
        if 0 <= year && year <= 9_999 && is_valid_civil(year as int, month as int, day as int) {
            four_digit_years_never_overflow(year, month, day);
        }
    }
    let y = if month <= 2_u32 {
        year.checked_sub(1_i64)?
    } else {
        year
    };
    let (era, yoe) = div_rem_euclid(y, 400_i64);
    let m = i64::from(month);
    let m_shifted = if month > 2_u32 {
        m.checked_sub(3_i64)?
    } else {
        m.checked_add(9_i64)?
    };
    let doy_num = m_shifted.checked_mul(153_i64)?.checked_add(2_i64)?;
    let (doy_q, _) = div_rem_euclid(doy_num, 5_i64);
    let doy = doy_q.checked_add(i64::from(day))?.checked_sub(1_i64)?;
    let (yoe_div4, _) = div_rem_euclid(yoe, 4_i64);
    let (yoe_div100, _) = div_rem_euclid(yoe, 100_i64);
    let doe = yoe
        .checked_mul(365_i64)?
        .checked_add(yoe_div4)?
        .checked_sub(yoe_div100)?
        .checked_add(doy)?;
    era.checked_mul(146_097_i64)?
        .checked_add(doe)?
        .checked_sub(719_468_i64)
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == civil_from_days_checked_spec(days),
    result matches Some((y, m, d)) ==> (y as int, m as int, d as int) == civil_from_days_spec(days as int),
))]
pub fn civil_from_days(days: i64) -> Option<(i64, u32, u32)> {
    let z = days.checked_add(719_468_i64)?;
    let (era, doe) = div_rem_euclid(z, 146_097_i64);
    let (doe_1460, _) = div_rem_euclid(doe, 1_460_i64);
    let (doe_36524, _) = div_rem_euclid(doe, 36_524_i64);
    let (doe_146096, _) = div_rem_euclid(doe, 146_096_i64);
    let yoe_num = doe
        .checked_sub(doe_1460)?
        .checked_add(doe_36524)?
        .checked_sub(doe_146096)?;
    let (yoe, _) = div_rem_euclid(yoe_num, 365_i64);
    let (yoe_4, _) = div_rem_euclid(yoe, 4_i64);
    let (yoe_100, _) = div_rem_euclid(yoe, 100_i64);
    let doy = doe.checked_sub(
        yoe.checked_mul(365_i64)?
            .checked_add(yoe_4)?
            .checked_sub(yoe_100)?,
    )?;
    let mp_num = doy.checked_mul(5_i64)?.checked_add(2_i64)?;
    let (mp, _) = div_rem_euclid(mp_num, 153_i64);
    let day_num = mp.checked_mul(153_i64)?.checked_add(2_i64)?;
    let (day_q, _) = div_rem_euclid(day_num, 5_i64);
    let day = doy.checked_sub(day_q)?.checked_add(1_i64)?;
    let month = if mp < 10_i64 {
        mp.checked_add(3_i64)?
    } else {
        mp.checked_sub(9_i64)?
    };
    let year = yoe
        .checked_add(era.checked_mul(400_i64)?)?
        .checked_add(if month <= 2_i64 { 1_i64 } else { 0_i64 })?;
    let month_u32 = u32::try_from(month).ok()?;
    let day_u32 = u32::try_from(day).ok()?;
    Some((year, month_u32, day_u32))
}
