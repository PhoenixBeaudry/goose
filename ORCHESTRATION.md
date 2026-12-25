# Running a team and recovering remote work

## Try a flat team

Enable Summon and Developer in a fresh chat. Try this prompt.

> Review the changes in this checkout. Delegate one background reviewer to check cancellation
> and another to check file ownership. Ask for concrete findings with paths and tests.
> Inspect the test plan yourself. Wait for both results and reconcile disagreements.
> Use the current model throughout. Do not modify files.

Open **Agents** in the parent chat or select a delegate card. Inspect dependencies, assignments,
tool results, usage and progress. Send guidance or stop a worker without changing chats.
Approval decisions stay in the parent chat. Guidance takes effect at the next native step.
It cannot interrupt an already running command. Saved sessions remain inspectable after the turn.

The [desktop panel](ui/desktop/src/components/team/) polls a scoped
[ACP snapshot](crates/goose/src/acp/server/team.rs) about every 1.2 seconds during live work.
The server returns up to 96 workers and 96 recent activity entries for the selected worker.
These previews exclude reasoning blocks, images and documents.

## Assign work

Here are arguments to the **delegate** tool. Send the second call once the first worker's session ID
is available. Replace the example ID with that returned ID.

```json
{
  "title": "Handle stale requests",
  "instructions": "Reject a second reply to an already answered request.",
  "role": "engineer",
  "files": ["src/request.rs", "tests/request.rs"],
  "acceptance": "The second reply cannot mutate the saved request. Include a regression test.",
  "background": true
}
```

```json
{
  "title": "Check the race",
  "role": "reviewer",
  "instructions": "Inspect the fix and the regression test. Explain any remaining race.",
  "depends_on": ["20260101_2"],
  "background": true
}
```

Each [task](crates/goose/src/agents/orchestration/mod.rs) is saved on its worker session.
Dependencies must already exist under the same parent. This ordering prevents cycles.
Waiting for prerequisites uses no worker slot. The scheduler checks each result again after
acquiring a slot and file claims. A successful prerequisite contributes up to 4,096 characters
of reference material to the next worker. The team status preview shows the first 1,024
characters, so put the verdict and decisive evidence first.

### Reading a result

The lifecycle status describes the process. The outcome describes the assignment. A worker
can finish its report (`completed`) while its assignment is still `blocked`. A worker
waiting on a prerequisite has no outcome yet. The Agents panel distinguishes these cases.

| Outcome | Meaning | Releases dependents |
| --- | --- | --- |
| `succeeded` | Worker reports that all assigned criteria are met | Yes, with a nonempty summary |
| `partial` | Some work remains | No |
| `blocked` | A prerequisite or decision is missing | No |
| `failed` | Attempt failed or the response was invalid | No |
| `cancelled` | Runtime stopped the work | No |
| Unverified | Older or custom recipe report with no standard outcome | No |

Native default workers use `final_output` and external ACP workers return a JSON object.
Both supply an outcome and a summary. The runtime validates the shape and the declared
outcome. The coordinator still checks the evidence before consequential steps. An explicit
recipe response schema is preserved. If another task must depend on that custom output,
assign a fresh standard reviewer to verify it and use that review as the prerequisite.
Resolve a blocker and resume the prerequisite first, then resume its stopped dependents.
Resuming clears the old outcome and result.

### Briefing workers

The [coordinator prompt](crates/goose/src/prompts/coordinator.md) applies when Summon
offers delegation, including sessions without named agents. Keep short tasks local.
Use a self-contained brief for each independent result, with the user goal, relevant
constraints, boundaries, assigned files and evidence needed. The
[worker prompt](crates/goose/src/prompts/subagent_system.md) and role instructions
distinguish inspection from executed checks. Engineers can write tests within their
assigned files. Assign command execution to a tester or run authorized checks yourself.
Only request user input for a consequential question the team cannot resolve.

Run the [delegation benchmarks](scripts/benchmark_delegation.md) to compare two binaries
with synthetic fixtures and a separate deterministic check of dependency dispatch.

