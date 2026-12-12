#!/usr/bin/env python3
"""Ask mongod what it says about every string in the corpus.

mongod's answer is either the value (as epoch millis) or the exact refusal
it words. The answers are written as JSON lines so the differential test can
compare them with what the in-tree parser produces.
"""
import base64
import json
import sys
from datetime import datetime, timezone

from pymongo import MongoClient

URI = "mongodb://127.0.0.1:27017/?directConnection=true"


def mongod_answer(client, db, text):
    try:
        reply = client[db].command(
            "aggregate", 1,
            pipeline=[{"$documents": [{"_id": 1}]},
                      {"$project": {"x": {"$toDate": text}}}],
            cursor={})
        batch = reply["cursor"]["firstBatch"]
        value = batch[0]["x"] if batch else None
        millis = int(value.replace(tzinfo=timezone.utc).timestamp() * 1000)
        return {"status": "OK", "value": millis}
    except Exception as error:
        message = str(error)
        marker = "caused by :: "
        if marker in message:
            message = message.split(marker, 1)[1]
        message = message.split(", full error:", 1)[0]
        message = message.strip()
        return {"status": "ERR", "value": message}


def main():
    corpus = json.load(open(sys.argv[1]))
    out_path = sys.argv[2]
    client = MongoClient(URI, serverSelectionTimeoutMS=5000)
    print("server:", client.server_info()["version"], file=sys.stderr)
    answers = []
    for index, text in enumerate(corpus):
        answer = mongod_answer(client, "probe", text)
        answer["input"] = text
        answers.append(answer)
        if (index + 1) % 200 == 0:
            print("  %d/%d" % (index + 1, len(corpus)), file=sys.stderr)
    json.dump(answers, open(out_path, "w"), ensure_ascii=False)
    client.close()
    print("probed %d strings" % len(answers), file=sys.stderr)


if __name__ == "__main__":
    main()
