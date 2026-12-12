//! Geospatial semantics for `kryptondb`: the `2d` and `2dsphere` geometry rules.
//!
//! # What this module is
//!
//! Every rule here -- which shapes are accepted, what a refusal says, what a
//! distance measures, which polygon contains which point -- is written from the
//! answers of a live `mongod`. The answers are held by two things in this
//! repository:
//!
//! * the integration tests, `crates/kryptondb-*/tests/geo_*.rs`, which compare
//!   the wire behaviour of this server against the recorded replies; and
//! * the black-box probes under `scripts/probes/geo/` and
//!   `scripts/perf-campaign/check_geo_*.py`, which ask a real server and print
//!   its answers.
//!
//! The module carries no in-module tests of its own: a unit test written here
//! would only check this code against itself. Its rules are pinned at the wire
//! instead.
//!
//! Every body in this file follows those observations: the behaviour is read
//! back off the server and restated here, rule by rule.
//!
//! # S2 Geometry
//!
//! The `2dsphere` distance and the spherical containment and intersection
//! predicates implement algorithms published by the S2 Geometry Library
//! (`S2Point::Distance`, `S2Loop`, `S2Polygon::Contains`): points on the unit
//! sphere, great-circle arcs between them, and containment decided by a
//! crossing count against a point the loop's own vertices define. S2 is
//! Copyright 2005 Google Inc. and is licensed under the Apache License 2.0; the
//! licence text and the attribution travel with this file in the `NOTICE` at
//! the repository root, and that credit is a condition of the licence.
//!
//! # Units
//!
//! * `2d` distances are **planar** (Euclidean), measured in *coordinate
//!   units*. A `2d` index built with `spherical: true` measures the
//!   great-circle angle in **radians** instead.
//! * `2dsphere` distances are **great-circle** distances reported in
//!   **meters**, scaling the angle by the equatorial radius `6378.1 * 1000`.
//!
//! A [`Point`] holds `x` as **longitude** and `y` as **latitude**, in degrees,
//! whenever it stands for a place on the sphere; for a plain `2d` index the two
//! are the legacy coordinate pair and carry no such meaning.

use bson::{Bson, Document};

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// The equatorial radius of the earth, in meters: the constant that turns the
/// angle between two `2dsphere` points into the metre-valued distance mongod
/// reports. The probes in `scripts/probes/geo/probe_distance.py` recover it
/// to the last bit from the server's own `$maxDistance` thresholds.
pub const EARTH_RADIUS_METERS: f64 = 6378.1 * 1000.0;

/// A single coordinate pair.
///
/// For `2dsphere`, and for a `2d` index built with `spherical: true`, `x` is the
/// longitude and `y` the latitude, both in degrees. For a plain `2d` index they
/// are the legacy coordinate pair, planar and unitless.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    /// Build a point from a coordinate pair.
    pub fn new(x: f64, y: f64) -> Point {
        Self { x, y }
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

/// The two index type names a `createIndexes` key can carry, planar first.
const INDEX_NAMES: [(GeoIndexType, &str); 2] = [
    (GeoIndexType::TwoD, "2d"),
    (GeoIndexType::TwoDSphere, "2dsphere"),
];

impl GeoIndexType {
    /// Parse the index specification string (`"2d"` / `"2dsphere"`).
    pub fn parse(s: &str) -> Option<GeoIndexType> {
        INDEX_NAMES
            .iter()
            .position(|(_, name)| *name == s)
            .map(|index| INDEX_NAMES[index].0)
    }

    /// The index specification string.
    pub fn as_str(&self) -> &'static str {
        INDEX_NAMES[usize::from(*self == GeoIndexType::TwoDSphere)].1
    }
}

/// The query shapes accepted by `$geoWithin` / `$near` / `$geoNear`.
#[derive(Clone, Debug)]
pub enum GeoShape {
    /// `$center`: center + radius in coordinate units (planar).
    Center(Point, f64),
    /// `$centerSphere`: center + radius in radians.
    CenterSphere(Point, f64),
    /// `$box`: lower-left + upper-right (planar).
    Box(Point, Point),
    /// `$polygon`: a legacy `2d` polygon (planar).
    Polygon(Vec<Point>),
    /// `$geometry`: a GeoJSON geometry.
    Geometry(Geometry),
}

// ---------------------------------------------------------------------------
// Refusal wording
// ---------------------------------------------------------------------------

/// The BSON type name a geospatial refusal names.
///
/// Every refusal of the form "*... instead got type X*" spells `X` the way
/// mongod spells it, and the names are the BSON specification's own. The arms
/// are listed in the specification's element order, one per element type, so a
/// type missing from the list is visible as a gap in the sequence.
fn bson_type_name(v: &Bson) -> &'static str {
    match v {
        // 0x01 .. 0x09: the scalars with a payload.
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::Document(_) => "object",
        Bson::Array(_) => "array",
        Bson::Binary(_) => "binData",
        Bson::Undefined => "undefined",
        Bson::ObjectId(_) => "objectId",
        Bson::Boolean(_) => "bool",
        Bson::DateTime(_) => "date",
        // 0x0A .. 0x0F: the specials, the patterns and the code.
        Bson::Null => "null",
        Bson::RegularExpression(_) => "regex",
        Bson::DbPointer(_) => "dbPointer",
        Bson::JavaScriptCode(_) => "javascript",
        Bson::Symbol(_) => "symbol",
        Bson::JavaScriptCodeWithScope(_) => "javascriptWithScope",
        // 0x10 .. 0x13: the four numbers.
        Bson::Int32(_) => "int",
        Bson::Timestamp(_) => "timestamp",
        Bson::Int64(_) => "long",
        Bson::Decimal128(_) => "decimal",
        // 0x7F and 0xFF: the ordering keys.
        Bson::MaxKey => "maxKey",
        Bson::MinKey => "minKey",
    }
}

/// The number a coordinate element holds, when it holds one.
///
/// Decimal128 is deliberately absent: mongod reads a coordinate as a double and
/// refuses a decimal one by name.
fn number(v: &Bson) -> Option<f64> {
    match *v {
        Bson::Double(d) => Some(d),
        Bson::Int32(i) => Some(f64::from(i)),
        Bson::Int64(i) => Some(i as f64),
        _ => None,
    }
}

/// Whether a coordinate pair may carry the GeoJSON altitude element.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Altitude {
    /// A third element is refused ("*Point must only contain two numeric
    /// elements*").
    Refused,
    /// A third element is read and dropped, the way a GeoJSON point allows it.
    Ignored,
}

// ---------------------------------------------------------------------------
// Rendering: the text mongod quotes back in a refusal
// ---------------------------------------------------------------------------

/// Write `v` the way a refusal quotes it: documents and arrays with their
/// brackets and a space inside, strings quoted, numbers bare.
fn render_into(out: &mut String, v: &Bson) {
    match v {
        Bson::Document(doc) => {
            out.push_str("{ ");
            for (i, (key, value)) in doc.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(key);
                out.push_str(": ");
                render_into(out, value);
            }
            out.push_str(" }");
        }
        Bson::Array(items) => {
            out.push_str("[ ");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                render_into(out, item);
            }
            out.push_str(" ]");
        }
        Bson::String(s) => {
            out.push('"');
            out.push_str(s);
            out.push('"');
        }
        Bson::Double(d) => out.push_str(&coordinate_text(*d)),
        Bson::Int32(i) => out.push_str(&i.to_string()),
        Bson::Int64(i) => out.push_str(&i.to_string()),
        Bson::Boolean(b) => out.push_str(&b.to_string()),
        Bson::Null => out.push_str("null"),
        other => out.push_str(&format!("{:?}", other)),
    }
}

/// A double as mongod prints one inside a quoted geometry: the shortest digits
/// that read back as the same number, a decimal point even when there is no
/// fractional part, and a two-digit signed exponent.
///
/// So `-1.0` stays `-1.0` rather than `-1`, `0.0` stays `0.0`, and `1e-05`
/// carries its C-style exponent.
fn coordinate_text(value: f64) -> String {
    let shortest = format!("{:?}", value);
    match shortest.split_once('e') {
        Some((mantissa, exponent)) => {
            let (sign, digits) = match exponent.strip_prefix('-') {
                Some(digits) => ('-', digits),
                None => ('+', exponent.strip_prefix('+').unwrap_or(exponent)),
            };
            format!("{}e{}{:0>2}", mantissa, sign, digits)
        }
        None => shortest,
    }
}

/// The quoted form of a value.
fn render(v: &Bson) -> String {
    let mut out = String::new();
    render_into(&mut out, v);
    out
}

/// A document as a refusal quotes it: `{}` when empty, `{ k: v }` otherwise.
fn render_document(doc: &Document) -> String {
    if doc.is_empty() {
        "{}".to_string()
    } else {
        render(&Bson::Document(doc.clone()))
    }
}

/// The refusal mongod reports when no plan at all can serve a `$near` or
/// `$geoNear` query: code 291, `NoQueryExecutionPlans`, and this sentence.
///
/// The first line is mongod's plan enumerator describing the query it was given
/// -- the namespace with the plan cache's `Tree` suffix, the geo field, the
/// distance bound (six significant digits, and the largest double when there is
/// none), and whether the query measures on the sphere. Then the command's own
/// sort and projection, the aggregation's collation when there is one, and
/// finally the planner's sentence.
pub fn geo_near_plan_refusal(
    namespace: &str,
    field: &str,
    max_distance: Option<f64>,
    near_sphere: bool,
    sort: Option<&Document>,
    projection: Option<&Document>,
    collation: Option<&Document>,
) -> String {
    let empty = Document::new();
    let mut text = format!(
        "error enumerating plans for query: ns={namespace}Tree: GEONEAR  field={field} maxdist={} isNearSphere={}",
        six_significant_digits(max_distance.unwrap_or(f64::MAX)),
        u8::from(near_sphere)
    );
    text.push_str("\nSort: ");
    text.push_str(&render_document(sort.unwrap_or(&empty)));
    text.push_str("\nProj: ");
    text.push_str(&render_document(projection.unwrap_or(&empty)));
    if let Some(collation) = collation {
        text.push_str("\nCollation: ");
        text.push_str(&render_document(collation));
    }
    text.push_str(
        "\n planner returned error :: caused by :: unable to find index for $geoNear query",
    );
    text
}

/// The quoted form of a slice of values.
fn render_all(values: &[Bson]) -> String {
    render(&Bson::Array(values.to_vec()))
}

// ---------------------------------------------------------------------------
// Reading a coordinate pair
// ---------------------------------------------------------------------------

/// Read a coordinate pair out of an array or an object.
///
/// The pair is the FIRST TWO elements in the order they appear -- for an object,
/// the first two *values* in document order, whatever their keys. Both have to
/// be numbers, and the refusal names the type of the first one that is not
/// ("*Point must only contain numeric elements, instead got type string*"); a
/// missing element is the same refusal naming `missing`. A value that is
/// neither an array nor an object is "*Point must be an array or object, instead
/// got type X*".
fn read_pair(elem: &Bson, altitude: Altitude) -> Result<Point, String> {
    match elem {
        Bson::Array(items) => pair_from(items.iter(), altitude),
        Bson::Document(doc) => pair_from(doc.values(), altitude),
        other => Err(format!(
            "Point must be an array or object, instead got type {}",
            bson_type_name(other)
        )),
    }
}