| Role | Native capabilities |
| --- | --- |
| Generalist, the default | Inherited tools subject to ordinary Goose permissions. Assigning files switches to scoped editing. |
| Architect, researcher, reviewer | Project tree, text inspection and team coordination. |
| Engineer | Project inspection and built-in edit/write for assigned files. Requires a file list. |
| Tester | Project inspection and shell in approval mode. An approved command can modify files. |
| Coordinator | Project inspection and delegation when the depth setting allows it. |

Enable both Developer and Summon for specialists. The task directory must be within the parent
project. Scoped paths reject traversal and symlinks. Active claims serialize overlapping writers
and block other Goose edit/write calls on those paths. These checks apply within one runtime.
Shell, MCP servers, other processes and external ACP agents can write independently.
Use separate checkouts or containers for untrusted or conflicting work.

## Coordinate during a turn

Foreground delegation retains the original wait behavior. A native parent can request
`background: true` to keep working while a child runs. It receives results at state machine
boundaries. A final answer waits for outstanding workers. Nested coordinators and recipes
requiring structured output wait synchronously. Stopping the parent cancels its worker tree.

| Tool call | Effect |
| --- | --- |
| `team(action="status")` | Inspect tasks, results, shared notes and the turn budget. |
| `team(action="wait")` | Wait for the next outstanding result. |
| `team(action="limit", parallelism=2)` | Adjust this turn's parallelism up to the server maximum. Existing work finishes normally. |
| `team(action="publish", text="...")` | Replace the sender's persistent note for the team. |
| `team(action="send", id="...", text="...")` | Queue guidance for a running native child or sibling. |
| `team(action="cancel", id="...")` | Stop a direct child. |
| `team(action="read", path="...")` | Inspect up to 64 KiB of a project file as a restricted role. |
| `delegate(resume="...", instructions="...")` | Continue that worker's saved session. Use a fresh delegate to reassign work or change models. |

## When a worker needs a decision

With Summon enabled, native coordinators and workers can use `ask_user` for a consequential
choice they cannot resolve from the project, instructions or team notes. They should choose
safe defaults for routine details. The model judges importance. The runtime enforces one
question across the entire tree per user turn, even when several workers ask at once.

```json
{
  "question": "Which compatibility target should this migration preserve?",
  "reason": "Existing clients rely on the old field. Removing it now could break them.",
  "options": ["Keep both fields for one release", "Require the new field immediately"]
}
```

The parent chat identifies the requester and presents an optional recommendation, a free
text field and a skip action. The answer returns to the originating worker. A worker that
skips or times out after five minutes receives no authorization. Other workers can keep
going. Normal tool approvals and third-party MCP forms have their own permission rules.

## Models and execution paths

Omit `model` and `provider` to use the parent model in an unconfigured installation.
No automatic role-to-model routing is enabled. To try a different model, specify
`model` on a single delegate and, when switching backend, specify `provider` too.
The [resolver](crates/goose/src/agents/platform_extensions/summon.rs)
prioritizes recipe settings, then `GOOSE_SUBAGENT_PROVIDER` and `GOOSE_SUBAGENT_MODEL`
from the environment, then call arguments, saved subagent defaults and parent settings.
Use a selectable model for that provider. Check the actual model in Agents.

The [scheduler](crates/goose/src/agents/orchestration/runner.rs) owns the common lifecycle.
Goose runs native model steps and enforces local tool approvals. An
[ACP worker](crates/goose/src/agents/subagent_handler/acp_worker.rs) owns its tool loop.
Explicitly allow trusted agent provider names in `GOOSE_TEAM_ACP_PROVIDERS` (comma separated).
Only top-level generalists without file, container, extension, sampling or turn overrides
can use this path. ACP workers can be cancelled. Live steering, native tool restrictions,
subrecipes and Goose recipe retries are unavailable. A requested JSON result is validated
when that agent finishes. Cancellation and usage accounting depend on the external agent.

## Why start with one delegation level?

