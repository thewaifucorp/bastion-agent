#!/usr/bin/env python3
"""Run the same task through Bastion with several models and review them blind.

    bench.py run   SUITE.json   # every model x every input, resumable
    bench.py sheet SUITE.json   # blind review sheet (labels, not model names)
    bench.py score SUITE.json   # verdicts + cost per model, once the sheet is filled

Each run is a fresh Bastion: its own data directory, config, session and
memory, so no run sees another. The suite's identity file becomes the agent's
core identity (imported with `bastion import`), the task template is filled
with one input and sent with `bastion agent -m`. Cost comes from the
`turn_complete` log line plus a per-call price for tools that bill outside the
model (e.g. `web_search`).

Secrets are never written to disk: each model names the environment
variables it needs, copied from this process's environment at run time.
Standard library only; Python 3.9+.
"""

from __future__ import annotations

import argparse
import json
import os
import random
import re
import shutil
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

VERDICTS = ("mandaria", "mudaria", "nada a ver")
VERDICT_ALIASES = {
    "send": "mandaria",
    "edit": "mudaria",
    "reject": "nada a ver",
    "mandaria": "mandaria",
    "mudaria": "mudaria",
    "nada a ver": "nada a ver",
    "nada": "nada a ver",
}
LABELS = "ABCDEFGHIJKLMNOPQRSTUVWXYZ"
PLACEHOLDER = re.compile(r"\{([a-zA-Z_][a-zA-Z0-9_]*)\}")


# --------------------------------------------------------------------------- suite


@dataclass
class Model:
    name: str
    model: str
    env: dict[str, str] = field(default_factory=dict)
    env_from: dict[str, str] = field(default_factory=dict)


@dataclass
class Suite:
    root: Path
    out: Path
    bastion: str
    identity: str
    task: str
    inputs: list[dict[str, Any]]
    models: list[Model]
    auto_approve: list[str]
    pricing_overrides: Path | None
    tool_prices_usd: dict[str, float]
    daily_budget_usd: float
    timeout_secs: int
    seed: int


def load_suite(path: Path) -> Suite:
    path = path.resolve()
    root = path.parent
    raw = json.loads(path.read_text(encoding="utf-8"))

    def rel(key: str, required: bool = True) -> Path | None:
        value = raw.get(key)
        if value is None:
            if required:
                raise SystemExit(f"suite: missing {key!r}")
            return None
        p = Path(value)
        return p if p.is_absolute() else root / p

    inputs_path = rel("inputs_file")
    inputs = []
    for n, line in enumerate(inputs_path.read_text(encoding="utf-8").splitlines(), 1):
        if not line.strip() or line.lstrip().startswith("//"):
            continue
        try:
            item = json.loads(line)
        except json.JSONDecodeError as e:
            raise SystemExit(f"{inputs_path}:{n}: not JSON ({e})") from None
        if not isinstance(item, dict) or not str(item.get("id", "")).strip():
            raise SystemExit(f"{inputs_path}:{n}: each input needs an \"id\"")
        inputs.append(item)
    ids = [str(i["id"]) for i in inputs]
    if len(set(ids)) != len(ids):
        raise SystemExit(f"{inputs_path}: duplicate input ids")
    for i in ids:
        if not re.fullmatch(r"[A-Za-z0-9_.-]+", i):
            raise SystemExit(f"{inputs_path}: id {i!r} must be letters, digits, '.', '_' or '-'")

    models = []
    for m in raw.get("models", []):
        name = str(m.get("name", "")).strip()
        if not re.fullmatch(r"[A-Za-z0-9_.-]+", name):
            raise SystemExit(f"suite: model name {name!r} must be letters, digits, '.', '_' or '-'")
        if not str(m.get("model", "")).strip():
            raise SystemExit(f"suite: model {name!r} needs \"model\"")
        models.append(
            Model(
                name=name,
                model=m["model"],
                env={k: str(v) for k, v in m.get("env", {}).items()},
                env_from={k: str(v) for k, v in m.get("env_from", {}).items()},
            )
        )
    if not models:
        raise SystemExit("suite: no models")
    if len({m.name for m in models}) != len(models):
        raise SystemExit("suite: duplicate model names")
    if len(models) > len(LABELS):
        raise SystemExit(f"suite: at most {len(LABELS)} models")

    task = rel("task_file").read_text(encoding="utf-8")
    for item in inputs:
        render_task(task, item)  # fail now, not mid-run

    return Suite(
        root=root,
        out=rel("out_dir", required=False) or root / "out",
        bastion=raw.get("bastion", "bastion"),
        identity=rel("identity_file").read_text(encoding="utf-8").strip(),
        task=task,
        inputs=inputs,
        models=models,
        auto_approve=list(raw.get("auto_approve", [])),
        pricing_overrides=rel("pricing_overrides", required=False),
        tool_prices_usd={k: float(v) for k, v in raw.get("tool_prices_usd", {}).items()},
        daily_budget_usd=float(raw.get("daily_budget_usd", 5.0)),
        timeout_secs=int(raw.get("timeout_secs", 900)),
        seed=int(raw.get("seed", 1)),
    )


