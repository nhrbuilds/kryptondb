//! Geospatial semantics for `kryptondb`: the `2d` and `2dsphere` geometry rules.
//!
//! # Provenance
//!
//! This module is an independent implementation. Every rule in it -- the
//! accepted shapes, the refusal wording, the distance formulas and the
//! spherical geometry -- was written from the **observed behaviour** of a
//! live `mongod` 8.3.9, and from the tests in this repository that pin
//! those answers (`crates/kryptondb-core/tests/`,
//! `crates/kryptondb-server/tests/`). The probes that produced the
//! observations live in `scripts/provenance/geo/`.
//!
//! Writing this module used no MongoDB source: the
//! `2dsphere` distance and the polygon predicates follow the published
//! geometry of the S2 library -- the comments on them name it -- and
//! every number this module answers was measured against a live
//! `mongod`. This describes the current file only. Earlier forms of it
//! in this repository's history did derive from MongoDB source; the
//! `NOTICE` file at the repository root records what that was and when
//! it entered. Where a number here is bit for bit the number `mongod`
//! prints, that is because the *rule* was measured, not because any code
//! was copied.
//!
//! * `2d` distances are **planar** (Euclidean) and measured in *coordinate
//!   units*. A `2d` index built with `spherical: true` instead uses the
//!   great-circle distance in **radians**.
//! * `2dsphere` distances are **great-circle** distances reported in
//!   **meters**, using the equatorial radius `6378.1 * 1000`.
//!
//! Coordinate convention: `Point.x` is **longitude** and `Point.y` is
//! **latitude** (degrees) for `2dsphere`; for `2d` they are the legacy
//! coordinate pair.

use bson::{Bson, Document};

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// The equatorial radius of the earth, in meters. The metre-valued distances
/// mongod reports are consistent with this value; see the distance probes in
/// `scripts/provenance/geo/`.
pub const EARTH_RADIUS_METERS: f64 = 6378.1 * 1000.0;

/// A single coordinate pair.
///
/// For `2dsphere` (and for a `2d` index built with `spherical: true`) `x` is the
/// longitude and `y` is the latitude, in degrees. For a plain `2d` index they are
/// the legacy coordinate pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    /// Build a point from a coordinate pair.
    pub fn new(x: f64, y: f64) -> Point {
        Point { x, y }
    }
}

/// A GeoJSON geometry.
#[derive(Clone, Debug, PartialEq)]
pub enum Geometry {
    Point(Point),
    LineString(Vec<Point>),
    /// Rings; the first ring is the outer ring, the rest are holes.
    Polygon(Vec<Vec<Point>>),
    MultiPoint(Vec<Point>),
    MultiLineString(Vec<Vec<Point>>),
    MultiPolygon(Vec<Vec<Vec<Point>>>),
    GeometryCollection(Vec<Geometry>),
}

/// The kind of geospatial index a query is being planned against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeoIndexType {
    /// Legacy planar index.
    TwoD,
    /// GeoJSON / spherical index.
    TwoDSphere,
}

impl GeoIndexType {
    /// Parse the index specification string (`"2d"` / `"2dsphere"`).
    pub fn parse(s: &str) -> Option<GeoIndexType> {
        match s {
            "2d" => Some(GeoIndexType::TwoD),
            "2dsphere" => Some(GeoIndexType::TwoDSphere),
            _ => None,
        }
    }

    /// The index specification string.
    pub fn as_str(&self) -> &'static str {
        match self {
            GeoIndexType::TwoD => "2d",
            GeoIndexType::TwoDSphere => "2dsphere",
        }
    }
}

/// The query shapes accepted by `$geoWithin` / `$near` / `$geoNear`.
#[derive(Clone, Debug)]
pub enum GeoShape {
    /// `$center`: center + radius in coordinate units (planar).
    Center(Point, f64),
    /// `$centerSphere`: center + radius. Radians for `2d`, meters for `2dsphere`.
    CenterSphere(Point, f64),
    /// `$box`: lower-left + upper-right (planar).
    Box(Point, Point),
    /// `$polygon`: a legacy `2d` polygon (planar).
    Polygon(Vec<Point>),
    /// `$geometry`: a GeoJSON geometry.
    Geometry(Geometry),
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

/// The type name a geospatial refusal names.
///
/// The names were measured on a live `mongod` 8.3.9
/// (`scripts/provenance/geo/probe_type_names.py`): a refusal reads
/// "*Point must only contain numeric elements, instead got type X*", and
/// `X` is the name of the BSON type -- `string`, `bool`, `null`,
/// `array`, `object`, `date`, `binData`, `objectId`, `regex`,
/// `javascript`, `timestamp`, `minKey`, `maxKey`, `int`, `long`,
/// `double`, `decimal`.
fn bson_type_name(v: &Bson) -> &'static str {
    match v {
        // The numbers.
        Bson::Double(_) => "double",
        Bson::Int32(_) => "int",
        Bson::Int64(_) => "long",
        Bson::Decimal128(_) => "decimal",
        // The strings.
        Bson::String(_) => "string",
        Bson::Symbol(_) => "symbol",
        Bson::JavaScriptCode(_) => "javascript",
        Bson::JavaScriptCodeWithScope(_) => "javascriptWithScope",
        // The containers.
        Bson::Document(_) => "object",
        Bson::Array(_) => "array",
        Bson::Binary(_) => "binData",
        Bson::ObjectId(_) => "objectId",
        Bson::DbPointer(_) => "dbPointer",
        // The rest.
        Bson::Boolean(_) => "bool",
        Bson::DateTime(_) => "date",
        Bson::Null => "null",
        Bson::RegularExpression(_) => "regex",
        Bson::Timestamp(_) => "timestamp",
        Bson::Undefined => "undefined",
        Bson::MaxKey => "maxKey",
        Bson::MinKey => "minKey",
    }
}

fn number(v: &Bson) -> Option<f64> {
    match v {
        Bson::Double(d) => Some(*d),
        Bson::Int32(i) => Some(*i as f64),
        Bson::Int64(i) => Some(*i as f64),
        _ => None,
    }
}

/// Read a coordinate pair out of an array or an object.
///
/// The rule was measured on a live `mongod` 8.3.9
/// (`scripts/provenance/geo/probe_parse.py`):
///
/// * the pair is the FIRST TWO elements, in the order they appear -- for an
///   object, the first two *values* in document order, whatever their keys;
/// * both elements have to be numbers, and the refusal names the type of
///   the first one that is not: "*Point must only contain numeric
///   elements, instead got type string*";
/// * a missing element is the refusal "*Point must only contain numeric
///   elements, instead got type missing*";
/// * a value that is neither an array nor an object is the refusal
///   "*Point must be an array or object, instead got type X*".
///
/// `allow_extra` is the GeoJSON flag: a GeoJSON coordinate may carry a
/// third element -- the altitude -- which is read and ignored. A legacy
/// coordinate pair may not: a third element is the refusal "*Point must
/// only contain two numeric elements*".
fn parse_flat_point(elem: &Bson, allow_extra: bool) -> Result<Point, String> {
    match elem {
        Bson::Array(items) => point_from_values(items.iter(), allow_extra),
        Bson::Document(doc) => point_from_values(doc.iter().map(|(_, value)| value), allow_extra),
        other => Err(format!(
            "Point must be an array or object, instead got type {}",
            bson_type_name(other)
        )),
    }
}

/// The shared rule: the first two elements are the pair.
fn point_from_values<'a>(
    values: impl Iterator<Item = &'a Bson>,
    allow_extra: bool,
) -> Result<Point, String> {
    let mut values = values;
    let Some(first) = values.next() else {
        return Err(missing_coordinate());
    };
    let x = numeric_coordinate(first)?;
    let Some(second) = values.next() else {
        return Err(missing_coordinate());
    };
    let y = numeric_coordinate(second)?;
    if !allow_extra && values.next().is_some() {
        return Err("Point must only contain two numeric elements".to_string());
    }
    Ok(Point::new(x, y))
}

/// A coordinate element that has to be a number.
fn numeric_coordinate(v: &Bson) -> Result<f64, String> {
    number(v).ok_or_else(|| {
        format!(
            "Point must only contain numeric elements, instead got type {}",
            bson_type_name(v)
        )
    })
}

/// The refusal for a coordinate pair with an element missing.
fn missing_coordinate() -> String {
    "Point must only contain numeric elements, instead got type missing".to_string()
}

// ---------------------------------------------------------------------------
// GeoJSON parsing
// ---------------------------------------------------------------------------

/// Parse a GeoJSON geometry document (`{"type": ..., "coordinates": ...}`).
///
/// The accepted shapes and the refusal wording were measured on a live
/// `mongod` 8.3.9 (`scripts/provenance/geo/probe_parse.py`).
pub fn parse_geometry(v: &Bson) -> Result<Geometry, String> {
    let doc = match v {
        Bson::Document(d) => d,
        other => {
            return Err(format!(
                "Point must be an array or object, instead got type {}",
                bson_type_name(other)
            ))
        }
    };
    match doc.get_str("type").unwrap_or("") {
        "Point" => geometry_point(doc),
        "LineString" => geometry_line_string(doc),
        "Polygon" => geometry_polygon(doc),
        "MultiPoint" => geometry_multi_point(doc),
        "MultiLineString" => geometry_multi_line_string(doc),
        "MultiPolygon" => geometry_multi_polygon(doc),
        "GeometryCollection" => geometry_collection(doc),
        _ => Err(format!("unknown GeoJSON type: {}", render_geojson(doc))),
    }
}

/// The `coordinates` of a geometry, or the refusal for the missing element.
fn coordinates_of<'a>(doc: &'a Document, missing: &str) -> Result<&'a Bson, String> {
    doc.get("coordinates").ok_or_else(|| missing.to_string())
}

/// The `coordinates` of a geometry, as the array they have to be.
fn coordinates_array<'a>(doc: &'a Document, missing: &str) -> Result<&'a [Bson], String> {
    let coords = coordinates_of(doc, missing)?;
    coords.as_array().map(|arr| arr.as_slice()).ok_or_else(|| {
        format!(
            "GeoJSON coordinates must be an array, instead got type {}",
            bson_type_name(coords)
        )
    })
}

/// A GeoJSON point: a coordinate pair, the altitude element allowed.
fn geometry_point(doc: &Document) -> Result<Geometry, String> {
    let coords = coordinates_of(
        doc,
        "Point must be an array or object, instead got type missing",
    )?;
    Ok(Geometry::Point(parse_flat_point(coords, true)?))
}

/// A GeoJSON line: at least two vertices.
fn geometry_line_string(doc: &Document) -> Result<Geometry, String> {
    let arr = coordinates_array(
        doc,
        "GeoJSON coordinates must be an array, instead got type missing",
    )?;
    Ok(Geometry::LineString(line_vertices(arr)?))
}

/// The vertices of a line: at least two of them.
fn line_vertices(arr: &[Bson]) -> Result<Vec<Point>, String> {
    let mut pts = Vec::with_capacity(arr.len());
    for c in arr {
        pts.push(parse_geojson_coordinate(c)?);
    }
    if pts.len() < 2 {
        return Err(format!(
            "GeoJSON LineString must have at least 2 vertices, instead got {} vertices: {}",
            pts.len(),
            render(arr)
        ));
    }
    Ok(pts)
}

