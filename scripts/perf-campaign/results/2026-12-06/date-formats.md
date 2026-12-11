# The date strings mongod reads — mongod 8.3.9, mongod 9.0.8, KryptonDB 1.1.0

> **Superseded (2026-12-11).** The date parser this record describes was rewritten from scratch against a live mongod's answers (commit `10ce497` on `main`; the pre-reset commit is `6542f30`); it is no longer a port of the grammar mongod vendors. The measurements below stand; the prose describing the implementation is historical. One number below needs reading carefully: "262 of 262" counts agreement with mongod 9.0.8 wherever the two mongods disagree, because the checker substitutes the 9.0.8 answer. Against mongod 8.3.9 it is 256 of 262; the six differences are whitespace-only strings, where 8.3.9 words the refusal as an incomplete date and this tree follows the pinned acceptance test.

**What this measures.** `$toDate` and `$dateFromString` read a date string,
and mongod reads one with a wide set of shapes and a refusal that names
the position and the character of the problem. KryptonDB read RFC 3339
strings only, and refused every other string with one word (*"$toDate could
not parse the date string"*), so a client could not tell a shape mongod
accepts from a shape it does not. This record measures the whole surface --
131 date strings, two operators -- against the two live mongods.

| | |
|---|---|
| Reference (mongod) | `db version v8.3.9`, 127.0.0.1:27099 |
| Reference (mongod 9) | the `mongo:9.0.8` container, 127.0.0.1:27100 |
| Reference (KryptonDB) | the release binary, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_date_formats.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-06/date-formats-raw.txt` |
| Checker | `scripts/perf-campaign/check_date_formats.py` (re-derives every number below) |
| Recorded | 2026-12-08 |

## What the measurement says

| | count |
|---|---|
| date strings measured | **131** |
| operators measured | **2** (`$toDate`, `$dateFromString`) |
| cases measured, per server | **262** |
| cases where KryptonDB answers exactly what mongod answers | **262** |
| cases where KryptonDB differs | **0** |
| cases where mongod 8.3.9 and mongod 9.0.8 disagree | **6** |

The checker re-derives every number above from the raw output and reports
*KryptonDB agrees with mongod on: 262 of 262* and *all good*.

The two mongods agree on 256 of the 262 cases and disagree on 6: the three
whitespace-only strings (`" "`, `"  "`, `"\t"`), each read with both
operators. mongod 9.0.8 refuses them as an empty string (*"Error parsing
date string ' '; 0: Empty string"*), mongod 8.3.9 reads them as a date
without a single element (*"an incomplete date/time string has been found,
with elements missing: \" \""*). The checker follows 9.0.8, and so does
KryptonDB.

## The two shapes of a refusal

A string mongod refuses is refused in one of two shapes, and both are
reproduced character for character.

**The parser refused the string.** The message names the position of the
token that failed and the character at that position, and the diagnostics
come in the order mongod prints them -- the errors first, the warnings
after:

```
Error parsing date string '2026-01-02T03:04:05,123'; 20: Unexpected character '1'; 21: Unexpected character '2'; 22: Unexpected character '3'
Error parsing date string '2026-01-02T25:00:00'; 12: Double time specification '5'
Error parsing date string '2026-02-30'; 11: The parsed date was invalid '<NUL>'
```

**The string carries no date.** A string the parser reads but that has no
date of its own -- a relative form, a zone on its own, a bare year -- is
refused in the other shape:

```
an incomplete date/time string has been found, with elements missing: "2026"
```

Every refusal carries the code 241 (`ConversionFailure`).

## What is covered

The parser follows the grammar mongod uses, so the shapes it accepts and
the wording it refuses with are the grammar's, not a table of answers:

* the ISO family, with and without a zone, with and without a fraction
  (a fraction is cut to milliseconds);
* the other shapes mongod accepts: the American order (`"03/01/2026"`), the
  compact form (`"20260301"`), the ISO week (`"2026-W09-5"`), the
  timestamp (`"@1234567890"`), the common-log shape
  (`"10/Oct/2000:13:55:36 -0700"`), the textual months
  (`"Jan 2, 2026"`), the relative weekday (`"Tue, 02 Jan 2026"`);
* the zone suffixes: `Z`, `+HH:MM`, `+HHMM`, `+HH`, `+HH:MM:SS`, the
  `GMT±` forms and the abbreviations (`EST`, `CEST`, `JST`, ...), with
  and without their parentheses;
* the refusals, with their positions and their characters: the unknown
  abbreviation and the zone identifier (mongod resolves no identifier), the
  unexpected character, the second time and the second zone, and the date
  and the time that are not real ones.

## What is not covered

The measurement above is the scope of this mechanism, and these are the
neighbours that are **not** in it:

* **`$convert` to `date`.** mongod reads the string with the same parser
  (measured: `$convert` of `"nope"` to `date` answers *"Error parsing
  date string 'nope'; 0: passing a time zone identifier as part of the
  string is not allowed 'n'"*), but KryptonDB still reads that operand with
  its RFC 3339 parser and answers *"could not convert string to date"*.
* **`$dateDiff` and `$dateAdd`.** mongod does not read a string there at
  all (measured: `$dateDiff` answers *"$dateDiff requires 'startDate' to be
  a date, but got string"* and `$dateAdd` answers *"$dateAdd requires
  startDate to be convertible to a date"*). KryptonDB still reads a string
  for `$dateAdd`.
* **`$dateFromString`'s `format` and `timezone` operands.** The
  `timezone` operand keeps its own behaviour: a string that carries a zone
  of its own keeps it, and a string without one is read in the timezone.
  mongod refuses that combination instead (*"you cannot pass in a date/time
  string with time zone information ('Z') together with a timezone
  argument"*).
* **A `dateString` that is not a string.** mongod answers *"$dateFromString
  requires that 'dateString' be a string, found: int with value 42"*;
  KryptonDB answers *"$dateFromString could not parse the date string"*.
