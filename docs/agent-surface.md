# The agent surface

KryptonDB's engine forks a database in O(1) copy-on-write time and discards
it just as cheaply. This page describes the surface that makes a branch
*arrive* in an agent's environment automatically: a deterministic branch
name, a project config, an environment contract, hook installers, and the
git-branch mapping.

Everything here is a **KryptonDB product choice**, not MongoDB parity:
mongod has no sealed templates, no session-end grace, no per-branch
connection cap and no `forkDatabase` at all. The wire protocol and the
query semantics are unchanged; this is the surface *around* them.

## The commands

```
kryptondb agent setup      prepare a project (idempotent, self-proving)
kryptondb agent exec       run a command inside the branch
kryptondb agent doctor     report what is wired up
kryptondb agent retire     end the branch's sessions and drop it
kryptondb agent git-branch print the database branch for a git branch
kryptondb agent git-sync   point the project at the checked-out git branch
kryptondb agent hook       the hook entry points the installers wire up
kryptondb agent uninstall  remove the hooks this installer owns
```

### `setup`

Idempotent and self-proving:

1. Writes `.kryptondb/agent.json` (or validates the one that is there).
2. Makes sure the template database exists.
3. **Seals the template**, so an agent cannot corrupt the base every
   future branch inherits.
4. **Proves the fork path works**: creates a real branch from the
   template, verifies it, and removes it.
5. Installs the Claude Code hooks into `.claude/settings.json`.
6. Installs the git hooks into `.git/hooks` (when the project is a git
   work tree).

Running it twice changes nothing.

**Seed the template BEFORE you run `setup`.** A sealed template refuses
every write (code 13), so a template seeded afterwards cannot be
written. Two ways out: seed first, or pass `--no-seal` and seal it
later with the `sealDatabase` command when you are done seeding.

### `exec`

```sh
kryptondb agent exec -- pytest
kryptondb agent exec -- sh -c 'npm test && npm run build'
```

The branch is ensured first; then the command runs **in the caller's
working directory** with the environment injected. The command's exit
code is forwarded as the CLI's exit code, except for codes `3` and `4`,
which are reserved by `kryptondb agent`: if the child process exits with
`3` or `4`, `exec` exits with `1` and prints the child's actual exit code
to stderr so callers never mistake a child failure for a refused branch
or an unsupported config version.

### `doctor`

Reports the config, the server, the template, the hooks, the git mapping
and the environment variables. It exits non-zero when something is
missing.

**It also says what is NOT verified:** the hooks are *wired* (the settings
file has the right entries) but they have **never been exercised against a
live agent tool** in this repository. `doctor` prints that caveat, and
the JSON carries `"verified": false`. Treat the hook wiring as untested.

## The identity

A branch name is derived from `(project, host, session, agent)`:

```
<template>__<agent-slug>_<16-hex-fingerprint>
```

The fingerprint is FNV-1a over all four parts, so the same identity
always maps to the same branch (a hook that runs twice does not create two
branches; a retried command lands on the same data), and two agents that
differ in any part never share one. The engine's existing
`<template>__<token>` convention is used, so a branch forked by the agent
surface is indistinguishable from one forked by hand.

For Claude Code the agent part is `<agent_type>-<agent_id>`, so two
subagents of the same type in one session still get separate branches.

## The environment

The environment is the **only** channel. App configuration is never
edited, never rewritten, never written at all.

| Variable | Value |
|---|---|
| `MONGODB_URI` | `mongodb://<host:port>/<branch>` |
| `DATABASE_URL` | the same URI |
| `KRYPTONDB_BRANCH` | the branch name |
| `KRYPTONDB_TEMPLATE` | the template |
| `KRYPTONDB_ISOLATED` | `1` |
| `KRYPTONDB_PROJECT` / `KRYPTONDB_AGENT` / `KRYPTONDB_SESSION` | the identity |

Any inherited value of these variables is **removed** before the branch's
values are set, so a parent process's `MONGODB_URI` cannot survive
alongside the branch's.

**MongoDB has no universal variable set.** Unlike libpq's
`PGHOST`/`PGPORT`/`PGUSER`/`PGPASSWORD`/`PGDATABASE`, the drivers and ORMs
each read something different: the official Node and Go drivers read
`MONGODB_URI`, Prisma's MongoDB connector reads `DATABASE_URL`, Mongoose
reads `MONGODB_URI` or `MONGO_URL`, Spring Data reads a Spring property.
The two names above are injected; the rest is per-ecosystem verification,
not a promise.

## The project config

`.kryptondb/agent.json` is meant to be **committed**, so it carries names
and durations only. The directory also holds per-machine state — a server run
with `--data-dir .kryptondb/data` keeps its store there, and `kryptondb reset
--data-dir .kryptondb/data` removes that — so a project that ignores the whole
directory has to re-include the config with `!.kryptondb/agent.json`:

```json
{
  "version": 1,
  "template": "app",
  "ttl": "30m",
  "grace": "60s",
  "server": "127.0.0.1:27017"
}
```

- **No secrets, ever.** The server is a host and a port. A config with
  credentials in it (`user:pass@host:port`) is **refused**, not
  sanitised — a silent rewrite would leave the operator believing their
  password is configured when it is not.
- **Strict parsing.** An unknown key is an error: a typo like
  `"tempate"` would otherwise fork the wrong database.
- **Version gate.** A config written by a newer build is refused with a
  distinct exit code rather than half-understood.

The `grace` is not decoration: it travels with the branch. `forkDatabase`
accepts `graceMillis` (a KryptonDB extension), and the branch then
survives that long after its last session ends, instead of the server's
default.