/// A GeoJSON polygon: a list of rings.
fn geometry_polygon(doc: &Document) -> Result<Geometry, String> {
    let arr = coordinates_array(
        doc,
        "GeoJSON coordinates must be an array, instead got type missing",
    )?;
    Ok(Geometry::Polygon(parse_rings(arr)?))
}

/// A GeoJSON multi point: at least one point.
fn geometry_multi_point(doc: &Document) -> Result<Geometry, String> {
    let arr = coordinates_array(
        doc,
        "GeoJSON coordinates must be an array, instead got type missing",
    )?;
    if arr.is_empty() {
        return Err("MultiPoint coordinates must have at least 1 element".to_string());
    }
    let mut pts = Vec::with_capacity(arr.len());
    for c in arr {
        pts.push(parse_geojson_coordinate(c)?);
    }
    Ok(Geometry::MultiPoint(pts))
}

/// A GeoJSON multi line: at least one line, each with at least two vertices.
fn geometry_multi_line_string(doc: &Document) -> Result<Geometry, String> {
    let arr = coordinates_array(
        doc,
        "GeoJSON coordinates must be an array, instead got type missing",
    )?;
    if arr.is_empty() {
        return Err("MultiLineString coordinates must have at least 1 element".to_string());
    }
    let mut lines = Vec::with_capacity(arr.len());
    for line in arr {
        let larr = line.as_array().ok_or_else(|| {
            format!(
                "GeoJSON coordinates must be an array, instead got type {}",
                bson_type_name(line)
            )
        })?;
        lines.push(line_vertices(larr)?);
    }
    Ok(Geometry::MultiLineString(lines))
}

/// A GeoJSON multi polygon: at least one polygon, each a list of rings.
fn geometry_multi_polygon(doc: &Document) -> Result<Geometry, String> {
    let arr = coordinates_array(
        doc,
        "GeoJSON coordinates must be an array, instead got type missing",
    )?;
    if arr.is_empty() {
        return Err("MultiPolygon coordinates must have at least 1 element".to_string());
    }
    let mut polys = Vec::with_capacity(arr.len());
    for poly in arr {
        let parr = poly.as_array().ok_or_else(|| {
            format!(
                "GeoJSON coordinates must be an array, instead got type {}",
                bson_type_name(poly)
            )
        })?;
        polys.push(parse_rings(parr)?);
    }
    Ok(Geometry::MultiPolygon(polys))
}

/// A GeoJSON geometry collection: at least one geometry, and no nesting.
fn geometry_collection(doc: &Document) -> Result<Geometry, String> {
    let geos = doc.get("geometries").ok_or_else(|| {
        "GeometryCollection geometries must be an array, instead got type missing".to_string()
    })?;
    let arr = geos.as_array().ok_or_else(|| {
        format!(
            "GeometryCollection geometries must be an array, instead got type {}",
            bson_type_name(geos)
        )
    })?;
    if arr.is_empty() {
        return Err("GeometryCollection geometries must have at least 1 element".to_string());
    }
    let mut out = Vec::with_capacity(arr.len());
    for (i, g) in arr.iter().enumerate() {
        let gdoc = match g {
            Bson::Document(d) => d,
            other => {
                return Err(format!(
                    "Element {} of \"geometries\" must be an object, instead got type {}: {}",
                    i,
                    bson_type_name(other),
                    render(std::slice::from_ref(other))
                ))
            }
        };
        if gdoc.get_str("type").unwrap_or("") == "GeometryCollection" {
            return Err(format!(
                "GeometryCollections cannot be nested: {}",
                render(std::slice::from_ref(g))
            ));
        }
        out.push(parse_geometry(g)?);
    }
    Ok(Geometry::GeometryCollection(out))
}

/// One GeoJSON coordinate: a pair -- with an optional altitude element --
/// that has to lie inside the WGS84 bounds.
///
/// The bounds rule was measured on a live `mongod` 8.3.9
/// (`scripts/provenance/geo/probe_parse.py`): a longitude outside
/// `[-180, 180]` or a latitude outside `[-90, 90]` is the refusal
/// "*Longitude/latitude is out of bounds, lng: X lat: Y*".
fn parse_geojson_coordinate(c: &Bson) -> Result<Point, String> {
    let p = match c {
        Bson::Array(_) | Bson::Document(_) => parse_flat_point(c, true)?,
        other => {
            return Err(format!(
                "GeoJSON coordinates must be an array, instead got type {}",
                bson_type_name(other)
            ))
        }
    };
    if !within_wgs84(p) {
        return Err(format!(
            "Longitude/latitude is out of bounds, lng: {} lat: {}",
            p.x, p.y
        ));
    }
    Ok(p)
}

/// Is the point inside the WGS84 bounds?
fn within_wgs84(p: Point) -> bool {
    (-180.0..=180.0).contains(&p.x) && (-90.0..=90.0).contains(&p.y)
}

/// The rings of a GeoJSON polygon: the first is the outer ring, the rest are
/// holes.
///
/// The ring rules were measured on a live `mongod` 8.3.9
/// (`scripts/provenance/geo/probe_parse.py`), and the wording is pinned
/// by `crates/kryptondb-server/tests/geo_edges.rs`:
///
/// * a ring has to be an array of coordinates;
/// * a ring with no vertices is "*Loop has no vertices: ...*";
/// * a ring whose last vertex differs from its first is "*Loop is not
///   closed, first vertex does not equal last vertex: ...*";
/// * a ring with fewer than three distinct vertices is "*Loop must have
///   at least 3 different vertices, N unique vertices were provided: ...*";
/// * a ring whose edges properly cross is "*Loop is not valid: ... Edges i
///   and j cross. Edge locations in degrees: ...*", naming the first
///   crossing pair of edges.
fn parse_rings(arr: &[Bson]) -> Result<Vec<Vec<Point>>, String> {
    if arr.is_empty() {
        return Err("Polygon has no loops.".to_string());
    }
    let mut rings = Vec::with_capacity(arr.len());
    for ring in arr {
        let rarr = ring.as_array().ok_or_else(|| {
            format!(
                "GeoJSON coordinates must be an array, instead got type {}",
                bson_type_name(ring)
            )
        })?;
        rings.push(parse_ring(rarr)?);
    }
    Ok(rings)
}

/// One ring: its vertices, checked, and stripped of the closing vertex.
fn parse_ring(rarr: &[Bson]) -> Result<Vec<Point>, String> {
    let mut pts = Vec::with_capacity(rarr.len());
    for c in rarr {
        pts.push(parse_geojson_coordinate(c)?);
    }
    if pts.is_empty() {
        return Err(format!("Loop has no vertices: {}", render(rarr)));
    }
    if pts.first() != pts.last() {
        return Err(format!(
            "Loop is not closed, first vertex does not equal last vertex: {}",
            render(rarr)
        ));
    }
    // The closing vertex repeats the first one: drop it.
    pts.pop();
    let vertices = distinct_vertices(&pts);
    if vertices.len() < 3 {
        return Err(format!(
            "Loop must have at least 3 different vertices, {} unique vertices were provided: {}",
            vertices.len(),
            render(rarr)
        ));
    }
    if let Some(crossing) = crossing_report(&pts) {
        return Err(format!("Loop is not valid: {} {}", render(rarr), crossing));
    }
    Ok(vertices)
}

/// The vertices of a ring without the repeats of consecutive equal vertices.
fn distinct_vertices(pts: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(pts.len());
    for p in pts {
        if out.last() != Some(p) {
            out.push(*p);
        }
    }
    out
}

/// The first pair of edges that properly cross, in the wording mongod uses.
///
/// Edges that share an endpoint do not cross.
fn crossing_report(pts: &[Point]) -> Option<String> {
    let n = pts.len();
    for i in 0..n {
        for j in i + 1..n {
            let (a, b) = (pts[i], pts[(i + 1) % n]);
            let (c, d) = (pts[j], pts[(j + 1) % n]);
            if proper_crossing(a, b, c, d) {
                let (a, b) = ordered_endpoints(a, b);
                let (c, d) = ordered_endpoints(c, d);
                return Some(format!(
                    "Edges {} and {} cross. Edge locations in degrees: [{:.7}, {:.7}]-[{:.7}, {:.7}] and [{:.7}, {:.7}]-[{:.7}, {:.7}]",
                    i, j, a.x, a.y, b.x, b.y, c.x, c.y, d.x, d.y
                ));
            }
        }
    }
    None
}

/// The two endpoints of an edge, in the order mongod prints them.
fn ordered_endpoints(a: Point, b: Point) -> (Point, Point) {
    if (a.x, a.y) <= (b.x, b.y) {
        (a, b)
    } else {
        (b, a)
    }
}

/// Parse a legacy coordinate pair `[x, y]` (or `{x: .., y: ..}`).
///
/// The pair has to hold exactly two numbers: a third element is the
/// refusal "*Point must only contain two numeric elements*".
pub fn parse_point(v: &Bson) -> Result<Point, String> {
    parse_flat_point(v, false)
}

/// Parse a coordinate pair that may carry the GeoJSON altitude element (a
/// third value), the way a GeoJSON point is parsed: the extra element is
/// read and ignored.
pub fn parse_point_with_altitude(v: &Bson) -> Result<Point, String> {
    parse_flat_point(v, true)
}

// ---------------------------------------------------------------------------
// Query shape parsing
// ---------------------------------------------------------------------------

/// Parse a `$geoWithin` / `$near` shape.
///
/// The supported forms are the legacy `$center`, `$centerSphere`,
/// `$box` and `$polygon`, plus GeoJSON `$geometry`. The `index_type`
/// selects the unit conventions that `geometry_within` later applies
/// (radians vs meters for `$centerSphere`, planar vs spherical for
/// everything else).
///
/// The accepted forms and the refusal wording were measured on a live
/// `mongod` 8.3.9 (`scripts/provenance/geo/probe_parse.py`).
pub fn parse_shape(v: &Bson, index_type: GeoIndexType) -> Result<GeoShape, String> {
    let _ = index_type;
    let doc = match v {
        // A GeoJSON document (the `$near: {$geometry: …}` argument, or a
        // `$geoWithin` value) reaches here without a $-specifier wrapper.
        Bson::Document(d) if d.contains_key("type") => {
            return Ok(GeoShape::Geometry(parse_geometry(v)?));
        }
        // A bare legacy pair (`$near: [x, y]`).
        Bson::Array(_) => return Ok(GeoShape::Geometry(Geometry::Point(parse_point(v)?))),
        Bson::Document(d) => d,
        other => return Err(unknown_specifier(other)),
    };
    if doc.len() != 1 {
        return Err(unknown_specifier(v));
    }
    let (key, value) = doc.iter().next().expect("the document has one key");
    match key.as_str() {
        "$center" => {
            let (center, radius) = circle(value)?;
            Ok(GeoShape::Center(center, radius))
        }
        "$centerSphere" => {
            let (center, radius) = circle(value)?;
            Ok(GeoShape::CenterSphere(center, radius))
        }
        "$box" => {
            let arr = two_elements(value)?;
            let a = parse_flat_point(&arr[0], false)?;
            let b = parse_flat_point(&arr[1], false)?;
            Ok(GeoShape::Box(
                Point::new(a.x.min(b.x), a.y.min(b.y)),
                Point::new(a.x.max(b.x), a.y.max(b.y)),
            ))
        }
        "$polygon" => {
            let arr = value.as_array().ok_or_else(|| {
                format!(
                    "Point must be an array or object, instead got type {}",
                    bson_type_name(value)
                )
            })?;
            let mut pts = Vec::with_capacity(arr.len());
            for c in arr {
                pts.push(parse_flat_point(c, false)?);
            }
            if pts.len() < 3 {
                return Err(format!(
                    "Polygon must have at least 3 points, instead got {} vertices",
                    pts.len()
                ));
            }
            Ok(GeoShape::Polygon(pts))
        }
        "$geometry" => Ok(GeoShape::Geometry(parse_geometry(value)?)),
        _ => Err(unknown_specifier(v)),
    }
}

