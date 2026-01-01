use geo::coordinate_position::{CoordPos, CoordinatePosition};
use geo::{Coord, LineString, Polygon};
use norn_ir::{RuntimeObject, RuntimeValue};

use super::{GeoRefusal, Wgs84Point, nearest_binary64, planar};

pub const MAX_SHAPE_BYTES: usize = 256 * 1024;
pub const MAX_SHAPE_POSITIONS: usize = 4_096;
pub const MAX_SHAPE_RINGS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShapeKind {
    Point,
    MultiPoint,
    LineString,
    MultiLineString,
    Polygon,
    MultiPolygon,
    GeometryCollection,
}

impl ShapeKind {
    pub const ALL: [Self; 7] = [
        Self::Point,
        Self::MultiPoint,
        Self::LineString,
        Self::MultiLineString,
        Self::Polygon,
        Self::MultiPolygon,
        Self::GeometryCollection,
    ];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Point => "Point",
            Self::MultiPoint => "MultiPoint",
            Self::LineString => "LineString",
            Self::MultiLineString => "MultiLineString",
            Self::Polygon => "Polygon",
            Self::MultiPolygon => "MultiPolygon",
            Self::GeometryCollection => "GeometryCollection",
        }
    }

    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    kind: ShapeKind,
    positions: usize,
    areas: Vec<Polygon<f64>>,
}

impl Shape {
    #[must_use]
    pub const fn kind(&self) -> ShapeKind {
        self.kind
    }

    #[must_use]
    pub const fn positions(&self) -> usize {
        self.positions
    }
}

pub fn validate_shape(text: &str) -> Result<Shape, GeoRefusal> {
    if text.len() > MAX_SHAPE_BYTES {
        return Err(GeoRefusal::ShapeTooLarge);
    }
    let document =
        RuntimeValue::from_json_text(text).map_err(|_json| GeoRefusal::ShapeInvalidJson)?;
    let mut budget = Budget::default();
    let (kind, areas) = geometry(&document, false, &mut budget)?;
    Ok(Shape {
        kind,
        positions: budget.positions,
        areas,
    })
}

pub fn point_in_shape(point: Wgs84Point, shape: &Shape) -> Result<bool, GeoRefusal> {
    match shape.kind {
        ShapeKind::Polygon | ShapeKind::MultiPolygon => {}
        ShapeKind::Point
        | ShapeKind::MultiPoint
        | ShapeKind::LineString
        | ShapeKind::MultiLineString
        | ShapeKind::GeometryCollection => return Err(GeoRefusal::ShapeNotAreal),
    }
    let coord = Coord {
        x: point.lon(),
        y: point.lat(),
    };
    Ok(shape.areas.iter().any(|polygon| {
        matches!(
            polygon.coordinate_position(&coord),
            CoordPos::Inside | CoordPos::OnBoundary
        )
    }))
}

#[derive(Default)]
struct Budget {
    positions: usize,
    rings: usize,
}