def render_task(template: str, item: dict[str, Any]) -> str:
    def sub(m: re.Match) -> str:
        key = m.group(1)
        if key == "input_json":
            return json.dumps(item, ensure_ascii=False, indent=2)
        if key not in item:
            raise SystemExit(f"task template uses {{{key}}} but input {item.get('id')!r} has no {key!r}")
        value = item[key]
        return value if isinstance(value, str) else json.dumps(value, ensure_ascii=False)

    return PLACEHOLDER.sub(sub, template)


# --------------------------------------------------------------------------- run


def toml_str(value: str) -> str:
    return json.dumps(value, ensure_ascii=False)  # a JSON string is a valid TOML basic string


def config_toml(suite: Suite, model: Model, data: Path) -> str:
    lines = [
        "[agent]",
        f"default_model = {toml_str(model.model)}",
        f"daily_budget_usd = {suite.daily_budget_usd}",
        "",
        "[session]",
        f"db_path = {toml_str(str(data / 'bastion.db'))}",
        "autocompact_threshold = 0.80",
        "keep_last_n = 20",
        "",
        "[logging]",
        f"log_path = {toml_str(str(data / 'bastion.log'))}",
        "",
        "[mcp]",
        "tool_call_timeout_secs = 60",
        "",
        "[channels.telegram]",
        "enabled = false",
        "",
        "[channels.webhook]",
        "enabled = false",
        "",
        "[workspace]",
        f"root = {toml_str(str(data / 'workspace'))}",
    ]
    if suite.pricing_overrides:
        lines += ["", "[pricing]", f"overrides = {toml_str(str(suite.pricing_overrides))}"]
    if suite.auto_approve:
        names = ", ".join(toml_str(n) for n in suite.auto_approve)
        lines += ["", "[approvals]", f"auto_approve = [{names}]"]
    return "\n".join(lines) + "\n"


def agent_file(identity: str, model: Model, budget: float) -> dict[str, Any]:
    return {
        "version": 1,
        "producer": "model-bench",
        "mode": "template",
        "exported_at": "",
        "config": {"agent": {"default_model": model.model, "daily_budget_usd": budget}},
        "memories": [
            {
                "persona_tag": "identity",
                "content": identity,
                "tier": "cloud-ok",
                "kind": "factual",
                "keywords": [],
                "issue": None,
                "weight": 1.0,
                "is_core": True,
            }
        ],
        "personas": [],
    }