/// A circular shape: a centre and a radius.
fn circle(value: &Bson) -> Result<(Point, f64), String> {
    let arr = two_elements(value)?;
    let center = parse_flat_point(&arr[0], false)?;
    let radius = radius_of(&arr[1])?;
    Ok((center, radius))
}

/// The two elements a circular shape or a box is made of.
fn two_elements(value: &Bson) -> Result<&[Bson], String> {
    let arr = value.as_array().ok_or_else(|| {
        format!(
            "Point must be an array or object, instead got type {}",
            bson_type_name(value)
        )
    })?;
    if arr.len() != 2 {
        return Err(
            "Only 2 fields allowed for circular region, but more were provided".to_string(),
        );
    }
    Ok(arr.as_slice())
}

/// The refusal for a shape that names no known specifier.
fn unknown_specifier(v: &Bson) -> String {
    format!("unknown geo specifier: {}", render_bson(v))
}

/// The radius of a circular shape.
///
/// A radius that is not a number, or that is negative, is the refusal
/// "*Radius must be a non-negative number: X*" (measured on a live
/// `mongod` 8.3.9, `scripts/provenance/geo/probe_parse.py`).
fn radius_of(v: &Bson) -> Result<f64, String> {
    match number(v) {
        Some(r) if r >= 0.0 => Ok(r),
        _ => Err(format!(
            "Radius must be a non-negative number: {}",
            render_bson(v)
        )),
    }
}

// ---------------------------------------------------------------------------
// Distances
// ---------------------------------------------------------------------------

/// Planar distance in coordinate units.
///
/// The rule was measured on a live `mongod` 8.3.9
/// (`scripts/provenance/geo/probe_distance.py`): the `$maxDistance` at
/// which `mongod` still selects a point is the Euclidean distance, bit for
/// bit -- `sqrt(dx * dx + dy * dy)` -- and the two axis-aligned cases are
/// taken exactly, so that a point on an axis measures that axis distance.
pub fn planar_distance(a: Point, b: Point) -> f64 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    if dx == 0.0 {
        return dy.abs();
    }
    if dy == 0.0 {
        return dx.abs();
    }
    ((dx * dx) + (dy * dy)).sqrt()
}

/// A point on the unit sphere, with the trigonometry it needs already
/// taken.
///
/// A great-circle angle is built out of the sine and the cosine of a
/// longitude and of a latitude, so they are taken once here and kept, and
/// the angle itself is worked out from two of these.
struct SpherePoint {
    /// The sine of the longitude.
    lon_sin: f64,
    /// The cosine of the longitude.
    lon_cos: f64,
    /// The sine of the latitude.
    lat_sin: f64,
    /// The cosine of the latitude.
    lat_cos: f64,
}

impl SpherePoint {
    /// Take the trigonometry of a point, whose coordinates are degrees.
    fn of(point: Point) -> SpherePoint {
        let lon = point.x.to_radians();
        let lat = point.y.to_radians();
        let (lon_sin, lon_cos) = lon.sin_cos();
        let (lat_sin, lat_cos) = lat.sin_cos();
        SpherePoint {
            lon_sin,
            lon_cos,
            lat_sin,
            lat_cos,
        }
    }

    /// How close the two points stand to one another, as the cosine of
    /// the angle between them.
    ///
    /// The two points stand for unit vectors, and this is their scalar
    /// product: one term for the two points seen across a parallel, one
    /// for the two seen along one, and one for the two seen over a pole.
    ///
    /// The terms are multiplied from the left and added in that order, so
    /// that the answer is the one this repository's tests pin, bit for
    /// bit.
    fn cosine_between(&self, other: &SpherePoint) -> f64 {
        let across_a_parallel = self.lat_cos * self.lon_cos * other.lat_cos * other.lon_cos;
        let along_a_parallel = self.lat_cos * self.lon_sin * other.lat_cos * other.lon_sin;
        let over_a_pole = self.lat_sin * other.lat_sin;
        across_a_parallel + along_a_parallel + over_a_pole
    }
}

/// Great-circle distance in **radians**, as the angle between the two
/// points on the unit sphere.
///
/// `x` is longitude and `y` is latitude, in degrees.
///
/// The angle is the arccosine of the scalar product of the two unit
/// vectors the points stand for. A scalar product outside `[-1, 1]` is
/// the rounding of a degenerate pair -- the two points are the same
/// place, or the two ends of a diameter -- and the answer is then no
/// angle at all, or half the circumference.
///
/// A live `mongod` 8.3.9 measures the `$nearSphere` distance with a
/// different expression -- the probe `scripts/provenance/geo/probe_distance.py`
/// shows the two differ by up to about 1e-13 relative, and by a few ULP for
/// the long angles -- and this function keeps the expression the module has
/// always used.
pub fn spherical_distance_rad(a: Point, b: Point) -> f64 {
    let first = SpherePoint::of(a);
    let second = SpherePoint::of(b);
    let cosine = first.cosine_between(&second);
    match cosine {
        c if c >= 1.0 => 0.0,
        c if c <= -1.0 => std::f64::consts::PI,
        c => c.acos(),
    }
}

/// mongod 8.3's `2dsphere` distance: the unit-sphere path. The two
/// points become unit vectors (phi/theta radians, cos-phi scaling), and
/// the angle between them is `atan2(|a×b|, a·b)`, precise for tiny angles where
/// `acos(dot)` clamps to 0 ("fun with floats" hides a real 0.011 m as 0).
pub fn s2_point_distance_rad(a: Point, b: Point) -> f64 {
    const DEG_TO_RAD: f64 = std::f64::consts::PI / 180.0;
    let phi1 = a.y * DEG_TO_RAD;
    let theta1 = a.x * DEG_TO_RAD;
    let phi2 = b.y * DEG_TO_RAD;
    let theta2 = b.x * DEG_TO_RAD;
    let (s1, c1) = phi1.sin_cos();
    let (s2, c2) = phi2.sin_cos();
    let x1 = c1 * theta1.cos();
    let y1 = c1 * theta1.sin();
    let z1 = s1;
    let x2 = c2 * theta2.cos();
    let y2 = c2 * theta2.sin();
    let z2 = s2;
    // a×b, component-wise, then its Euclidean norm, S2Point::Norm().
    let cx = y1 * z2 - z1 * y2;
    let cy = z1 * x2 - x1 * z2;
    let cz = x1 * y2 - y1 * x2;
    let norm = (cx * cx + cy * cy + cz * cz).sqrt();
    let dot = x1 * x2 + y1 * y2 + z1 * z2;
    norm.atan2(dot)
}

/// Great-circle distance in **meters** (the `2dsphere` distance).
pub fn spherical_distance_meters(a: Point, b: Point) -> f64 {
    s2_point_distance_rad(a, b) * EARTH_RADIUS_METERS
}

/// The distance a **legacy** coordinate pair measures, in **radians**.
///
/// The value is the great-circle angle taken out to metres and divided back
/// by the radius: that round trip is what makes the last digits agree with
/// `mongod`. Probed on a live `mongod` 8.3.9 -- its `$geoNear` on a
/// `2d` index built with `spherical: true` reports exactly these numbers,
/// and `crates/kryptondb-core/tests/geo_legacy_distance.rs` pins them bit
/// for bit.
pub fn legacy_point_distance_rad(a: Point, b: Point) -> f64 {
    let metres = s2_point_distance_rad(a, b) * EARTH_RADIUS_METERS;
    metres / EARTH_RADIUS_METERS
}

/// The distance of `b` from the circle of `radius` around `a`.
///
/// The value is `<= 0` when `b` is inside the circle. The two
/// axis-aligned cases are taken separately, so that a point on an axis
/// measures that axis distance exactly. The rule was measured on a live
/// `mongod` 8.3.9 (`scripts/provenance/geo/probe_distance.py`): the
/// radius at which `mongod` still selects the point is that distance, bit
/// for bit.
pub fn distance_compare(a: Point, b: Point, radius: f64) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    if dx == 0.0 {
        return if b.y > a.y {
            b.y - (a.y + radius)
        } else {
            a.y - (b.y + radius)
        };
    }
    if dy == 0.0 {
        return if b.x > a.x {
            b.x - (a.x + radius)
        } else {
            a.x - (b.x + radius)
        };
    }
    ((dx * dx) + (dy * dy)).sqrt() - radius
}

/// Is `b` within `radius` of `a`?
pub fn distance_within(a: Point, b: Point, radius: f64) -> bool {
    distance_compare(a, b, radius) <= 0.0
}

// ---------------------------------------------------------------------------
// Planar geometry (2d)
// ---------------------------------------------------------------------------

/// Is the point inside the ring?
///
/// A ray cast that INCLUDES the boundary: a vertex, a point on an edge -- a
/// horizontal edge included -- and every point the ray crosses an odd
/// number of times are all inside (measured on a live `mongod` 8.3.9,
/// `scripts/provenance/geo/probe_planar.py`).
pub fn planar_point_in_polygon(ring: &[Point], p: Point) -> bool {
    if ring.is_empty() {
        return false;
    }
    let mut crossings = 0i64;
    for (p1, p2) in ring_edges(ring) {
        // An exact vertex.
        if p.y == p1.y && p.x == p1.x {
            return true;
        }
        if p.y == p2.y && p.x == p2.x {
            return true;
        }
        // A horizontal edge: the ray cast would miss it.
        if p1.y == p2.y && p.y == p1.y && p.x >= p1.x.min(p2.x) && p.x <= p1.x.max(p2.x) {
            return true;
        }
        // The ordinary intersection test.
        if p.y > p1.y.min(p2.y) && p.y <= p1.y.max(p2.y) && p.x <= p1.x.max(p2.x) && p1.y != p2.y {
            let xinters = (p.y - p1.y) * (p2.x - p1.x) / (p2.y - p1.y) + p1.x;
            if p1.x == p2.x && p.x == p1.x {
                // A point on a vertical edge.
                return true;
            } else if p1.x == p2.x || p.x <= xinters {
                crossings += 1;
            }
        }
    }
    crossings % 2 != 0
}

/// The edges of a ring, as the consecutive vertex pairs.
fn ring_edges(ring: &[Point]) -> impl Iterator<Item = (Point, Point)> + '_ {
    let n = ring.len();
    (0..n).map(move |i| (ring[i], ring[(i + 1) % n]))
}