/// The shared read: the first two values are the pair, in order.
fn pair_from<'a>(
    values: impl Iterator<Item = &'a Bson>,
    altitude: Altitude,
) -> Result<Point, String> {
    let mut values = values;
    let x = values
        .next()
        .ok_or_else(missing_element)
        .and_then(coordinate)?;
    let y = values
        .next()
        .ok_or_else(missing_element)
        .and_then(coordinate)?;
    if altitude == Altitude::Refused && values.next().is_some() {
        return Err("Point must only contain two numeric elements".to_string());
    }
    Ok(Point::new(x, y))
}

/// One coordinate element, which has to be a number.
fn coordinate(v: &Bson) -> Result<f64, String> {
    number(v).ok_or_else(|| {
        format!(
            "Point must only contain numeric elements, instead got type {}",
            bson_type_name(v)
        )
    })
}

/// The refusal for an element that is not there.
fn missing_element() -> String {
    "Point must only contain numeric elements, instead got type missing".to_string()
}

/// Parse a legacy coordinate pair `[x, y]` (or `{x: .., y: ..}`).
///
/// The pair has to hold exactly two numbers: a third element is the refusal
/// "*Point must only contain two numeric elements*".
pub fn parse_point(v: &Bson) -> Result<Point, String> {
    read_pair(v, Altitude::Refused)
}

/// Parse a coordinate pair that may carry the GeoJSON altitude element, the way
/// a GeoJSON point is parsed: the extra element is read and ignored.
pub fn parse_point_with_altitude(v: &Bson) -> Result<Point, String> {
    read_pair(v, Altitude::Ignored)
}

// ---------------------------------------------------------------------------
// GeoJSON parsing
// ---------------------------------------------------------------------------

/// Parse a GeoJSON geometry document (`{"type": ..., "coordinates": ...}`).
///
/// Each member is read by its own function below, which is where the rules for
/// that member sit.
pub fn parse_geometry(v: &Bson) -> Result<Geometry, String> {
    let doc = v.as_document().ok_or_else(|| {
        format!(
            "Point must be an array or object, instead got type {}",
            bson_type_name(v)
        )
    })?;
    let kind = doc.get_str("type").unwrap_or("");
    let reader: fn(&Document) -> Result<Geometry, String> = match kind {
        "Point" => read_point_member,
        "LineString" => read_line_member,
        "Polygon" => read_polygon_member,
        "MultiPoint" => read_multi_point_member,
        "MultiLineString" => read_multi_line_member,
        "MultiPolygon" => read_multi_polygon_member,
        "GeometryCollection" => read_collection_member,
        _ => return Err(format!("unknown GeoJSON type: {}", render(v))),
    };
    reader(doc)
}

/// A geometry's `coordinates` member.
fn coordinates_member<'a>(doc: &'a Document, missing: &str) -> Result<&'a Bson, String> {
    doc.get("coordinates").ok_or_else(|| missing.to_string())
}

/// A geometry's `coordinates` member, as the array it has to be.
fn coordinates_list<'a>(doc: &'a Document, missing: &str) -> Result<&'a [Bson], String> {
    let value = coordinates_member(doc, missing)?;
    value
        .as_array()
        .map(|items| items.as_slice())
        .ok_or_else(|| not_an_array(value))
}

/// "*GeoJSON coordinates must be an array, instead got type X*".
fn not_an_array(value: &Bson) -> String {
    format!(
        "GeoJSON coordinates must be an array, instead got type {}",
        bson_type_name(value)
    )
}

/// A GeoJSON point: a coordinate pair, the altitude element allowed.
fn read_point_member(doc: &Document) -> Result<Geometry, String> {
    let coords = coordinates_member(
        doc,
        "Point must be an array or object, instead got type missing",
    )?;
    let p = read_pair(coords, Altitude::Ignored)?;
    require_finite(p)?;
    require_wgs84(p)?;
    Ok(Geometry::Point(p))
}

/// A GeoJSON line: at least two vertices.
fn read_line_member(doc: &Document) -> Result<Geometry, String> {
    let items = coordinates_list(doc, &missing_coordinates())?;
    Ok(Geometry::LineString(read_vertices(items)?))
}

/// A GeoJSON polygon: a list of rings.
fn read_polygon_member(doc: &Document) -> Result<Geometry, String> {
    let items = coordinates_list(doc, &missing_coordinates())?;
    Ok(Geometry::Polygon(read_rings(items)?))
}

/// A GeoJSON multi point: at least one point.
fn read_multi_point_member(doc: &Document) -> Result<Geometry, String> {
    let items = coordinates_list(doc, &missing_coordinates())?;
    require_member(&items, "MultiPoint", "coordinates")?;
    let points = items
        .iter()
        .map(read_geojson_coordinate)
        .collect::<Result<Vec<Point>, String>>()?;
    Ok(Geometry::MultiPoint(points))
}

/// A GeoJSON multi line: at least one line, each with at least two vertices.
fn read_multi_line_member(doc: &Document) -> Result<Geometry, String> {
    let items = coordinates_list(doc, &missing_coordinates())?;
    require_member(&items, "MultiLineString", "coordinates")?;
    let mut lines = Vec::with_capacity(items.len());
    for line in items {
        let vertices = line.as_array().ok_or_else(|| not_an_array(line))?;
        lines.push(read_vertices(vertices)?);
    }
    Ok(Geometry::MultiLineString(lines))
}

/// A GeoJSON multi polygon: at least one polygon, each a list of rings.
fn read_multi_polygon_member(doc: &Document) -> Result<Geometry, String> {
    let items = coordinates_list(doc, &missing_coordinates())?;
    require_member(&items, "MultiPolygon", "coordinates")?;
    let mut polygons = Vec::with_capacity(items.len());
    for rings in items {
        let ring_items = rings.as_array().ok_or_else(|| not_an_array(rings))?;
        polygons.push(read_rings(ring_items)?);
    }
    Ok(Geometry::MultiPolygon(polygons))
}

/// A GeoJSON geometry collection: at least one geometry, and no nesting.
fn read_collection_member(doc: &Document) -> Result<Geometry, String> {
    let members = doc.get("geometries").ok_or_else(|| {
        "GeometryCollection geometries must be an array, instead got type missing".to_string()
    })?;
    let items = members.as_array().ok_or_else(|| {
        format!(
            "GeometryCollection geometries must be an array, instead got type {}",
            bson_type_name(members)
        )
    })?;
    require_member(&items, "GeometryCollection", "geometries")?;
    let mut parts = Vec::with_capacity(items.len());
    for (index, member) in items.iter().enumerate() {
        let nested = member.as_document().ok_or_else(|| {
            format!(
                "Element {} of \"geometries\" must be an object, instead got type {}: {}",
                index,
                bson_type_name(member),
                render_all(std::slice::from_ref(member))
            )
        })?;
        if nested.get_str("type").unwrap_or("") == "GeometryCollection" {
            return Err(format!(
                "GeometryCollections cannot be nested: {}",
                render(member)
            ));
        }
        parts.push(parse_geometry(member)?);
    }
    Ok(Geometry::GeometryCollection(parts))
}

/// "*<member> <noun> must have at least 1 element*" when the list is empty.
fn require_member(items: &[Bson], member: &str, noun: &str) -> Result<(), String> {
    if items.is_empty() {
        return Err(format!("{} {} must have at least 1 element", member, noun));
    }
    Ok(())
}

/// The refusal for a geometry that lost its `coordinates` member.
fn missing_coordinates() -> String {
    "GeoJSON coordinates must be an array, instead got type missing".to_string()
}

/// The vertices of a line: at least two of them.
fn read_vertices(items: &[Bson]) -> Result<Vec<Point>, String> {
    let points = items
        .iter()
        .map(read_geojson_coordinate)
        .collect::<Result<Vec<Point>, String>>()?;
    if points.len() < 2 {
        return Err(format!(
            "GeoJSON LineString must have at least 2 vertices, instead got {} vertices: {}",
            points.len(),
            render_all(items)
        ));
    }
    Ok(points)
}

/// One GeoJSON coordinate: a pair, altitude allowed, inside the WGS84 bounds.
///
/// A longitude outside `[-180, 180]` or a latitude outside `[-90, 90]` is the
/// refusal "*Longitude/latitude is out of bounds, lng: X lat: Y*"; the legacy
/// `2d` form takes any number, but a GeoJSON coordinate does not.
fn read_geojson_coordinate(c: &Bson) -> Result<Point, String> {
    if !matches!(c, Bson::Array(_) | Bson::Document(_)) {
        return Err(not_an_array(c));
    }
    let p = read_pair(c, Altitude::Ignored)?;
    require_finite(p)?;
    require_wgs84(p)?;
    Ok(p)
}

/// Check a point the way every GeoJSON coordinate is checked: its two
/// coordinates have to be finite, and inside the WGS84 bounds. The refusals are
/// the ones a GeoJSON coordinate earns, so a caller that has its own sentence
/// can quote this reason after it.
pub fn validate_geojson_point(p: Point) -> Result<(), String> {
    require_finite(p)?;
    require_wgs84(p)
}

/// Whether the point lies inside the WGS84 bounds.
fn within_wgs84(p: Point) -> bool {
    (-180.0..=180.0).contains(&p.x) && (-90.0..=90.0).contains(&p.y)
}

/// The refusal for a coordinate that is not a finite number: a NaN or an
/// infinity has no place on the sphere, and mongod says so before any bound is
/// considered.
const NOT_FINITE: &str = "Point coordinates must be finite numbers";

/// Pass a point whose two coordinates are finite, refuse one that is not.
fn require_finite(p: Point) -> Result<(), String> {
    if p.x.is_finite() && p.y.is_finite() {
        Ok(())
    } else {
        Err(NOT_FINITE.to_string())
    }
}

/// The refusal for a point outside the WGS84 bounds.
fn wgs84_refusal(p: Point) -> String {
    format!(
        "Longitude/latitude is out of bounds, lng: {} lat: {}",
        six_significant_digits(p.x),
        six_significant_digits(p.y)
    )
}

/// A coordinate as mongod prints one in this refusal: six significant digits,
/// in the notation C's `%g` uses -- plain while the exponent stays between -4
/// and 6, scientific outside it, and no trailing zeros either way.
fn six_significant_digits(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    let scientific = format!("{:.5e}", value);
    let (mantissa, exponent) = scientific.split_once('e').expect("scientific form");
    let exponent: i32 = exponent.parse().expect("an exponent");
    if (-4..6).contains(&exponent) {
        let decimals = (5 - exponent).max(0) as usize;
        let plain = format!("{:.decimals$}", value);
        plain
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    } else {
        let trimmed = mantissa.trim_end_matches('0').trim_end_matches('.');
        let sign = if exponent < 0 { '-' } else { '+' };
        format!("{}e{}{:02}", trimmed, sign, exponent.abs())
    }
}

