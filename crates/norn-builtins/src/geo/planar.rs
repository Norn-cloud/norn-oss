use std::cmp::Ordering;

use geo::coordinate_position::{CoordPos, CoordinatePosition, coord_pos_relative_to_ring};
use geo::kernels::{Kernel, Orientation, RobustKernel};
use geo::winding_order::WindingOrder;
use geo::{Coord, LineString, Polygon, Winding};

use super::GeoRefusal;

pub(super) fn check_polygons(polygons: &[Polygon<f64>]) -> Result<(), GeoRefusal> {
    let mut edges = Vec::new();
    for (polygon_index, polygon) in polygons.iter().enumerate() {
        for (ring_index, ring) in rings(polygon).enumerate() {
            push_edges(ring, polygon_index, ring_index, &mut edges)?;
        }
    }
    check_edges(&mut edges)?;
    for polygon in polygons {
        check_winding(polygon)?;
    }
    for polygon in polygons {
        check_holes(polygon)?;
    }
    check_members(polygons)
}

fn rings(polygon: &Polygon<f64>) -> impl Iterator<Item = &LineString<f64>> {
    std::iter::once(polygon.exterior()).chain(polygon.interiors())
}

struct Edge {
    start: Coord<f64>,
    end: Coord<f64>,
    polygon: usize,
    ring: usize,
    index: usize,
    next: usize,
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
}

fn orient(p: Coord<f64>, q: Coord<f64>, r: Coord<f64>) -> Orientation {
    <RobustKernel as Kernel<f64>>::orient2d(p, q, r)
}

fn same_coord(left: Coord<f64>, right: Coord<f64>) -> bool {
    left.x.partial_cmp(&right.x) == Some(Ordering::Equal)
        && left.y.partial_cmp(&right.y) == Some(Ordering::Equal)
}

fn push_edges(
    ring: &LineString<f64>,
    polygon: usize,
    ring_index: usize,
    edges: &mut Vec<Edge>,
) -> Result<(), GeoRefusal> {
    let mut vertices: Vec<Coord<f64>> = Vec::with_capacity(ring.0.len());
    for coord in &ring.0 {
        if vertices
            .last()
            .is_none_or(|last| !same_coord(*last, *coord))
        {
            vertices.push(*coord);
        }
    }
    if let (Some(first), Some(last)) = (vertices.first(), vertices.last())
        && vertices.len() > 1
        && same_coord(*first, *last)
    {
        vertices.pop();
    }
    let [first, second, rest @ ..] = vertices.as_slice() else {
        return Err(GeoRefusal::RingDegenerate);
    };
    if rest
        .iter()
        .all(|vertex| orient(*first, *second, *vertex) == Orientation::Collinear)
    {
        return Err(GeoRefusal::RingDegenerate);
    }
    let count = vertices.len();
    let ends = vertices.iter().cycle().skip(1);
    for (index, (start, end)) in vertices.iter().zip(ends).enumerate() {
        let next = index
            .checked_add(1)
            .filter(|next| *next < count)
            .unwrap_or(0);
        edges.push(Edge {
            start: *start,
            end: *end,
            polygon,
            ring: ring_index,
            index,
            next,
            min_x: start.x.min(end.x),
            max_x: start.x.max(end.x),
            min_y: start.y.min(end.y),
            max_y: start.y.max(end.y),
        });
    }
    Ok(())
}

fn check_edges(edges: &mut [Edge]) -> Result<(), GeoRefusal> {
    edges.sort_by(|left, right| left.min_x.total_cmp(&right.min_x));
    let (mut rings_meet, mut polygons_meet) = (false, false);
    let mut rest: &[Edge] = edges;
    while let [edge, later @ ..] = rest {
        for other in later {
            if other.min_x > edge.max_x {
                break;
            }
            if other.min_y > edge.max_y || other.max_y < edge.min_y || !edges_meet(edge, other) {
                continue;
            }
            if edge.polygon != other.polygon {
                polygons_meet = true;
            } else if edge.ring != other.ring {
                rings_meet = true;
            } else {
                return Err(GeoRefusal::RingSelfIntersects);
            }
        }
        rest = later;
    }
    if rings_meet {
        Err(GeoRefusal::RingsIntersect)
    } else if polygons_meet {
        Err(GeoRefusal::PolygonsOverlap)
    } else {
        Ok(())
    }
}

fn edges_meet(left: &Edge, right: &Edge) -> bool {
    if left.polygon == right.polygon && left.ring == right.ring {
        if left.next == right.index {
            return folds_back(left.start, left.end, right.end);
        }
        if right.next == left.index {
            return folds_back(right.start, right.end, left.end);
        }
    }
    segments_meet(left, right)
}

fn folds_back(before: Coord<f64>, corner: Coord<f64>, after: Coord<f64>) -> bool {
    let side = |point: Coord<f64>| {
        (
            point.x.partial_cmp(&corner.x),
            point.y.partial_cmp(&corner.y),
        )
    };
    orient(before, corner, after) == Orientation::Collinear && side(before) == side(after)
}