[Codex V1 checks child depth before spawning](https://github.com/openai/codex/blob/main/codex-rs/core/src/tools/handlers/multi_agents/spawn.rs#L73-L78).
[Its default is one](https://github.com/openai/codex/blob/main/codex-rs/core/src/config/mod.rs#L298).
[The schema explicitly excludes V2 from this setting](https://github.com/openai/codex/blob/main/codex-rs/core/config.schema.json#L73-L74).
Those details cannot establish which policy caused a particular session to stay flat.

[Google Research's controlled experiments](https://research.google/blog/towards-a-science-of-scaling-agent-systems-when-and-why-agent-systems-work/)
found advantages on parallelizable work and losses on sequential reasoning.
[BOAD](https://arxiv.org/abs/2512.23631) reports benefits for selected hierarchies on
software tasks. Neither result measures arbitrary recursion in Goose. An extra lead
consumes a worker slot, repeats context and can lose details when summarizing evidence.
It can help when two independent subsystems each require their own local coordination.

Repeat a small sequential bug fix and a multi-module change from the same starting commit.
Run each solo, with a flat team, and with a coordinator at depth two. Use the same model,
permissions, test suite, worker cap and total budget. Record independent test outcomes,
wall time, all sessions' usage, conflicts, duplicate edits and human interventions.
Keep the deeper setting only where it improves outcomes consistently. The mock tests
exercise mechanics and leave the productivity comparison open.

## Operating settings

Set these on the host that runs Goose. Existing settings remain in effect if already configured.

| Setting | Default and scope |
| --- | --- |
| `GOOSE_MAX_AGENT_DEPTH` | 1. Set 2 for a coordinator with leaf workers. Maximum 8. Only native coordinators may nest. |
| `GOOSE_MAX_CONCURRENT_SUBAGENTS` | 5 running workers per runtime. A nested request without a free slot fails promptly to prevent deadlock. |
| `GOOSE_TEAM_MAX_TASKS` | 32 starts across the worker tree per parent turn, including retries. |
| `GOOSE_TEAM_MAX_TOKENS`, `GOOSE_TEAM_MAX_COST` | Off. Positive caps stop the tree on reported worker usage. In-flight requests can overshoot. Missing costs cannot be counted. |
| `GOOSE_TEAM_MAX_SHELLS` | Off. Optional parallel worker shell cap. |
| `GOOSE_TEAM_SHELL_MEMORY_MB` | Off. Optional Linux process-group watchdog in MiB. Samples resident memory plus swap every 250 ms and may count shared memory twice or miss detached processes. |
| `GOOSE_TEAM_SHELL_TIMEOUT_SECS` | Optional ceiling. Ordinary timeout defaults apply. A worker cannot request unlimited time with zero. A longer finite timeout is honored unless a ceiling is set. |

Worker shell output capture is bounded to 1 MiB or a smaller configured capture limit.
Timeout and cancellation stop the process tree and bound cleanup time. A build can use
all available cores and RAM by default. Budgets and claims reset when the turn ends
or the server restarts.

Native compaction follows the active model's context window. By default it begins
at 80% or earlier when the configured reply budget needs more room, reserving at most
half the window. A catalog or provider fallback applies when live data is missing.
Legacy saved UI thresholds and absolute caps no longer pin a session. Explicit process
environment overrides still work. ACP agents that own context management keep doing so.

## Remote recovery

Run this fork on **both** the desktop client and the server. The External Backend
client opts into server-owned HTTP prompts. If the laptop sleeps, the server keeps
running. Reopening the session replays stored messages, reattaches to the live run
and reissues pending decisions. A worker waiting for approval still needs your answer.
Explicit Stop remains effective. Local stdio and roaming connections retain their existing
disconnect behavior.

A server process that is killed cannot keep running. Goose saves an interruption marker
when accepting a remote run and clears it on normal completion. On reconnect, a Linux
systemd installation can identify an OOM kill if the previous service invocation ID
matches an accessible journal record. Missing evidence yields a generic interruption
or restart notice. Review saved activity and file changes before continuing. A command
may have changed files just before its result was lost. Goose never resends a prompt
automatically on recovery.

To test safely, start a disposable server and a short task with a visible progress
marker. Disconnect the client, then reconnect and check for one run and one result.
Repeat while approval is pending and confirm it can be answered only once. Test a
restart against an isolated data root. There is no need to exhaust the host's memory.
