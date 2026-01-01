mod planar;
pub mod shape;

use norn_ir::{Decimal, RuntimeValue};

pub use shape::{
    MAX_SHAPE_BYTES, MAX_SHAPE_POSITIONS, MAX_SHAPE_RINGS, Shape, ShapeKind, point_in_shape,
    validate_shape,
};

pub const MAX_H3_RESOLUTION: u8 = 15;
pub const ANTIPODAL_METERS: u64 = 20_015_109;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GeoRefusal {
    CoordinateNotFinite,
    LatitudeOutOfRange,
    LongitudeOutOfRange,
    ResolutionOutOfRange,
    DistanceUnrepresentable,
    ShapeTooLarge,
    ShapeTooManyPositions,
    ShapeTooManyRings,
    ShapeInvalidJson,
    ShapeNotAGeometry,
    ShapeEmpty,
    PositionArity,
    NestedCollection,
    LineTooShort,
    RingTooShort,
    RingNotClosed,
    AntimeridianEdge,
    RingDegenerate,
    RingSelfIntersects,
    ExteriorNotCounterclockwise,
    HoleNotClockwise,
    HoleOutsideExterior,
    RingsIntersect,
    PolygonsOverlap,
    ShapeNotAreal,
    UnknownFunction,
    Arguments,
}

impl GeoRefusal {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::CoordinateNotFinite => "geo.coordinate.not_finite",
            Self::LatitudeOutOfRange => "geo.coordinate.latitude_out_of_range",
            Self::LongitudeOutOfRange => "geo.coordinate.longitude_out_of_range",
            Self::ResolutionOutOfRange => "geo.h3.resolution_out_of_range",
            Self::DistanceUnrepresentable => "geo.distance.unrepresentable",
            Self::ShapeTooLarge => "geo.shape.too_large",
            Self::ShapeTooManyPositions => "geo.shape.too_many_positions",
            Self::ShapeTooManyRings => "geo.shape.too_many_rings",
            Self::ShapeInvalidJson => "geo.shape.invalid_json",
            Self::ShapeNotAGeometry => "geo.shape.not_a_geometry",
            Self::ShapeEmpty => "geo.shape.empty",
            Self::PositionArity => "geo.shape.position_arity",
            Self::NestedCollection => "geo.shape.nested_collection",
            Self::LineTooShort => "geo.shape.line_too_short",
            Self::RingTooShort => "geo.shape.ring_too_short",
            Self::RingNotClosed => "geo.shape.ring_not_closed",
            Self::AntimeridianEdge => "geo.shape.antimeridian_edge",
            Self::RingDegenerate => "geo.shape.ring_degenerate",
            Self::RingSelfIntersects => "geo.shape.ring_self_intersects",
            Self::ExteriorNotCounterclockwise => "geo.shape.exterior_not_counterclockwise",
            Self::HoleNotClockwise => "geo.shape.hole_not_clockwise",
            Self::HoleOutsideExterior => "geo.shape.hole_outside_exterior",
            Self::RingsIntersect => "geo.shape.rings_intersect",
            Self::PolygonsOverlap => "geo.shape.polygons_overlap",
            Self::ShapeNotAreal => "geo.shape.not_areal",
            Self::UnknownFunction => "geo.call.unknown_function",
            Self::Arguments => "geo.call.arguments",
        }
    }
}

impl std::fmt::Display for GeoRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for GeoRefusal {}