## The hooks

The Claude Code wiring is the documented one, in
`.claude/settings.json`:

```json
{
  "hooks": {
    "SubagentStart": [{ "matcher": "*", "hooks": [{ "type": "command", "command": "<binary>", "args": ["agent", "hook", "subagent-start"] }] }],
    "PreToolUse":    [{ "matcher": "Bash", "hooks": [{ "type": "command", "command": "<binary>", "args": ["agent", "hook", "pre-tool-use"] }] }],
    "SubagentStop":  [{ "matcher": "*", "hooks": [{ "type": "command", "command": "<binary>", "args": ["agent", "hook", "subagent-stop"] }] }]
  }
}
```

- **SubagentStart** creates the subagent's branch and injects its URI as
  context.
- **PreToolUse** rewrites a Bash command so it runs through
  `kryptondb agent exec`. The rewrite is emitted as `updatedInput` with
  **no permission decision**: permissioning stays the user's own rules,
  and this installer **never writes an allow rule for its own wrapper**.
  If the branch cannot be ensured, the call is **denied** — a refusal,
  not an allow.
- **SubagentStop** retires that subagent's branch, by name.

The installer identifies its own entries by the argument triple
`agent hook <subcommand>`, never by a substring of the command, so a
user's own hook that happens to run `kryptondb` survives an install and
an uninstall untouched. An install also **completes a partial
installation**: a settings file that is missing one of the three events
gets the missing one, without duplicating the others.

**What is verified:** the settings file is written in the documented
format, the entries are idempotent, and the hook commands' behaviour is
tested end to end — the rewrite, the double-wrap guard, the denial path
and the unreadable-payload refusal
(`crates/kryptondb-cli/tests/agent_surface.rs`, 12 tests). The seal is
tested too: `setup` seals the template, and a write to it afterwards is
refused with code 13 while the agent's own branch stays writable.
**What is not verified:** nothing here has fired these hooks inside a
live Claude Code session — the wiring in the tool itself is unexercised,
and `doctor` says so (`"verified": false`).

**The hook contract, exercised end to end (2026-12-05).** The *contract* is
exercised against a live server, by
`scripts/perf-campaign/hook_exercise.py`: it installs the hooks with
`agent setup`, then executes the command and argument triple that
`.claude/settings.json` itself records, feeding each hook the event JSON
on stdin the way a tool feeds it. All 18 checks pass — SubagentStart
creates the branch and the server holds it; PreToolUse rewrites a Bash
command and **the rewritten command runs with that branch's environment
injected**; the branch inherits the template's documents; a write to the
sealed template is refused with code 13; SubagentStop retires the branch
by name and the server drops it; a non-Bash call is a no-op; a command
already routed through the wrapper is not wrapped twice; **with the server
unreachable the call is DENIED**, not allowed to run against another
database; and `uninstall` removes exactly the three entries the installer
owns.

What that does NOT close is the gap above: the script is not Claude Code.
It is the contract the tool would drive. `doctor` still reports the wiring
as unverified, and that stays true until a live agent tool fires these
hooks.

### Other agent tools

Cursor and Codex are supported through the **Skill**
(`skills/kryptondb-agent/SKILL.md`), which carries the same contract in a
form every tool can read. The hook wiring above is Claude Code's shape;
the Skill's instructions work anywhere.

## Killed-agent safety

Two halves:

- **The server.** A branch's sessions are tracked per database. When the
  last session using a branch ends, the branch is scheduled for discard
  after its grace, and the janitor drops it. The branch's own TTL is the
  backstop when the agent never says goodbye.
- **The client.** `kryptondb agent retire` ends **that branch's**
  sessions and drops it. The command is `endSessionsForDatabase`
  (a KryptonDB extension), not `killAllSessions`: ending every session on
  the server would reach into every other agent's cursors, which is the
  opposite of what isolation means.

## Git-branch mapping

One database per git branch (and per worktree):

```sh
kryptondb agent git-branch          # the database for the current branch
```

The name is `<template>__git_<slug>_<hash>`, where the hash covers the
branch name **and** the worktree path — two worktrees on one branch get
two databases. The mapping is wired through git's own hooks
(`post-checkout`, `post-merge`, `post-rewrite`), which is when the active
branch changes. Those hooks live in `.git/hooks`: they are per-machine
and not committed, because a hook that changes a developer's git
behaviour belongs to their machine, not to the repository. A hand-written
hook is **never** overwritten — the installer refuses and says so.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | runtime failure (the server refused, the command failed) |
| 2 | usage or configuration error |
| 3 | **REFUSED** — the branch could not be ensured, so the command did not run |
| 4 | the config's version is not supported by this build |

Codes 3 and 4 are deliberately distinct: a refused command never touched
the parent database, and a caller can tell that apart from a crash or a
child failure. Because `exec` preserves that distinction, a child process
that exits with `3` or `4` is reported by `exec` as exit code `1` with the
real child exit code written to stderr.

## The rules this is built on

- **Fail closed.** A branch that cannot be ensured refuses the command
  with the reason. It never falls back to the parent.
- **The environment is the only channel.**
- **The template stays idle**, and agents never connect to it.
- **Setup is idempotent and self-proving.**
- **Committed config carries names and durations only, never secrets.**
- **Credentials are never printed.**
- **Untrusted input is never evaluated**: config values and hook payloads
  are parsed as data and validated against a fixed schema; no value from
  a payload is ever passed to a shell.
- **Distinct exit codes**, and structured output on request.