def run_env(model: Model, run_dir: Path, data: Path, base: dict[str, str] | None = None) -> dict[str, str]:
    env = dict(os.environ if base is None else base)
    for name in [k for k in env if k.startswith("BASTION__")]:
        del env[name]  # a stray override would leak between runs
    env.update(
        {
            "BASTION_CONFIG": str(run_dir / "bastion.toml"),
            "BASTION_DATA_DIR": str(data),
            "BASTION_PERSONAS_DIR": str(data / "personas"),
            "BASTION_COMPANION_PATH": str(data / "companion.json"),
            "BASTION_OWNER_ID": "bench",
            "SKILLS_DIR": str(data / "skills"),
            "EXTENSION_SKILLS_DIR": str(data / "skills"),
        }
    )
    env.update(model.env)
    source = os.environ if base is None else base
    for target, src in model.env_from.items():
        if src not in source or not source[src]:
            raise SystemExit(f"model {model.name!r} needs ${src} (for {target}); it is not set")
        env[target] = source[src]
    return env


def parse_log(log: Path, tool_prices: dict[str, float]) -> dict[str, Any]:
    usage: dict[str, Any] = {}
    tool_calls: dict[str, int] = {}
    errors: list[str] = []
    if log.exists():
        for line in log.read_text(encoding="utf-8", errors="replace").splitlines():
            try:
                rec = json.loads(line)
            except json.JSONDecodeError:
                continue
            fields = rec.get("fields", rec)
            event = fields.get("event")
            if event == "turn_complete":
                usage = {
                    k: fields.get(k)
                    for k in ("llm_calls", "input_tokens", "output_tokens", "cost_usd", "latency_ms")
                }
            elif event == "web_search_call":
                tool_calls["web_search"] = tool_calls.get("web_search", 0) + 1
            if rec.get("level") == "ERROR":
                errors.append(str(fields.get("message") or fields.get("event") or line)[:300])
    model_usd = float(usage.get("cost_usd") or 0.0)
    tools_usd = sum(tool_prices.get(name, 0.0) * n for name, n in tool_calls.items())
    return {
        "usage": usage,
        "tool_calls": tool_calls,
        "model_usd": round(model_usd, 6),
        "tools_usd": round(tools_usd, 6),
        "total_usd": round(model_usd + tools_usd, 6),
        "errors": errors[-5:],
    }


def run_one(suite: Suite, model: Model, item: dict[str, Any], force: bool) -> dict[str, Any]:
    run_dir = suite.out / "runs" / model.name / str(item["id"])
    result_path = run_dir / "run.json"
    if result_path.exists() and not force:
        return json.loads(result_path.read_text(encoding="utf-8"))
    if run_dir.exists():
        shutil.rmtree(run_dir)
    data = run_dir / "data"
    for sub in ("personas", "skills", "workspace"):
        (data / sub).mkdir(parents=True, exist_ok=True)
    (run_dir / "bastion.toml").write_text(config_toml(suite, model, data), encoding="utf-8")
    af = run_dir / "identity.af"
    af.write_text(json.dumps(agent_file(suite.identity, model, suite.daily_budget_usd), ensure_ascii=False), encoding="utf-8")
    env = run_env(model, run_dir, data)
    task = render_task(suite.task, item)
    (run_dir / "task.md").write_text(task, encoding="utf-8")

    imp = subprocess.run(
        [suite.bastion, "import", str(af)], cwd=data, env=env,
        capture_output=True, text=True, timeout=120,
    )
    if imp.returncode != 0:
        raise RuntimeError(f"bastion import failed for {model.name}/{item['id']}: {imp.stderr.strip()[-500:]}")

    started = time.time()
    status = "ok"
    try:
        proc = subprocess.run(
            [suite.bastion, "agent", "-m", task], cwd=data, env=env,
            capture_output=True, text=True, timeout=suite.timeout_secs,
        )
        output, stderr = proc.stdout.strip(), proc.stderr.strip()
        if proc.returncode != 0:
            status = f"exit {proc.returncode}"
    except subprocess.TimeoutExpired as e:
        output = (e.stdout or b"").decode("utf-8", "replace") if isinstance(e.stdout, bytes) else (e.stdout or "")
        stderr, status = "", "timeout"
    (run_dir / "output.md").write_text(output + "\n", encoding="utf-8")
    if stderr:
        (run_dir / "stderr.txt").write_text(stderr + "\n", encoding="utf-8")

    result = {
        "model": model.name,
        "model_id": model.model,
        "input": str(item["id"]),
        "status": status,
        "wall_secs": round(time.time() - started, 1),
        **parse_log(data / "bastion.log", suite.tool_prices_usd),
    }
    result_path.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return result