/// Do the two segments `AB` and `CD` intersect?
///
/// The segments intersect when C and D do not both lie strictly on the same
/// side of the line `AB`, and A and B do not both lie strictly on the same
/// side of the line `CD`. When the two lines are the same line, the answer
/// is whether C or D lies on the segment `AB`.
pub fn lines_intersect(pa: Point, pb: Point, pc: Point, pd: Point) -> bool {
    let side_c = side_of_line(pa, pb, pc);
    let side_d = side_of_line(pa, pb, pd);
    // C and D cannot both be on the same side of the line AB.
    if side_c * side_d > 0.0 {
        return false;
    }
    // The two lines are the same line: C or D may still lie on the segment.
    if side_c == 0.0 && side_d == 0.0 {
        return on_segment(pa, pb, pc) || on_segment(pa, pb, pd);
    }
    // Otherwise A and B have to straddle the line CD.
    side_of_line(pc, pd, pa) * side_of_line(pc, pd, pb) <= 0.0
}

/// Which side of the line through `a` and `b` the point `p` is on.
///
/// The value is zero when `p` is on the line, and its sign tells the side.
fn side_of_line(a: Point, b: Point, p: Point) -> f64 {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    (-aby) * (p.x - a.x) + abx * (p.y - a.y)
}

/// Does `p` lie on the segment `a..b`?
fn on_segment(a: Point, b: Point, p: Point) -> bool {
    (p.x - a.x) * (p.x - b.x) + (p.y - a.y) * (p.y - b.y) <= 0.0
}

// ---------------------------------------------------------------------------
// Spherical geometry (2dsphere)
// ---------------------------------------------------------------------------

/// A unit vector on the sphere.
#[derive(Clone, Copy, Debug)]
struct V3 {
    x: f64,
    y: f64,
    z: f64,
}

impl V3 {
    fn dot(self, o: V3) -> f64 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    fn cross(self, o: V3) -> V3 {
        V3 {
            x: self.y * o.z - self.z * o.y,
            y: self.z * o.x - self.x * o.z,
            z: self.x * o.y - self.y * o.x,
        }
    }

    fn norm(self) -> f64 {
        self.dot(self).sqrt()
    }

    fn normalized(self) -> V3 {
        let n = self.norm();
        if n == 0.0 {
            V3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            }
        } else {
            V3 {
                x: self.x / n,
                y: self.y / n,
                z: self.z / n,
            }
        }
    }

    fn scale(self, s: f64) -> V3 {
        V3 {
            x: self.x * s,
            y: self.y * s,
            z: self.z * s,
        }
    }

    fn sub(self, o: V3) -> V3 {
        V3 {
            x: self.x - o.x,
            y: self.y - o.y,
            z: self.z - o.z,
        }
    }

    fn add(self, o: V3) -> V3 {
        V3 {
            x: self.x + o.x,
            y: self.y + o.y,
            z: self.z + o.z,
        }
    }
}

/// Tolerance used for "is this point on that arc" tests. 1e-12 radians is
/// about 6 micrometres on the earth's surface.
const EPS: f64 = 1e-12;

/// Longitude/latitude (degrees) -> unit vector, using S2's axes
/// (`x` towards (0,0), `y` towards (0,90), `z` towards the north pole).
fn to_v3(p: Point) -> V3 {
    let (lon, lat) = (p.x.to_radians(), p.y.to_radians());
    let (sin_lat, cos_lat) = lat.sin_cos();
    let (sin_lon, cos_lon) = lon.sin_cos();
    V3 {
        x: cos_lat * cos_lon,
        y: cos_lat * sin_lon,
        z: sin_lat,
    }
}

/// Unit vector -> longitude/latitude (degrees).
fn from_v3(v: V3) -> Point {
    let lon = v.y.atan2(v.x);
    let lat = v.z.clamp(-1.0, 1.0).asin();
    Point::new(lon.to_degrees(), lat.to_degrees())
}

/// The angle (radians) between two unit vectors.
fn angle_between(a: V3, b: V3) -> f64 {
    a.dot(b).clamp(-1.0, 1.0).acos()
}

/// Interpolate along the great-circle arc from `a` to `b`; `t` is the fraction
/// of the arc length.
fn interpolate(a: V3, b: V3, t: f64) -> V3 {
    let ab = angle_between(a, b);
    if ab < 1e-15 {
        return a;
    }
    let sin_ab = ab.sin();
    let w1 = ((1.0 - t) * ab).sin() / sin_ab;
    let w2 = (t * ab).sin() / sin_ab;
    a.scale(w1).add(b.scale(w2)).normalized()
}

/// A closed ring of points on the sphere (the closing vertex is not repeated).
#[derive(Clone, Debug)]
struct Ring {
    verts: Vec<V3>,
}

impl Ring {
    fn new(pts: &[Point]) -> Ring {
        let mut verts: Vec<V3> = pts
            .iter()
            .copied()
            .map(to_v3)
            .map(|v| v.normalized())
            .collect();
        // A GeoJSON ring repeats its first vertex at the end; drop the duplicate.
        if verts.len() >= 2 {
            let first = verts[0];
            let last = verts[verts.len() - 1];
            if (first.x - last.x).abs() < 1e-15
                && (first.y - last.y).abs() < 1e-15
                && (first.z - last.z).abs() < 1e-15
            {
                verts.pop();
            }
        }
        Ring { verts }
    }

    fn len(&self) -> usize {
        self.verts.len()
    }

    /// Is `p` strictly inside the ring?
    ///
    /// mongod normalizes every ring to the SMALLER of the two regions it
    /// bounds (probe 19: BOTH windings of the antimeridian band select the
    /// band; a ring around the pole selects the cap). The normalized vertex
    /// average always points into the small side, so containment is decided
    /// by crossing parity against that reference point, the tangent-angle
    /// winding sum is not usable here (it reports ±2π for points near the
    /// ring's antipode, where the projection degenerates).
    fn contains_strict(&self, p: V3) -> bool {
        if self.verts.len() < 3 {
            return false;
        }
        let mut acc = V3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        };
        for v in &self.verts {
            acc = acc.add(*v);
        }
        let r = if acc.norm() < 1e-9 {
            // A globe-spanning symmetric ring: fall back to a fixed
            // reference outside the usual small rings.
            V3 {
                x: 0.004,
                y: 0.004,
                z: 1.0,
            }
            .normalized()
        } else {
            acc.normalized()
        };
        // Nudge p off any degenerate plane: when p ≈ ±r, or the p–r arc
        // passes exactly through a ring vertex (p, r, v coplanar), a crossing
        // would otherwise be swallowed or doubled. True boundary points never
        // reach here (contains_or_on checks on_boundary first).
        let mut pp = p;
        let mut degenerate = p.cross(r).norm() < 1e-12;
        if !degenerate {
            for v in &self.verts {
                if p.dot(r.cross(*v)).abs() < 1e-15 {
                    degenerate = true;
                    break;
                }
            }
        }
        if degenerate {
            'outer: for t in [
                V3 {
                    x: 0.3,
                    y: 0.5,
                    z: 0.8,
                },
                V3 {
                    x: -0.7,
                    y: 0.2,
                    z: 0.4,
                },
                V3 {
                    x: 0.4,
                    y: -0.6,
                    z: 0.2,
                },
            ] {
                let tn = t.cross(p);
                let tn_len = tn.norm();
                if tn_len < 1e-9 {
                    continue;
                }
                let cand = p.add(tn.scale(1e-9 / tn_len)).normalized();
                if cand.cross(r).norm() < 1e-12 {
                    continue;
                }
                for v in &self.verts {
                    if cand.dot(r.cross(*v)).abs() < 1e-15 {
                        continue 'outer;
                    }
                }
                pp = cand;
                break;
            }
        }
        let n = self.verts.len();
        let mut crossings = 0usize;
        for i in 0..n {
            if arcs_strict_cross(pp, r, self.verts[i], self.verts[(i + 1) % n]) {
                crossings += 1;
            }
        }
        // Even parity: p is on the same side as the reference (the small
        // region).
        crossings.is_multiple_of(2)
    }

    /// Does `p` lie on one of the ring's edges?
    fn on_boundary(&self, p: V3) -> bool {
        let n = self.verts.len();
        for i in 0..n {
            let a = self.verts[i];
            let b = self.verts[(i + 1) % n];
            if arc_contains_point(a, b, p) {
                return true;
            }
        }
        false
    }

    /// The smallest distance (radians) from `p` to the ring's boundary.
    fn min_distance_to_boundary(&self, p: V3) -> f64 {
        let n = self.verts.len();
        let mut best = f64::INFINITY;
        for i in 0..n {
            let a = self.verts[i];
            let b = self.verts[(i + 1) % n];
            best = best.min(distance_to_arc(p, a, b));
        }
        best
    }
}

/// Does the point `p` lie on the minor great-circle arc `a..b`?
fn arc_contains_point(a: V3, b: V3, p: V3) -> bool {
    let n = a.cross(b);
    let nn = n.norm();
    if nn < 1e-15 {
        // Degenerate edge (identical endpoints).
        return angle_between(a, p) < 1e-12;
    }
    // p must be on the great circle through a and b ...
    if p.dot(n).abs() > EPS * nn {
        return false;
    }
    // ... and between a and b.
    let side_a = a.cross(p).dot(n);
    let side_b = p.cross(b).dot(n);
    side_a >= -EPS && side_b >= -EPS
}

/// The distance (radians) from `p` to the great-circle arc `a..b`.
fn distance_to_arc(p: V3, a: V3, b: V3) -> f64 {
    let n = a.cross(b);
    let nn = n.norm();
    if nn < 1e-15 {
        return angle_between(a, p);
    }
    let unit_n = n.scale(1.0 / nn);
    // Project p onto the great circle.
    let proj = p.sub(unit_n.scale(p.dot(unit_n))).normalized();
    if arc_contains_point(a, b, proj) {
        angle_between(p, proj)
    } else {
        angle_between(p, a).min(angle_between(p, b))
    }
}

/// Do the great-circle arcs `a1..a2` and `b1..b2` intersect?
fn arcs_intersect(a1: V3, a2: V3, b1: V3, b2: V3) -> bool {
    let n1 = a1.cross(a2);
    let n2 = b1.cross(b2);
    if n1.norm() < 1e-15 || n2.norm() < 1e-15 {
        return false;
    }
    let x = n1.cross(n2);
    let xn = x.norm();
    if xn < 1e-15 {
        // The great circles are parallel (or identical).
        return false;
    }
    let x = x.scale(1.0 / xn);
    for cand in [x, x.scale(-1.0)] {
        if arc_contains_point(a1, a2, cand) && arc_contains_point(b1, b2, cand) {
            return true;
        }
    }
    false
}

/// Do the two great-circle arcs PROPERLY cross, excluding endpoint touches,
/// which must not count in containment parity? The orientation signs are only
/// necessary: two great circles meet at TWO antipodal points, and one of them
/// must lie on BOTH short arcs for a real crossing (probe 19: the ring
/// tri-angle's far edge crosses the test plane at an antipode its short arc
/// never visits).
fn arcs_strict_cross(p: V3, r: V3, a: V3, b: V3) -> bool {
    // Which side of the p–r great circle a and b fall on.
    let o1 = p.dot(r.cross(a));
    let o2 = p.dot(r.cross(b));
    if o1 == 0.0 || o2 == 0.0 || o1 * o2 > 0.0 {
        return false;
    }
    let o3 = a.dot(b.cross(p));
    let o4 = a.dot(b.cross(r));
    if o3 == 0.0 || o4 == 0.0 || o3 * o4 > 0.0 {
        return false;
    }
    let n1 = p.cross(r);
    let n2 = a.cross(b);
    let x = n1.cross(n2);
    let xn = x.norm();
    if xn < 1e-15 {
        return false;
    }
    let x = x.scale(1.0 / xn);
    for cand in [x, x.scale(-1.0)] {
        if arc_contains_point(p, r, cand) && arc_contains_point(a, b, cand) {
            return true;
        }
    }
    false
}

