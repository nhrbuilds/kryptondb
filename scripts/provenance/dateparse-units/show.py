import json, sys, datetime
forms = json.load(open("variants.json"))
base = 1767312000000
for f, line in zip(forms, open("variants.out").read().splitlines()):
    p = line.split("\t", 1)
    if p[0] == "OK":
        v = int(p[1])
        print("%-34s %+d ms  %s" % (f.replace("2026-01-02 ", ""), v - base,
              datetime.datetime.fromtimestamp(v / 1000, datetime.timezone.utc).isoformat()))
    else:
        print("%-34s ERR %s" % (f.replace("2026-01-02 ", ""), bytes.fromhex(p[1]).decode()))