/// Pass a point that lies inside the WGS84 bounds, refuse one that does not.
fn require_wgs84(p: Point) -> Result<(), String> {
    if within_wgs84(p) {
        Ok(())
    } else {
        Err(wgs84_refusal(p))
    }
}

/// The rings of a GeoJSON polygon: the first is the outer ring, the rest are
/// holes.
///
/// A ring has to be an array of coordinates; a ring with no vertices is "*Loop
/// has no vertices: ...*"; a ring whose last vertex differs from its first is
/// "*Loop is not closed, first vertex does not equal last vertex: ...*"; a ring
/// with fewer than three distinct vertices is "*Loop must have at least 3
/// different vertices, N unique vertices were provided: ...*"; and a ring whose
/// edges properly cross is "*Loop is not valid: ... Edges i and j cross. Edge
/// locations in degrees: ...*", naming the first crossing pair of edges.
fn read_rings(items: &[Bson]) -> Result<Vec<Vec<Point>>, String> {
    if items.is_empty() {
        return Err("Polygon has no loops.".to_string());
    }
    items
        .iter()
        .map(|ring| {
            let vertices = ring.as_array().ok_or_else(|| not_an_array(ring))?;
            read_ring(vertices, ring)
        })
        .collect()
}

/// One ring: its vertices, checked, and stripped of the closing vertex.
fn read_ring(vertices: &[Bson], whole: &Bson) -> Result<Vec<Point>, String> {
    let points = vertices
        .iter()
        .map(read_geojson_coordinate)
        .collect::<Result<Vec<Point>, String>>()?;
    if points.is_empty() {
        return Err(format!("Loop has no vertices: {}", render(whole)));
    }
    if points.first() != points.last() {
        return Err(format!(
            "Loop is not closed, first vertex does not equal last vertex: {}",
            render(whole)
        ));
    }
    let mut open = points;
    open.pop();
    let distinct = without_repeats(&open);
    if distinct.len() < 3 {
        return Err(format!(
            "Loop must have at least 3 different vertices, {} unique vertices were provided: {}",
            distinct.len(),
            render(whole)
        ));
    }
    if let Some(crossing) = first_crossing(&open) {
        return Err(format!("Loop is not valid: {} {}", render(whole), crossing));
    }
    Ok(distinct)
}

/// The vertices without the repeats of consecutive equal vertices.
fn without_repeats(points: &[Point]) -> Vec<Point> {
    let mut kept: Vec<Point> = Vec::with_capacity(points.len());
    for p in points {
        if kept.last() != Some(p) {
            kept.push(*p);
        }
    }
    kept
}

/// The first pair of edges that properly cross, in the wording mongod uses.
///
/// Edges that share an endpoint do not cross.
fn first_crossing(points: &[Point]) -> Option<String> {
    let n = points.len();
    for i in 0..n {
        let (a, b) = (points[i], points[(i + 1) % n]);
        for j in i + 1..n {
            let (c, d) = (points[j], points[(j + 1) % n]);
            if proper_crossing(a, b, c, d) {
                let (a, b) = low_end_first(a, b);
                let (c, d) = low_end_first(c, d);
                return Some(format!(
                    "Edges {} and {} cross. Edge locations in degrees: [{:.7}, {:.7}]-[{:.7}, {:.7}] and [{:.7}, {:.7}]-[{:.7}, {:.7}]",
                    i, j, a.x, a.y, b.x, b.y, c.x, c.y, d.x, d.y
                ));
            }
        }
    }
    None
}

/// The two endpoints of an edge in the order mongod prints them: the smaller
/// coordinate pair first.
fn low_end_first(a: Point, b: Point) -> (Point, Point) {
    if (a.x, a.y) <= (b.x, b.y) {
        (a, b)
    } else {
        (b, a)
    }
}

// ---------------------------------------------------------------------------
// Query shape parsing
// ---------------------------------------------------------------------------

/// Parse a `$geoWithin` / `$near` shape.
///
/// The supported forms are the legacy `$center`, `$centerSphere`, `$box` and
/// `$polygon`, plus GeoJSON `$geometry`. A bare GeoJSON document (the
/// `$near: {$geometry: ...}` argument or a `$geoWithin` value) reaches here
/// without a `$`-specifier wrapper, and so does a bare legacy pair
/// (`$near: [x, y]`).
///
/// The `index_type` is not consulted: a shape carries the unit convention it
/// was written in, and [`geometry_within`] applies it when the shape is used.
pub fn parse_shape(v: &Bson, index_type: GeoIndexType) -> Result<GeoShape, String> {
    let _ = index_type;
    let doc = match v {
        Bson::Document(doc) if doc.contains_key("type") => {
            return Ok(GeoShape::Geometry(parse_geometry(v)?));
        }
        Bson::Array(_) => return Ok(GeoShape::Geometry(Geometry::Point(parse_point(v)?))),
        Bson::Document(doc) => doc,
        other => return Err(unknown_specifier(other)),
    };
    if doc.len() != 1 {
        return Err(unknown_specifier(v));
    }
    let (specifier, argument) = doc.iter().next().expect("the document has one key");
    match specifier.as_str() {
        "$center" => {
            let (center, radius) = circle(argument)?;
            Ok(GeoShape::Center(center, radius))
        }
        "$centerSphere" => {
            let (center, radius) = circle(argument)?;
            Ok(GeoShape::CenterSphere(center, radius))
        }
        "$box" => {
            let corners = two_elements(argument)?;
            let first = read_pair(&corners[0], Altitude::Refused)?;
            let second = read_pair(&corners[1], Altitude::Refused)?;
            Ok(GeoShape::Box(
                Point::new(first.x.min(second.x), first.y.min(second.y)),
                Point::new(first.x.max(second.x), first.y.max(second.y)),
            ))
        }
        "$polygon" => Ok(GeoShape::Polygon(polygon_ring(argument)?)),
        "$geometry" => Ok(GeoShape::Geometry(parse_geometry(argument)?)),
        _ => Err(unknown_specifier(v)),
    }
}

/// A `$polygon` ring: at least three coordinate pairs.
fn polygon_ring(argument: &Bson) -> Result<Vec<Point>, String> {
    let items = argument.as_array().ok_or_else(|| {
        format!(
            "Point must be an array or object, instead got type {}",
            bson_type_name(argument)
        )
    })?;
    let points = items
        .iter()
        .map(|c| read_pair(c, Altitude::Refused))
        .collect::<Result<Vec<Point>, String>>()?;
    if points.len() < 3 {
        return Err(format!(
            "Polygon must have at least 3 points, instead got {} vertices",
            points.len()
        ));
    }
    Ok(points)
}

/// A circular shape: a centre and a radius.
fn circle(argument: &Bson) -> Result<(Point, f64), String> {
    let elements = two_elements(argument)?;
    let center = read_pair(&elements[0], Altitude::Refused)?;
    let radius = radius_of(&elements[1])?;
    Ok((center, radius))
}

/// The two elements a circular shape or a box is made of.
fn two_elements(argument: &Bson) -> Result<&[Bson], String> {
    let items = argument.as_array().ok_or_else(|| {
        format!(
            "Point must be an array or object, instead got type {}",
            bson_type_name(argument)
        )
    })?;
    if items.len() != 2 {
        return Err(
            "Only 2 fields allowed for circular region, but more were provided".to_string(),
        );
    }
    Ok(items.as_slice())
}

/// The refusal for a shape that names no known specifier.
fn unknown_specifier(v: &Bson) -> String {
    format!("unknown geo specifier: {}", render(v))
}

/// The radius of a circular shape: a number that is not negative, else
/// "*Radius must be a non-negative number: X*".
fn radius_of(v: &Bson) -> Result<f64, String> {
    number(v)
        .filter(|radius| *radius >= 0.0)
        .ok_or_else(|| format!("Radius must be a non-negative number: {}", render(v)))
}

// ---------------------------------------------------------------------------
// Planar arithmetic (2d)
// ---------------------------------------------------------------------------

/// The displacement from one point to another.
struct Delta {
    dx: f64,
    dy: f64,
}

impl Delta {
    fn between(from: Point, to: Point) -> Delta {
        Delta {
            dx: to.x - from.x,
            dy: to.y - from.y,
        }
    }

    /// The distance along the one axis a pair shares, when it shares one: the
    /// axis-aligned cases are taken exactly, so a point on an axis measures
    /// that axis distance and not a square root of a square.
    fn axis_distance(&self) -> Option<f64> {
        if self.dx == 0.0 {
            Some(self.dy.abs())
        } else if self.dy == 0.0 {
            Some(self.dx.abs())
        } else {
            None
        }
    }

    /// The Euclidean length.
    fn length(&self) -> f64 {
        ((self.dx * self.dx) + (self.dy * self.dy)).sqrt()
    }
}

/// Planar distance in coordinate units.
///
/// The number mongod thresholds against for a `2d` index: the Euclidean distance
/// bit for bit, with the two axis-aligned cases taken exactly. The probes in
/// `scripts/probes/geo/probe_distance.py` recover it from the server's
/// `$maxDistance` bisection.
pub fn planar_distance(a: Point, b: Point) -> f64 {
    let delta = Delta::between(b, a);
    match delta.axis_distance() {
        Some(distance) => distance,
        None => delta.length(),
    }
}

/// The distance of `b` from the circle of `radius` around `a`.
///
/// The value is `<= 0` when `b` is inside the circle. The two axis-aligned
/// cases are taken separately, so the distance is measured from the circle's
/// near side along that axis, not from the centre.
pub fn distance_compare(a: Point, b: Point, radius: f64) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    if dx == 0.0 {
        let (near, far) = axis_pair(a.y, b.y, b.y > a.y);
        return far - (near + radius);
    }
    if dy == 0.0 {
        let (near, far) = axis_pair(a.x, b.x, b.x > a.x);
        return far - (near + radius);
    }
    Delta { dx, dy }.length() - radius
}

/// The near and far end of an axis-aligned measurement.
fn axis_pair(origin: f64, other: f64, other_is_further: bool) -> (f64, f64) {
    if other_is_further {
        (origin, other)
    } else {
        (other, origin)
    }
}

/// Is `b` within `radius` of `a`?
pub fn distance_within(a: Point, b: Point, radius: f64) -> bool {
    matches!(
        distance_compare(a, b, radius).partial_cmp(&0.0),
        Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
    )
}

// ---------------------------------------------------------------------------
// Great-circle distances
// ---------------------------------------------------------------------------

/// A point on the unit sphere, with the trigonometry it needs already taken:
/// the angle between two of them is built out of these four values.
struct SpherePoint {
    lon_sin: f64,
    lon_cos: f64,
    lat_sin: f64,
    lat_cos: f64,
}

impl SpherePoint {
    /// Take the trigonometry of a point whose coordinates are degrees.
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