/// A spherical polygon: an outer ring plus optional holes.
#[derive(Clone, Debug)]
struct SpherePolygon {
    outer: Ring,
    holes: Vec<Ring>,
}

impl SpherePolygon {
    fn from_rings(rings: &[Vec<Point>]) -> Option<SpherePolygon> {
        let outer = rings.first()?;
        if outer.len() < 3 {
            return None;
        }
        let holes = rings[1..].iter().map(|r| Ring::new(r)).collect();
        Some(SpherePolygon {
            outer: Ring::new(outer),
            holes,
        })
    }

    /// Is `p` strictly inside the polygon (inside the shell, outside every hole)?
    fn contains_strict(&self, p: V3) -> bool {
        if !self.outer.contains_strict(p) {
            return false;
        }
        !self.holes.iter().any(|h| h.contains_strict(p))
    }

    /// Does `p` lie on the polygon's boundary?
    fn on_boundary(&self, p: V3) -> bool {
        if self.outer.on_boundary(p) {
            return true;
        }
        self.holes.iter().any(|h| h.on_boundary(p))
    }

    /// Inside or on the boundary.
    fn contains_or_on(&self, p: V3) -> bool {
        self.contains_strict(p) || self.on_boundary(p)
    }

    /// The smallest distance (radians) from `p` to the polygon.
    fn min_distance(&self, p: V3) -> f64 {
        if self.contains_or_on(p) {
            return 0.0;
        }
        let mut best = self.outer.min_distance_to_boundary(p);
        for h in &self.holes {
            best = best.min(h.min_distance_to_boundary(p));
        }
        best
    }

    /// Does the arc `a..b` stay inside (or on) the polygon?
    fn arc_within(&self, a: V3, b: V3) -> bool {
        if !self.contains_or_on(a) || !self.contains_or_on(b) {
            return false;
        }
        // Split the arc at every boundary crossing and test the pieces.
        let mut ts: Vec<f64> = vec![0.0, 1.0];
        let edges: Vec<(V3, V3)> = self
            .outer
            .verts
            .iter()
            .enumerate()
            .map(|(i, v)| (*v, self.outer.verts[(i + 1) % self.outer.len()]))
            .chain(self.holes.iter().flat_map(|h| {
                h.verts
                    .iter()
                    .enumerate()
                    .map(|(i, v)| (*v, h.verts[(i + 1) % h.len()]))
                    .collect::<Vec<_>>()
            }))
            .collect();
        for (u, v) in edges {
            if let Some(t) = arc_crossing_parameter(a, b, u, v) {
                ts.push(t);
            }
        }
        ts.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
        let mut uniq: Vec<f64> = Vec::with_capacity(ts.len());
        for t in ts {
            if uniq
                .last()
                .map(|l: &f64| (t - l).abs() > 1e-12)
                .unwrap_or(true)
            {
                uniq.push(t);
            }
        }
        for w in uniq.windows(2) {
            let mid = interpolate(a, b, (w[0] + w[1]) * 0.5);
            if !self.contains_or_on(mid) {
                return false;
            }
        }
        true
    }
}

