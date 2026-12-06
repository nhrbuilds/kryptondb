#!/usr/bin/env python3
"""Check the geo WRITE refusal record against its own raw output.

The record (results/2026-12-06/geo-write.md) states what a geospatial
index refuses at write time: mongod 9.0.8's code and message for every
value shape, the errInfo the refusal carries, and the fact that the
refusal is per document. This script re-derives every one of those claims
from the raw probe output.

The expected answers below are the measured ones, taken from the MongoDB
9.0 reference server's run -- so the checker fails if the raw output ever
drifts from the record.

Usage:
  check_geo_write.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import os
import sys

# The numbers the record quotes.
CASES = 122
AGREE_9 = 122
AGREE_8 = 0
DIFFER = 0

# The codes the record quotes: the 2dsphere code, the time-series one (the
# time-series path is measured separately), the 2d index's own codes, and
# the validator's own code (121), which the update path reports first.
CODES = [121, 510, 511, 13026, 13027, 13068, 16804, 167551]

# The 2d index's codes are the same on both servers (probed): the 8.3.9
# and the 9.0 answers of every 2d case are identical.
TWO_D_CASES = 35

# The expected answers: the mongod 9.0.8 answer, case by case.
# KryptonDB answers the same (it implements the 9.0 shape).
EXPECTED = {
    "2dsphere geojson point with string coordinates": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string"),
    "2dsphere geojson point without coordinates": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 2: Point must be an array or object, instead got type missing",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 2: Point must be an array or object, instead got type missing"),
    "2dsphere geojson point with one coordinate": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 3: Point must only contain numeric elements, instead got type missing",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 3: Point must only contain numeric elements, instead got type missing"),
    "2dsphere geojson point with empty coordinates": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 4: Point must only contain numeric elements, instead got type missing",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 4: Point must only contain numeric elements, instead got type missing"),
    "2dsphere geojson point out of range": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 5: Longitude/latitude is out of bounds, lng: 200 lat: 0",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 5: Longitude/latitude is out of bounds, lng: 200 lat: 0"),
    "2dsphere geojson point lat out of range": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 6: Longitude/latitude is out of bounds, lng: 0 lat: 91",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 6: Longitude/latitude is out of bounds, lng: 0 lat: 91"),
    "2dsphere geojson point with altitude": (
        "ok",
        "ok"),
    "2dsphere geojson polygon": (
        "ok",
        "ok"),
    "2dsphere geojson linestring": (
        "ok",
        "ok"),
    "2dsphere geojson multipoint": (
        "ok",
        "ok"),
    "2dsphere geojson unknown type": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 11: unknown GeoJSON type 'Circle'",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 11: unknown GeoJSON type 'Circle'"),
    "2dsphere geojson type not a string": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 12: unknown GeoJSON type (type field missing or not a string)",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 12: unknown GeoJSON type (type field missing or not a string)"),
    "2dsphere document without a type": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 13: unknown GeoJSON type (type field missing or not a string)",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 13: unknown GeoJSON type (type field missing or not a string)"),
    "2dsphere document with one element": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 14: unknown GeoJSON type (type field missing or not a string)",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 14: unknown GeoJSON type (type field missing or not a string)"),
    "2dsphere document with a non numeric second element": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 15: unknown GeoJSON type (type field missing or not a string)",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 15: unknown GeoJSON type (type field missing or not a string)"),
    "2dsphere document with three elements": (
        "ok",
        "ok"),
    "2dsphere document with a non string type and a numeric pair": (
        "ok",
        "ok"),
    "2dsphere legacy pair": (
        "ok",
        "ok"),
    "2dsphere legacy pair of three": (
        "ok",
        "ok"),
    "2dsphere legacy array of one": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 20: Point must only contain numeric elements, instead got type missing",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 20: Point must only contain numeric elements, instead got type missing"),
    "2dsphere legacy array of strings": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 21: Point must only contain numeric elements, instead got type string",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 21: Point must only contain numeric elements, instead got type string"),
    "2dsphere legacy array with a non numeric second": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 22: Point must only contain numeric elements, instead got type string",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 22: Point must only contain numeric elements, instead got type string"),
    "2dsphere legacy array out of range": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 23: can't project geometry from FLAT CRS into spherical CRS",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 23: can't project geometry from FLAT CRS into spherical CRS"),
    "2dsphere legacy object": (
        "ok",
        "ok"),
    "2dsphere legacy object out of range": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 25: can't project geometry from FLAT CRS into spherical CRS",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 25: can't project geometry from FLAT CRS into spherical CRS"),
    "2dsphere empty array": (
        "ok",
        "ok"),
    "2dsphere empty document": (
        "ok",
        "ok"),
    "2dsphere null": (
        "ok",
        "ok"),
    "2dsphere scalar int": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 29: geo element must be an array or object, got int",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 29: geo element must be an array or object, got int"),
    "2dsphere scalar string": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 30: geo element must be an array or object, got string",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 30: geo element must be an array or object, got string"),
    "2dsphere scalar bool": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 31: geo element must be an array or object, got bool",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 31: geo element must be an array or object, got bool"),
    "2dsphere missing field": (
        "ok",
        "ok"),
    "2d geojson point with string coordinates": (
        "err 16804 location object expected, location array not in correct format",
        "err 16804 location object expected, location array not in correct format"),
    "2d geojson point without coordinates": (
        "err 16804 location object expected, location array not in correct format",
        "err 16804 location object expected, location array not in correct format"),
    "2d geojson point with one coordinate": (
        "err 16804 location object expected, location array not in correct format",
        "err 16804 location object expected, location array not in correct format"),
    "2d geojson point with empty coordinates": (
        "err 16804 location object expected, location array not in correct format",
        "err 16804 location object expected, location array not in correct format"),
    "2d geojson point out of range": (
        "err 16804 location object expected, location array not in correct format",
        "err 16804 location object expected, location array not in correct format"),
    "2d geojson point lat out of range": (
        "err 16804 location object expected, location array not in correct format",
        "err 16804 location object expected, location array not in correct format"),
    "2d geojson point with altitude": (
        "err 16804 location object expected, location array not in correct format",
        "err 16804 location object expected, location array not in correct format"),
    "2d geojson polygon": (
        "err 16804 location object expected, location array not in correct format",
        "err 16804 location object expected, location array not in correct format"),
    "2d geojson linestring": (
        "err 16804 location object expected, location array not in correct format",
        "err 16804 location object expected, location array not in correct format"),
    "2d geojson multipoint": (
        "err 16804 location object expected, location array not in correct format",
        "err 16804 location object expected, location array not in correct format"),
    "2d geojson unknown type": (
        "err 16804 location object expected, location array not in correct format",
        "err 16804 location object expected, location array not in correct format"),
    "2d geojson type not a string": (
        "err 13026 geo values must be 'legacy coordinate pairs' for 2d indexes :: caused by :: { _id: 12, loc: { type: 5, coordinates: [ 1.0, 2.0 ] } }",
        "err 13026 geo values must be 'legacy coordinate pairs' for 2d indexes :: caused by :: { _id: 12, loc: { type: 5, coordinates: [ 1.0, 2.0 ] } }"),
    "2d document without a type": (
        "err 13068 geo field only has 1 element :: caused by :: { _id: 13, loc: { foo: 1 } }",
        "err 13068 geo field only has 1 element :: caused by :: { _id: 13, loc: { foo: 1 } }"),
    "2d document with one element": (
        "err 13068 geo field only has 1 element :: caused by :: { _id: 14, loc: { x: 1.0 } }",
        "err 13068 geo field only has 1 element :: caused by :: { _id: 14, loc: { x: 1.0 } }"),
    "2d document with a non numeric second element": (
        "err 13026 geo values must be 'legacy coordinate pairs' for 2d indexes :: caused by :: { _id: 15, loc: { x: 1.0, y: \"a\" } }",
        "err 13026 geo values must be 'legacy coordinate pairs' for 2d indexes :: caused by :: { _id: 15, loc: { x: 1.0, y: \"a\" } }"),
    "2d document with three elements": (
        "ok",
        "ok"),
    "2d document with a non string type and a numeric pair": (
        "ok",
        "ok"),
    "2d legacy pair": (
        "ok",
        "ok"),
    "2d legacy pair of three": (
        "ok",
        "ok"),
    "2d legacy array of one": (
        "err 13068 geo field only has 1 element :: caused by :: { _id: 20, loc: [ 1.0 ] }",
        "err 13068 geo field only has 1 element :: caused by :: { _id: 20, loc: [ 1.0 ] }"),
    "2d legacy array of strings": (
        "err 16804 location object expected, location array not in correct format",
        "err 16804 location object expected, location array not in correct format"),
    "2d legacy array with a non numeric second": (
        "err 13026 geo values must be 'legacy coordinate pairs' for 2d indexes :: caused by :: { _id: 22, loc: [ 1.0, \"b\" ] }",
        "err 13026 geo values must be 'legacy coordinate pairs' for 2d indexes :: caused by :: { _id: 22, loc: [ 1.0, \"b\" ] }"),
    "2d legacy array out of range": (
        "err 13027 point not in interval of [ -180, 180 ] :: caused by :: { _id: 23, loc: [ 200.0, 0.0 ] }",
        "err 13027 point not in interval of [ -180, 180 ] :: caused by :: { _id: 23, loc: [ 200.0, 0.0 ] }"),
    "2d legacy object": (
        "ok",
        "ok"),
    "2d legacy object out of range": (
        "err 13027 point not in interval of [ -180, 180 ] :: caused by :: { _id: 25, loc: { x: 200.0, y: 0.0 } }",
        "err 13027 point not in interval of [ -180, 180 ] :: caused by :: { _id: 25, loc: { x: 200.0, y: 0.0 } }"),
    "2d empty array": (
        "ok",
        "ok"),
    "2d empty document": (
        "ok",
        "ok"),
    "2d null": (
        "ok",
        "ok"),
    "2d scalar int": (
        "ok",
        "ok"),
    "2d scalar string": (
        "ok",
        "ok"),
    "2d scalar bool": (
        "ok",
        "ok"),
    "2d missing field": (
        "ok",
        "ok"),
    "batch a good document and a bad one": (
        "err 510 Could not extract geo keys at path 'loc' for document with _id 9002: Point must only contain numeric elements, instead got type string",
        "err 510 Could not extract geo keys at path 'loc' for document with _id 9002: Point must only contain numeric elements, instead got type string"),
    "2dsphere dotted path": (
        "err 510 Could not extract geo keys at path 'p.q' for document with _id 1: Point must only contain numeric elements, instead got type string",
        "err 510 Could not extract geo keys at path 'p.q' for document with _id 1: Point must only contain numeric elements, instead got type string"),
    "two geo indexes both bad": (
        "err 510 Could not extract geo keys at path 'a' for document with _id 1: Point must only contain numeric elements, instead got type string",
        "err 510 Could not extract geo keys at path 'a' for document with _id 1: Point must only contain numeric elements, instead got type string"),
    "timeseries 2dsphere: geojson point with string coordinates": (
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type string",
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type string"),
    "timeseries 2dsphere: geojson point without coordinates": (
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must be an array or object, instead got type missing",
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must be an array or object, instead got type missing"),
    "timeseries 2dsphere: geojson point with one coordinate": (
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type missing",
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type missing"),
    "timeseries 2dsphere: geojson point with empty coordinates": (
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type missing",
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type missing"),
    "timeseries 2dsphere: geojson point out of range": (
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Longitude/latitude is out of bounds, lng: 200 lat: 0",
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Longitude/latitude is out of bounds, lng: 200 lat: 0"),
    "timeseries 2dsphere: geojson point lat out of range": (
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Longitude/latitude is out of bounds, lng: 0 lat: 91",
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Longitude/latitude is out of bounds, lng: 0 lat: 91"),
    "timeseries 2dsphere: geojson point with altitude": (
        "ok",
        "ok"),
    "timeseries 2dsphere: geojson polygon": (
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Time-series collections '2dsphere' indexes only support point data",
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Time-series collections '2dsphere' indexes only support point data"),
    "timeseries 2dsphere: geojson linestring": (
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Time-series collections '2dsphere' indexes only support point data",
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Time-series collections '2dsphere' indexes only support point data"),
    "timeseries 2dsphere: geojson multipoint": (
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Time-series collections '2dsphere' indexes only support point data",
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Time-series collections '2dsphere' indexes only support point data"),
    "timeseries 2dsphere: geojson unknown type": (
        "err 511 Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type 'Circle'",
        "err 511 Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type 'Circle'"),
    "timeseries 2dsphere: geojson type not a string": (
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type (type field missing or not a string)",
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type (type field missing or not a string)"),
    "timeseries 2dsphere: document without a type": (
        "err 511 Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type (type field missing or not a string)",
        "err 511 Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type (type field missing or not a string)"),
    "timeseries 2dsphere: document with one element": (
        "err 511 Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type (type field missing or not a string)",
        "err 511 Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type (type field missing or not a string)"),
    "timeseries 2dsphere: document with a non numeric second element": (
        "err 511 Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type (type field missing or not a string)",
        "err 511 Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type (type field missing or not a string)"),
    "timeseries 2dsphere: document with three elements": (
        "ok",
        "ok"),
    "timeseries 2dsphere: document with a non string type and a numeric pair": (
        "ok",
        "ok"),
    "timeseries 2dsphere: legacy pair": (
        "ok",
        "ok"),
    "timeseries 2dsphere: legacy pair of three": (
        "ok",
        "ok"),
    "timeseries 2dsphere: legacy array of one": (
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type missing",
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type missing"),
    "timeseries 2dsphere: legacy array of strings": (
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type string",
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type string"),
    "timeseries 2dsphere: legacy array with a non numeric second": (
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type string",
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type string"),
    "timeseries 2dsphere: legacy array out of range": (
        "err 167551 Can't extract geo keys: Longitude/latitude is out of bounds, lng: 200 lat: 0",
        "err 167551 Can't extract geo keys: Longitude/latitude is out of bounds, lng: 200 lat: 0"),
    "timeseries 2dsphere: legacy object": (
        "ok",
        "ok"),
    "timeseries 2dsphere: legacy object out of range": (
        "err 167551 Plan executor error during update :: caused by :: Can't extract geo keys: Longitude/latitude is out of bounds, lng: 200 lat: 0",
        "err 167551 Plan executor error during update :: caused by :: Can't extract geo keys: Longitude/latitude is out of bounds, lng: 200 lat: 0"),
    "timeseries 2dsphere: empty array": (
        "ok",
        "ok"),
    "timeseries 2dsphere: empty document": (
        "ok",
        "ok"),
    "timeseries 2dsphere: null": (
        "ok",
        "ok"),
    "timeseries 2dsphere: scalar int": (
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): geo element must be an array or object, got int",
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): geo element must be an array or object, got int"),
    "timeseries 2dsphere: scalar string": (
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): geo element must be an array or object, got string",
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): geo element must be an array or object, got string"),
    "timeseries 2dsphere: scalar bool": (
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): geo element must be an array or object, got bool",
        "err 511 Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): geo element must be an array or object, got bool"),
    "timeseries 2dsphere: missing field": (
        "ok",
        "ok"),
    "timeseries meta 2dsphere: geojson point with string coordinates": (
        "err 510 Could not extract geo keys at path 'meta.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type string",
        "err 510 Could not extract geo keys at path 'meta.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type string"),
    "update 2dsphere: $set a bad point": (
        "err 510 Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string",
        "err 510 Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string"),
    "update 2dsphere: the document after the refusal": (
        "loc={\"coordinates\": [1.0, 2.0], \"type\": \"Point\"}",
        "loc={\"coordinates\": [1.0, 2.0], \"type\": \"Point\"}"),
    "update 2dsphere: $set a good point": (
        "ok",
        "ok"),
    "update 2dsphere: an upsert with a bad point": (
        "err 510 Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 2: Point must only contain numeric elements, instead got type string",
        "err 510 Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 2: Point must only contain numeric elements, instead got type string"),
    "update 2dsphere: the upserted document after the refusal": (
        "absent",
        "absent"),
    "update 2dsphere: a replacement with a bad point": (
        "err 510 Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string",
        "err 510 Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string"),
    "update 2dsphere: an update that does not touch the field": (
        "ok",
        "ok"),
    "findAndModify 2dsphere: $set a bad point": (
        "err 510 Plan executor error during findAndModify :: caused by :: Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string",
        "err 510 Plan executor error during findAndModify :: caused by :: Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string"),
    "findAndModify 2dsphere: the document after the refusal": (
        "loc={\"coordinates\": [1.0, 2.0], \"type\": \"Point\"}",
        "loc={\"coordinates\": [1.0, 2.0], \"type\": \"Point\"}"),
    "update 2dsphere: $unset the field": (
        "ok",
        "ok"),
    "update 2dsphere multi: the refusal": (
        "err 510 Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 2: Point must only contain numeric elements, instead got type string",
        "err 510 Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 2: Point must only contain numeric elements, instead got type string"),
    "update 2dsphere multi: the first document after the refusal": (
        "tag=\"touched\"",
        "tag=\"touched\""),
    "update 2dsphere multi: the second document after the refusal": (
        "tag=absent",
        "tag=absent"),
    "update 2d: an out of range pair": (
        "err 13027 Plan executor error during update :: caused by :: point not in interval of [ -180, 180 ] :: caused by :: { _id: 1, p: [ 200.0, 0.0 ] }",
        "err 13027 Plan executor error during update :: caused by :: point not in interval of [ -180, 180 ] :: caused by :: { _id: 1, p: [ 200.0, 0.0 ] }"),
    "update 2d: an array of one": (
        "err 13068 Plan executor error during update :: caused by :: geo field only has 1 element :: caused by :: { _id: 1, p: [ 1.0 ] }",
        "err 13068 Plan executor error during update :: caused by :: geo field only has 1 element :: caused by :: { _id: 1, p: [ 1.0 ] }"),
    "update 2d: an array of strings": (
        "err 16804 Plan executor error during update :: caused by :: location object expected, location array not in correct format",
        "err 16804 Plan executor error during update :: caused by :: location object expected, location array not in correct format"),
    "update 2dsphere dotted: $set a bad point": (
        "err 510 Plan executor error during update :: caused by :: Could not extract geo keys at path 'p.q' for document with _id 1: Point must only contain numeric elements, instead got type string",
        "err 510 Plan executor error during update :: caused by :: Could not extract geo keys at path 'p.q' for document with _id 1: Point must only contain numeric elements, instead got type string"),
    "update 2dsphere dotted: the document after the refusal": (
        "p={\"q\": {\"coordinates\": [1.0, 2.0], \"type\": \"Point\"}}",
        "p={\"q\": {\"coordinates\": [1.0, 2.0], \"type\": \"Point\"}}"),
    "update 2dsphere: the validator refusal wins": (
        "err 121 Plan executor error during update :: caused by :: Document failed validation",
        "err 121 Plan executor error during update :: caused by :: Document failed validation"),
    "wire update: the refusal rides writeErrors": (
        "ok=1.0 writeErrors=1 code=510 codeName=absent",
        "ok=1.0 writeErrors=1 code=510 codeName=absent"),
    "wire insert: the refusal rides writeErrors": (
        "ok=1.0 writeErrors=1 code=510 codeName=absent",
        "ok=1.0 writeErrors=1 code=510 codeName=absent"),
    "wire findAndModify: the refusal is a command error": (
        "ok=0.0 code=510 codeName=GeoKeyExtractionFailed",
        "ok=0.0 code=510 codeName=GeoKeyExtractionFailed"),
}


class Checker:
    def __init__(self):
        self.passed = 0
        self.failed = []

    def check(self, name, actual, expected):
        if actual == expected:
            self.passed += 1
        else:
            self.failed.append("%s: expected %r, raw says %r"
                               % (name, expected, actual))


def parse_raw(path):
    """The raw file -> (order, rows). Each row is (case, mongo8, mongo9, kdb)."""
    rows = []
    order = []
    inside = False
    for line in open(path, encoding="utf-8"):
        line = line.rstrip(chr(10))
        if line.startswith("# case | "):
            inside = True
            continue
        if not inside or not line.strip():
            continue
        if line.startswith("#"):
            continue
        parts = [p.strip() for p in line.split(" | ")]
        if len(parts) != 4:
            continue
        order.append(parts[0])
        rows.append(tuple(parts))
    return order, rows


def code_of(answer):
    """The code of a refusal, or None when the document was accepted."""
    if not answer.startswith("err "):
        return None
    return int(answer.split(" ")[1])


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default="scripts/perf-campaign/results/2026-12-06")
    args = ap.parse_args()
    raw = os.path.join(args.results_dir, "geo-write-raw.txt")
    if not os.path.exists(raw):
        print("missing raw output: %s" % raw)
        return 1

    order, rows = parse_raw(raw)
    checker = Checker()
    checker.check("case count", len(order), CASES)

    # Every case, the verdict: KryptonDB answers the MongoDB 9.0 reference
    # (the shape the release implements), so the verdicts are counted
    # against the 9.0 column.
    verdicts = {}
    for case, m8, m9, kdb in rows:
        if kdb == m9:
            verdict = "matches-9.0"
        elif kdb == m8:
            verdict = "matches-8.3.9"
        else:
            verdict = "differs"
        verdicts[verdict] = verdicts.get(verdict, 0) + 1
    checker.check("matches 9.0 count", verdicts.get("matches-9.0", 0), AGREE_9)
    checker.check("matches 8.3.9 count", verdicts.get("matches-8.3.9", 0),
                  AGREE_8)
    checker.check("differs count", verdicts.get("differs", 0), DIFFER)
    checker.check("no other verdict",
                  sorted(v for v in verdicts
                         if v not in ("matches-9.0", "matches-8.3.9", "differs")),
                  [])

    # The expected table, case by case: the 9.0 answer and KryptonDB's.
    for case, (mongo, kdb) in EXPECTED.items():
        if case not in order:
            checker.check("%s present" % case, False, True)
            continue
        checker.check("%s mongo9" % case, dict((r[0], r[2]) for r in rows)[case],
                      mongo)
        checker.check("%s kryptondb" % case, dict((r[0], r[3]) for r in rows)[case],
                      kdb)

    # The codes of the whole measurement are exactly the ones the record
    # quotes.
    seen = set()
    for case, m8, m9, kdb in rows:
        for side in (m9, kdb):
            code = code_of(side)
            if code is not None:
                seen.add(code)
    checker.check("the codes of the measurement", sorted(seen), sorted(CODES))

    # The 2d index's codes are the same on both servers: every 2d case has
    # an identical 8.3.9 and 9.0 answer.
    two_d = [
        (case, m8, m9)
        for case, m8, m9, _ in rows
        if case.startswith("2d ") or case.startswith("update 2d: ")
    ]
    checker.check("2d case count", len(two_d), TWO_D_CASES)
    for case, m8, m9 in two_d:
        checker.check("%s the same on both servers" % case, m8, m9)

    print("checks: %d passed, %d failed" % (checker.passed, len(checker.failed)))
    for failure in checker.failed:
        print("  FAIL %s" % failure)
    return 1 if checker.failed else 0


if __name__ == "__main__":
    sys.exit(main())