fn segments_meet(left: &Edge, right: &Edge) -> bool {
    let (first, second) = (
        orient(left.start, left.end, right.start),
        orient(left.start, left.end, right.end),
    );
    if first == second {
        return first == Orientation::Collinear;
    }
    orient(right.start, right.end, left.start) != orient(right.start, right.end, left.end)
}

fn check_winding(polygon: &Polygon<f64>) -> Result<(), GeoRefusal> {
    match polygon.exterior().winding_order() {
        Some(WindingOrder::CounterClockwise) => {}
        Some(WindingOrder::Clockwise) => return Err(GeoRefusal::ExteriorNotCounterclockwise),
        None => return Err(GeoRefusal::RingDegenerate),
    }
    for hole in polygon.interiors() {
        match hole.winding_order() {
            Some(WindingOrder::Clockwise) => {}
            Some(WindingOrder::CounterClockwise) => return Err(GeoRefusal::HoleNotClockwise),
            None => return Err(GeoRefusal::RingDegenerate),
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct BBox {
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
}

impl BBox {
    fn of_ring(ring: &LineString<f64>) -> Option<Self> {
        let mut coords = ring.0.iter().copied();
        let first = coords.next()?;
        let mut bbox = Self {
            min_x: first.x,
            max_x: first.x,
            min_y: first.y,
            max_y: first.y,
        };
        for coord in coords {
            bbox.min_x = bbox.min_x.min(coord.x);
            bbox.max_x = bbox.max_x.max(coord.x);
            bbox.min_y = bbox.min_y.min(coord.y);
            bbox.max_y = bbox.max_y.max(coord.y);
        }
        Some(bbox)
    }

    fn contains(self, coord: Coord<f64>) -> bool {
        (self.min_x..=self.max_x).contains(&coord.x) && (self.min_y..=self.max_y).contains(&coord.y)
    }
}

fn ring_position(
    ring: &LineString<f64>,
    around: &LineString<f64>,
    around_box: Option<BBox>,
) -> CoordPos {
    ring.0.first().map_or(CoordPos::Outside, |vertex| {
        if around_box.is_some_and(|bbox| bbox.contains(*vertex)) {
            coord_pos_relative_to_ring(*vertex, around)
        } else {
            CoordPos::Outside
        }
    })
}

fn check_holes(polygon: &Polygon<f64>) -> Result<(), GeoRefusal> {
    let holes = polygon.interiors();
    if holes.is_empty() {
        return Ok(());
    }
    let exterior_box = BBox::of_ring(polygon.exterior());
    for hole in holes {
        if ring_position(hole, polygon.exterior(), exterior_box) != CoordPos::Inside {
            return Err(GeoRefusal::HoleOutsideExterior);
        }
    }
    if holes.len() < 2 {
        return Ok(());
    }
    let hole_boxes: Vec<Option<BBox>> = holes.iter().map(BBox::of_ring).collect();
    let mut rest_holes = holes;
    let mut rest_boxes = hole_boxes.as_slice();
    while let ([hole, later_holes @ ..], [hole_box, later_boxes @ ..]) = (rest_holes, rest_boxes) {
        for (other, other_box) in later_holes.iter().zip(later_boxes) {
            if ring_position(hole, other, *other_box) != CoordPos::Outside
                || ring_position(other, hole, *hole_box) != CoordPos::Outside
            {
                return Err(GeoRefusal::RingsIntersect);
            }
        }
        rest_holes = later_holes;
        rest_boxes = later_boxes;
    }
    Ok(())
}

fn check_members(polygons: &[Polygon<f64>]) -> Result<(), GeoRefusal> {
    if polygons.len() < 2 {
        return Ok(());
    }
    let outside = |member: &Polygon<f64>, around: &Polygon<f64>, around_box: Option<BBox>| {
        member.exterior().0.first().is_none_or(|vertex| {
            around_box.is_none_or(|bbox| !bbox.contains(*vertex))
                || around.coordinate_position(vertex) == CoordPos::Outside
        })
    };
    let boxes: Vec<Option<BBox>> = polygons
        .iter()
        .map(|polygon| BBox::of_ring(polygon.exterior()))
        .collect();
    let mut rest_polys = polygons;
    let mut rest_boxes = boxes.as_slice();
    while let ([member, later_polys @ ..], [member_box, later_boxes @ ..]) =
        (rest_polys, rest_boxes)
    {
        for (other, other_box) in later_polys.iter().zip(later_boxes) {
            if !outside(member, other, *other_box) || !outside(other, member, *member_box) {
                return Err(GeoRefusal::PolygonsOverlap);
            }
        }
        rest_polys = later_polys;
        rest_boxes = later_boxes;
    }
    Ok(())
}
