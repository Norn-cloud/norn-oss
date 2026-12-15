use norn_builtins::geo::{self, GeoFunction, GeoRefusal, Wgs84Point};
use norn_ir::RuntimeValue;
#[cfg(not(target_arch = "wasm32"))]
use norn_testkit::hegel::{Hegel, TestCase, generators as gs};

/// A counterclockwise square with a clockwise square hole.
const DONUT: &str = r#"{"type":"Polygon","coordinates":[[[0,0],[10,0],[10,10],[0,10],[0,0]],[[2,2],[2,8],[8,8],[8,2],[2,2]]]}"#;
/// Two squares that share no point.
const SEPARATE: &str = r#"{"type":"MultiPolygon","coordinates":[[[[0,0],[10,0],[10,10],[0,10],[0,0]]],[[[12,12],[20,12],[20,20],[12,20],[12,12]]]]}"#;
/// A square with a square hole, and a smaller square inside that hole.
const ISLAND: &str = r#"{"type":"MultiPolygon","coordinates":[[[[0,0],[10,0],[10,10],[0,10],[0,0]],[[2,2],[2,8],[8,8],[8,2],[2,2]]],[[[4,4],[6,4],[6,6],[4,6],[4,4]]]]}"#;
/// A triangle whose hypotenuse runs along `lat == lon` between inexact decimals.
const TRIANGLE: &str =
    r#"{"type":"Polygon","coordinates":[[[0.1,0.1],[0.3,0.1],[0.3,0.3],[0.1,0.1]]]}"#;

fn point(lat: f64, lon: f64) -> Result<Wgs84Point, String> {
    Wgs84Point::new(lat, lon).map_err(|refusal| format!("({lat}, {lon}): {refusal}"))
}

fn contains(shape: &str, lat: f64, lon: f64) -> Result<bool, String> {
    let shape = geo::validate_shape(shape).map_err(|refusal| refusal.to_string())?;
    geo::point_in_shape(point(lat, lon)?, &shape).map_err(|refusal| refusal.to_string())
}

#[test]
fn distance_is_the_haversine_distance_in_whole_metres() -> Result<(), String> {
    let points: Vec<_> = (-90..=90)
        .step_by(30)
        .flat_map(|lat| {
            (-180..=180)
                .step_by(45)
                .map(move |lon| (f64::from(lat), f64::from(lon)))
        })
        .chain([(30.0444, 31.2357), (31.2001, 29.9187), (89.999_999, 0.0)])
        .collect();
    super::check_oracle(&points, |&(a, b)| -> Result<(), String> {
        for &(c, d) in &points {
            let (x, y) = (a.to_radians(), c.to_radians());
            let cos = x.sin() * y.sin() + x.cos() * y.cos() * (b - d).to_radians().cos();
            let metres = (6_371_007.180_918_475 * cos.clamp(-1.0, 1.0).acos()).round_ties_even();
            assert_eq!(
                geo::distance_meters(point(a, b)?, point(c, d)?).map(|m| m.to_string()),
                Ok(format!("{metres:.0}"))
            );
        }
        Ok(())
    })?;
    Ok(())
}
#[cfg(not(target_arch = "wasm32"))]
fn coordinate(tc: &TestCase) -> f64 {
    let base = f64::from(tc.draw(gs::integers::<i32>().min_value(-100).max_value(2_100))) / 100.;
    match tc.draw(gs::integers::<i8>().min_value(-1).max_value(1)) {
        -1 => base.next_down(),
        1 => base.next_up(),
        _ => base,
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn point_in_shape_includes_the_boundary() {
    let line = geo::validate_shape(r#"{"type":"LineString","coordinates":[[0,0],[1,1]]}"#)
        .map_err(|e| e.to_string());
    Hegel::new(|tc| {
        let x = coordinate(&tc);
        let y = coordinate(&tc);
        let square = |lo: f64, hi: f64| x.min(y) >= lo && x.max(y) <= hi;
        let ring = square(0., 10.) && !(x.min(y) > 2. && x.max(y) < 8.);
        assert_eq!(contains(DONUT, x, y), Ok(ring));
        assert_eq!(contains(ISLAND, x, y), Ok(ring || square(4., 6.)));
        assert_eq!(
            contains(SEPARATE, x, y),
            Ok(square(0., 10.) || square(12., 20.))
        );
        assert_eq!(contains(TRIANGLE, x, y), Ok(square(0.1, 0.3) && x <= y));
        assert_eq!(
            line.as_ref()
                .map(|line| point(x, y).map(|at| geo::point_in_shape(at, line))),
            Ok(Ok(Err(GeoRefusal::ShapeNotAreal)))
        );
    })
    .run();
}

#[test]
fn coordinates_decode_to_the_nearest_binary64() -> Result<(), String> {
    super::check_oracle(-89..90, |lat| -> Result<(), String> {
        let cell = |s: &str| {
            GeoFunction::H3Cell
                .call(
                    &[s, "-122.0553238", "7"]
                        .map(RuntimeValue::from_json_text)
                        .into_iter()
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| e.to_string())?,
                )
                .map_err(|e| e.to_string())
        };
        let x = format!("{lat}.3615593");
        let expected = RuntimeValue::String(
            geo::h3_cell(
                point(x.parse::<f64>().map_err(|e| e.to_string())?, -122.055_323_8)?,
                7,
            )
            .map_err(|e| e.to_string())?,
        );
        for spelling in [
            format!("{x}0000000000000001"),
            format!("{}e-7", x.replace('.', "").trim_start_matches('0')),
            x,
        ] {
            assert_eq!(cell(&spelling)?, expected);
        }
        Ok(())
    })?;
    Ok(())
}
