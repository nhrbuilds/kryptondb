# Stop-word probe candidates

These files are INPUTS to `../probe_stop_words.js`. They decide which words
get asked about; they never decide which words end up in the shipped lists.
Membership is decided only by what a running mongod answers.

## Source and licence

* Upstream: <https://github.com/6/stopwords-json>
* Files: `dist/<iso>.json` from that repository, copied unchanged
* Licence: Apache-2.0 (declared in the upstream `package.json`)

## Wider universe used for the derivation

The shipped lists were derived with these candidates PLUS a much larger
vocabulary, so that the lists do not depend on any previously shipped word:

* Upstream: <https://github.com/hermitdave/FrequencyWords>
* Files: `content/2018/<iso>/<iso>_50k.txt`
* Licence: CC-BY-SA 4.0 for the content

That corpus is NOT committed here: it is a throwaway probe input, and
CC-BY-SA would impose share-alike terms on this repository. To reproduce the
derivation, download it and point the probe at it:

```sh
mongosh --quiet --port 27017 scripts/provenance/probe_stop_words.js \
  # SW_WIDE=<dir with the 50k lists> SW_OUT=target/probe-scratch/stopwords/derived.json
python3 scripts/provenance/gen_stop_words.py target/probe-scratch/stopwords/derived.json
```

## Unicode data for the diacritic probe

`PropList-16.0.0.txt` is the Unicode Character Database property list, used by
`../probe_diacritic_map.py` to know which code points carry the `Diacritic`
property. It is public Unicode data, not a candidate list and not MongoDB
material.

* Upstream: <https://www.unicode.org/Public/16.0.0/ucd/PropList.txt>
* Licence: the Unicode licence

## What the derivation actually found

The shipped lists hold 2,902 words. Re-deriving them from the committed
candidates plus the 50k frequency corpus, without looking at any previously
shipped list, rediscovers 2,813 of them (96.9%) and finds nothing extra. The
remaining 89 words are rare inflected forms, English contractions and a
handful of entries that look truncated in mongod's own data (the Russian
`еловек` is one); they do not appear in any public corpus. They were carried
over from the previous build, and every one of them was verified individually
against a running server: mongod does not index them.