    /// The scalar product of the two unit vectors the points stand for: how
    /// close they are, as the cosine of the angle between them.
    ///
    /// One term for the two seen across a parallel, one for the two along one,
    /// one for the two over a pole; multiplied from the left in that order.
    fn cosine_to(&self, other: &SpherePoint) -> f64 {
        self.lat_cos * self.lon_cos * other.lat_cos * other.lon_cos
            + self.lat_cos * self.lon_sin * other.lat_cos * other.lon_sin
            + self.lat_sin * other.lat_sin
    }
}

/// Great-circle distance in **radians**, as the angle between the two points on
/// the unit sphere.
///
/// The angle is the arccosine of the scalar product. A product outside `[-1, 1]`
/// is the rounding of a degenerate pair -- the same place, or the two ends of a
/// diameter -- and answers no angle at all, or half the circumference.
///
/// This is the expression a `2d` index built with `spherical: true` measures
/// through `$near`; the probe shows the server's own `$nearSphere` expression
/// differs from it by a few ULP on the long angles.
pub fn spherical_distance_rad(a: Point, b: Point) -> f64 {
    let cosine = SpherePoint::of(a).cosine_to(&SpherePoint::of(b));
    if cosine >= 1.0 {
        0.0
    } else if cosine <= -1.0 {
        std::f64::consts::PI
    } else {
        cosine.acos()
    }
}

/// mongod's `2dsphere` distance in radians: the unit-sphere path.
///
/// The two points become unit vectors, and the angle between them is
/// `atan2(|a x b|, a . b)` -- precise for the tiny angles where `acos(dot)`
/// clamps to zero, which would hide a real distance of centimetres as no
/// distance at all.
pub fn s2_point_distance_rad(a: Point, b: Point) -> f64 {
    let a = UnitVec::of(a);
    let b = UnitVec::of(b);
    a.cross(b).length().atan2(a.dot(b))
}

/// Great-circle distance in **meters** (the `2dsphere` distance).
pub fn spherical_distance_meters(a: Point, b: Point) -> f64 {
    let radians = s2_point_distance_rad(a, b);
    radians * EARTH_RADIUS_METERS
}

/// The distance a **legacy** coordinate pair measures, in **radians**.
///
/// The angle is taken out to metres and divided back by the radius. That round
/// trip is what makes the last digits agree with the server: the bare angle is
/// three ULP off on some points under its `$geoNear` on a `2d` index built with
/// `spherical: true`, and `crates/kryptondb-core/tests/geo_legacy_distance.rs`
/// pins the digits bit for bit.
pub fn legacy_point_distance_rad(a: Point, b: Point) -> f64 {
    let meters = spherical_distance_meters(a, b);
    meters / EARTH_RADIUS_METERS
}

// ---------------------------------------------------------------------------
// Planar containment (2d)
// ---------------------------------------------------------------------------

/// Is the point inside the ring, the boundary included?
///
/// A ray cast to the right of the point, counting the edges it crosses: an odd
/// count is inside. The boundary is INCLUDED -- an exact vertex, a point on an
/// edge, a point on a horizontal edge -- and a point on a vertical edge is
/// inside rather than counted.
pub fn planar_point_in_polygon(ring: &[Point], p: Point) -> bool {
    if ring.is_empty() {
        return false;
    }
    let mut inside = false;
    let mut previous = ring[ring.len() - 1];
    for current in ring.iter().copied() {
        match edge_of_ray(previous, current, p) {
            RayEdge::On => return true,
            RayEdge::Crosses => inside = !inside,
            RayEdge::Clear => {}
        }
        previous = current;
    }
    inside
}

/// What one edge does to the ray cast from the point.
enum RayEdge {
    /// The point sits on the edge.
    On,
    /// The ray crosses the edge.
    Crosses,
    /// The ray misses the edge.
    Clear,
}

/// What the edge `a..b` does to the ray cast from the point to the right.
///
/// The endpoints and a horizontal edge are settled first, because the cast
/// itself would miss them: a vertical edge that the point stands exactly on has
/// the point on the boundary, and a vertical edge the point stands west of is
/// crossed whatever its height within the band.
fn edge_of_ray(a: Point, b: Point, p: Point) -> RayEdge {
    if (p.y == a.y && p.x == a.x) || (p.y == b.y && p.x == b.x) {
        return RayEdge::On;
    }
    if a.y == b.y {
        let touches = p.y == a.y && p.x >= a.x.min(b.x) && p.x <= a.x.max(b.x);
        return if touches { RayEdge::On } else { RayEdge::Clear };
    }
    let in_band = p.y > a.y.min(b.y) && p.y <= a.y.max(b.y) && p.x <= a.x.max(b.x);
    if !in_band {
        return RayEdge::Clear;
    }
    if a.x == b.x {
        return if p.x == a.x {
            RayEdge::On
        } else {
            RayEdge::Crosses
        };
    }
    let crossing_x = (p.y - a.y) * (b.x - a.x) / (b.y - a.y) + a.x;
    if p.x <= crossing_x {
        RayEdge::Crosses
    } else {
        RayEdge::Clear
    }
}

/// Do the two planar segments properly cross (not merely touch)?
fn proper_crossing(a: Point, b: Point, c: Point, d: Point) -> bool {
    turn_of(c, d, a) * turn_of(c, d, b) < 0 && turn_of(a, b, c) * turn_of(a, b, d) < 0
}

/// Which way the point `c` turns off the line `a -> b`: `1` left, `-1` right,
/// `0` straight on.
fn turn_of(a: Point, b: Point, c: Point) -> i32 {
    let cross = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    if cross > 0.0 {
        1
    } else if cross < 0.0 {
        -1
    } else {
        0
    }
}

/// Do the two planar segments share at least one point?
fn touching(a: Point, b: Point, c: Point, d: Point) -> bool {
    proper_crossing(a, b, c, d)
        || reaches(a, b, c)
        || reaches(a, b, d)
        || reaches(c, d, a)
        || reaches(c, d, b)
}

/// Does the segment `a..b` reach the point `p` (collinear, within the box)?
fn reaches(a: Point, b: Point, p: Point) -> bool {
    turn_of(a, b, p) == 0
        && a.x.min(b.x) - 1e-12 <= p.x
        && p.x <= a.x.max(b.x) + 1e-12
        && a.y.min(b.y) - 1e-12 <= p.y
        && p.y <= a.y.max(b.y) + 1e-12
}

// ---------------------------------------------------------------------------
// The sphere: unit vectors, arcs and loops
//
// The arithmetic below is S2's: see the module header and the `NOTICE`.
// ---------------------------------------------------------------------------

/// A vector in the three-space the unit sphere sits in. S2's axes: `x` towards
/// (0, 0), `y` towards (0, 90), `z` towards the north pole.
#[derive(Clone, Copy, Debug)]
struct UnitVec {
    x: f64,
    y: f64,
    z: f64,
}

/// Tolerance for "is this point on that arc": 1e-12 radians is about six
/// micrometres on the earth's surface.
const EPS: f64 = 1e-12;

impl UnitVec {
    const ZERO: UnitVec = UnitVec {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    /// Longitude/latitude in degrees to a unit vector.
    fn of(p: Point) -> UnitVec {
        let (lon, lat) = (p.x.to_radians(), p.y.to_radians());
        let (sin_lat, cos_lat) = lat.sin_cos();
        let (sin_lon, cos_lon) = lon.sin_cos();
        UnitVec {
            x: cos_lat * cos_lon,
            y: cos_lat * sin_lon,
            z: sin_lat,
        }
    }

    /// The unit vector back to longitude/latitude in degrees.
    fn to_point(self) -> Point {
        Point::new(
            self.y.atan2(self.x).to_degrees(),
            self.z.clamp(-1.0, 1.0).asin().to_degrees(),
        )
    }

    fn dot(self, other: UnitVec) -> f64 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    fn cross(self, other: UnitVec) -> UnitVec {
        UnitVec {
            x: self.y * other.z - self.z * other.y,
            y: self.z * other.x - self.x * other.z,
            z: self.x * other.y - self.y * other.x,
        }
    }

    fn length(self) -> f64 {
        self.dot(self).sqrt()
    }

    fn plus(self, other: UnitVec) -> UnitVec {
        UnitVec {
            x: self.x + other.x,
            y: self.y + other.y,
            z: self.z + other.z,
        }
    }

    fn times(self, factor: f64) -> UnitVec {
        UnitVec {
            x: self.x * factor,
            y: self.y * factor,
            z: self.z * factor,
        }
    }

    /// The same direction, scaled to length one; the zero vector stays zero.
    fn normalized(self) -> UnitVec {
        let length = self.length();
        if length == 0.0 {
            UnitVec::ZERO
        } else {
            UnitVec {
                x: self.x / length,
                y: self.y / length,
                z: self.z / length,
            }
        }
    }

    /// The same direction scaled to length one, or nothing when the vector is
    /// too short for its direction to mean anything.
    fn direction(self) -> Option<UnitVec> {
        let length = self.length();
        if length < 1e-15 {
            None
        } else {
            Some(self.times(1.0 / length))
        }
    }

    /// The angle between two unit vectors, in radians.
    fn angle_to(self, other: UnitVec) -> f64 {
        self.dot(other).clamp(-1.0, 1.0).acos()
    }
}

/// The point `t` of the way along the great-circle arc from `a` to `b`.
fn along_arc(a: UnitVec, b: UnitVec, t: f64) -> UnitVec {
    let span = a.angle_to(b);
    if span < 1e-15 {
        return a;
    }
    let sin_span = span.sin();
    let from_a = ((1.0 - t) * span).sin() / sin_span;
    let from_b = (t * span).sin() / sin_span;
    a.times(from_a).plus(b.times(from_b)).normalized()
}

/// Does the point `p` lie on the minor great-circle arc `a..b`?
fn arc_holds(a: UnitVec, b: UnitVec, p: UnitVec) -> bool {
    let normal = a.cross(b);
    let reach = normal.length();
    if reach < 1e-15 {
        // A degenerate edge: both endpoints are the same place.
        return a.angle_to(p) < 1e-12;
    }
    if p.dot(normal).abs() > EPS * reach {
        return false;
    }
    a.cross(p).dot(normal) >= -EPS && p.cross(b).dot(normal) >= -EPS
}

/// The two great circles through each pair of endpoints meet in two antipodal
/// places; neither of them is on both arcs unless the arcs really meet.
fn shared_arc_point(
    a1: UnitVec,
    a2: UnitVec,
    b1: UnitVec,
    b2: UnitVec,
) -> Option<(UnitVec, UnitVec)> {
    let axis = a1.cross(a2).cross(b1.cross(b2)).direction()?;
    Some((axis, axis.times(-1.0)))
}

/// Do the great-circle arcs `a1..a2` and `b1..b2` intersect?
fn arcs_intersect(a1: UnitVec, a2: UnitVec, b1: UnitVec, b2: UnitVec) -> bool {
    if a1.cross(a2).length() < 1e-15 || b1.cross(b2).length() < 1e-15 {
        return false;
    }
    match shared_arc_point(a1, a2, b1, b2) {
        Some((first, second)) => [first, second]
            .into_iter()
            .any(|c| arc_holds(a1, a2, c) && arc_holds(b1, b2, c)),
        None => false,
    }
}

/// Do the arc `a..b` and the arc `plane_from..plane_to` PROPERLY cross,
/// excluding endpoint touches?
///
/// The orientation signs are necessary but not sufficient: two great circles
/// meet at TWO antipodal points, and one of them has to lie on both short arcs
/// for a real crossing. Excluding touches is what makes the containment parity
/// below correct.
fn arcs_strictly_cross(plane_from: UnitVec, plane_to: UnitVec, a: UnitVec, b: UnitVec) -> bool {
    let side_a = plane_from.dot(plane_to.cross(a));
    let side_b = plane_from.dot(plane_to.cross(b));
    if side_a == 0.0 || side_b == 0.0 || side_a * side_b > 0.0 {
        return false;
    }
    let across_a = a.dot(b.cross(plane_from));
    let across_b = a.dot(b.cross(plane_to));
    if across_a == 0.0 || across_b == 0.0 || across_a * across_b > 0.0 {
        return false;
    }
    match shared_arc_point(plane_from, plane_to, a, b) {
        Some((first, second)) => [first, second]
            .into_iter()
            .any(|c| arc_holds(plane_from, plane_to, c) && arc_holds(a, b, c)),
        None => false,
    }
}

/// If the arc `a..b` crosses the arc `u..v`, the fraction of `a..b` at which it
/// happens.
fn arc_crossing_fraction(a: UnitVec, b: UnitVec, u: UnitVec, v: UnitVec) -> Option<f64> {
    if a.cross(b).length() < 1e-15 || u.cross(v).length() < 1e-15 {
        return None;
    }
    let (first, second) = shared_arc_point(a, b, u, v)?;
    let hit = [first, second]
        .into_iter()
        .find(|c| arc_holds(a, b, *c) && arc_holds(u, v, *c))?;
    let span = a.angle_to(b);
    if span < 1e-15 {
        return None;
    }
    Some(a.angle_to(hit) / span)
}

/// A closed ring of unit vectors; the closing vertex is not repeated.
#[derive(Clone, Debug)]
struct Loop {
    verts: Vec<UnitVec>,
}

impl Loop {
    /// Build a loop from a ring's coordinates, dropping the closing vertex a
    /// GeoJSON ring repeats.
    fn from_points(points: &[Point]) -> Loop {
        let mut verts: Vec<UnitVec> = points
            .iter()
            .map(|p| UnitVec::of(*p))
            .map(|v| v.normalized())
            .collect();
        if verts.len() >= 2 {
            let (first, last) = (verts[0], verts[verts.len() - 1]);
            let same = (first.x - last.x).abs() < 1e-15
                && (first.y - last.y).abs() < 1e-15
                && (first.z - last.z).abs() < 1e-15;
            if same {
                verts.pop();
            }
        }
        Loop { verts }
    }