def cmd_run(suite: Suite, args: argparse.Namespace) -> int:
    if shutil.which(suite.bastion) is None and not Path(suite.bastion).exists():
        raise SystemExit(f"bastion binary not found: {suite.bastion}")
    only_models = set(args.model or [])
    only_inputs = set(args.input or [])
    failures = 0
    for model in suite.models:
        if only_models and model.name not in only_models:
            continue
        for item in suite.inputs:
            if only_inputs and str(item["id"]) not in only_inputs:
                continue
            try:
                r = run_one(suite, model, item, args.force)
            except (RuntimeError, subprocess.TimeoutExpired) as e:
                failures += 1
                print(f"FAIL {model.name}/{item['id']}: {e}", file=sys.stderr)
                continue
            print(f"{r['status']:>8}  {model.name}/{r['input']}  US$ {r['total_usd']:.4f}  "
                  f"tools={r['tool_calls']}")
            if r["status"] != "ok":
                failures += 1
    return 1 if failures else 0


# --------------------------------------------------------------------------- blind sheet


def load_runs(suite: Suite) -> dict[tuple[str, str], dict[str, Any]]:
    runs = {}
    for model in suite.models:
        for item in suite.inputs:
            run_dir = suite.out / "runs" / model.name / str(item["id"])
            path = run_dir / "run.json"
            if path.exists():
                r = json.loads(path.read_text(encoding="utf-8"))
                r["output"] = (run_dir / "output.md").read_text(encoding="utf-8").strip()
                runs[(model.name, str(item["id"]))] = r
    return runs


def assign_labels(suite: Suite) -> dict[str, dict[str, str]]:
    """input id -> label -> model name; shuffled per input, reproducible by seed."""
    rng = random.Random(suite.seed)
    key = {}
    for item in suite.inputs:
        names = [m.name for m in suite.models]
        rng.shuffle(names)
        key[str(item["id"])] = {LABELS[i]: n for i, n in enumerate(names)}
    return key