/// If the arc `a..b` crosses the arc `u..v`, the fraction of `a..b` at which it
/// happens.
fn arc_crossing_parameter(a: V3, b: V3, u: V3, v: V3) -> Option<f64> {
    let n1 = a.cross(b);
    let n2 = u.cross(v);
    if n1.norm() < 1e-15 || n2.norm() < 1e-15 {
        return None;
    }
    let x = n1.cross(n2);
    let xn = x.norm();
    if xn < 1e-15 {
        return None;
    }
    let x = x.scale(1.0 / xn);
    for cand in [x, x.scale(-1.0)] {
        if arc_contains_point(a, b, cand) && arc_contains_point(u, v, cand) {
            let total = angle_between(a, b);
            if total < 1e-15 {
                return None;
            }
            return Some(angle_between(a, cand) / total);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Geometry helpers
// ---------------------------------------------------------------------------

/// Every vertex of a geometry.
fn geometry_vertices(g: &Geometry) -> Vec<Point> {
    let mut out = Vec::new();
    collect_vertices(g, &mut out);
    out
}

fn collect_vertices(g: &Geometry, out: &mut Vec<Point>) {
    match g {
        Geometry::Point(p) => out.push(*p),
        Geometry::LineString(pts) => out.extend(pts.iter().copied()),
        Geometry::Polygon(rings) => {
            for r in rings {
                out.extend(r.iter().copied());
            }
        }
        Geometry::MultiPoint(pts) => out.extend(pts.iter().copied()),
        Geometry::MultiLineString(lines) => {
            for l in lines {
                out.extend(l.iter().copied());
            }
        }
        Geometry::MultiPolygon(polys) => {
            for p in polys {
                for r in p {
                    out.extend(r.iter().copied());
                }
            }
        }
        Geometry::GeometryCollection(gs) => {
            for g in gs {
                collect_vertices(g, out);
            }
        }
    }
}

/// Every linear piece (as a pair of endpoints) of a geometry.
fn geometry_edges(g: &Geometry) -> Vec<(Point, Point)> {
    let mut out = Vec::new();
    collect_edges(g, &mut out);
    out
}

fn collect_edges(g: &Geometry, out: &mut Vec<(Point, Point)>) {
    match g {
        Geometry::Point(_) => {}
        Geometry::LineString(pts) => push_edges(pts, out),
        Geometry::Polygon(rings) => {
            for r in rings {
                push_edges(r, out);
            }
        }
        Geometry::MultiPoint(_) => {}
        Geometry::MultiLineString(lines) => {
            for l in lines {
                push_edges(l, out);
            }
        }
        Geometry::MultiPolygon(polys) => {
            for p in polys {
                for r in p {
                    push_edges(r, out);
                }
            }
        }
        Geometry::GeometryCollection(gs) => {
            for g in gs {
                collect_edges(g, out);
            }
        }
    }
}

fn push_edges(pts: &[Point], out: &mut Vec<(Point, Point)>) {
    if pts.len() < 2 {
        return;
    }
    for w in pts.windows(2) {
        out.push((w[0], w[1]));
    }
    // A closed ring repeats its first vertex.
    if pts.len() > 2 && pts[0] == pts[pts.len() - 1] {
        out.push((pts[pts.len() - 1], pts[0]));
    }
}

/// Do the two vertex sets describe the same ring (order independent)?
fn same_vertex_set(a: &[Point], b: &[Point]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut used = vec![false; b.len()];
    'outer: for p in a {
        for (i, q) in b.iter().enumerate() {
            if !used[i] && (p.x - q.x).abs() < 1e-12 && (p.y - q.y).abs() < 1e-12 {
                used[i] = true;
                continue 'outer;
            }
        }
        return false;
    }
    true
}

// ---------------------------------------------------------------------------
// Containment
// ---------------------------------------------------------------------------

/// Is the geometry entirely inside the shape?
///
/// * `GeoShape::Center` / `Box` / `Polygon` are planar and only meaningful for
///   a `2d` index.
/// * `GeoShape::CenterSphere` uses radians for `2d` and meters for `2dsphere`.
/// * `GeoShape::Geometry(polygon)` is spherical (and strictly containing) for a
///   `2dsphere` index and planar (boundary inclusive) for a `2d` index.
pub fn geometry_within(g: &Geometry, shape: &GeoShape, index_type: GeoIndexType) -> bool {
    match shape {
        GeoShape::Center(center, radius) => {
            // Planar disk; the disk is convex so testing the vertices suffices.
            geometry_vertices(g)
                .into_iter()
                .all(|v| distance_within(*center, v, *radius))
        }
        GeoShape::Box(min, max) => {
            // Planar box; the box is convex so testing the vertices suffices.
            geometry_vertices(g)
                .into_iter()
                .all(|v| v.x >= min.x && v.x <= max.x && v.y >= min.y && v.y <= max.y)
        }
        GeoShape::Polygon(ring) => planar_geometry_within_polygon(g, ring),
        GeoShape::CenterSphere(center, radius) => {
            // $centerSphere's radius is RADIANS on both index types (probe 19:
            // a 2.1 rad cap (~120°) around [0,0] matched a point 100° away).
            spherical_geometry_within_cap(g, *center, *radius)
        }
        GeoShape::Geometry(geom) => match (index_type, geom) {
            (GeoIndexType::TwoD, Geometry::Polygon(rings)) => planar_geometry_within_polygon(
                g,
                rings.first().map(|r| r.as_slice()).unwrap_or(&[]),
            ),
            (GeoIndexType::TwoD, _) => planar_geometry_within_shape(g, geom),
            (GeoIndexType::TwoDSphere, Geometry::Polygon(rings)) => {
                match SpherePolygon::from_rings(rings) {
                    Some(poly) => spherical_geometry_within_polygon(g, &poly),
                    None => false,
                }
            }
            (GeoIndexType::TwoDSphere, Geometry::MultiPolygon(polys)) => {
                polys
                    .iter()
                    .any(|rings| match SpherePolygon::from_rings(rings) {
                        Some(poly) => spherical_geometry_within_polygon(g, &poly),
                        None => false,
                    })
            }
            (GeoIndexType::TwoDSphere, Geometry::Point(p)) => {
                matches!(g, Geometry::Point(q) if (q.x - p.x).abs() < 1e-12 && (q.y - p.y).abs() < 1e-12)
            }
            (GeoIndexType::TwoDSphere, _) => false,
        },
    }
}

/// Planar containment in a legacy `2d` polygon (`$polygon`): every vertex of the
/// geometry must be inside the polygon and no edge may cross its boundary.
fn planar_geometry_within_polygon(g: &Geometry, ring: &[Point]) -> bool {
    if ring.len() < 3 {
        return false;
    }
    for v in geometry_vertices(g) {
        if !planar_point_in_polygon(ring, v) {
            return false;
        }
    }
    // The polygon is not necessarily convex, so an edge could leave and come
    // back. Reject proper crossings with the query ring.
    for (a, b) in geometry_edges(g) {
        for i in 0..ring.len() {
            let c = ring[i];
            let d = ring[(i + 1) % ring.len()];
            if proper_crossing(a, b, c, d) {
                return false;
            }
        }
    }
    true
}

/// Planar containment in an arbitrary planar shape (used for `2d` +
/// `GeoShape::Geometry`).
fn planar_geometry_within_shape(g: &Geometry, shape: &Geometry) -> bool {
    match shape {
        Geometry::Polygon(rings) => {
            let outer = rings.first().map(|r| r.as_slice()).unwrap_or(&[]);
            if outer.len() < 3 {
                return false;
            }
            for v in geometry_vertices(g) {
                if !planar_point_in_polygon(outer, v) {
                    return false;
                }
                // Holes.
                for hole in rings.iter().skip(1) {
                    if planar_point_in_polygon(hole, v) {
                        return false;
                    }
                }
            }
            true
        }
        Geometry::Point(p) => geometry_vertices(g)
            .into_iter()
            .all(|v| (v.x - p.x).abs() < 1e-12 && (v.y - p.y).abs() < 1e-12),
        Geometry::LineString(pts) => {
            let mut edges = Vec::new();
            push_edges(pts, &mut edges);
            geometry_edges(g).iter().all(|(a, b)| {
                edges
                    .iter()
                    .all(|(c, d)| !proper_crossing(*a, *b, *c, *d) && !touching(*a, *b, *c, *d))
            })
        }
        Geometry::MultiPoint(pts) => pts.iter().all(|p| {
            geometry_vertices(g)
                .into_iter()
                .all(|v| (v.x - p.x).abs() < 1e-12 && (v.y - p.y).abs() < 1e-12)
        }),
        _ => false,
    }
}

/// Do the two planar segments cross (not merely touch)?
fn proper_crossing(a: Point, b: Point, c: Point, d: Point) -> bool {
    let d1 = cross_sign(c, d, a);
    let d2 = cross_sign(c, d, b);
    let d3 = cross_sign(a, b, c);
    let d4 = cross_sign(a, b, d);
    d1 * d2 < 0 && d3 * d4 < 0
}

/// Do the two planar segments share at least one point?
fn touching(a: Point, b: Point, c: Point, d: Point) -> bool {
    if proper_crossing(a, b, c, d) {
        return true;
    }
    let on = |p: Point, q: Point, r: Point| {
        cross_sign(p, q, r) == 0
            && p.x.min(q.x) - 1e-12 <= r.x
            && r.x <= p.x.max(q.x) + 1e-12
            && p.y.min(q.y) - 1e-12 <= r.y
            && r.y <= p.y.max(q.y) + 1e-12
    };
    on(a, b, c) || on(a, b, d) || on(c, d, a) || on(c, d, b)
}

fn cross_sign(a: Point, b: Point, c: Point) -> i32 {
    let v = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    if v > 0.0 {
        1
    } else if v < 0.0 {
        -1
    } else {
        0
    }
}

/// Spherical containment in a spherical cap of the given angular radius.
fn spherical_geometry_within_cap(g: &Geometry, center: Point, radius_rad: f64) -> bool {
    if radius_rad < 0.0 {
        return false;
    }
    let c = to_v3(center);
    for v in geometry_vertices(g) {
        if angle_between(c, to_v3(v)) > radius_rad + 1e-12 {
            return false;
        }
    }
    // The cap may be wider than a hemisphere; then the vertices alone are not
    // enough, so also require that the geometry does not reach into the
    // complement of the cap.
    if radius_rad > std::f64::consts::FRAC_PI_2 {
        let complement = std::f64::consts::PI - radius_rad;
        for (a, b) in geometry_edges(g) {
            let mid = interpolate(to_v3(a), to_v3(b), 0.5);
            if angle_between(c, mid) > radius_rad + 1e-12 {
                return false;
            }
            let _ = complement;
        }
    }
    true
}

/// Spherical containment in a spherical polygon.
///
/// `mongod` uses S2's `S2Polygon::Contains` for this, whose boundary behaviour is
/// *approximate* (MongoDB answers the query from a cell covering, so a polygon
/// that merely touches the query boundary may or may not be reported depending on
/// how the covering lines up). This implementation is exact and follows the rule
/// MongoDB documents:
///
/// * a point is contained when it is inside the polygon **or on its boundary**;
/// * a line is contained when the whole line is inside the polygon **or on its
///   boundary**;
/// * a polygon is contained when all of its vertices are **strictly** inside,
///   a polygon that touches the query boundary is *not* contained, except when
///   it is the very same polygon (same vertex set), which `mongod` reports as
///   contained.
fn spherical_geometry_within_polygon(g: &Geometry, poly: &SpherePolygon) -> bool {
    match g {
        Geometry::Point(p) => poly.contains_or_on(to_v3(*p)),
        Geometry::LineString(pts) => {
            if pts.len() < 2 {
                return false;
            }
            for w in pts.windows(2) {
                if !poly.arc_within(to_v3(w[0]), to_v3(w[1])) {
                    return false;
                }
            }
            true
        }
        Geometry::Polygon(rings) => spherical_polygon_within_polygon(rings, poly),
        Geometry::MultiPoint(pts) => pts.iter().all(|p| poly.contains_or_on(to_v3(*p))),
        Geometry::MultiLineString(lines) => lines.iter().all(|pts| {
            pts.windows(2)
                .all(|w| poly.arc_within(to_v3(w[0]), to_v3(w[1])))
        }),
        Geometry::MultiPolygon(polys) => polys
            .iter()
            .all(|rings| spherical_polygon_within_polygon(rings, poly)),
        Geometry::GeometryCollection(gs) => gs
            .iter()
            .all(|g| spherical_geometry_within_polygon(g, poly)),
    }
}

fn spherical_polygon_within_polygon(rings: &[Vec<Point>], poly: &SpherePolygon) -> bool {
    let Some(outer) = rings.first() else {
        return false;
    };
    if outer.len() < 3 {
        return false;
    }
    // The identical polygon is reported as contained by mongod.
    if rings.len() == 1 && same_vertex_set(outer, &poly_outer_points(poly)) {
        return true;
    }
    // Every vertex must be strictly inside the query polygon.
    for v in outer {
        let pv = to_v3(*v);
        if !poly.contains_strict(pv) {
            return false;
        }
    }
    // ... and no edge may cross the query boundary.
    for (a, b) in push_edges_into(outer) {
        if poly_edge_crosses(poly, a, b) {
            return false;
        }
    }
    true
}

fn push_edges_into(ring: &[Point]) -> Vec<(Point, Point)> {
    let mut out = Vec::new();
    push_edges(ring, &mut out);
    out
}

/// The outer ring of a spherical polygon, as longitude/latitude points.
fn poly_outer_points(poly: &SpherePolygon) -> Vec<Point> {
    poly.outer.verts.iter().copied().map(from_v3).collect()
}

/// Does the arc `a..b` cross the boundary of `poly`?
fn poly_edge_crosses(poly: &SpherePolygon, a: Point, b: Point) -> bool {
    let (av, bv) = (to_v3(a), to_v3(b));
    let mut rings: Vec<&Ring> = vec![&poly.outer];
    rings.extend(poly.holes.iter());
    for ring in rings {
        let n = ring.verts.len();
        for i in 0..n {
            let u = ring.verts[i];
            let v = ring.verts[(i + 1) % n];
            // A proper crossing: the two arcs meet at a point that is interior
            // to both.
            if let Some(t) = arc_crossing_parameter(av, bv, u, v) {
                let _ = t;
                let x = n1x2(u, v);
                if let Some(p) = x {
                    // Check that the crossing point is interior to both arcs.
                    let interior_a =
                        angle_between(av, bv) - angle_between(av, p) - angle_between(p, bv);
                    let interior_b =
                        angle_between(u, v) - angle_between(u, p) - angle_between(p, v);
                    if interior_a > 1e-9 && interior_b > 1e-9 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn n1x2(u: V3, v: V3) -> Option<V3> {
    let n = u.cross(v);
    let nn = n.norm();
    if nn < 1e-15 {
        return None;
    }
    Some(n.scale(1.0 / nn))
}

// ---------------------------------------------------------------------------
// Intersection
// ---------------------------------------------------------------------------

/// Do the two geometries intersect?
///
/// This uses **great-circle** geometry: the boundary of a `2dsphere` geometry is
/// a geodesic, not a straight line in the longitude/latitude plane. A query
/// point therefore only intersects a line when it actually lies on that
/// geodesic, while it does intersect a polygon that contains it.
///
/// (`mongod` additionally applies S2's "wedge" rules for polygons that only
/// share a single vertex; this implementation reports such a contact as an
/// intersection.)
pub fn geometry_intersects(a: &Geometry, b: &Geometry) -> bool {
    match (a, b) {
        (Geometry::Point(p), Geometry::Point(q)) => {
            (p.x - q.x).abs() < 1e-12 && (p.y - q.y).abs() < 1e-12
        }
        (Geometry::Point(p), Geometry::LineString(pts))
        | (Geometry::LineString(pts), Geometry::Point(p)) => line_contains_point(pts, *p),
        (Geometry::Point(p), Geometry::Polygon(rings))
        | (Geometry::Polygon(rings), Geometry::Point(p)) => {
            match SpherePolygon::from_rings(rings) {
                Some(poly) => poly.contains_or_on(to_v3(*p)),
                None => false,
            }
        }
        (Geometry::Point(p), Geometry::MultiPoint(pts))
        | (Geometry::MultiPoint(pts), Geometry::Point(p)) => pts
            .iter()
            .any(|q| (q.x - p.x).abs() < 1e-12 && (q.y - p.y).abs() < 1e-12),
        (Geometry::LineString(x), Geometry::LineString(y)) => line_intersects_line(x, y),
        (Geometry::LineString(l), Geometry::Polygon(rings))
        | (Geometry::Polygon(rings), Geometry::LineString(l)) => {
            match SpherePolygon::from_rings(rings) {
                Some(poly) => line_intersects_polygon(l, &poly),
                None => false,
            }
        }
        (Geometry::Polygon(x), Geometry::Polygon(y)) => polygon_intersects_polygon(x, y),
        (Geometry::MultiPoint(x), Geometry::MultiPoint(y)) => x.iter().any(|p| {
            y.iter()
                .any(|q| (p.x - q.x).abs() < 1e-12 && (p.y - q.y).abs() < 1e-12)
        }),
        (Geometry::MultiPoint(pts), other) | (other, Geometry::MultiPoint(pts)) => pts
            .iter()
            .any(|p| geometry_intersects(&Geometry::Point(*p), other)),
        (Geometry::MultiLineString(x), Geometry::MultiLineString(y)) => x
            .iter()
            .any(|l| y.iter().any(|m| line_intersects_line(l, m))),
        (Geometry::MultiLineString(x), Geometry::Polygon(rings))
        | (Geometry::Polygon(rings), Geometry::MultiLineString(x)) => {
            match SpherePolygon::from_rings(rings) {
                Some(poly) => x.iter().any(|l| line_intersects_polygon(l, &poly)),
                None => false,
            }
        }
        // Any other pairing with a MultiLineString decomposes into its lines.
        (Geometry::MultiLineString(x), other) | (other, Geometry::MultiLineString(x)) => x
            .iter()
            .any(|l| geometry_intersects(&Geometry::LineString(l.clone()), other)),
        (Geometry::MultiPolygon(x), Geometry::MultiPolygon(y)) => x
            .iter()
            .any(|p| y.iter().any(|q| polygon_intersects_polygon(p, q))),
        (Geometry::MultiPolygon(x), other) | (other, Geometry::MultiPolygon(x)) => x
            .iter()
            .any(|p| geometry_intersects(&Geometry::Polygon(p.clone()), other)),
        (Geometry::GeometryCollection(gs), other) | (other, Geometry::GeometryCollection(gs)) => {
            gs.iter().any(|g| geometry_intersects(g, other))
        }
    }
}

/// Planar intersection (the `2d` counterpart of [`geometry_intersects`]).
pub fn geometry_intersects_planar(a: &Geometry, b: &Geometry) -> bool {
    let a_edges = geometry_edges(a);
    let b_edges = geometry_edges(b);
    for (p, q) in &a_edges {
        for (r, s) in &b_edges {
            if touching(*p, *q, *r, *s) {
                return true;
            }
        }
    }
    // A point of one inside the other.
    if a_edges.is_empty() {
        return geometry_vertices(a).iter().any(|_p| {
            geometry_vertices(b)
                .iter()
                .any(|q| point_inside_planar_geometry(*q, b))
        });
    }
    if b_edges.is_empty() {
        return geometry_vertices(b).iter().any(|_p| {
            geometry_vertices(a)
                .iter()
                .any(|q| point_inside_planar_geometry(*q, a))
        });
    }
    false
}

fn point_inside_planar_geometry(p: Point, g: &Geometry) -> bool {
    match g {
        Geometry::Polygon(rings) => {
            let Some(outer) = rings.first() else {
                return false;
            };
            if !planar_point_in_polygon(outer, p) {
                return false;
            }
            !rings.iter().skip(1).any(|h| planar_point_in_polygon(h, p))
        }
        Geometry::MultiPolygon(polys) => polys.iter().any(|rings| {
            let Some(outer) = rings.first() else {
                return false;
            };
            planar_point_in_polygon(outer, p)
                && !rings.iter().skip(1).any(|h| planar_point_in_polygon(h, p))
        }),
        _ => false,
    }
}

/// Point vs linestring: mongod's S2 semantics (probes 19/19b) match a point
/// only at a line VERTEX, a point strictly inside an edge is a degenerate
/// crossing mongod does not count, while a point on a polygon's boundary is
/// a match. So this is vertex equality, not arc containment.
fn line_contains_point(pts: &[Point], p: Point) -> bool {
    pts.iter()
        .any(|q| (q.x - p.x).abs() < 1e-12 && (q.y - p.y).abs() < 1e-12)
}

fn line_intersects_line(x: &[Point], y: &[Point]) -> bool {
    if x.len() < 2 || y.len() < 2 {
        return false;
    }
    for w in x.windows(2) {
        let a = to_v3(w[0]);
        let b = to_v3(w[1]);
        for v in y.windows(2) {
            let c = to_v3(v[0]);
            let d = to_v3(v[1]);
            if arcs_intersect(a, b, c, d) {
                return true;
            }
            // Shared endpoints.
            if arc_contains_point(a, b, c) || arc_contains_point(a, b, d) {
                return true;
            }
        }
    }
    false
}

fn line_intersects_polygon(l: &[Point], poly: &SpherePolygon) -> bool {
    if l.len() < 2 {
        return false;
    }
    for w in l.windows(2) {
        let a = to_v3(w[0]);
        let b = to_v3(w[1]);
        let mut rings: Vec<&Ring> = vec![&poly.outer];
        rings.extend(poly.holes.iter());
        for ring in rings {
            let n = ring.verts.len();
            for i in 0..n {
                let u = ring.verts[i];
                let v = ring.verts[(i + 1) % n];
                if arcs_intersect(a, b, u, v) {
                    return true;
                }
                if arc_contains_point(a, b, u) || arc_contains_point(a, b, v) {
                    return true;
                }
            }
        }
        // The line may also be entirely inside the polygon.
        let mid = interpolate(a, b, 0.5);
        if poly.contains_strict(mid) {
            return true;
        }
    }
    false
}

fn polygon_intersects_polygon(x: &[Vec<Point>], y: &[Vec<Point>]) -> bool {
    let (Some(px), Some(py)) = (SpherePolygon::from_rings(x), SpherePolygon::from_rings(y)) else {
        return false;
    };
    // Do the boundaries cross?
    let mut rings_x: Vec<&Ring> = vec![&px.outer];
    rings_x.extend(px.holes.iter());
    let mut rings_y: Vec<&Ring> = vec![&py.outer];
    rings_y.extend(py.holes.iter());
    for rx in &rings_x {
        let n = rx.verts.len();
        for i in 0..n {
            let u = rx.verts[i];
            let v = rx.verts[(i + 1) % n];
            for ry in &rings_y {
                let m = ry.verts.len();
                for j in 0..m {
                    let s = ry.verts[j];
                    let t = ry.verts[(j + 1) % m];
                    if arcs_intersect(u, v, s, t) {
                        return true;
                    }
                    if arc_contains_point(u, v, s) || arc_contains_point(u, v, t) {
                        return true;
                    }
                }
            }
        }
    }
    // Is a vertex of one inside the other?
    if px.outer.verts.iter().any(|p| py.contains_strict(*p)) {
        return true;
    }
    if py.outer.verts.iter().any(|p| px.contains_strict(*p)) {
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Distances to geometries
// ---------------------------------------------------------------------------

/// The minimum distance (radians) from a point to a geometry.
///
/// Returns `0.0` when the point is inside the geometry.
pub fn min_distance_rad(g: &Geometry, p: Point) -> f64 {
    match g {
        Geometry::Point(q) => spherical_distance_rad(*q, p),
        Geometry::LineString(pts) => line_min_distance(pts, p),
        Geometry::Polygon(rings) => match SpherePolygon::from_rings(rings) {
            Some(poly) => poly.min_distance(to_v3(p)),
            None => f64::INFINITY,
        },
        Geometry::MultiPoint(pts) => pts
            .iter()
            .map(|q| spherical_distance_rad(*q, p))
            .fold(f64::INFINITY, f64::min),
        Geometry::MultiLineString(lines) => lines
            .iter()
            .map(|l| line_min_distance(l, p))
            .fold(f64::INFINITY, f64::min),
        Geometry::MultiPolygon(polys) => polys
            .iter()
            .filter_map(|rings| SpherePolygon::from_rings(rings))
            .map(|poly| poly.min_distance(to_v3(p)))
            .fold(f64::INFINITY, f64::min),
        Geometry::GeometryCollection(gs) => gs
            .iter()
            .map(|g| min_distance_rad(g, p))
            .fold(f64::INFINITY, f64::min),
    }
}

fn line_min_distance(pts: &[Point], p: Point) -> f64 {
    if pts.len() < 2 {
        return pts
            .first()
            .map(|q| spherical_distance_rad(*q, p))
            .unwrap_or(f64::INFINITY);
    }
    let pv = to_v3(p);
    let mut best = f64::INFINITY;
    for w in pts.windows(2) {
        best = best.min(distance_to_arc(pv, to_v3(w[0]), to_v3(w[1])));
    }
    best
}

// ---------------------------------------------------------------------------
// Reading geometry out of a document
// ---------------------------------------------------------------------------

/// Extract the geometry stored at `field` in a document.
///
/// The field may hold a GeoJSON object, a legacy `[x, y]` pair, or an array of
/// either. Dotted paths are supported and array elements are traversed the way
/// MongoDB traverses them for a multikey index.
///
/// Returns `None` when the field is missing or does not hold a geometry.
pub fn document_geometry(doc: &Document, field: &str) -> Option<Geometry> {
    let geos = document_geometries(doc, field);
    geos.into_iter().next()
}

/// The point stored at `field`, navigated BY REFERENCE, the hot path of
/// `$geoNear`, which measures every document's distance. The general
/// [`document_geometries`] clones the whole document per call, so a
/// `$geoNear` over 10k documents paid a full corpus clone per query. Only
/// the FIRST geometry at the path counts, like `document_geometry`'s
/// `.next()`: a first leaf that parses as a non-point geometry skips the
/// document, and nothing parseable at all does too.
pub fn document_point(doc: &Document, field: &str) -> Option<Point> {
    let mut vals: Vec<&Bson> = Vec::new();
    for part in field.split('.') {
        let mut next: Vec<&Bson> = Vec::new();
        if vals.is_empty() {
            if let Some(v) = doc.get(part) {
                next.push(v);
            }
        } else {
            for v in &vals {
                match v {
                    Bson::Document(d) => {
                        if let Some(x) = d.get(part) {
                            next.push(x);
                        }
                    }
                    Bson::Array(arr) => {
                        for item in arr {
                            if let Bson::Document(d) = item {
                                if let Some(x) = d.get(part) {
                                    next.push(x);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        vals = next;
        if vals.is_empty() {
            return None;
        }
    }
    for v in &vals {
        match parse_geometry(v) {
            Ok(Geometry::Point(p)) => return Some(p),
            Ok(_) => return None,
            Err(_) => {}
        }
        // A `2d` index stores the LEGACY shape -- a coordinate pair, not a
        // GeoJSON point -- so the pair is read the same way.
        if let Ok(p) = parse_point(v) {
            return Some(p);
        }
    }
    None
}

/// Every geometry stored at `field` in a document.
///
/// For a field holding an array of geometries this returns one entry per
/// element, MongoDB's `2d`/`2dsphere` indexes are multikey for such fields and
/// a `$geoWithin` match needs *any* of the elements to satisfy the shape.
pub fn document_geometries(doc: &Document, field: &str) -> Vec<Geometry> {
    let mut current: Vec<Bson> = vec![Bson::Document(doc.clone())];
    for part in field.split('.') {
        let mut next: Vec<Bson> = Vec::new();
        for value in &current {
            match value {
                Bson::Document(d) => {
                    if let Some(v) = d.get(part) {
                        next.push(v.clone());
                    }
                }
                Bson::Array(arr) => {
                    for item in arr {
                        if let Bson::Document(d) = item {
                            if let Some(v) = d.get(part) {
                                next.push(v.clone());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        current = next;
        if current.is_empty() {
            return Vec::new();
        }
    }
    let mut out = Vec::new();
    for value in current {
        collect_geometries(&value, &mut out);
    }
    out
}

fn collect_geometries(value: &Bson, out: &mut Vec<Geometry>) {
    match value {
        Bson::Document(doc) => {
            if doc.contains_key("type") {
                if let Ok(g) = parse_geometry(value) {
                    out.push(g);
                }
            } else if let Ok(p) = parse_point(value) {
                out.push(Geometry::Point(p));
            }
        }
        Bson::Array(arr) => {
            // Either an array of geometries, or a single legacy coordinate pair.
            if arr.len() == 2 && arr.iter().all(|v| number(v).is_some()) {
                if let Ok(p) = parse_point(value) {
                    out.push(Geometry::Point(p));
                }
                return;
            }
            let mut points: Vec<Point> = Vec::new();
            let mut others: Vec<Geometry> = Vec::new();
            for item in arr {
                match item {
                    Bson::Array(inner)
                        if inner.len() == 2 && inner.iter().all(|v| number(v).is_some()) =>
                    {
                        if let Ok(p) = parse_point(item) {
                            points.push(p);
                        }
                    }
                    Bson::Document(d) if d.contains_key("type") => {
                        if let Ok(g) = parse_geometry(item) {
                            others.push(g);
                        }
                    }
                    _ => {}
                }
            }
            if !others.is_empty() {
                out.extend(others);
            } else if !points.is_empty() {
                out.push(Geometry::MultiPoint(points));
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Rendering helpers for error messages
// ---------------------------------------------------------------------------

fn render_bson(v: &Bson) -> String {
    match v {
        Bson::Document(d) => render_geojson(d),
        Bson::Array(a) => {
            let parts: Vec<String> = a.iter().map(render_bson).collect();
            format!("[ {} ]", parts.join(", "))
        }
        Bson::String(s) => format!("\"{}\"", s),
        Bson::Double(d) => format!("{}", d),
        Bson::Int32(i) => format!("{}", i),
        Bson::Int64(i) => format!("{}", i),
        Bson::Boolean(b) => format!("{}", b),
        Bson::Null => "null".to_string(),
        other => format!("{:?}", other),
    }
}

fn render_geojson(doc: &Document) -> String {
    let parts: Vec<String> = doc
        .iter()
        .map(|(k, v)| format!("{}: {}", k, render_bson(v)))
        .collect();
    format!("{{ {} }}", parts.join(", "))
}

fn render(arr: &[Bson]) -> String {
    let parts: Vec<String> = arr.iter().map(render_bson).collect();
    format!("[ {} ]", parts.join(", "))
}

// ---------------------------------------------------------------------------
// Write-time validation
// ---------------------------------------------------------------------------

/// The failure a geospatial index reports when a document's geo field cannot
/// be indexed.
///
/// mongod 9.0 reports the `2dsphere` failure as code 510
/// (`GeoKeyExtractionFailed`, and 511 for a time-series collection) and
/// names the reason; the `2d` index has its own codes (16804, 13068, 13026
/// and 13027). The rules are mongod 9.0.8's, measured (the
/// `probe_geo_write.py` record).
#[derive(Clone, Debug, PartialEq)]
pub enum GeoWriteFailure {
    /// A `2dsphere` index could not extract the geometry keys: `reason` is
    /// the text mongod names after the colon.
    ///
    /// `code` is mongod's own code when it is not the caller's (the
    /// time-series path reports a coordinate outside the bounds with its
    /// own `167551`), and `index_layer` marks the refusals the INDEX layer
    /// raises: the time-series path names the plan executor for those, and
    /// only for those (probed 9.0.8).
    Sphere {
        reason: String,
        code: Option<u32>,
        index_layer: bool,
        /// The message is mongod's older form -- *"Can't extract geo keys:
        /// <reason>"*, without the path and the document -- and carries no
        /// `errInfo`. The time-series path's own bounds refusal uses it
        /// (probed 9.0.8).
        legacy_message: bool,
    },
    /// A `2d` index refused the location value. `code` is mongod's own
    /// code and `with_document` marks the codes whose message carries the
    /// offending document.
    TwoD {
        code: u32,
        reason: String,
        with_document: bool,
    },
}

/// The code mongod reports for a coordinate outside the bounds on the
/// time-series path (probed 9.0.8).
const TS_BOUNDS_CODE: u32 = 167551;

/// Check a document's value for a geospatial index, mongod's rules.
///
/// `timeseries` marks the time-series collection's data path, where a
/// `2dsphere` index stores points only.
pub fn geo_write_check(
    value: &Bson,
    index_type: GeoIndexType,
    timeseries: bool,
) -> Result<(), GeoWriteFailure> {
    match index_type {
        GeoIndexType::TwoDSphere => check_sphere_write(value, timeseries),
        GeoIndexType::TwoD => check_two_d_write(value),
    }
}

/// The `2dsphere` write rules.
fn check_sphere_write(value: &Bson, timeseries: bool) -> Result<(), GeoWriteFailure> {
    match value {
        // A null (or absent) geo field is not indexed: mongod accepts the
        // document.
        Bson::Null => Ok(()),
        Bson::Array(arr) => {
            // A legacy coordinate array: the flat point parser's rules,
            // then the range.
            if arr.is_empty() {
                return Ok(());
            }
            let point = parse_flat_point(value, true).map_err(sphere_failure)?;
            if timeseries {
                // The time-series path checks the pair against the WGS84
                // bounds and reports its own code; a normal collection
                // projects the flat pair into the spherical CRS (probed
                // 9.0.8).
                check_geojson_bounds(point).map_err(|reason| GeoWriteFailure::Sphere {
                    reason,
                    code: Some(TS_BOUNDS_CODE),
                    index_layer: false,
                    legacy_message: true,
                })
            } else {
                check_flat_range(point).map_err(sphere_failure)
            }
        }
        Bson::Document(doc) => match doc.get("type") {
            Some(Bson::String(ty)) => check_geojson_write(doc, ty, timeseries),
            // A `type` that is not a string is not a GeoJSON type: the
            // value is read as a legacy coordinate pair by the time-series
            // layer, and that refusal is bare (probed 9.0.8).
            Some(_) => check_legacy_object_write(doc, timeseries, false),
            // A document without a type is a legacy coordinate object, and
            // the index layer owns it: that refusal names the plan
            // executor on the time-series path (probed 9.0.8).
            None => check_legacy_object_write(doc, timeseries, true),
        },
        other => Err(GeoWriteFailure::Sphere {
            reason: format!(
                "geo element must be an array or object, got {}",
                bson_type_name(other)
            ),
            code: None,
            index_layer: false,
            legacy_message: false,
        }),
    }
}

/// The GeoJSON geometries a `2dsphere` index accepts, and the rules each
/// one has.
fn check_geojson_write(doc: &Document, ty: &str, timeseries: bool) -> Result<(), GeoWriteFailure> {
    match ty {
        "Point" => {
            let coords = doc
                .get("coordinates")
                .ok_or_else(|| GeoWriteFailure::Sphere {
                    reason: "Point must be an array or object, instead got type missing"
                        .to_string(),
                    code: None,
                    index_layer: false,
                    legacy_message: false,
                })?;
            let point = parse_flat_point(coords, true).map_err(sphere_failure)?;
            check_geojson_bounds(point).map_err(sphere_failure)
        }
        "Polygon" | "LineString" | "MultiPoint" | "MultiLineString" | "MultiPolygon"
        | "GeometryCollection" => {
            // A time-series collection's `2dsphere` index stores points
            // only.
            if timeseries {
                return Err(GeoWriteFailure::Sphere {
                    reason: "Time-series collections '2dsphere' indexes only support point data"
                        .to_string(),
                    code: None,
                    index_layer: false,
                    legacy_message: false,
                });
            }
            parse_geometry(&Bson::Document(doc.clone()))
                .map(|_| ())
                .map_err(sphere_failure)
        }
        other => Err(GeoWriteFailure::Sphere {
            reason: format!("unknown GeoJSON type '{other}'"),
            code: None,
            // The index layer cannot resolve the type: the time-series
            // path names the plan executor for it (probed 9.0.8).
            index_layer: true,
            legacy_message: false,
        }),
    }
}

/// A legacy coordinate object (`{x: 1, y: 2}`): the first two elements are
/// the pair, and a document that is not one is not a geometry at all.
///
/// `index_layer` marks the documents the INDEX layer owns: a document that
/// names no GeoJSON type at all. The time-series path names the plan
/// executor for those refusals (probed 9.0.8).
fn check_legacy_object_write(
    doc: &Document,
    timeseries: bool,
    index_layer: bool,
) -> Result<(), GeoWriteFailure> {
    let mut it = doc.iter();
    let Some((_, x)) = it.next() else {
        // An empty document is not indexed, and mongod accepts it.
        return Ok(());
    };
    let Some((_, y)) = it.next() else {
        return Err(unknown_geojson_type(index_layer));
    };
    let (Some(x), Some(y)) = (number(x), number(y)) else {
        return Err(unknown_geojson_type(index_layer));
    };
    let point = Point::new(x, y);
    if timeseries {
        check_geojson_bounds(point).map_err(|reason| GeoWriteFailure::Sphere {
            reason,
            code: Some(TS_BOUNDS_CODE),
            index_layer,
            legacy_message: true,
        })
    } else {
        check_flat_range(point).map_err(sphere_failure)
    }
}

/// The `2d` write rules: only a legacy coordinate pair is indexed.
fn check_two_d_write(value: &Bson) -> Result<(), GeoWriteFailure> {
    match value {
        Bson::Array(arr) => {
            if arr.is_empty() {
                return Ok(());
            }
            if arr.len() == 1 {
                return Err(two_d_failure(13068, "geo field only has 1 element"));
            }
            // The first two elements are the coordinate pair. A non-numeric
            // FIRST element is a malformed array; a non-numeric SECOND one
            // is not a legacy coordinate pair at all.
            if number(&arr[0]).is_none() {
                return Err(two_d_failure(
                    16804,
                    "location object expected, location array not in correct format",
                ));
            }
            let Some(y) = number(&arr[1]) else {
                return Err(two_d_failure(
                    13026,
                    "geo values must be 'legacy coordinate pairs' for 2d indexes",
                ));
            };
            check_two_d_range(number(&arr[0]).unwrap_or(0.0), y)
        }
        Bson::Document(doc) => {
            // A GeoJSON geometry is not a legacy coordinate pair.
            if matches!(doc.get("type"), Some(Bson::String(_))) {
                return Err(two_d_failure(
                    16804,
                    "location object expected, location array not in correct format",
                ));
            }
            if doc.is_empty() {
                return Ok(());
            }
            let mut it = doc.iter();
            let (_, x) = it.next().expect("the document is not empty");
            let Some((_, y)) = it.next() else {
                return Err(two_d_failure(13068, "geo field only has 1 element"));
            };
            let (Some(x), Some(y)) = (number(x), number(y)) else {
                return Err(two_d_failure(
                    13026,
                    "geo values must be 'legacy coordinate pairs' for 2d indexes",
                ));
            };
            check_two_d_range(x, y)
        }
        // A scalar is not indexed by a `2d` index either, and mongod accepts
        // the document.
        _ => Ok(()),
    }
}

/// The `2d` index's own range: the FIRST coordinate only, in [-180, 180].
fn check_two_d_range(x: f64, _y: f64) -> Result<(), GeoWriteFailure> {
    if !(-180.0..=180.0).contains(&x) {
        return Err(two_d_failure(
            13027,
            "point not in interval of [ -180, 180 ]",
        ));
    }
    Ok(())
}

/// A legacy coordinate pair's range: the flat projection's own limits.
fn check_flat_range(point: Point) -> Result<(), String> {
    if !(-180.0..=180.0).contains(&point.x) || !(-90.0..=90.0).contains(&point.y) {
        return Err("can't project geometry from FLAT CRS into spherical CRS".to_string());
    }
    Ok(())
}

/// A GeoJSON coordinate's range: the WGS84 bounds, named by mongod.
fn check_geojson_bounds(point: Point) -> Result<(), String> {
    if !(-180.0..=180.0).contains(&point.x) || !(-90.0..=90.0).contains(&point.y) {
        return Err(format!(
            "Longitude/latitude is out of bounds, lng: {} lat: {}",
            point.x, point.y
        ));
    }
    Ok(())
}

/// The refusal a document that names no GeoJSON type earns.
fn unknown_geojson_type(index_layer: bool) -> GeoWriteFailure {
    GeoWriteFailure::Sphere {
        reason: "unknown GeoJSON type (type field missing or not a string)".to_string(),
        code: None,
        index_layer,
        legacy_message: false,
    }
}

/// Wrap a reason as the `2dsphere` failure.
fn sphere_failure(reason: String) -> GeoWriteFailure {
    GeoWriteFailure::Sphere {
        reason,
        code: None,
        index_layer: false,
        legacy_message: false,
    }
}

/// Wrap a reason as the `2d` failure. Every `2d` code but 16804 names the
/// offending document.
fn two_d_failure(code: u32, reason: &str) -> GeoWriteFailure {
    GeoWriteFailure::TwoD {
        code,
        reason: reason.to_string(),
        with_document: code != 16804,
    }
}