    /// The edges, closing back to the first vertex.
    fn edges(&self) -> impl Iterator<Item = (UnitVec, UnitVec)> + '_ {
        let count = self.verts.len();
        (0..count).map(move |i| (self.verts[i], self.verts[(i + 1) % count]))
    }

    /// A direction that points into the loop's interior.
    ///
    /// The normalized average of the vertices always falls on the smaller of the
    /// two regions a ring bounds, which is the one every ring is normalized to.
    /// A ring spread so evenly over the sphere that its average cancels out gets
    /// a fixed direction just off the north pole instead.
    fn interior_direction(&self) -> UnitVec {
        let sum = self.verts.iter().fold(UnitVec::ZERO, |sum, v| sum.plus(*v));
        if sum.length() < 1e-9 {
            UnitVec {
                x: 0.004,
                y: 0.004,
                z: 1.0,
            }
            .normalized()
        } else {
            sum.normalized()
        }
    }

    /// Is `p` strictly inside the loop, its boundary excluded?
    ///
    /// Containment is the parity of the edges that strictly cross the arc from
    /// `p` to the loop's interior direction: an even count puts `p` on the
    /// interior's side. The tangent-angle winding sum is not usable here -- it
    /// reports a full turn for points near the loop's antipode, where the
    /// projection degenerates.
    ///
    /// True boundary points never reach here: every caller asks
    /// [`Loop::on_boundary`] first. A point whose arc to the interior runs
    /// exactly through a vertex is nudged off that plane first, because such a
    /// crossing would otherwise be swallowed or counted twice.
    fn encloses_strictly(&self, p: UnitVec) -> bool {
        if self.verts.len() < 3 {
            return false;
        }
        let inward = self.interior_direction();
        let probe = if self.runs_through_a_vertex(p, inward) {
            self.nudged_off_planes(p, inward)
        } else {
            p
        };
        let crossings = self
            .edges()
            .filter(|(a, b)| arcs_strictly_cross(probe, inward, *a, *b))
            .count();
        crossings % 2 == 0
    }

    /// Does the arc from `p` to `inward` lie in the plane of one of the
    /// vertices, or is `p` itself on the antipode of the interior?
    fn runs_through_a_vertex(&self, p: UnitVec, inward: UnitVec) -> bool {
        if p.cross(inward).length() < 1e-12 {
            return true;
        }
        self.verts
            .iter()
            .any(|v| p.dot(inward.cross(*v)).abs() < 1e-15)
    }

    /// `p` moved a hair sideways, off the arc that runs through a vertex.
    ///
    /// Three tangent directions are tried; the first one that lands in a
    /// position the parity count can read is used, and if none does the point
    /// is left where it was.
    fn nudged_off_planes(&self, p: UnitVec, inward: UnitVec) -> UnitVec {
        const TANGENTS: [UnitVec; 3] = [
            UnitVec {
                x: 0.3,
                y: 0.5,
                z: 0.8,
            },
            UnitVec {
                x: -0.7,
                y: 0.2,
                z: 0.4,
            },
            UnitVec {
                x: 0.4,
                y: -0.6,
                z: 0.2,
            },
        ];
        for tangent in TANGENTS {
            let Some(candidate) = hair_sideways(p, tangent, inward) else {
                continue;
            };
            if self
                .verts
                .iter()
                .any(|v| candidate.dot(inward.cross(*v)).abs() < 1e-15)
            {
                continue;
            }
            return candidate;
        }
        p
    }

    /// Does `p` lie on one of the loop's edges?
    fn on_boundary(&self, p: UnitVec) -> bool {
        self.edges().any(|(a, b)| arc_holds(a, b, p))
    }
}

/// `p` moved a hair of about 1e-9 radians along the tangent `direction`,
/// unless that lands it back in a degenerate position.
fn hair_sideways(p: UnitVec, direction: UnitVec, inward: UnitVec) -> Option<UnitVec> {
    let tangent = direction.cross(p);
    let reach = tangent.length();
    if reach < 1e-9 {
        return None;
    }
    let candidate = p.plus(tangent.times(1e-9 / reach)).normalized();
    if candidate.cross(inward).length() < 1e-12 {
        return None;
    }
    Some(candidate)
}

/// A spherical polygon: an outer ring plus optional holes.
#[derive(Clone, Debug)]
struct Region {
    shell: Loop,
    holes: Vec<Loop>,
}

impl Region {
    /// Build a region from a GeoJSON polygon's rings, or nothing when the outer
    /// ring cannot bound a region.
    fn from_rings(rings: &[Vec<Point>]) -> Option<Region> {
        let shell = rings.first()?;
        if shell.len() < 3 {
            return None;
        }
        Some(Region {
            shell: Loop::from_points(shell),
            holes: rings[1..].iter().map(|r| Loop::from_points(r)).collect(),
        })
    }

    /// The outer ring with its holes, in the order the queries walk them.
    fn boundary_loops(&self) -> impl Iterator<Item = &Loop> {
        std::iter::once(&self.shell).chain(self.holes.iter())
    }

    /// Is `p` strictly inside (inside the shell, outside every hole)?
    fn encloses_strictly(&self, p: UnitVec) -> bool {
        self.shell.encloses_strictly(p) && !self.holes.iter().any(|h| h.encloses_strictly(p))
    }

    /// Does `p` lie on the boundary?
    fn on_boundary(&self, p: UnitVec) -> bool {
        self.boundary_loops().any(|loop_| loop_.on_boundary(p))
    }

    /// Inside or on the boundary.
    fn contains_or_touches(&self, p: UnitVec) -> bool {
        self.encloses_strictly(p) || self.on_boundary(p)
    }

    /// Does the arc `a..b` stay inside (or on) the region?
    ///
    /// Both ends have to be inside, and so does every piece between the places
    /// the arc crosses the boundary, tested at each piece's midpoint.
    fn arc_stays_within(&self, a: UnitVec, b: UnitVec) -> bool {
        if !self.contains_or_touches(a) || !self.contains_or_touches(b) {
            return false;
        }
        let mut cuts: Vec<f64> = vec![0.0, 1.0];
        for loop_ in self.boundary_loops() {
            for (u, v) in loop_.edges() {
                if let Some(t) = arc_crossing_fraction(a, b, u, v) {
                    cuts.push(t);
                }
            }
        }
        cuts.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
        let mut pieces: Vec<f64> = Vec::with_capacity(cuts.len());
        for cut in cuts {
            let kept = pieces
                .last()
                .map(|last: &f64| (cut - last).abs() > 1e-12)
                .unwrap_or(true);
            if kept {
                pieces.push(cut);
            }
        }
        pieces.windows(2).all(|piece| {
            let middle = along_arc(a, b, (piece[0] + piece[1]) * 0.5);
            self.contains_or_touches(middle)
        })
    }
}

// ---------------------------------------------------------------------------
// Walking a geometry
// ---------------------------------------------------------------------------

/// Call `visit` with every vertex of a geometry, in order.
fn for_each_vertex(g: &Geometry, visit: &mut impl FnMut(Point)) {
    match g {
        Geometry::Point(p) => visit(*p),
        Geometry::LineString(points) => points.iter().for_each(|p| visit(*p)),
        Geometry::Polygon(rings) => rings
            .iter()
            .for_each(|ring| ring.iter().for_each(|p| visit(*p))),
        Geometry::MultiPoint(points) => points.iter().for_each(|p| visit(*p)),
        Geometry::MultiLineString(lines) => lines
            .iter()
            .for_each(|line| line.iter().for_each(|p| visit(*p))),
        Geometry::MultiPolygon(polygons) => polygons.iter().for_each(|rings| {
            rings
                .iter()
                .for_each(|ring| ring.iter().for_each(|p| visit(*p)))
        }),
        Geometry::GeometryCollection(parts) => {
            parts.iter().for_each(|part| for_each_vertex(part, visit))
        }
    }
}

/// Do all of a geometry's vertices satisfy `predicate`? (An empty geometry
/// satisfies it, having no vertex to test.)
fn all_vertices(g: &Geometry, mut predicate: impl FnMut(Point) -> bool) -> bool {
    let mut holds = true;
    for_each_vertex(g, &mut |p| {
        if holds && !predicate(p) {
            holds = false;
        }
    });
    holds
}

