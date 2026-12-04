---
name: kryptondb-agent
description: Use an isolated, disposable KryptonDB database for this session's work. Use when a task touches a MongoDB-compatible database, when tests need their own data, or when the user asks for an isolated database, a scratch database, or a disposable branch. Each agent gets its own branch, forked from a sealed template, and the data disappears when the branch is retired.
---

# KryptonDB: an isolated database for this session

You are working against a **disposable branch** of a KryptonDB database — a
copy-on-write fork of a template that only you can see. The template is
sealed: it is read-only, and every branch inherits it.

## The contract

**Your database is in the environment. Use it; do not configure it.**

| Variable | What it is |
|---|---|
| `MONGODB_URI` | Your branch's URI, with the database in the path. |
| `DATABASE_URL` | The same URI, for tools that read `DATABASE_URL` (Prisma, Rails). |
| `KRYPTONDB_BRANCH` | Your branch's name. |
| `KRYPTONDB_TEMPLATE` | The template your branch was forked from. |
| `KRYPTONDB_ISOLATED` | `1` — you are in an isolated branch. |
| `KRYPTONDB_PROJECT`, `KRYPTONDB_AGENT`, `KRYPTONDB_SESSION` | Which branch is yours. |

**MongoDB drivers have no universal variable.** The official Node driver
and the Go driver read `MONGODB_URI`; Prisma's MongoDB connector reads
`DATABASE_URL`; Mongoose reads `MONGODB_URI` (or `MONGO_URL`); Spring
Data reads a Spring property. If your framework does not pick up either
variable, set it from `MONGODB_URI` yourself — and only from that.

```js
// Node, Mongoose
await mongoose.connect(process.env.MONGODB_URI);
// Node, the official driver
new MongoClient(process.env.MONGODB_URI);
```

## Rules

1. **Never connect to the template.** It is sealed: every write to it is
   refused with code 13 (`Unauthorized`), and it holds the base every
   other agent's branch inherits. If you need a fresh copy of the
   template's data, ask for a branch — do not write to the template.
2. **Never point at another database.** If your database is refused or
   missing, STOP and say so. Do not fall back to a hard-coded URI, to
   another environment variable, or to a local MongoDB. There is no
   fallback; a refused branch means you have no database.
3. **Do not print credentials.** The injected URI carries none. If you
   find yourself logging a URI, log `KRYPTONDB_BRANCH` instead.
4. **Your data is disposable.** Write freely, drop collections freely,
   and do not ask the user to preserve anything. When the session ends the
   branch is retired.
5. **Run commands through the wrapper when the shell is yours.** If you
   run a shell command that talks to the database, run it as
   `kryptondb agent exec -- <command>`: that guarantees the branch exists
   and the environment is injected, and it refuses (rather than silently
   using another database) when the branch cannot be created.

## Commands

```sh
kryptondb agent exec -- npm test          # run a command inside the branch
kryptondb agent doctor                     # what is wired up, and what is not
kryptondb agent retire                     # throw this branch away now
```

`doctor` reports the project, the server, the template and the hooks. It
also says which parts are wired but **not yet exercised against a live
agent tool** — treat that line as "untested", not "working".

## When the branch is refused

A refusal means the branch could not be created (the server is down, the
template is missing, the database is full). The command is REFUSED and
does not run. Report the reason to the user and stop; do not look for
another database to use.