def cmd_sheet(suite: Suite, args: argparse.Namespace) -> int:
    runs = load_runs(suite)
    missing = [f"{m.name}/{i['id']}" for m in suite.models for i in suite.inputs
               if (m.name, str(i["id"])) not in runs]
    if missing and not args.partial:
        raise SystemExit(f"missing runs (use --partial to skip): {', '.join(missing)}")
    sheet = suite.out / "review.md"
    if sheet.exists() and not args.force:
        raise SystemExit(f"{sheet} exists (it may hold your verdicts); use --force to rewrite it")
    key = assign_labels(suite)
    parts = [
        "# Avaliação às cegas",
        "",
        "Para cada mensagem, troque o `?` do veredito por **mandaria**, **mudaria** ou "
        "**nada a ver** e escreva o motivo. Não abra `key.json` antes de terminar.",
        "",
    ]
    for item in suite.inputs:
        iid = str(item["id"])
        parts += [f"## {iid}", ""]
        for label, name in key[iid].items():
            r = runs.get((name, iid))
            if r is None:
                continue
            parts += [
                f"### {iid} · {label}",
                "",
                r["output"] or "_(sem resposta)_",
                "",
                "- Veredito: ?",
                "- Motivo: ",
                "",
            ]
    sheet.write_text("\n".join(parts), encoding="utf-8")
    (suite.out / "key.json").write_text(json.dumps(key, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {sheet} and {suite.out / 'key.json'}")
    return 0


# --------------------------------------------------------------------------- score

HEADING = re.compile(r"^###\s+(?P<iid>\S+)\s+·\s+(?P<label>[A-Z])\s*$")
VERDICT_LINE = re.compile(r"^-\s*Veredito:\s*(?P<v>.*?)\s*$", re.IGNORECASE)
REASON_LINE = re.compile(r"^-\s*Motivo:\s*(?P<r>.*?)\s*$", re.IGNORECASE)


def parse_review(text: str) -> dict[tuple[str, str], dict[str, str]]:
    out: dict[tuple[str, str], dict[str, str]] = {}
    current: tuple[str, str] | None = None
    for line in text.splitlines():
        m = HEADING.match(line)
        if m:
            current = (m.group("iid"), m.group("label"))
            out[current] = {"verdict": "", "reason": ""}
            continue
        if current is None:
            continue
        m = VERDICT_LINE.match(line)
        if m:
            raw = m.group("v").strip().strip("*_ ").lower()
            out[current]["verdict"] = VERDICT_ALIASES.get(raw, "")
            continue
        m = REASON_LINE.match(line)
        if m:
            out[current]["reason"] = m.group("r").strip()
    return out


def cmd_score(suite: Suite, args: argparse.Namespace) -> int:
    review = parse_review((suite.out / "review.md").read_text(encoding="utf-8"))
    key = json.loads((suite.out / "key.json").read_text(encoding="utf-8"))
    runs = load_runs(suite)
    table: dict[str, dict[str, Any]] = {
        m.name: {"model_id": m.model, "n": 0, **{v: 0 for v in VERDICTS}, "pending": 0,
                 "usd": 0.0, "reasons": []}
        for m in suite.models
    }
    for (iid, label), v in review.items():
        name = key.get(iid, {}).get(label)
        if name is None or name not in table:
            continue
        row = table[name]
        row["n"] += 1
        run = runs.get((name, iid))
        if run:
            row["usd"] += run["total_usd"]
        if v["verdict"]:
            row[v["verdict"]] += 1
            if v["verdict"] != "mandaria" and v["reason"]:
                row["reasons"].append(f"{iid}: {v['reason']}")
        else:
            row["pending"] += 1

    lines = [
        "# Resultado",
        "",
        "| Modelo | Mandaria | Mudaria | Nada a ver | Sem veredito | Custo médio/pessoa (US$) | Custo total (US$) |",
        "|---|---|---|---|---|---|---|",
    ]
    for name, row in table.items():
        avg = row["usd"] / row["n"] if row["n"] else 0.0
        lines.append(
            f"| {name} (`{row['model_id']}`) | {row['mandaria']}/{row['n']} | {row['mudaria']} | "
            f"{row['nada a ver']} | {row['pending']} | {avg:.4f} | {row['usd']:.4f} |"
        )
    lines += ["", "## Motivos de quem não mandaria", ""]
    for name, row in table.items():
        if row["reasons"]:
            lines += [f"### {name}", ""] + [f"- {r}" for r in row["reasons"]] + [""]
    text = "\n".join(lines) + "\n"
    (suite.out / "result.md").write_text(text, encoding="utf-8")
    print(text)
    return 0


# --------------------------------------------------------------------------- main


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run", help="run every model on every input (skips finished runs)")
    r.add_argument("suite", type=Path)
    r.add_argument("--model", action="append", help="only this model (repeatable)")
    r.add_argument("--input", action="append", help="only this input id (repeatable)")
    r.add_argument("--force", action="store_true", help="rerun finished runs")
    s = sub.add_parser("sheet", help="write the blind review sheet")
    s.add_argument("suite", type=Path)
    s.add_argument("--partial", action="store_true", help="allow missing runs")
    s.add_argument("--force", action="store_true", help="overwrite an existing sheet")
    c = sub.add_parser("score", help="tally the filled sheet")
    c.add_argument("suite", type=Path)
    args = p.parse_args(argv)
    suite = load_suite(args.suite)
    return {"run": cmd_run, "sheet": cmd_sheet, "score": cmd_score}[args.cmd](suite, args)


if __name__ == "__main__":
    sys.exit(main())