/// Every linear piece of a geometry, as a pair of endpoints.
fn geometry_edges(g: &Geometry) -> Vec<(Point, Point)> {
    let mut edges = Vec::new();
    for_each_edge(g, &mut |edge| edges.push(edge));
    edges
}

/// Call `visit` with every linear piece of a geometry, in order.
fn for_each_edge(g: &Geometry, visit: &mut impl FnMut((Point, Point))) {
    let walk = |points: &[Point], visit: &mut dyn FnMut((Point, Point))| {
        if points.len() < 2 {
            return;
        }
        for pair in points.windows(2) {
            visit((pair[0], pair[1]));
        }
        // A closed ring repeats its first vertex at the end.
        if points.len() > 2 && points[0] == points[points.len() - 1] {
            visit((points[points.len() - 1], points[0]));
        }
    };
    match g {
        Geometry::Point(_) | Geometry::MultiPoint(_) => {}
        Geometry::LineString(points) => walk(points, visit),
        Geometry::Polygon(rings) => {
            for ring in rings {
                walk(ring, visit);
            }
        }
        Geometry::MultiLineString(lines) => {
            for line in lines {
                walk(line, visit);
            }
        }
        Geometry::MultiPolygon(polygons) => {
            for rings in polygons {
                for ring in rings {
                    walk(ring, visit);
                }
            }
        }
        Geometry::GeometryCollection(parts) => {
            parts.iter().for_each(|part| for_each_edge(part, visit))
        }
    }
}

/// Do the two vertex lists describe the same ring, whatever their order?
fn same_vertex_set(a: &[Point], b: &[Point]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut taken = vec![false; b.len()];
    a.iter().all(|p| {
        let found = b
            .iter()
            .enumerate()
            .find(|(i, q)| !taken[*i] && (p.x - q.x).abs() < 1e-12 && (p.y - q.y).abs() < 1e-12);
        match found {
            Some((i, _)) => {
                taken[i] = true;
                true
            }
            None => false,
        }
    })
}

// ---------------------------------------------------------------------------
// Containment
// ---------------------------------------------------------------------------

/// Is the geometry entirely inside the shape?
///
/// * `GeoShape::Center` / `Box` / `Polygon` are planar and mean what they say
///   only for a `2d` index.
/// * `GeoShape::CenterSphere` measures an angular radius, on either index type.
/// * `GeoShape::Geometry(polygon)` is spherical (and strictly containing) for a
///   `2dsphere` index and planar (boundary inclusive) for a `2d` index.
pub fn geometry_within(g: &Geometry, shape: &GeoShape, index_type: GeoIndexType) -> bool {
    match shape {
        GeoShape::Center(center, radius) => {
            // A disk is convex, so testing the vertices suffices.
            all_vertices(g, |v| distance_within(*center, v, *radius))
        }
        GeoShape::Box(corner, opposite) => {
            // A box is convex, so testing the vertices suffices.
            let (left, right) = (corner.x.min(opposite.x), corner.x.max(opposite.x));
            let (bottom, top) = (corner.y.min(opposite.y), corner.y.max(opposite.y));
            all_vertices(g, |v| {
                v.x >= left && v.x <= right && v.y >= bottom && v.y <= top
            })
        }
        GeoShape::Polygon(ring) => planar_polygon_within_ring(g, ring),
        GeoShape::CenterSphere(center, radius) => within_cap(g, *center, *radius),
        GeoShape::Geometry(inner) => within_geometry(g, inner, index_type),
    }
}

/// The `$geometry` shape: what "within" means depends on the index type.
fn within_geometry(g: &Geometry, inner: &Geometry, index_type: GeoIndexType) -> bool {
    match (index_type, inner) {
        (GeoIndexType::TwoD, Geometry::Polygon(rings)) => {
            planar_polygon_within_ring(g, rings.first().map(|r| r.as_slice()).unwrap_or(&[]))
        }
        (GeoIndexType::TwoD, other) => planar_within_planar_shape(g, other),
        (GeoIndexType::TwoDSphere, Geometry::Polygon(rings)) => {
            within_region(g, &Region::from_rings(rings))
        }
        (GeoIndexType::TwoDSphere, Geometry::MultiPolygon(polygons)) => polygons
            .iter()
            .any(|rings| within_region(g, &Region::from_rings(rings))),
        (GeoIndexType::TwoDSphere, Geometry::Point(p)) => same_position(g, *p),
        (GeoIndexType::TwoDSphere, _) => false,
    }
}

/// Spherical containment in any one of the polygons, if it built.
fn within_region(g: &Geometry, region: &Option<Region>) -> bool {
    match region {
        Some(region) => spherical_within_region(g, region),
        None => false,
    }
}

/// Does `g` stand at the very same place as the point `p`?
fn same_position(g: &Geometry, p: Point) -> bool {
    matches!(g, Geometry::Point(q) if (q.x - p.x).abs() < 1e-12 && (q.y - p.y).abs() < 1e-12)
}

/// Planar containment in a legacy `2d` polygon (`$polygon`): every vertex of the
/// geometry inside the polygon, and no edge crossing its boundary.
fn planar_polygon_within_ring(g: &Geometry, ring: &[Point]) -> bool {
    if ring.len() < 3 {
        return false;
    }
    if !all_vertices(g, |v| planar_point_in_polygon(ring, v)) {
        return false;
    }
    // The polygon need not be convex, so an edge could leave and come back.
    geometry_edges(g).iter().all(|(a, b)| {
        !ring
            .iter()
            .enumerate()
            .any(|(i, c)| proper_crossing(*a, *b, *c, ring[(i + 1) % ring.len()]))
    })
}

/// Planar containment in an arbitrary planar shape (a `2d` index with
/// `$geometry`).
fn planar_within_planar_shape(g: &Geometry, shape: &Geometry) -> bool {
    match shape {
        Geometry::Polygon(rings) => {
            let outer = rings.first().map(|r| r.as_slice()).unwrap_or(&[]);
            if outer.len() < 3 {
                return false;
            }
            all_vertices(g, |v| {
                planar_point_in_polygon(outer, v)
                    && !rings
                        .iter()
                        .skip(1)
                        .any(|hole| planar_point_in_polygon(hole, v))
            })
        }
        Geometry::Point(p) => all_vertices(g, |v| {
            (v.x - p.x).abs() < 1e-12 && (v.y - p.y).abs() < 1e-12
        }),
        Geometry::LineString(points) => {
            let shape_edges = geometry_edges(&Geometry::LineString(points.clone()));
            geometry_edges(g).iter().all(|(a, b)| {
                shape_edges
                    .iter()
                    .all(|(c, d)| !proper_crossing(*a, *b, *c, *d) && !touching(*a, *b, *c, *d))
            })
        }
        Geometry::MultiPoint(points) => points.iter().all(|p| {
            all_vertices(g, |v| {
                (v.x - p.x).abs() < 1e-12 && (v.y - p.y).abs() < 1e-12
            })
        }),
        _ => false,
    }
}

/// Spherical containment in a cap of the given angular radius.
fn within_cap(g: &Geometry, center: Point, radius: f64) -> bool {
    if radius < 0.0 {
        return false;
    }
    let axis = UnitVec::of(center);
    let beyond = |p: UnitVec| axis.angle_to(p) > radius + 1e-12;
    if !all_vertices(g, |v| !beyond(UnitVec::of(v))) {
        return false;
    }
    // A cap wider than a hemisphere can hold a whole edge between two vertices
    // that are both inside it, so the edge midpoints are tested as well.
    if radius > std::f64::consts::FRAC_PI_2 {
        return geometry_edges(g)
            .iter()
            .all(|(a, b)| !beyond(along_arc(UnitVec::of(*a), UnitVec::of(*b), 0.5)));
    }
    true
}

/// Spherical containment in a spherical polygon.
///
/// The rules mongod documents, and the probes measured:
///
/// * a point is contained when it is inside the polygon **or on its boundary**;
/// * a line is contained when the whole line is inside the polygon **or on its
///   boundary**;
/// * a polygon is contained when all of its vertices are **strictly** inside; a
///   polygon that merely touches the query boundary is *not* contained, except
///   for the very same polygon (the same vertex set), which is reported as
///   contained.
fn spherical_within_region(g: &Geometry, region: &Region) -> bool {
    match g {
        Geometry::Point(p) => region.contains_or_touches(UnitVec::of(*p)),
        Geometry::LineString(points) => {
            if points.len() < 2 {
                return false;
            }
            points
                .windows(2)
                .all(|w| region.arc_stays_within(UnitVec::of(w[0]), UnitVec::of(w[1])))
        }
        Geometry::Polygon(rings) => spherical_polygon_within_region(rings, region),
        Geometry::MultiPoint(points) => points
            .iter()
            .all(|p| region.contains_or_touches(UnitVec::of(*p))),
        Geometry::MultiLineString(lines) => lines.iter().all(|points| {
            points
                .windows(2)
                .all(|w| region.arc_stays_within(UnitVec::of(w[0]), UnitVec::of(w[1])))
        }),
        Geometry::MultiPolygon(polygons) => polygons
            .iter()
            .all(|rings| spherical_polygon_within_region(rings, region)),
        Geometry::GeometryCollection(parts) => parts
            .iter()
            .all(|part| spherical_within_region(part, region)),
    }
}

/// Spherical containment of one polygon in a region.
fn spherical_polygon_within_region(rings: &[Vec<Point>], region: &Region) -> bool {
    let Some(outer) = rings.first() else {
        return false;
    };
    if outer.len() < 3 {
        return false;
    }
    if rings.len() == 1 && same_vertex_set(outer, &shell_points(region)) {
        return true;
    }
    if !outer
        .iter()
        .all(|v| region.encloses_strictly(UnitVec::of(*v)))
    {
        return false;
    }
    !geometry_edges(&Geometry::Polygon(vec![outer.clone()]))
        .iter()
        .any(|(a, b)| arc_crosses_boundary(region, *a, *b))
}

/// The outer ring of a region, as longitude/latitude points.
fn shell_points(region: &Region) -> Vec<Point> {
    region
        .shell
        .verts
        .iter()
        .copied()
        .map(|v| v.to_point())
        .collect()
}

