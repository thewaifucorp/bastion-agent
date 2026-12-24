# model-bench

Run the same task through Bastion with several models, then judge the answers
without knowing which model wrote which. One Python script, standard library
only (3.9+).

```bash
python3 extras/model-bench/bench.py run   my-suite/suite.json   # every model × every input
python3 extras/model-bench/bench.py sheet my-suite/suite.json   # blind review sheet
# fill out/review.md
python3 extras/model-bench/bench.py score my-suite/suite.json   # verdicts and cost per model
```

## What a run is

Every model × input pair gets a fresh Bastion under
`out/runs/<model>/<input>/`: its own config, session, memory and log, so no
run sees another. The suite's identity file is imported as the agent's core
identity (`bastion import`), the task template is filled with one input and
sent with `bastion agent -m`. `run` skips pairs that already have a
`run.json`, so an interrupted batch resumes where it stopped (`--force` reruns,
`--model` / `--input` narrow it).

Cost per run = the model cost from the `turn_complete` log line + each billed
tool call × its price in `tool_prices_usd` (for example `web_search`, which
SerpAPI bills per search).

## The suite

See [example/](example/). Paths are relative to `suite.json`.

| Key | Meaning |
|---|---|
| `bastion` | Binary to run (default `bastion`). Needs `web_search` and `[approvals]` for research tasks. |
| `identity_file` | Who the agent is and how it works; becomes its core identity. |
| `task_file` | Message template. `{field}` takes a field of the input; `{input_json}` the whole input. |
| `inputs_file` | JSON Lines, one input per line, each with a unique `id`. Lines starting with `//` are skipped. |
| `models` | `name` (label in results), `model` (Bastion model name), `env` (plain variables), `env_from` (variable → name of the variable in your shell that holds its value). |
| `auto_approve` | Written to each run's `[approvals] auto_approve`. Unattended runs need the tools they use here. |
| `pricing_overrides` | Price file for models Bastion's table does not know (it refuses unpriced metered models). |
| `tool_prices_usd` | Price per call of tools billed outside the model. |
| `daily_budget_usd`, `timeout_secs`, `seed`, `out_dir` | Per-run budget, per-run timeout, label shuffle seed, output folder (default `out/`). |

Secrets never reach disk: `env_from` copies them from your environment into
the child process only. Keep `out/` out of Git when the inputs or answers are
private.

## Blind review

`sheet` writes `out/review.md` with the answers per input under shuffled
labels (A, B, …) and the mapping in `out/key.json`. Replace each `?` with
`mandaria` (would send), `mudaria` (would edit) or `nada a ver` (off) — or
`send` / `edit` / `reject` — and write the reason. `score` joins the sheet
with the key and the runs and writes `out/result.md`: verdicts, average and
total cost per model, and every reason for not sending. `sheet` refuses to
overwrite a sheet that exists.

## Tests

```bash
python3 -m unittest discover -s extras/model-bench/tests -v
```
