//! GEO-1 (Core 07): the deterministic geo functions.
//!
//! The golden values are independent of this crate. Distances were computed
//! with Python's `math` haversine on H3's authalic radius. Cell indexes came
//! from the H3 C library (v4, through the `h3` Python package), and the first
//! one is the example in H3's own documentation. Containment and validity
//! cases are small enough to decide by hand.

use norn_builtins::geo::{self, GeoFunction, GeoRefusal, Wgs84Point};
use norn_ir::RuntimeValue;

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

fn number(text: &str) -> Result<RuntimeValue, String> {
    RuntimeValue::from_json_text(text).map_err(|error| format!("{text}: {error}"))
}

fn numbers(texts: &[&str]) -> Result<Vec<RuntimeValue>, String> {
    texts.iter().map(|text| number(text)).collect()
}

fn text(value: &str) -> RuntimeValue {
    RuntimeValue::String(value.to_owned())
}

fn contains(shape: &str, lat: f64, lon: f64) -> Result<bool, String> {
    let shape = geo::validate_shape(shape).map_err(|refusal| refusal.to_string())?;
    geo::point_in_shape(point(lat, lon)?, &shape).map_err(|refusal| refusal.to_string())
}

/// GEO-DISTANCE-GOLDEN: whole metres on H3's authalic sphere, symmetric.
#[test]
fn distance_is_the_haversine_distance_in_whole_metres() -> Result<(), String> {
    for ((lat1, lon1), (lat2, lon2), metres) in [
        ((0.0, 0.0), (0.0, 0.0), 0),
        ((0.0, 0.0), (0.0, 1.0), 111_195),
        ((89.999_999, 0.0), (90.0, 0.0), 0),
        ((30.0444, 31.2357), (31.2001, 29.9187), 179_985),
        ((51.5074, -0.1278), (40.7128, -74.006), 5_570_228),
        ((-33.8688, 151.2093), (35.6762, 139.6503), 7_825_827),
        ((90.0, 0.0), (-90.0, 0.0), 20_015_109),
        ((0.0, 0.0), (0.0, 180.0), 20_015_109),
        ((0.0, -180.0), (0.0, 180.0), 0),
    ] {
        let (from, to) = (point(lat1, lon1)?, point(lat2, lon2)?);
        assert_eq!(
            geo::distance_meters(from, to),
            Ok(metres),
            "{from:?} {to:?}"
        );
        assert_eq!(
            geo::distance_meters(to, from),
            Ok(metres),
            "{to:?} {from:?}"
        );
    }
    Ok(())
}

/// GEO-BOUNDARY: the boundary is in the shape, a hole's interior is not.
#[test]
fn point_in_shape_includes_the_boundary() -> Result<(), String> {
    for (shape, lat, lon, inside) in [
        (DONUT, 5.0, 1.0, true),
        (DONUT, 5.0, 5.0, false),
        (DONUT, 5.0, 2.0, true),
        (DONUT, 8.0, 8.0, true),
        (DONUT, 0.0, 5.0, true),
        (DONUT, 0.0, 0.0, true),
        (DONUT, 10.0, 10.0, true),
        (DONUT, 5.0, 10.000_001, false),
        (DONUT, -0.000_001, 5.0, false),
        (DONUT, 5.0, 1.999_999, true),
        (DONUT, 5.0, 2.000_001, false),
        (SEPARATE, 5.0, 5.0, true),
        (SEPARATE, 15.0, 15.0, true),
        (SEPARATE, 10.0, 10.0, true),
        (SEPARATE, 12.0, 12.0, true),
        (SEPARATE, 11.0, 11.0, false),
        (SEPARATE, 15.0, 5.0, false),
        (ISLAND, 5.0, 5.0, true),
        (ISLAND, 3.0, 3.0, false),
        (ISLAND, 1.0, 1.0, true),
        (TRIANGLE, 0.2, 0.2, true),
        (TRIANGLE, 0.2, 0.25, true),
        (TRIANGLE, 0.200_000_000_000_000_1, 0.2, false),
    ] {
        assert_eq!(
            contains(shape, lat, lon),
            Ok(inside),
            "({lat}, {lon}) in {shape}"
        );
    }
    let line = geo::validate_shape(r#"{"type":"LineString","coordinates":[[0,0],[1,1]]}"#)
        .map_err(|refusal| refusal.to_string())?;
    assert_eq!(
        geo::point_in_shape(point(0.5, 0.5)?, &line),
        Err(GeoRefusal::ShapeNotAreal)
    );
    Ok(())
}

/// GEO-DECODE-EXACT: a coordinate is the nearest binary64 of its decimal, so
/// spellings of one binary64 agree and exponents are plain numbers.
#[test]
fn coordinates_decode_to_the_nearest_binary64() -> Result<(), String> {
    let cell = |lat: &str| {
        GeoFunction::H3Cell
            .call(&numbers(&[lat, "-122.0553238", "7"])?)
            .map_err(|refusal| refusal.to_string())
    };
    let reference = cell("37.3615593")?;
    assert_eq!(reference, text("87283472bffffff"));
    assert_eq!(cell("37.36155930000000000000001")?, reference);
    assert_eq!(cell("3.73615593e1")?, reference);
    let long = r#"{"type":"Polygon","coordinates":[[[0.1000000000000000000001,0.1],[0.3,0.1],[0.3,0.3],[0.1,0.1000000000000000000001]]]}"#;
    assert_eq!(contains(long, 0.2, 0.2), Ok(true));
    Ok(())
}
