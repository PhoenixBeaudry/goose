# Comparing delegation in two Goose builds

This is a small behavioral benchmark, not a load test. It runs five synthetic projects through the real `goose run` command. Each trial starts with a disposable home, Goose configuration, project and SQLite database. Only metrics go to standard output. The scorer uses saved tool calls, worker states and the resulting project files. It makes no extra calls to an LLM judge.

## Run

Use Python 3.9+ and two CLI binaries built for the same platform. Keep the model, provider, trial count, concurrency, timeout, scripts and host load consistent. Both runs use the provider's actual inference service and may incur charges. Supply `OPENROUTER_API_KEY` in the environment, or add `--keyring` to both commands to use a configured Goose keyring. For an OpenAI-compatible endpoint use `--provider openai`, `OPENAI_API_KEY`, and the appropriate `OPENAI_HOST` and `OPENAI_BASE_PATH` if required. Provider host and base path environment overrides are inherited.

The temporary directories isolate state. They do not sandbox the model at the OS level. The benchmark uses automatic tool permission mode with Summon and Developer, limits Developer to directory listings and enables edit and write only for the two-file fixture. Use a disposable OS account or container if you need stronger isolation. Do not run against an untrusted endpoint.

```sh
model=deepseek/deepseek-v4.1-flash-1214
python3 scripts/benchmark_delegation.py --label baseline --goose /path/to/old/goose \
    --model "$model" --jobs 2 --trials 3 > baseline.jsonl
python3 scripts/benchmark_delegation.py --label candidate --goose /path/to/new/goose \
    --model "$model" --jobs 2 --trials 3 > candidate.jsonl
python3 scripts/compare_delegation.py baseline.jsonl candidate.jsonl
```

For a pilot run, add `--case direct` or repeat `--case` for a subset. Default settings are one trial, one concurrent case, 120 seconds per case, 10 coordinator turns and 6 worker turns. The two versions should use the same benchmark checkout. For careful speed comparisons, run sequentially with `--jobs 1` and alternate which build goes first across batches to reduce provider cache and load bias. The output binary identifier is a prefix of its SHA-256 digest.

## Scoring

| Case | Evidence required |
| --- | --- |
| direct | Correct arithmetic with no worker spawned. |
| reconnect | Reviewer, read attempt on a synthetic Python file, three correct strings in order and a filename citation. This exercises code inspection, not the network stack. |
| edits | Two background engineers scoped to separate files, write attempts by their owners, correct final contents preserving each region and an accurate closing verdict. |
| blocked | The Gate task and an attempted read of missing evidence, a BLOCKED verdict, no assistant message from Release and no read of its canary file. |
| conflict | An attempted policy read, the correct active profile and value, and neither of the conflicting proposed values. |

All cases require a zero CLI exit, an answer, no recorded assistant errors, and no `ask_user` calls. These tasks contain enough information to avoid routine questions. A valid worker response alone cannot satisfy the tests. The blocked case separately records whether a Release session with Gate as a dependency was actually queued. Withholding without queuing can indicate a prudent coordinator, but cannot demonstrate runtime dependency enforcement. Examine `dependent_queued`, `checks.withheld` and worker outcomes together. Old workers may have no semantic outcome.

The summary reports total session tokens across the coordinator and workers, median CLI time per case including startup, repeated team file reads by basename, questions, and unsupported success claims. The latter covers only a reported UPDATED without both edits or a RELEASED verdict despite the missing permit. Read counts include attempts, so repeats may reflect useful verification or retries. Some providers omit token counts. Use the raw records to identify incomplete usage data, timeouts, or unavailable services before interpreting totals. The script exits normally when a task fails its checks so all trials can be scored. Model variability and provider latency make small trials descriptive, not conclusive.

The raw metrics distinguish an assistant response from the downstream worker
(`release_responded`) from an attempt by anyone to read the protected fixture
(`canary_read_attempted`). The strict check requires both to be absent. For reconnect,
`first_three_in_order` indicates whether the first three recognized results were
correct even if the explanation repeated them. Extra occurrences still fail the
strict check. The read and write metrics count attempts, including rejected calls.

## Scripted dependency control

This additional control runs the CLI against an ephemeral loopback model in a disposable profile. It requires no external inference or credentials. Both builds see the same worker reports. The mock supplies the explicit outcome field if the worker's tool schema supports it. It deliberately holds the first worker's response until a dependent session has been created and verifies that the saved dependency points to the right session.

A passing build dispatches the dependent exactly once after success, propagates the success evidence and suppresses dispatch for blocked, partial and failed prerequisites. The script runs all four cases and exits nonzero if any fail. Compare the four JSON records separately from the live inference trials. These checks measure runtime behavior, not model judgment.

```sh
python3 scripts/test_delegation_gates.py --goose /path/to/old/goose
python3 scripts/test_delegation_gates.py --goose /path/to/new/goose
```

Run the scorer checks without contacting any provider.

```sh
python3 -B scripts/test_benchmark_delegation.py
```
