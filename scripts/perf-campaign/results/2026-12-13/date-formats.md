# The date strings mongod reads — mongod 9.0.9, KryptonDB 1.1.1

> **On the six whitespace strings.** mongod 9.0.9 refuses the three whitespace-only strings (`" "`, `"  "`, `"\t"`), each read with both operators, as an empty string -- *"Error parsing date string ' '; 0: Empty string"* -- and KryptonDB answers the same words for all six, so "262 of 262" is an exact count and not a substitution.

**What this measures.** `$toDate` and `$dateFromString` read a date string,
and mongod reads one with a wide set of shapes and a refusal that names
the position and the character of the problem. KryptonDB read RFC 3339
strings only, and refused every other string with one word (*"$toDate could
not parse the date string"*), so a client could not tell a shape mongod
accepts from a shape it does not. This record measures the whole surface --
131 date strings, two operators -- against the live reference mongod.

| | |
|---|---|
| Reference (mongod) | `db version v9.0.9` (the `mongo:9.0.9` container), 127.0.0.1:27099 |
| Reference (KryptonDB) | the KryptonDB 1.1.1 release binary, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_date_formats.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-13/date-formats-raw.txt` |
| Checker | `scripts/perf-campaign/check_date_formats.py` (re-derives every number below) |
| Recorded | 2026-12-13 |

## What the measurement says

| | count |
|---|---|
| date strings measured | **131** |
| operators measured | **2** (`$toDate`, `$dateFromString`) |
| cases measured, per server | **262** |
| cases where KryptonDB answers exactly what mongod answers | **262** |
| cases where KryptonDB differs | **0** |

The checker re-derives every number above from the raw output and reports
*KryptonDB agrees with mongod on: 262 of 262* and *all good*.

The six whitespace strings are the cases that once needed a caveat. mongod
9.0.9 refuses each of them -- `" "`, `"  "` and `"\t"`, read with both
operators -- as an empty string (*"Error parsing date string ' '; 0: Empty
string"*), and KryptonDB answers those same words, which is why the count
is 262 of 262.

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
