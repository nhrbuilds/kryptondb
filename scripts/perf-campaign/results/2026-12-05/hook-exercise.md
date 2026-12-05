# The agent surface's hook wiring, exercised against a live server

Binary: '/home/nhrdev/bench-tmp/kryptondb-release-1.1.0' (md5 61d9a88569df039c58c9a94315d391b7). Server: '127.0.0.1:58021', a private instance started by this
script.

**What this covers.** The installer wrote '.claude/settings.json', and this script
executed the command and argument triple that FILE records, feeding each hook the
event JSON on stdin the way an agent tool feeds it.

**What this does not cover.** Claude Code itself invoking the hooks. This is the
contract the tool would drive, not the tool. 'kryptondb agent doctor' therefore
still reports the wiring as unverified, and that stays true.

| Result | Check | Evidence |
|---|---|---|
| PASS | setup installs the hooks | exit=0 |
| PASS | the installer wrote .claude/settings.json | /tmp/kryptondb-hook-exercise-5egjszqt/.claude/settings.json |
| PASS | all three events are wired | PreToolUse, SubagentStart, SubagentStop |
| PASS | SubagentStart exits 0 | {"hookSpecificOutput":{"hookEventName":"SubagentStart","additionalContext":"KryptonDB: your isolated database is 'app__subagent-e1_88e41793c6420997'. Its URI is |
| PASS | SubagentStart names the branch | app__subagent-e1_88e41793c6420997 |
| PASS | the server holds that branch | app, app__subagent-e1_88e41793c6420997 |
| PASS | PreToolUse exits 0 | {"hookSpecificOutput":{"hookEventName":"PreToolUse","updatedInput":{"command":"'/home/nhrdev/bench-tmp/kryptondb-release-1.1.0' agent exec --session 'sess-exerc |
| PASS | the rewrite routes through the wrapper and adds no permission decision | '/home/nhrdev/bench-tmp/kryptondb-release-1.1.0' agent exec --session 'sess-exercise' --agent 'subagent-e1' -- sh -c 'echo URI=$MONGODB_URI BRANCH=$KRYPTONDB_BR |
| PASS | the rewrite keeps the tool input's other fields | description='env' |
| PASS | the REWRITTEN command runs with that branch's environment injected | URI=mongodb://127.0.0.1:58021/app__subagent-e1_88e41793c6420997 BRANCH=app__subagent-e1_88e41793c6420997 ISOLATED=1 |
| PASS | a non-Bash tool call is a no-op | exit=0 output='' |
| PASS | a command already routed through the wrapper is not wrapped twice | exit=0 output='' |
| PASS | the branch inherits the template's documents | [{'_id': 'template-doc'}] |
| PASS | a write to the sealed template is refused with code 13 | code=13 |
| PASS | the agent's own branch stays writable | wrote and read back one document |
| PASS | SubagentStop retires that branch and the server drops it | exit=0 databases=['app'] |
| PASS | with the server unreachable, PreToolUse DENIES the call | {"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"KryptonDB: the isolated branch 'app__subagent-e1_88e |
| PASS | uninstall removes the three entries the installer owns | exit=0 hooks=[] |
