# Working on the Goose harness

This map follows [upstream `250d77def`](https://github.com/aaif-goose/goose/commit/250d77def390b48065d22aa8841e1404361b69d8).
Keep `main` aligned with upstream. Use `fork/harness` as the starting point for local changes.

For this fork, see [Running a team and recovering remote work](ORCHESTRATION.md).
It covers the new desktop monitor, delegation controls, model routing and automatic compaction.

**Start in [`crates/goose`](crates/goose/src/agents/) for behavior shared by the CLI and desktop.**
Goose chooses the operations, builds the prompt, enforces permissions and saves sessions.
[`oi-kit-agent`](crates/oi-kit-agent/src/) supplies the reusable execution engine.
Change that lower layer when the behavior should also apply to other applications using oi-kit.

## Follow one turn

```mermaid
flowchart TD
    CLI["CLI session or run"] --> R["StateMachineServices.reply"]
    Desktop["Electron desktop"] -->|WebSocket| Serve["goose serve"]
    Serve --> ACP["ACP server · on_prompt"]
    Editor["External client"] -->|stdio| Stdio["goose acp"]
    Stdio --> ACP
    ACP --> R
    R --> B{"Session backend"}
    B -->|Provider| N["Build native steps with inference last"]
    B -->|Agent| D["Build delegated steps with AcpTurn"]
    N --> S["Load session and select the first applicable step"]
    D --> S
    S --> E["Apply effects and persist session changes"]
    E -->|Continuing| S
    E -->|Yielded or cancelled| F["Finalize this run"]
```

The [CLI session builder](crates/goose-cli/src/session/builder.rs) selects the provider,
extensions and prompts. [`CliSession::process_agent_response`](crates/goose-cli/src/session/mod.rs)
calls the runtime in process. [Desktop](ui/desktop/src/gooseServe.ts) normally starts a local server.
Its [chat controller](ui/desktop/src/acp/chatSessionController.ts) sends prompts over a
[WebSocket](ui/desktop/src/acp/acpConnection.ts) using the
[Agent Client Protocol (ACP)](ui/desktop/src/acp/prompt.ts). The [Rust server](crates/goose/src/acp/server.rs)
maps the same event stream back to client updates.

1. [`StateMachineServices::reply`](crates/goose/src/agents/services.rs) starts the turn.
   `run_machine` selects a backend. The [builder](crates/goose/src/agents/state_machine_builder.rs)
   gives native providers and delegated ACP agents separate step lists.
2. For a native provider, [`StateMachine::step`](crates/oi-kit-agent/src/machine.rs)
   scans in order and returns the **first applied step**. Inference comes last.
   [Request preparation](crates/goose/src/agents/state_machine/inference_preparation.rs)
   combines the advertised tools, system prompt and per-turn context for the
   [provider adapter](crates/goose/src/agents/state_machine/ops_llm.rs).
3. If the model requests a tool, the next pass checks [approval](crates/goose/src/agents/state_machine/tool_approval.rs)
   before execution. A request for confirmation pauses the native loop. Once all answers
   arrive, `turn` runs the machine again. The [platform](crates/goose/src/agents/state_machine/ops_platform_extensions.rs)
   and [MCP](crates/goose/src/agents/state_machine/ops_toolcalling.rs) operations
   handle their respective tools. Results are paired by request ID.
4. After each step, the [session runner](crates/goose/src/agents/state_machine/session.rs)
   applies effects through [`SessionManager`](crates/goose/src/session/session_manager.rs).
   It reloads the SQLite-backed session while the status is `Continuing`. If a new
   operation returns `Continuing`, make sure the next pass can tell it has finished.
   Otherwise the same operation can run forever.

**ACP has two roles.** A desktop client can use ACP to talk to a native Goose model.
When Goose itself delegates to an ACP agent, [`AcpTurn`](crates/oi-kit-acp/src/client/turn.rs)
forwards the prompt and handles live permission requests. That agent owns its inner tool
loop. Changes to `build_state_machine` alone won't affect it. Inspect `build_agent_state_machine`
and the [delegated-agent tests](crates/goose/src/agents/state_machine/tests/acp_agent.rs) too.

## Pick the smallest change

| Preference | First experiment | Where to change the implementation |
| --- | --- | --- |
| Response style and project conventions | Add `--system` to a session. Project hints default to `.goosehints` and `AGENTS.md`, loaded from the Git root down to the working directory after global hints. | [Hints](crates/goose/src/hints/load_hints.rs) · [Prompt assembly](crates/goose/src/agents/prompt_manager.rs) · [System template](crates/goose/src/prompts/system.md) |
| Repeatable workflows | Use a [recipe](crates/goose/src/recipe/mod.rs) for a parameterized task, a [skill](crates/goose/src/skills/mod.rs) for reusable instructions, or an enabled plugin's `hooks/hooks.json` for lifecycle actions. | [Hook events](crates/goose/src/hooks/mod.rs) · [Recipe operation](crates/goose/src/agents/state_machine/ops_recipe.rs) |
| Tool access and approvals | Try `GOOSE_MODE=approve` for an interactive session. For a fresh CLI session, `--no-profile` skips configured extensions. Add selected ones with `--with-builtin` or `--with-extension`. | [Inspection](crates/goose/src/tool_inspection.rs) · [Permission decisions](crates/goose/src/permission/permission_inspector.rs) · [Confirmation handling](crates/goose/src/agents/state_machine/tool_confirmation.rs) |
| Shell, editing or a new tool | Attach an external Model Context Protocol (MCP) server for a new capability. Developer shell and editing are in-process platform tools. | [Developer tools](crates/goose/src/agents/platform_extensions/developer/) · [Platform registry](crates/goose/src/agents/platform_extensions/mod.rs) · [Bundled MCP servers](crates/goose-mcp/src/lib.rs) |
| Model and provider | Try `GOOSE_PROVIDER` and `GOOSE_MODEL`, then a [custom provider JSON file](crates/goose/src/config/declarative_providers.rs) under `config/custom_providers/` for a compatible API. | [Provider trait](crates/oi-kit-provider-types/src/base.rs) · [Provider registry](crates/goose/src/providers/init.rs) |
| Parallel tasks | `GOOSE_MAX_CONCURRENT_SUBAGENTS` defaults to 5 workers across a runtime. See the [team scheduler](crates/goose/src/agents/orchestration/runner.rs). Each has its own session. Concurrent MCP tool calls have separate scheduling. | [Delegate](crates/goose/src/agents/platform_extensions/summon.rs) · [Subagent setup](crates/goose/src/agents/subagent_handler.rs) · [Tool batching](crates/oi-kit-agent/src/mcp/batch.rs) |
| Context budget, retries and stopping | Automatic compaction follows the active model window and reply reserve. Environment overrides are optional. Providers that manage their own context skip Goose's main compaction operation. | [Operation order](crates/goose/src/agents/state_machine_builder.rs) · [Context management](crates/goose/src/context_mgmt/mod.rs) · [Retry](crates/goose/src/agents/state_machine/ops_retry.rs) |
| Desktop interactions | Start with the [chat hook](ui/desktop/src/hooks/useChatSession.ts) or [permission requests](ui/desktop/src/acp/permissionRequests.ts). For wire changes edit the Rust types and run `just generate-acp-types`. | [ACP types](crates/goose-acp-types/src/) · [Server dispatch](crates/goose/src/acp/server/custom_dispatch.rs) · [Typed client](ui/goose-acp-client/) |

## Try a change without affecting normal sessions

From the checkout root on macOS or Linux, use the pinned tools and an absolute,
temporary [Goose data root](crates/goose/src/config/paths.rs).

```sh
source bin/activate-hermit
cargo build --locked -p goose-cli --bin goose
dev_root="$(mktemp -d)"
GOOSE_PATH_ROOT="$dev_root" GOOSE_DISABLE_KEYRING=1 ./target/debug/goose info
```

Check that the config, sessions database and logs all point under `$dev_root`.
`info` without `--check` makes no model request. This isolates Goose files only.
Tools still have the caller's filesystem access, some discovery uses `HOME`, and Electron
has separate user settings. Disabling the keyring can put saved credentials in
`config/secrets.yaml`. Keep credentials out of the checkout.

For a first experiment, set [`GOOSE_PROVIDER` and `GOOSE_MODEL`](crates/goose/src/config/providers.rs)
for a native provider and supply its credentials through the environment. In the same
shell, start a fresh session with one extra instruction.

```sh
GOOSE_PATH_ROOT="$dev_root" GOOSE_MODE=approve ./target/debug/goose session \
  --no-profile --system 'Begin each answer with a one-sentence summary.'
```

Compare the same question in a second fresh session without `--system`.
For a full template experiment, copy [`system.md`](crates/goose/src/prompts/system.md)
to `$dev_root/config/prompts/system.md` and keep the MiniJinja blocks intact.
The [template loader](crates/goose/src/prompt_template.rs) prefers that file over the
embedded default. A saved session override takes precedence over both. To go back
to the default, start a fresh session without the copied file or any override.

To see the local backend in desktop, use the same shell and debug binary.
`GOOSE_BINARY` avoids accidentally picking up a previously staged release.

```sh
GOOSE_PATH_ROOT="$dev_root" GOOSE_BINARY="$PWD/target/debug/goose" just run-ui-only
```

## Verify a harness change

Start with [`state_machine_api.rs`](crates/goose/tests/state_machine_api.rs) for a mock
inference step that checks emitted and persisted messages. For tool policy, follow
[`tool_lifecycle.rs`](crates/goose/src/agents/state_machine/tests/tool_lifecycle.rs).
Check that a denied tool never runs, an approved call runs once, and the model
waits while a confirmation is open.

```sh
cargo fmt --all -- --check
GOOSE_DISABLE_KEYRING=1 cargo test --locked -p goose --test state_machine_api
GOOSE_DISABLE_KEYRING=1 cargo test --locked -p goose --lib agents::state_machine::tests::tool_lifecycle
(cd ui/desktop && pnpm run typecheck)
```

For a new change, branch from `fork/harness`. To review upstream updates, run
`git fetch upstream` and `git log --oneline main..upstream/main`. Fast-forward a
clean `main` with `git merge --ff-only upstream/main` while on that branch.
Review the [contribution guide](CONTRIBUTING.md) before proposing changes upstream.
