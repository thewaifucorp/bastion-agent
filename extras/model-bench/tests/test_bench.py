import json
import os
import stat
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import bench  # noqa: E402

FAKE_BASTION = textwrap.dedent(
    """\
    #!/usr/bin/env python3
    import json, os, sys
    data = os.environ["BASTION_DATA_DIR"]
    log = os.path.join(data, "bastion.log")
    if sys.argv[1] == "import":
        af = json.load(open(sys.argv[2]))
        assert af["memories"][0]["persona_tag"] == "identity"
        open(os.path.join(data, "imported"), "w").write(af["memories"][0]["content"])
        print("Import complete (no identity in file).")
        sys.exit(0)
    assert sys.argv[1:3] == ["agent", "-m"]
    assert os.path.exists(os.path.join(data, "imported")), "import must run first"
    cfg = open(os.environ["BASTION_CONFIG"]).read()
    with open(log, "a") as f:
        for _ in range(2):
            f.write(json.dumps({"level": "INFO", "fields": {"event": "web_search_call", "results": 3}}) + "\\n")
        f.write(json.dumps({"level": "INFO", "fields": {
            "event": "turn_complete", "llm_calls": 3, "input_tokens": 1000,
            "output_tokens": 200, "cost_usd": 0.012, "latency_ms": 900}}) + "\\n")
    model = cfg.split('default_model = "')[1].split('"')[0]
    print(f"[{model}] " + sys.argv[3].splitlines()[0] + " key=" + os.environ.get("FAKE_KEY", "-"))
    """
)


class Fixture:
    def __init__(self, tmp: Path, models=None):
        self.tmp = tmp
        fake = tmp / "fake-bastion"
        fake.write_text(FAKE_BASTION)
        fake.chmod(fake.stat().st_mode | stat.S_IEXEC)
        (tmp / "identity.md").write_text("Você é o SDR.\n")
        (tmp / "task.md").write_text("Prospecte {name} ({company}).\n\n{input_json}\n")
        (tmp / "inputs.jsonl").write_text(
            '{"id": "p1", "name": "Ana", "company": "Acme"}\n'
            "// comentário\n"
            '{"id": "p2", "name": "Bia", "company": "Beta"}\n'
        )
        self.suite_path = tmp / "suite.json"
        self.suite_path.write_text(json.dumps({
            "bastion": str(fake),
            "identity_file": "identity.md",
            "task_file": "task.md",
            "inputs_file": "inputs.jsonl",
            "auto_approve": ["browser", "web_search"],
            "tool_prices_usd": {"web_search": 0.01},
            "models": models or [
                {"name": "fast", "model": "groq/llama"},
                {"name": "ref", "model": "claude-sonnet-5-5", "env_from": {"FAKE_KEY": "BENCH_TEST_KEY"}},
            ],
        }))

    def suite(self):
        return bench.load_suite(self.suite_path)


class SuiteTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.fx = Fixture(Path(self._tmp.name))

    def tearDown(self):
        self._tmp.cleanup()

    def test_load_suite_resolves_paths_and_skips_comments(self):
        s = self.fx.suite()
        self.assertEqual([i["id"] for i in s.inputs], ["p1", "p2"])
        self.assertEqual(s.identity, "Você é o SDR.")
        self.assertEqual(s.out, self.fx.tmp / "out")

    def test_template_placeholder_missing_field_fails_at_load(self):
        (self.fx.tmp / "task.md").write_text("Oi {cargo}")
        with self.assertRaises(SystemExit):
            self.fx.suite()

    def test_duplicate_or_unsafe_ids_are_refused(self):
        (self.fx.tmp / "inputs.jsonl").write_text('{"id": "a"}\n{"id": "a"}\n')
        with self.assertRaises(SystemExit):
            self.fx.suite()
        (self.fx.tmp / "inputs.jsonl").write_text('{"id": "../x"}\n')
        with self.assertRaises(SystemExit):
            self.fx.suite()

    def test_render_task_fills_fields_and_input_json(self):
        out = bench.render_task("{name} {input_json}", {"id": "p", "name": "Ana"})
        self.assertTrue(out.startswith("Ana {"))
        self.assertIn('"id": "p"', out)

    def test_config_toml_carries_model_paths_and_approvals(self):
        s = self.fx.suite()
        text = bench.config_toml(s, s.models[1], Path("/d"))
        self.assertIn('default_model = "claude-sonnet-5-5"', text)
        self.assertIn('db_path = "/d/bastion.db"', text)
        self.assertIn('auto_approve = ["browser", "web_search"]', text)
        self.assertNotIn("[pricing]", text)

    def test_run_env_copies_named_secret_and_drops_overrides(self):
        s = self.fx.suite()
        base = {"BENCH_TEST_KEY": "k1", "BASTION__AGENT__DEFAULT_MODEL": "leak", "PATH": "/bin"}
        env = bench.run_env(s.models[1], Path("/r"), Path("/r/data"), base)
        self.assertEqual(env["FAKE_KEY"], "k1")
        self.assertNotIn("BASTION__AGENT__DEFAULT_MODEL", env)
        self.assertEqual(env["BASTION_CONFIG"], "/r/bastion.toml")
        with self.assertRaises(SystemExit):
            bench.run_env(s.models[1], Path("/r"), Path("/r/data"), {"PATH": "/bin"})

    def test_parse_log_sums_model_and_tool_cost(self):
        log = self.fx.tmp / "bastion.log"
        log.write_text(
            "not json\n"
            + json.dumps({"level": "INFO", "fields": {"event": "web_search_call"}}) + "\n"
            + json.dumps({"level": "ERROR", "fields": {"message": "boom"}}) + "\n"
            + json.dumps({"level": "INFO", "fields": {"event": "turn_complete", "cost_usd": 0.5}}) + "\n"
        )
        r = bench.parse_log(log, {"web_search": 0.25})
        self.assertEqual(r["tool_calls"], {"web_search": 1})
        self.assertEqual(r["total_usd"], 0.75)
        self.assertEqual(r["errors"], ["boom"])

    def test_labels_are_shuffled_per_input_and_reproducible(self):
        s = self.fx.suite()
        a, b = bench.assign_labels(s), bench.assign_labels(s)
        self.assertEqual(a, b)
        self.assertEqual(set(a["p1"].values()), {"fast", "ref"})

    def test_parse_review_reads_verdicts_and_aliases(self):
        text = textwrap.dedent(
            """\
            ### p1 · A
            texto
            - Veredito: **Mandaria**
            - Motivo:
            ### p1 · B
            - Veredito: nada a ver
            - Motivo: inventou o cargo
            ### p2 · A
            - Veredito: ?
            """
        )
        r = bench.parse_review(text)
        self.assertEqual(r[("p1", "A")]["verdict"], "mandaria")
        self.assertEqual(r[("p1", "B")], {"verdict": "nada a ver", "reason": "inventou o cargo"})
        self.assertEqual(r[("p2", "A")]["verdict"], "")


class EndToEndTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.fx = Fixture(Path(self._tmp.name))
        os.environ["BENCH_TEST_KEY"] = "secret-value"

    def tearDown(self):
        os.environ.pop("BENCH_TEST_KEY", None)
        self._tmp.cleanup()

    def test_run_sheet_score(self):
        s = self.fx.suite()
        self.assertEqual(bench.main(["run", str(self.fx.suite_path)]), 0)
        run = json.loads((s.out / "runs" / "ref" / "p1" / "run.json").read_text())
        self.assertEqual(run["status"], "ok")
        self.assertEqual(run["tool_calls"], {"web_search": 2})
        self.assertAlmostEqual(run["total_usd"], 0.032)
        out = (s.out / "runs" / "ref" / "p1" / "output.md").read_text()
        self.assertIn("[claude-sonnet-5-5] Prospecte Ana (Acme).", out)
        for path in (s.out / "runs").rglob("*"):
            if path.is_file() and path.name != "output.md":
                self.assertNotIn("secret-value", path.read_text(errors="replace"), path)

        # finished runs are skipped, not rerun
        mtime = (s.out / "runs" / "ref" / "p1" / "run.json").stat().st_mtime_ns
        bench.main(["run", str(self.fx.suite_path)])
        self.assertEqual((s.out / "runs" / "ref" / "p1" / "run.json").stat().st_mtime_ns, mtime)

        self.assertEqual(bench.main(["sheet", str(self.fx.suite_path)]), 0)
        sheet = (s.out / "review.md").read_text()
        self.assertNotIn("claude-sonnet", sheet.split("###", 1)[0])
        with self.assertRaises(SystemExit):  # never clobber a sheet with verdicts
            bench.main(["sheet", str(self.fx.suite_path)])

        key = json.loads((s.out / "key.json").read_text())
        fast_p1 = next(l for l, n in key["p1"].items() if n == "fast")
        filled = sheet.replace(f"### p1 · {fast_p1}\n", f"### p1 · {fast_p1}\nX\n")
        lines, out_lines, cur = filled.splitlines(), [], None
        for line in lines:
            if line.startswith("### "):
                cur = line
            if line == "- Veredito: ?":
                line = "- Veredito: mudaria" if cur == f"### p1 · {fast_p1}" else "- Veredito: mandaria"
            if line == "- Motivo: " and cur == f"### p1 · {fast_p1}":
                line = "- Motivo: genérica demais"
            out_lines.append(line)
        (s.out / "review.md").write_text("\n".join(out_lines))
        self.assertEqual(bench.main(["score", str(self.fx.suite_path)]), 0)
        result = (s.out / "result.md").read_text()
        self.assertIn("| ref (`claude-sonnet-5-5`) | 2/2 |", result)
        self.assertIn("| fast (`groq/llama`) | 1/2 | 1 |", result)
        self.assertIn("p1: genérica demais", result)


if __name__ == "__main__":
    unittest.main()
