//! The time zone abbreviations mongod resolves in a date string.
//!
//! # Provenance
//!
//! Every entry below was measured, not copied. The script
//! `scripts/provenance/zone/probe_zones.py` hands a live mongod 8.3.9
//! (at `mongodb://127.0.0.1:27017`) the string
//! `2026-01-02T03:04:05 <abbreviation>` with `$toDate` and reads back the
//! instant mongod resolved, so the offset is whatever mongod applied, to
//! the second. The script `scripts/provenance/zone/sweep_zones.py` asks
//! that same question of every name of one to four letters; the names longer
//! than that come from the public lists of zone abbreviations -- the system
//! tz database and the published list of time zone abbreviations -- and were
//! probed the same way. A name mongod refuses is not here: the table holds
//! the abbreviations mongod resolves and only those.
//!
//! Writing this table used no MongoDB source: the names, the offsets
//! and the refusals are the answers of the server. This describes the
//! current file only: the table it replaces was a transcription of
//! MongoDB's `timezonemap.h`, and the `NOTICE` file at the repository
//! root records that and the commit that replaced it.
//!
//! # The offsets
//!
//! The value is the offset in **seconds** east of UTC: mongod reads the
//! string as a local clock and subtracts that offset to get the instant.
//! The seconds matter. Several of the abbreviations are the local mean
//! times the tz database records, and their offsets carry seconds -- CMT
//! is -4:16:48, SJMT is -5:36:13 -- so a table of whole minutes would
//! disagree with mongod by seconds.
//!
//! # The single letters
//!
//! The single letters are the military zones, which the tz database does
//! not carry: A is +1, B is +2, ... M is +12, N is -1, ... Y is -12 and Z
//! is 0. J is not a zone, and mongod refuses it, so it is absent.
//!
//! # The words that are not zones
//!
//! mongod's date grammar answers a few words by moving the date rather
//! than by carrying an offset: `now`, `ago`, `noon` and the names of
//! the weekdays. Those are relative expressions, not zones, and they are
//! not in this table.
/// The abbreviation and the offset it carries, in seconds east of UTC.
pub const ZONE_ABBREVIATIONS: &[(&str, i32)] = &[
    ("a", 3600),
    ("acdt", 37800),
    ("acst", 34200),
    ("addt", -7200),
    ("adt", -10800),
    ("aedt", 39600),
    ("aest", 36000),
    ("ahdt", -32400),
    ("ahst", -36000),
    ("akdt", -28800),
    ("akst", -32400),
    ("amt", -13840),
    ("apt", -10800),
    ("ast", -14400),
    ("awdt", 32400),
    ("awst", 28800),
    ("awt", -10800),
    ("b", 7200),
    ("bdst", 7200),
    ("bdt", -36000),
    ("bmt", -14309),
    ("bst", 3600),
    ("c", 10800),
    ("cast", 34200),
    ("cat", 7200),
    ("cddt", -14400),
    ("cdt", -18000),
    ("cemt", 10800),
    ("cest", 7200),
    ("cet", 3600),
    ("chst", 36000),
    ("cmt", -15408),
    ("cpt", -18000),
    ("cst", -21600),
    ("cwt", -18000),
    ("d", 14400),
    ("dmt", -1521),
    ("e", 18000),
    ("eat", 10800),
    ("eddt", -10800),
    ("edt", -14400),
    ("eest", 10800),
    ("eet", 7200),
    ("emt", -26248),
    ("ept", -14400),
    ("est", -18000),
    ("ewt", -14400),
    ("f", 21600),
    ("ffmt", -14660),
    ("fmt", -4056),
    ("g", 25200),
    ("gdt", 39600),
    ("gmt", 0),
    ("gst", 36000),
    ("h", 28800),
    ("hdt", -34200),
    ("hkst", 32400),
    ("hkt", 28800),
    ("hmt", -19776),
    ("hpt", -34200),
    ("hst", -36000),
    ("hwt", -34200),
    ("i", 32400),
    ("iddt", 14400),
    ("idt", 10800),
    ("imt", 25025),
    ("ist", 7200),
    ("jdt", 36000),
    ("jmt", 8440),
    ("jst", 32400),
    ("k", 36000),
    ("kdt", 36000),
    ("kmt", 5736),
    ("kst", 30600),
    ("l", 39600),
    ("lst", 9394),
    ("m", 43200),
    ("mddt", -18000),
    ("mdst", 16279),
    ("mdt", -21600),
    ("mest", 7200),
    ("met", 3600),
    ("mmt", 9017),
    ("mpt", -21600),
    ("msd", 14400),
    ("msk", 10800),
    ("mst", -25200),
    ("mwt", -21600),
    ("n", -3600),
    ("nddt", -5400),
    ("ndt", -9052),
    ("npt", -9000),
    ("nst", -12600),
    ("nwt", -9000),
    ("nzdt", 46800),
    ("nzmt", 41400),
    ("nzst", 43200),
    ("o", -7200),
    ("p", -10800),
    ("pddt", -21600),
    ("pdt", -25200),
    ("pkst", 21600),
    ("pkt", 18000),
    ("plmt", 25590),
    ("pmt", -13236),
    ("ppmt", -17340),
    ("ppt", -25200),
    ("pst", -28800),
    ("pwt", -25200),
    ("q", -14400),
    ("qmt", -18840),
    ("r", -18000),
    ("rmt", 5794),
    ("s", -21600),
    ("sast", 7200),
    ("sdmt", -16800),
    ("sjmt", -20173),
    ("smt", -13884),
    ("sst", -39600),
    ("t", -25200),
    ("tbmt", 10751),
    ("tmt", 12344),
    ("u", -28800),
    ("uct", 0),
    ("utc", 0),
    ("v", -32400),
    ("w", -36000),
    ("wast", 7200),
    ("wat", 3600),
    ("wemt", 7200),
    ("west", 3600),
    ("wet", 0),
    ("wib", 25200),
    ("wit", 32400),
    ("wita", 28800),
    ("wmt", 5040),
    ("x", -39600),
    ("y", -43200),
    ("yddt", -25200),
    ("ydt", -28800),
    ("ypt", -28800),
    ("yst", -32400),
    ("ywt", -28800),
    ("z", 0),
];