impl Budget {
    fn spend(spent: &mut usize, bound: usize, refusal: GeoRefusal) -> Result<(), GeoRefusal> {
        *spent = spent
            .checked_add(1)
            .filter(|count| *count <= bound)
            .ok_or(refusal)?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Position {
    coord: Coord<f64>,
    altitude: Option<f64>,
}

impl Position {
    fn same(&self, other: &Self) -> bool {
        let same = |left: f64, right: f64| left.total_cmp(&right).is_eq();
        same(self.coord.x, other.coord.x)
            && same(self.coord.y, other.coord.y)
            && match (self.altitude, other.altitude) {
                (None, None) => true,
                (Some(left), Some(right)) => same(left, right),
                (None, Some(_)) | (Some(_), None) => false,
            }
    }
}

fn list(value: &RuntimeValue) -> Result<&[RuntimeValue], GeoRefusal> {
    let RuntimeValue::Array(items) = value else {
        return Err(GeoRefusal::ShapeNotAGeometry);
    };
    Ok(items)
}

fn members(value: &RuntimeValue) -> Result<&[RuntimeValue], GeoRefusal> {
    let items = list(value)?;
    if items.is_empty() {
        return Err(GeoRefusal::ShapeEmpty);
    }
    Ok(items)
}

fn position(value: &RuntimeValue, budget: &mut Budget) -> Result<Position, GeoRefusal> {
    Budget::spend(
        &mut budget.positions,
        MAX_SHAPE_POSITIONS,
        GeoRefusal::ShapeTooManyPositions,
    )?;
    let number = |item: &RuntimeValue| {
        let RuntimeValue::Number(decimal) = item else {
            return Err(GeoRefusal::ShapeNotAGeometry);
        };
        nearest_binary64(decimal)
    };
    let items = list(value)?;
    let mut coords = [0.0_f64; 3];
    for (index, item) in items.iter().enumerate() {
        let parsed = number(item)?;
        if let Some(slot) = coords.get_mut(index) {
            *slot = parsed;
        }
    }
    let [lon, lat, alt] = coords;
    let altitude = match items.len() {
        2 => None,
        3 => Some(alt),
        _ => return Err(GeoRefusal::PositionArity),
    };
    let point = Wgs84Point::new(lat, lon)?;
    Ok(Position {
        coord: Coord {
            x: point.lon(),
            y: point.lat(),
        },
        altitude,
    })
}

fn line(value: &RuntimeValue, budget: &mut Budget) -> Result<(), GeoRefusal> {
    let items = list(value)?;
    if items.len() < 2 {
        return Err(GeoRefusal::LineTooShort);
    }
    items
        .iter()
        .try_for_each(|item| position(item, budget).map(|_pos| ()))
}

fn ring(value: &RuntimeValue, budget: &mut Budget) -> Result<LineString<f64>, GeoRefusal> {
    Budget::spend(
        &mut budget.rings,
        MAX_SHAPE_RINGS,
        GeoRefusal::ShapeTooManyRings,
    )?;
    let items = list(value)?;
    if items.len() < 4 {
        return Err(GeoRefusal::RingTooShort);
    }
    let mut coords = Vec::with_capacity(items.len().min(MAX_SHAPE_POSITIONS));
    let mut first = None;
    let mut last = None;
    for item in items {
        let pos = position(item, budget)?;
        if first.is_none() {
            first = Some(pos);
        }
        last = Some(pos);
        coords.push(pos.coord);
    }
    let (Some(first), Some(last)) = (first, last) else {
        return Err(GeoRefusal::RingTooShort);
    };
    if !first.same(&last) {
        return Err(GeoRefusal::RingNotClosed);
    }
    if coords
        .windows(2)
        .any(|pair| matches!(pair, [start, end] if (end.x - start.x).abs() > 180.0))
    {
        return Err(GeoRefusal::AntimeridianEdge);
    }
    Ok(LineString::new(coords))
}

fn polygon(value: &RuntimeValue, budget: &mut Budget) -> Result<Polygon<f64>, GeoRefusal> {
    let mut rings = members(value)?
        .iter()
        .map(|item| ring(item, budget))
        .collect::<Result<Vec<_>, GeoRefusal>>()?
        .into_iter();
    let exterior = rings.next().ok_or(GeoRefusal::ShapeEmpty)?;
    Ok(Polygon::new(exterior, rings.collect()))
}

fn parts(object: &RuntimeObject) -> Result<(ShapeKind, &RuntimeValue), GeoRefusal> {
    let Some(RuntimeValue::String(name)) = object.get("type") else {
        return Err(GeoRefusal::ShapeNotAGeometry);
    };
    let kind = ShapeKind::from_name(name).ok_or(GeoRefusal::ShapeNotAGeometry)?;
    let (own, other) = match kind {
        ShapeKind::GeometryCollection => ("geometries", "coordinates"),
        ShapeKind::Point
        | ShapeKind::MultiPoint
        | ShapeKind::LineString
        | ShapeKind::MultiLineString
        | ShapeKind::Polygon
        | ShapeKind::MultiPolygon => ("coordinates", "geometries"),
    };
    match (object.get(own), object.get(other)) {
        (Some(value), None) => Ok((kind, value)),
        (None | Some(_), Some(_)) | (None, None) => Err(GeoRefusal::ShapeNotAGeometry),
    }
}

fn geometry(
    value: &RuntimeValue,
    in_collection: bool,
    budget: &mut Budget,
) -> Result<(ShapeKind, Vec<Polygon<f64>>), GeoRefusal> {
    let RuntimeValue::Object(object) = value else {
        return Err(GeoRefusal::ShapeNotAGeometry);
    };
    let (kind, value) = parts(object)?;
    let areas = match kind {
        ShapeKind::GeometryCollection => {
            if in_collection {
                return Err(GeoRefusal::NestedCollection);
            }
            for member in members(value)? {
                geometry(member, true, budget)?;
            }
            Vec::new()
        }
        ShapeKind::Point => {
            position(value, budget)?;
            Vec::new()
        }
        ShapeKind::MultiPoint => {
            members(value)?
                .iter()
                .try_for_each(|item| position(item, budget).map(|_pos| ()))?;
            Vec::new()
        }
        ShapeKind::LineString => {
            line(value, budget)?;
            Vec::new()
        }
        ShapeKind::MultiLineString => {
            for item in members(value)? {
                line(item, budget)?;
            }
            Vec::new()
        }
        ShapeKind::Polygon => vec![polygon(value, budget)?],
        ShapeKind::MultiPolygon => members(value)?
            .iter()
            .map(|item| polygon(item, budget))
            .collect::<Result<Vec<_>, GeoRefusal>>()?,
    };
    planar::check_polygons(&areas)?;
    Ok((kind, areas))
}