pub(crate) fn nearest_binary64(decimal: &Decimal) -> Result<f64, GeoRefusal> {
    decimal
        .to_string()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or(GeoRefusal::CoordinateNotFinite)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wgs84Point {
    lat: f64,
    lon: f64,
}

impl Wgs84Point {
    pub fn new(lat: f64, lon: f64) -> Result<Self, GeoRefusal> {
        if !lat.is_finite() || !lon.is_finite() {
            return Err(GeoRefusal::CoordinateNotFinite);
        }
        if !(-90.0..=90.0).contains(&lat) {
            return Err(GeoRefusal::LatitudeOutOfRange);
        }
        if !(-180.0..=180.0).contains(&lon) {
            return Err(GeoRefusal::LongitudeOutOfRange);
        }
        Ok(Self { lat, lon })
    }

    pub fn from_decimal(lat: &Decimal, lon: &Decimal) -> Result<Self, GeoRefusal> {
        Self::new(nearest_binary64(lat)?, nearest_binary64(lon)?)
    }

    #[must_use]
    pub const fn lat(self) -> f64 {
        self.lat
    }

    #[must_use]
    pub const fn lon(self) -> f64 {
        self.lon
    }

    fn lat_lng(self) -> Result<h3o::LatLng, GeoRefusal> {
        h3o::LatLng::new(self.lat, self.lon).map_err(|_invalid| GeoRefusal::CoordinateNotFinite)
    }
}

pub fn distance_meters(from: Wgs84Point, to: Wgs84Point) -> Result<u64, GeoRefusal> {
    let metres = from.lat_lng()?.distance_m(to.lat_lng()?);
    if metres.is_nan() {
        return Ok(ANTIPODAL_METERS);
    }
    if !metres.is_finite() || metres.is_sign_negative() {
        return Err(GeoRefusal::DistanceUnrepresentable);
    }
    format!("{:.0}", metres.round_ties_even())
        .parse::<u64>()
        .map_err(|_digits| GeoRefusal::DistanceUnrepresentable)
}

pub fn h3_cell(point: Wgs84Point, resolution: u8) -> Result<String, GeoRefusal> {
    let resolution = h3o::Resolution::try_from(resolution)
        .map_err(|_invalid| GeoRefusal::ResolutionOutOfRange)?;
    Ok(point.lat_lng()?.to_cell(resolution).to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GeoFunction {
    DistanceMeters,
    H3Cell,
    PointInShape,
    ValidateShape,
}

impl GeoFunction {
    pub const ALL: [Self; 4] = [
        Self::DistanceMeters,
        Self::H3Cell,
        Self::PointInShape,
        Self::ValidateShape,
    ];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::DistanceMeters => "geo.distance_meters",
            Self::H3Cell => "geo.h3_cell",
            Self::PointInShape => "geo.point_in_shape",
            Self::ValidateShape => "geo.validate_shape",
        }
    }

    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|function| function.name() == name)
    }

    pub fn call(self, arguments: &[RuntimeValue]) -> Result<RuntimeValue, GeoRefusal> {
        match (self, arguments) {
            (Self::DistanceMeters, [lat1, lon1, lat2, lon2]) => {
                distance_meters(point(lat1, lon1)?, point(lat2, lon2)?)
                    .map(|metres| RuntimeValue::Number(Decimal::from(metres)))
            }
            (Self::H3Cell, [lat, lon, RuntimeValue::Number(resolution)]) => {
                let point = point(lat, lon)?;
                let resolution = resolution
                    .to_string()
                    .parse::<u8>()
                    .map_err(|_integer| GeoRefusal::ResolutionOutOfRange)?;
                h3_cell(point, resolution).map(RuntimeValue::String)
            }
            (Self::PointInShape, [lat, lon, RuntimeValue::String(text)]) => {
                let point = point(lat, lon)?;
                point_in_shape(point, &validate_shape(text)?).map(RuntimeValue::Bool)
            }
            (Self::ValidateShape, [RuntimeValue::String(text)]) => {
                validate_shape(text).map(|_shape| RuntimeValue::Bool(true))
            }
            (Self::DistanceMeters | Self::H3Cell | Self::PointInShape | Self::ValidateShape, _) => {
                Err(GeoRefusal::Arguments)
            }
        }
    }
}

fn point(lat: &RuntimeValue, lon: &RuntimeValue) -> Result<Wgs84Point, GeoRefusal> {
    let (RuntimeValue::Number(lat), RuntimeValue::Number(lon)) = (lat, lon) else {
        return Err(GeoRefusal::Arguments);
    };
    Wgs84Point::from_decimal(lat, lon)
}

pub fn call(name: &str, arguments: &[RuntimeValue]) -> Result<RuntimeValue, GeoRefusal> {
    GeoFunction::from_name(name)
        .ok_or(GeoRefusal::UnknownFunction)?
        .call(arguments)
}