/// Does the arc `a..b` cross the boundary of the region at a point interior to
/// both?
fn arc_crosses_boundary(region: &Region, a: Point, b: Point) -> bool {
    let (av, bv) = (UnitVec::of(a), UnitVec::of(b));
    for loop_ in region.boundary_loops() {
        for (u, v) in loop_.edges() {
            if arc_crossing_fraction(av, bv, u, v).is_none() {
                continue;
            }
            let Some(hit) = u.cross(v).direction() else {
                continue;
            };
            let inside_a = av.angle_to(bv) - av.angle_to(hit) - hit.angle_to(bv);
            let inside_b = u.angle_to(v) - u.angle_to(hit) - hit.angle_to(v);
            if inside_a > 1e-9 && inside_b > 1e-9 {
                return true;
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Intersection
// ---------------------------------------------------------------------------

/// Do the two geometries intersect?
///
/// This is **great-circle** geometry: the boundary of a `2dsphere` geometry is a
/// geodesic, not a straight line in the longitude/latitude plane. A query point
/// therefore reaches a line only at one of its vertices, and reaches a polygon
/// whenever it is inside or on it.
pub fn geometry_intersects(a: &Geometry, b: &Geometry) -> bool {
    if let Some(answer) = single_parts_intersect(a, b) {
        return answer;
    }
    // A multi geometry or a collection is the union of its parts, so it meets
    // the other side when any one of its parts does. The lines go first: the
    // vertex test between two lines runs one way round only, and mongod always
    // asks it of the line it took out of the multi.
    match (a, b) {
        (Geometry::MultiLineString(x), Geometry::MultiLineString(y)) => {
            x.iter().any(|l| y.iter().any(|m| lines_cross(l, m)))
        }
        (Geometry::MultiLineString(lines), other) => lines
            .iter()
            .any(|l| geometry_intersects(&Geometry::LineString(l.clone()), other)),
        (other, Geometry::MultiLineString(lines)) => lines
            .iter()
            .any(|l| geometry_intersects(&Geometry::LineString(l.clone()), other)),
        (Geometry::MultiPoint(points), other) => points
            .iter()
            .any(|p| geometry_intersects(&Geometry::Point(*p), other)),
        (Geometry::MultiPolygon(polygons), other) => polygons
            .iter()
            .any(|p| geometry_intersects(&Geometry::Polygon(p.clone()), other)),
        (Geometry::GeometryCollection(parts), other) => {
            parts.iter().any(|part| geometry_intersects(part, other))
        }
        (other, Geometry::MultiPoint(points)) => points
            .iter()
            .any(|p| geometry_intersects(&Geometry::Point(*p), other)),
        (other, Geometry::MultiPolygon(polygons)) => polygons
            .iter()
            .any(|p| geometry_intersects(&Geometry::Polygon(p.clone()), other)),
        (other, Geometry::GeometryCollection(parts)) => {
            parts.iter().any(|part| geometry_intersects(part, other))
        }
        // Every single-part pair is settled above.
        _ => false,
    }
}

/// The answer for two single-part geometries, or `None` when either side is a
/// multi geometry or a collection.
fn single_parts_intersect(a: &Geometry, b: &Geometry) -> Option<bool> {
    match (a, b) {
        (Geometry::Point(p), Geometry::Point(q)) => Some(close_points(*p, *q)),
        (Geometry::Point(p), Geometry::LineString(points))
        | (Geometry::LineString(points), Geometry::Point(p)) => Some(line_has_vertex(points, *p)),
        (Geometry::Point(p), Geometry::Polygon(rings))
        | (Geometry::Polygon(rings), Geometry::Point(p)) => Some(
            Region::from_rings(rings)
                .map(|region| region.contains_or_touches(UnitVec::of(*p)))
                .unwrap_or(false),
        ),
        (Geometry::LineString(x), Geometry::LineString(y)) => Some(lines_cross(x, y)),
        (Geometry::LineString(points), Geometry::Polygon(rings))
        | (Geometry::Polygon(rings), Geometry::LineString(points)) => Some(
            Region::from_rings(rings)
                .map(|region| line_meets_region(points, &region))
                .unwrap_or(false),
        ),
        (Geometry::Polygon(x), Geometry::Polygon(y)) => Some(polygons_cross(x, y)),
        _ => None,
    }
}

/// Are two coordinate pairs the same place, to a millionth of a degree?
fn close_points(a: Point, b: Point) -> bool {
    (a.x - b.x).abs() < 1e-12 && (a.y - b.y).abs() < 1e-12
}

/// Point vs line: a match only at a VERTEX.
///
/// A point strictly inside an edge is a degenerate crossing mongod does not
/// count, which the probes pin: `[180, 0]` and `[160, 0]` meet the line
/// `[160, 0]`-`[180, 0]`, while `[170, 0]` does not. A point on a polygon's
/// boundary, on the other hand, is a match.
fn line_has_vertex(points: &[Point], p: Point) -> bool {
    points.iter().any(|q| close_points(*q, p))
}

/// Line vs line: any pair of edges that meet, endpoints included.
fn lines_cross(x: &[Point], y: &[Point]) -> bool {
    if x.len() < 2 || y.len() < 2 {
        return false;
    }
    x.windows(2).any(|edge_x| {
        let (a, b) = (UnitVec::of(edge_x[0]), UnitVec::of(edge_x[1]));
        y.windows(2).any(|edge_y| {
            let (c, d) = (UnitVec::of(edge_y[0]), UnitVec::of(edge_y[1]));
            arcs_intersect(a, b, c, d) || arc_holds(a, b, c) || arc_holds(a, b, d)
        })
    })
}

/// Line vs polygon: a boundary crossing, a shared endpoint, or a line that lies
/// wholly inside.
fn line_meets_region(points: &[Point], region: &Region) -> bool {
    if points.len() < 2 {
        return false;
    }
    points.windows(2).any(|edge| {
        let (a, b) = (UnitVec::of(edge[0]), UnitVec::of(edge[1]));
        let crosses = region.boundary_loops().any(|loop_| {
            loop_.edges().any(|(u, v)| {
                arcs_intersect(a, b, u, v) || arc_holds(a, b, u) || arc_holds(a, b, v)
            })
        });
        crosses || region.encloses_strictly(along_arc(a, b, 0.5))
    })
}

/// Polygon vs polygon: the boundaries cross or touch, or one is inside the
/// other.
fn polygons_cross(x: &[Vec<Point>], y: &[Vec<Point>]) -> bool {
    let (Some(left), Some(right)) = (Region::from_rings(x), Region::from_rings(y)) else {
        return false;
    };
    // Do the boundaries meet?
    let boundaries_meet = left.boundary_loops().any(|loop_x| {
        loop_x.edges().any(|(u, v)| {
            right.boundary_loops().any(|loop_y| {
                loop_y.edges().any(|(s, t)| {
                    arcs_intersect(u, v, s, t) || arc_holds(u, v, s) || arc_holds(u, v, t)
                })
            })
        })
    });
    if boundaries_meet {
        return true;
    }
    // Is a vertex of one inside the other?
    left.shell.verts.iter().any(|p| right.encloses_strictly(*p))
        || right.shell.verts.iter().any(|p| left.encloses_strictly(*p))
}

// ---------------------------------------------------------------------------
// Reading geometry out of a document
// ---------------------------------------------------------------------------

/// Every value stored at `field` in a document, walked BY REFERENCE.
///
/// A dotted path is followed one part at a time; an array on the way is
/// traversed the way MongoDB traverses it for a multikey index, looking at the
/// documents it holds.
fn field_values<'a>(doc: &'a Document, field: &str) -> Vec<&'a Bson> {
    let mut found: Vec<&Bson> = Vec::new();
    let mut first = true;
    for part in field.split('.') {
        let mut next: Vec<&Bson> = Vec::new();
        if first {
            if let Some(value) = doc.get(part) {
                next.push(value);
            }
            first = false;
        } else {
            for value in &found {
                match value {
                    Bson::Document(inner) => {
                        if let Some(v) = inner.get(part) {
                            next.push(v);
                        }
                    }
                    Bson::Array(items) => {
                        for item in items {
                            if let Bson::Document(inner) = item {
                                if let Some(v) = inner.get(part) {
                                    next.push(v);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        found = next;
        if found.is_empty() {
            return found;
        }
    }
    found
}

/// Extract the geometry stored at `field` in a document.
///
/// The field may hold a GeoJSON object, a legacy `[x, y]` pair, or an array of
/// either. Returns `None` when the field is missing or holds no geometry.
pub fn document_geometry(doc: &Document, field: &str) -> Option<Geometry> {
    document_geometries(doc, field).into_iter().next()
}

/// The point stored at `field`, navigated by reference.
///
/// This is the hot path of `$geoNear`, which measures the distance of every
/// document, so nothing is cloned. Only the FIRST geometry at the path counts:
/// a first leaf that parses as a non-point geometry means the document has no
/// point, and so does a path with nothing parseable at all.
pub fn document_point(doc: &Document, field: &str) -> Option<Point> {
    for value in field_values(doc, field) {
        match parse_geometry(value) {
            Ok(Geometry::Point(p)) => return Some(p),
            Ok(_) => return None,
            Err(_) => {}
        }
        // A `2d` index stores the LEGACY shape -- a coordinate pair, not a
        // GeoJSON point -- and the pair is read the same way.
        if let Ok(p) = parse_point(value) {
            return Some(p);
        }
    }
    None
}

/// Every geometry stored at `field` in a document.
///
/// A field holding an array of geometries yields one entry per element: the
/// indexes are multikey for such fields, and a `$geoWithin` match needs *any* of
/// the elements to satisfy the shape.
pub fn document_geometries(doc: &Document, field: &str) -> Vec<Geometry> {
    let mut out = Vec::new();
    for value in field_values(doc, field) {
        collect_geometries(value, &mut out);
    }
    out
}

/// The geometry one stored value stands for on its own: a GeoJSON object, or a
/// legacy coordinate pair (an array of two numbers, or an object whose first two
/// values are one).
fn one_geometry(value: &Bson) -> Option<Geometry> {
    match value {
        Bson::Document(doc) if doc.contains_key("type") => parse_geometry(value).ok(),
        _ => parse_point(value).ok().map(Geometry::Point),
    }
}

/// The geometries one stored value stands for.
///
/// A legacy coordinate pair is a single point; any other array is a list of
/// parts, each of which is a coordinate pair (all of them together make a
/// `MultiPoint`) or a GeoJSON object (each one stands for itself, and the pairs
/// in the same array are then ignored, as they are for a multikey index).
fn collect_geometries(value: &Bson, out: &mut Vec<Geometry>) {
    let Bson::Array(items) = value else {
        out.extend(one_geometry(value));
        return;
    };
    if is_coordinate_array(items) {
        out.extend(one_geometry(value));
        return;
    }
    let mut pairs: Vec<Point> = Vec::new();
    let mut parts: Vec<Geometry> = Vec::new();
    for item in items {
        match item {
            Bson::Array(inner) if is_coordinate_array(inner) => {
                pairs.extend(parse_point(item).ok());
            }
            Bson::Document(doc) if doc.contains_key("type") => {
                parts.extend(parse_geometry(item).ok());
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        if !pairs.is_empty() {
            out.push(Geometry::MultiPoint(pairs));
        }
    } else {
        out.append(&mut parts);
    }
}

/// Is this array exactly two numbers -- a legacy coordinate pair?
fn is_coordinate_array(items: &[Bson]) -> bool {
    items.len() == 2 && items.iter().all(|v| number(v).is_some())
}

// ---------------------------------------------------------------------------
// Write-time validation
// ---------------------------------------------------------------------------

/// The failure a geospatial index reports when a document's geo field cannot be
/// indexed.
///
/// The `2dsphere` failure is mongod's code 510 (`GeoKeyExtractionFailed`, and
/// 511 for a time-series collection), which names the reason after the colon;
/// the `2d` index has its own codes (16804, 13068, 13026 and 13027). The rules
/// are the ones `scripts/probes/geo/probe_write_types.py` measured.
#[derive(Clone, Debug, PartialEq)]
pub enum GeoWriteFailure {
    /// A `2dsphere` index could not extract the geometry keys: `reason` is the
    /// text mongod names after the colon.
    ///
    /// `code` is mongod's own code when it is not the caller's (the time-series
    /// path reports a coordinate outside the bounds with its own 167551), and
    /// `index_layer` marks the refusals the INDEX layer raises: the time-series
    /// path names the plan executor for those, and only for those.
    Sphere {
        reason: String,
        code: Option<u32>,
        index_layer: bool,
        /// The message is mongod's older form -- *"Can't extract geo keys:
        /// <reason>"*, without the path and the document -- and carries no
        /// `errInfo`. The time-series path's own bounds refusal uses it.
        legacy_message: bool,
    },
    /// A `2d` index refused the location value. `code` is mongod's own code and
    /// `with_document` marks the codes whose message carries the offending
    /// document.
    TwoD {
        code: u32,
        reason: String,
        with_document: bool,
    },
}

/// The code mongod reports for a coordinate outside the bounds on the
/// time-series path.
const TS_BOUNDS_CODE: u32 = 167551;

impl GeoWriteFailure {
    /// A plain `2dsphere` refusal, from the index layer or not.
    fn sphere(reason: impl Into<String>, index_layer: bool) -> GeoWriteFailure {
        GeoWriteFailure::Sphere {
            reason: reason.into(),
            code: None,
            index_layer,
            legacy_message: false,
        }
    }

    /// A plain `2dsphere` refusal the index layer does not own.
    fn plain(reason: impl Into<String>) -> GeoWriteFailure {
        GeoWriteFailure::sphere(reason, false)
    }

    /// The time-series path's own bounds refusal: its code, its older message
    /// form, and the layer that owns the value.
    fn timeseries_bounds(reason: String, index_layer: bool) -> GeoWriteFailure {
        GeoWriteFailure::Sphere {
            reason,
            code: Some(TS_BOUNDS_CODE),
            index_layer,
            legacy_message: true,
        }
    }

    /// A `2d` refusal; every `2d` code but 16804 names the offending document.
    fn two_d(code: u32, reason: &str) -> GeoWriteFailure {
        GeoWriteFailure::TwoD {
            code,
            reason: reason.to_string(),
            with_document: code != 16804,
        }
    }
}

/// The reason mongod names for a document that carries no GeoJSON type.
const NO_GEOJSON_TYPE: &str = "unknown GeoJSON type (type field missing or not a string)";

/// The `2d` reasons, by code.
const TWO_D_MALFORMED: &str = "location object expected, location array not in correct format";
const TWO_D_NOT_A_PAIR: &str = "geo values must be 'legacy coordinate pairs' for 2d indexes";
const TWO_D_ONE_ELEMENT: &str = "geo field only has 1 element";
const TWO_D_OUT_OF_RANGE: &str = "point not in interval of [ -180, 180 ]";

/// Check a document's value for a geospatial index, mongod's rules.
///
/// `timeseries` marks the time-series collection's data path, where a
/// `2dsphere` index stores points only.
pub fn geo_write_check(
    value: &Bson,
    index_type: GeoIndexType,
    timeseries: bool,
) -> Result<(), GeoWriteFailure> {
    let check: fn(&Bson, bool) -> Result<(), GeoWriteFailure> = match index_type {
        GeoIndexType::TwoDSphere => check_sphere_write,
        // A `2d` index has no time-series data path of its own.
        GeoIndexType::TwoD => |value, _timeseries| check_two_d_write(value),
    };
    check(value, timeseries)
}

/// The `2dsphere` write rules.
fn check_sphere_write(value: &Bson, timeseries: bool) -> Result<(), GeoWriteFailure> {
    match value {
        // A null (or absent) geo field is not indexed: the document is accepted.
        Bson::Null => Ok(()),
        Bson::Array(items) => sphere_check_array(value, items, timeseries),
        Bson::Document(doc) => match doc.get("type") {
            Some(Bson::String(kind)) => check_geojson_write(doc, kind, timeseries),
            // A `type` that is not a string is not a GeoJSON type: the value
            // is read as a legacy coordinate pair by the time-series layer, and
            // that refusal is bare.
            Some(_) => check_legacy_object_write(doc, timeseries, false),
            // A document without a type is a legacy coordinate object, and the
            // index layer owns it: that refusal names the plan executor on the
            // time-series path.
            None => check_legacy_object_write(doc, timeseries, true),
        },
        other => Err(GeoWriteFailure::sphere(
            format!(
                "geo element must be an array or object, got {}",
                bson_type_name(other)
            ),
            false,
        )),
    }
}

/// A legacy coordinate array under a `2dsphere` index: the flat pair's rules,
/// then the range.
fn sphere_check_array(
    value: &Bson,
    items: &[Bson],
    timeseries: bool,
) -> Result<(), GeoWriteFailure> {
    if items.is_empty() {
        return Ok(());
    }
    let point = read_pair(value, Altitude::Ignored).map_err(GeoWriteFailure::plain)?;
    require_finite(point).map_err(GeoWriteFailure::plain)?;
    if timeseries {
        // The time-series path checks the pair against the WGS84 bounds and
        // reports its own code; a normal collection projects the flat pair into
        // the spherical CRS instead.
        require_wgs84(point).map_err(|reason| GeoWriteFailure::timeseries_bounds(reason, false))
    } else {
        check_flat_range(point).map_err(GeoWriteFailure::plain)
    }
}

/// The GeoJSON geometries a `2dsphere` index accepts, and the rules of each.
fn check_geojson_write(
    doc: &Document,
    kind: &str,
    timeseries: bool,
) -> Result<(), GeoWriteFailure> {
    match kind {
        "Point" => {
            let coords = coordinates_member(
                doc,
                "Point must be an array or object, instead got type missing",
            )
            .map_err(|reason| GeoWriteFailure::sphere(reason, false))?;
            let point = read_pair(coords, Altitude::Ignored).map_err(GeoWriteFailure::plain)?;
            require_wgs84(point).map_err(GeoWriteFailure::plain)
        }
        "Polygon" | "LineString" | "MultiPoint" | "MultiLineString" | "MultiPolygon"
        | "GeometryCollection" => {
            // A time-series collection's `2dsphere` index stores points only.
            if timeseries {
                return Err(GeoWriteFailure::sphere(
                    "Time-series collections '2dsphere' indexes only support point data",
                    false,
                ));
            }
            parse_geometry(&Bson::Document(doc.clone()))
                .map(|_| ())
                .map_err(GeoWriteFailure::plain)
        }
        other => Err(GeoWriteFailure::sphere(
            format!("unknown GeoJSON type '{other}'"),
            // The index layer cannot resolve the type: the time-series path
            // names the plan executor for it.
            true,
        )),
    }
}

/// A legacy coordinate object (`{x: 1, y: 2}`): the first two elements are the
/// pair, and a document that is not one is not a geometry at all.
///
/// `index_layer` marks the documents the INDEX layer owns: a document that names
/// no GeoJSON type at all, whose refusal names the plan executor on the
/// time-series path.
fn check_legacy_object_write(
    doc: &Document,
    timeseries: bool,
    index_layer: bool,
) -> Result<(), GeoWriteFailure> {
    let pair = doc
        .values()
        .take(2)
        .map(number)
        .collect::<Vec<Option<f64>>>();
    // An empty document is not indexed, and is accepted.
    if pair.is_empty() {
        return Ok(());
    }
    let [Some(x), Some(y)] = [
        pair.first().copied().flatten(),
        pair.get(1).copied().flatten(),
    ] else {
        return Err(GeoWriteFailure::sphere(NO_GEOJSON_TYPE, index_layer));
    };
    let point = Point::new(x, y);
    // A non-finite coordinate does not read as a legacy pair to mongod at all:
    // the document is reported as naming no GeoJSON type.
    if require_finite(point).is_err() {
        return Err(GeoWriteFailure::sphere(NO_GEOJSON_TYPE, index_layer));
    }
    if timeseries {
        require_wgs84(point)
            .map_err(|reason| GeoWriteFailure::timeseries_bounds(reason, index_layer))
    } else {
        check_flat_range(point).map_err(GeoWriteFailure::plain)
    }
}

/// The `2d` write rules: only a legacy coordinate pair is indexed.
fn check_two_d_write(value: &Bson) -> Result<(), GeoWriteFailure> {
    match value {
        Bson::Array(items) => two_d_array(items),
        Bson::Document(doc) => {
            // A GeoJSON geometry is not a legacy coordinate pair.
            if matches!(doc.get("type"), Some(Bson::String(_))) {
                return Err(GeoWriteFailure::two_d(16804, TWO_D_MALFORMED));
            }
            two_d_object(doc)
        }
        // A scalar is not indexed by a `2d` index either, and is accepted.
        _ => Ok(()),
    }
}

/// A `2d` array: the first two elements are the coordinate pair.
///
/// A non-numeric FIRST element is a malformed array; a non-numeric SECOND one is
/// not a legacy coordinate pair at all.
fn two_d_array(items: &[Bson]) -> Result<(), GeoWriteFailure> {
    if items.is_empty() {
        return Ok(());
    }
    if items.len() == 1 {
        return Err(GeoWriteFailure::two_d(13068, TWO_D_ONE_ELEMENT));
    }
    let Some(x) = number(&items[0]) else {
        return Err(GeoWriteFailure::two_d(16804, TWO_D_MALFORMED));
    };
    let Some(y) = number(&items[1]) else {
        return Err(GeoWriteFailure::two_d(13026, TWO_D_NOT_A_PAIR));
    };
    check_two_d_range(x, y)
}

/// A `2d` object: the first two values are the coordinate pair.
fn two_d_object(doc: &Document) -> Result<(), GeoWriteFailure> {
    if doc.is_empty() {
        return Ok(());
    }
    let mut values = doc.values();
    let first = values.next().expect("the document is not empty");
    let Some(second) = values.next() else {
        return Err(GeoWriteFailure::two_d(13068, TWO_D_ONE_ELEMENT));
    };
    let (Some(x), Some(y)) = (number(first), number(second)) else {
        return Err(GeoWriteFailure::two_d(13026, TWO_D_NOT_A_PAIR));
    };
    check_two_d_range(x, y)
}

/// The `2d` index's own range: the FIRST coordinate only, in [-180, 180].
fn check_two_d_range(x: f64, _y: f64) -> Result<(), GeoWriteFailure> {
    (-180.0..=180.0)
        .contains(&x)
        .then_some(())
        .ok_or_else(|| GeoWriteFailure::two_d(13027, TWO_D_OUT_OF_RANGE))
}

/// A legacy coordinate pair's range: the flat projection's own limits.
fn check_flat_range(point: Point) -> Result<(), String> {
    if within_wgs84(point) {
        Ok(())
    } else {
        Err("can't project geometry from FLAT CRS into spherical CRS".to_string())
    }
}
