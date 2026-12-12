#!/usr/bin/env python3
"""Write the forms the differential check asks about.

Each entry names the bare date the form is measured against, so that the
reading of a date that carries no zone cancels out of the comparison.

forms.json      the unit forms: the words mongod reads as units, the
                counts, the calendar rules and the sub-second rounding
keyword.json    the "next"/"last" forms, which mongod reads differently
refused.json    the words mongod refuses
"""
import json

ACCEPTED = ["millisecond", "milliseconds", "msec", "msecs", "ms",
            "microsecond", "microseconds", "usec", "usecs",
            "second", "seconds", "sec", "secs",
            "minute", "minutes", "min", "mins",
            "hour", "hours", "day", "days", "week", "weeks",
            "fortnight", "fortnights", "forthnight", "forthnights",
            "month", "months", "year", "years"]

REFUSED = ["mss", "millis", "millisecs", "us", "uss", "micros", "micro",
           "nanosecond", "nanoseconds", "nsec", "nsecs", "ns",
           "s", "ss", "m", "mm", "hr", "hrs", "h", "hh",
           "d", "dd", "w", "wk", "wks", "mo", "yr", "yrs", "y", "yy",
           "quarter", "quarters", "decade", "decades", "century", "centuries"]

BASE = "2026-01-02"


def main():
    entries = []
    for word in ACCEPTED:
        entries.append({"base": BASE, "form": "%s 1 %s ago" % (BASE, word)})
        entries.append({"base": BASE, "form": "%s +1 %s" % (BASE, word)})
        entries.append({"base": BASE, "form": "%s -1 %s ago" % (BASE, word)})
        entries.append({"base": BASE, "form": "%s 2 %s ago" % (BASE, word)})
    entries += [
        {"base": BASE, "form": "%s 1000 usec ago" % BASE},
        {"base": BASE, "form": "%s 1000000 usec ago" % BASE},
        {"base": BASE, "form": "%s 1500 usec ago" % BASE},
        {"base": BASE, "form": "%s 1000 microseconds ago" % BASE},
        {"base": BASE, "form": "%s 1000 usecs ago" % BASE},
        {"base": BASE, "form": "%s 1000 msec ago" % BASE},
        {"base": BASE, "form": "%s 12 months ago" % BASE},
        {"base": BASE, "form": "%s 1 month 1 day ago" % BASE},
        {"base": BASE, "form": "%s 1 day 1 month ago" % BASE},
        {"base": BASE, "form": "%s 1 year 1 month ago" % BASE},
        {"base": BASE, "form": "%s 1 month 1 year ago" % BASE},
        {"base": "2026-03-31", "form": "2026-03-31 1 month ago"},
        {"base": "2026-03-31", "form": "2026-03-31 +1 month"},
        {"base": "2026-03-31", "form": "2026-03-31 +2 months"},
        {"base": "2026-03-31", "form": "2026-03-31 2 months ago"},
        {"base": "2026-03-31", "form": "2026-03-31 1 year ago"},
        {"base": "2026-05-31", "form": "2026-05-31 1 month ago"},
        {"base": "2026-01-31", "form": "2026-01-31 1 month ago"},
        {"base": "2026-01-31", "form": "2026-01-31 +1 month"},
        {"base": "2024-02-29", "form": "2024-02-29 1 year ago"},
        {"base": "2024-02-29", "form": "2024-02-29 +1 year"},
        {"base": "2024-02-29", "form": "2024-02-29 1 month ago"},
        {"base": "2026-01-02T03:04:05", "form": "2026-01-02T03:04:05 1 month ago"},
        {"base": "2026-01-02T03:04:05.500", "form": "2026-01-02T03:04:05.500 1 second ago"},
        {"base": "2026-01-02T03:04:05.500", "form": "2026-01-02T03:04:05.500 1 microsecond ago"},
        {"base": "2026-01-02T00:00:00.000", "form": "2026-01-02T00:00:00.000 last microsecond"},
    ]
    # two units in one string, in both orders
    for first in ["day", "ms", "second", "month"]:
        for second in ["day", "ms", "second", "month"]:
            entries.append({"base": BASE,
                            "form": "%s 1 %s ago 1 %s ago" % (BASE, first, second)})
            entries.append({"base": BASE,
                            "form": "%s 1 %s 1 %s ago" % (BASE, first, second)})
            entries.append({"base": BASE,
                            "form": "%s 1 %s ago 1 %s" % (BASE, first, second)})
    json.dump(entries, open("forms.json", "w"), indent=1)

    keyword = []
    for word in ACCEPTED:
        keyword.append({"base": BASE, "form": "%s next %s" % (BASE, word)})
        keyword.append({"base": BASE, "form": "%s last %s" % (BASE, word)})
    json.dump(keyword, open("keyword.json", "w"), indent=1)

    refused = []
    for word in REFUSED:
        refused.append({"base": BASE, "form": "%s 1 %s ago" % (BASE, word)})
    json.dump(refused, open("refused.json", "w"), indent=1)

    print("%d unit forms, %d keyword forms, %d refused forms"
          % (len(entries), len(keyword), len(refused)))


if __name__ == "__main__":
    main()
