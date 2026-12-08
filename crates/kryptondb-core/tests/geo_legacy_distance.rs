//! The legacy `$geoNear` distance: mongod 8.3.9's digits, measured.
//!
//! The stage's distance VALUE is not the bare S2 angle. `mongod` computes
//! the angle in METRES (`GeometryContainer::minDistance` multiplies by
//! `kRadiusOfEarthInMeters`) and divides it back by the radius to report
//! radians (`exec/classic/geo_near.cpp`). The round trip through the meters
//! is what makes the last digits agree -- the bare angle is three ULP off on
//! some points, which is the whole of the old backlog row O8.
//!
//! The distances below are mongod 8.3.9's own answers, measured by
//! `scripts/perf-campaign/probe_geo_near_legacy.py` (the record
//! `scripts/perf-campaign/results/2026-12-06/geo-near-legacy.md`).

use kryptondb_core::geo::{legacy_point_distance_rad, planar_distance, Point};

/// The distance mongod reports for a legacy pair, in radians.
fn legacy(lon: f64, lat: f64) -> f64 {
    legacy_point_distance_rad(Point { x: lon, y: lat }, Point { x: 0.0, y: 0.0 })
}

/// mongod's own answers, digit for digit.
const CASES: &[(f64, f64, f64)] = &[
    // The identical point.
    (0.0, 0.0, 0.0),
    // One degree apart on either axis.
    (1.0, 0.0, 0.017453292519943295),
    (0.0, 1.0, 0.017453292519943295),
    // The point the backlog row O8 named: one degree on both axes.
    (1.0, 1.0, 0.024682056391766433),
    (1.0, -1.0, 0.024682056391766433),
    // Two degrees on one axis, and a tenth of a degree on both.
    (2.0, 0.0, 0.03490658503988659),
    (0.5, 0.5, 0.012341263173265504),
    // The far ones, where the angle is large.
    (10.0, 20.0, 0.3886629117282934),
    (-30.0, 45.0, 0.9117382909684876),
    (179.0, 89.0, 1.5882469608239678),
    (120.0, -60.0, 1.8234765819369751),
    (45.0, 45.0, 1.0471975511965976),
    // A very small angle, where `acos` would lose it entirely.
    (0.001, 0.002, 3.9026748504196716e-05),
    // The poles and the antimeridian.
    (0.0, 89.0, 1.5533430342749532),
    (89.0, 0.0, 1.5533430342749532),
    (-179.0, -89.0, 1.5882469608239678),
];

#[test]
fn the_legacy_radians_distance_matches_mongod_digit_for_digit() {
    for (lon, lat, want) in CASES {
        let got = legacy(*lon, *lat);
        assert_eq!(
            got.to_bits(),
            want.to_bits(),
            "the distance for ({}, {}) is {:?}, mongod answers {:?}",
            lon,
            lat,
            got,
            want
        );
    }
}

/// The same distance measured the other way round: the point is the origin
/// and the near is the point. `mongod` computes the angle between the two,
/// so the answer is the same.
#[test]
fn the_legacy_radians_distance_is_symmetric() {
    for (lon, lat, want) in CASES {
        let got = legacy_point_distance_rad(Point { x: 0.0, y: 0.0 }, Point { x: *lon, y: *lat });
        assert_eq!(
            got.to_bits(),
            want.to_bits(),
            "the distance for ({}, {}) is {:?}, mongod answers {:?}",
            lon,
            lat,
            got,
            want
        );
    }
}

/// The legacy pair on a `2d` index measures in COORDINATE UNITS: the planar
/// distance, which is a different function of the same pair.
#[test]
fn the_planar_distance_is_in_coordinate_units() {
    let cases: &[(f64, f64, f64)] = &[
        (0.0, 0.0, 0.0),
        (1.0, 0.0, 1.0),
        (0.0, 1.0, 1.0),
        (3.0, 4.0, 5.0),
        (-30.0, 45.0, 54.08326913195984),
        (10.0, 20.0, 22.360679774997898),
    ];
    for (lon, lat, want) in cases {
        let got = planar_distance(Point { x: *lon, y: *lat }, Point { x: 0.0, y: 0.0 });
        assert_eq!(
            got.to_bits(),
            want.to_bits(),
            "the planar distance for ({}, {}) is {:?}, mongod answers {:?}",
            lon,
            lat,
            got,
            want
        );
    }
}
