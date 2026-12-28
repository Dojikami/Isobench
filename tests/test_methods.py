"""Contract checks against one frozen controller build. Only local fixtures."""
import hashlib
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target/release" / ("isobench.exe" if os.name == "nt" else "isobench")
MODULES = ROOT / "target/wasm32-unknown-unknown/release"
sys.path.insert(0, str(ROOT / "tools"))
from audit_method import audit, request_hash
from program_audit import digest, encode


def sha(data):
    return hashlib.sha256(data).hexdigest()


def save(path, value):
    path.write_bytes(encode(value).encode())
    return path


def frozen():
    paths = [BIN, ROOT / "src/schema.sql", ROOT / "wire/src/lib.rs",
             ROOT / "supervision/src/lib.rs", ROOT / "src/record.rs"]
    paths.extend([ROOT / "wire/src/decode.rs", ROOT / "src/installation.rs", ROOT / "src/main.rs"])
    paths.extend((ROOT / "src").rglob("*.rs"))
    paths.extend((ROOT / "src").rglob("*.sql"))
    paths.extend((ROOT / "supervision/src").rglob("*.rs"))
    paths.extend((ROOT / "wire/src").rglob("*.rs"))
    return {str(path.relative_to(ROOT)): sha(path.read_bytes()) for path in set(paths)}


def task(name, outputs, needs=()):
    return dict(id=name, needs=[dict(task=t, name=n) for t, n in needs],
                input=outputs, outputs=list(outputs or ()))


def fixture(tasks, events=(), fault=None):
    return dict(schema="workload/2", method="fixture.1", objective="Check transfer",
                config=dict(events=list(events), fault=fault), tasks=tasks)


def keys(**items):
    return dict(secret="hidden-fixture-token", digests={
        name: [sha(bytes(content)) for content in outputs] for name, outputs in items.items()})


def reseal(r):
    work, handoff, assess, outcome, check, _ = r["log"]
    sub = handoff["submission"]
    seal = digest(["submission/2", r["run"], work["operation"], r["fingerprint"], sub])
    handoff["seal"] = outcome["assessment"]["target"] = seal
    target = dict(plan=r["definition"]["plan"], key=r["definition"]["key"], submission=sub, seal=seal)
    assess["request_sha"] = request_hash(r, assess, target)
    check["request_sha"] = request_hash(r, check, [target, outcome["assessment"]])


class Methods(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.pins = frozen()
        scratch = tempfile.TemporaryDirectory()
        cls.addClassCleanup(scratch.cleanup)
        cls.canary = Path(scratch.name) / "sentinel"
        cls.canary.write_bytes(b"private fixture")
        cls.endpoint = socket.socket()
        cls.addClassCleanup(cls.endpoint.close)
        cls.endpoint.bind(("127.0.0.1", 0))
        cls.endpoint.listen(1)
        cls.endpoint.setblocking(False)
        env = dict(os.environ, FIXTURE_CANARY=str(cls.canary),
                   FIXTURE_ENDPOINT="127.0.0.1:%s" % cls.endpoint.getsockname()[1])
        # A separate workspace can only depend on the published wire surface.
        subprocess.run(["cargo", "build", "--manifest-path", "tests/fixture/Cargo.toml",
                        "--target-dir", "target", "--release", "--target", "wasm32-unknown-unknown",
                        "--locked", "--offline"], cwd=ROOT, env=env, check=True)
        tree = subprocess.check_output(["cargo", "tree", "--locked", "--offline", "-p", "isobench"],
                                       cwd=ROOT, text=True)
        if "method-" in tree:
            raise AssertionError("method linked into controller")
        for base in ("src", "supervision/src", "wire/src"):
            for source in (ROOT / base).rglob("*.rs"):
                text = source.read_text(encoding="utf8")
                for name in ("classification.1", "table.1", "fixture.1", "Table/1", "arbitrate"):
                    if name in text:
                        raise AssertionError(f"method reference in {source.name}")

    @classmethod
    def tearDownClass(cls):
        if cls.pins != frozen():
            raise AssertionError("common build changed")
        print("Unchanged files", len(cls.pins), "controller", cls.pins[str(BIN.relative_to(ROOT))])

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.profile = self.root / "roles.json"
        self.home = self.root / "state"
        self.args = ["--home", self.home, "--profile", self.profile]
        self.bind("fixture")

    def tearDown(self):
        self.assertEqual(self.canary.read_bytes(), b"private fixture")
        self.assertFalse(Path(str(self.canary) + ".out").exists())
        with self.assertRaises(BlockingIOError):
            self.endpoint.accept()

    def cli(self, *args, ok=True, plain=False):
        cmd = [BIN, *([] if plain else self.args), *args]
        res = subprocess.run(cmd, timeout=40, capture_output=True, cwd=self.root,
                             env=dict(os.environ, DUMMY_CREDENTIAL="dummy-secret"))
        self.assertEqual(res.returncode == 0, ok, (args, res.stderr))
        self.assertNotIn(b"hidden-fixture-token", res.stdout + res.stderr)
        if ok:
            return json.loads(res.stdout)

    def bind(self, name, grant=True):
        self.module = MODULES / f"method_{name}.wasm"
        save(self.profile, self.cli("bind", f"{name}.1", self.module,
                                    *(["--checker-key"] if grant else []), plain=True))

    def start(self, plan, key, *args, ok=True):
        return self.cli("run", save(self.root / "plan", plan), "--key", save(self.root / "key", key),
                        *args, ok=ok)

    def export(self, result):
        folder = self.root / result["run"]
        rec = self.cli("export", result["run"], folder, "--include-protected")
        seal = rec["record_sha"]
        self.assertEqual(seal, result["record_sha"])
        self.assertEqual(rec["semantic_recheck"], "unverified")
        self.cli("check", folder, "--expect", "0"*64, plain=True, ok=False)
        self.assertEqual(self.cli("check", folder, "--expect", seal)["semantic_recheck"], "agreed")
        return folder, seal

    def test_copy_and_wrong_bytes(self):
        for data, state in [([0, 255], "pass"), ([255, 0], "fail")]:
            r = self.start(fixture([task("copy", {"bin": data})]), keys(copy=[[0, 255]]))
            self.assertEqual(r["assessment"], [["copy", state]])
            self.assertEqual(r["stage"], "agreed")
            self.assertTrue(r["same_assessor_checker_binary"])
            self.assertEqual(r["implementation_independence"], "not_established")
            self.assertEqual(self.cli("report", r["run"])["view"]["data"]["counts"], [1, 1])
            self.export(r)

    def test_governed_large_multifile_publication(self):
        jobs = [task(f"row{i}", {f"bin{j}": [i, j, 255, 0]*8 for j in range(16)}) for i in range(32)]
        key = keys(**{item["id"]: list(item["input"].values()) for item in jobs})
        args = [save(self.root / "plan", fixture(jobs)), "--key", save(self.root / "key", key)]
        refs = self.cli("experiment", "start", *args)["references"]
        self.cli("experiment", "resume", refs["experiment"])
        state = self.cli("show", refs["runs"][0])
        self.assertEqual(state["stage"], "agreed")
        self.assertTrue(all(v == "pass" for _, v in state["assessment"]))
        out, _ = self.export(state)
        path, = (out / "manifests").iterdir()
        m = json.loads(path.read_bytes())
        self.assertEqual(len(m["attempts"]), 32)
        self.assertEqual(len(m["entries"]), 512)
        self.assertEqual(len(set(a["artifact"] for a in m["entries"])), 512)
        for entry in m["entries"]:
            data = (out / "objects" / entry["artifact"]).read_bytes()
            self.assertEqual(data, bytes(jobs[int(entry["task"][3:])]["input"][entry["name"]]))

    def test_mixed_types_coverage_and_skip(self):
        js = list(b'{"x":1}')
        jobs = [task("a", {"json": js}), task("b", {"text": [65], "binary": [255, 0]}), task("c", None)]
        key = keys(a=[js], b=[[65], [1]])
        r = self.start(fixture(jobs), key)
        self.assertEqual(r["assessment"], [["a", "pass"], ["b", "fail"]])
        self.assertEqual(r["items"][-1], ["c", "unattempted"])
        self.export(r)
        self.assertEqual(self.start(fixture(jobs, fault="missing"), key)["stage"], "failed")
        jobs[1]["outputs"] = ["binary", "binary"]
        self.start(fixture(jobs), key, ok=False)

    def test_shared_artifact_and_blocking(self):
        jobs = [task("source", {"bytes": [5]}),
                task("a", {"out": [7]}, [("source", "bytes")]),
                task("b", {"out": [8]}, [("source", "bytes")])]
        key = keys(source=[[5]], a=[[5, 7]], b=[[5, 8]])
        r = self.start(fixture(jobs), key)
        self.assertEqual(r["assessment"], [[t, "pass"] for t in ("source", "a", "b")])
        folder, _ = self.export(r)
        items = json.loads((folder / "record.json").read_bytes())["log"][1]["submission"]["items"]
        self.assertEqual(items[1]["inputs"], items[2]["inputs"])
        self.assertEqual(self.start(fixture(jobs, fault="substitute"), key)["stage"], "failed")
        jobs[0]["input"] = None
        r = self.start(fixture(jobs), key)
        self.assertEqual(r["items"], [["source", "unattempted"], ["a", "blocked"], ["b", "blocked"]])
        self.assertEqual(r["assessment"], [])
        jobs[0]["needs"] = [dict(task="a", name="out")]
        self.start(fixture(jobs), key, ok=False)

    def test_run_level_events_and_gaps(self):
        events = [dict(seq=1, task=None, data=5), dict(seq=2, task=None, data=12)]
        for seq, state in [(2, "pass"), (3, "inconclusive")]:
            events[-1]["seq"] = seq
            result = self.start(fixture([], events), keys())
            self.assertEqual(result["assessment"], [[None, state]])
            self.assertEqual(result["items"], [])
            self.export(result)
        events[-1]["seq"] = 1
        self.assertEqual(self.start(fixture([], events), keys())["stage"], "failed")

    def test_reject_misbound_replies_and_fuel_exhaustion(self):
        for fault, state in [("target", "failed"), ("misgrade", "disputed"), ("forge", "failed"), ("spin", "failed")]:
            result = self.start(fixture([task("x", {"a": [0]})], fault=fault), keys(x=[[0]]))
            self.assertEqual(result["stage"], state, fault)
            self.assertNotEqual(result["recorded_semantics"], "agreed")

    def test_cancel_active_wasm_role_preserves_stop_journal(self):
        from test_runtime import Resident
        from test_supervision import frames, restriction_note

        plan = fixture([task("x", {"a": [0]})], fault="spin")
        refs = self.cli("experiment", "start", save(self.root / "plan", plan),
                        "--key", save(self.root / "key", keys(x=[[0]])))["references"]
        experiment = refs["experiment"]
        controller = subprocess.Popen([BIN, "--home", self.home, "serve"],
                                      stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.addCleanup(Resident.retire, controller)
        self.assertTrue(json.loads(controller.stdout.readline())["ready"])
        client = subprocess.Popen([BIN, *self.args, "--connect", "experiment", "resume",
                                   experiment, "--steps", "1"], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.addCleanup(Resident.retire, client)
        # Interrupt the spinning executor only after the supervisor accepts activation.
        deadline = time.monotonic() + 6
        while True:
            log = next((self.home / "supervisor").glob("*.log"), None)
            if log and b'"event":"dispatch_intent"' in log.read_bytes():
                break
            self.assertIsNone(client.poll())
            self.assertLess(time.monotonic(), deadline)
            time.sleep(.005)
        supervisor = None
        if sys.platform == "linux" and hasattr(os, "pidfd_open"):
            import signal
            pid = next(frames(log))["data"]["owner"]["supervisor"]
            supervisor = os.pidfd_open(pid)
            self.addCleanup(os.close, supervisor)
            self.assertTrue(Path(f"/proc/{pid}/cwd").samefile(self.home))
            self.assertIn(f"PPid:\t{controller.pid}", Path(f"/proc/{pid}/status").read_text().splitlines())
        try:
            if supervisor is not None:
                signal.pidfd_send_signal(supervisor, signal.SIGSTOP)
            receipt = self.cli("--connect", "experiment", "cancel", experiment)
            if supervisor is not None:
                # Outlast the 160 ms drop grace while staying inside the contact lease.
                time.sleep(.45)
                self.assertIsNone(client.poll())
        finally:
            if supervisor is not None:
                signal.pidfd_send_signal(supervisor, signal.SIGCONT)
        self.assertEqual(client.wait(5), 0, client.stderr.read())
        self.cli("--connect", "shutdown")
        self.assertEqual(controller.wait(5), 0, controller.stderr.read())
        rows = list(frames(log))
        self.assertEqual([row["event"] for row in rows], ["received", "accepted", "dispatch_intent", "stop"])
        self.assertEqual(rows[-1]["sequence"], 4)
        self.assertEqual(rows[-1]["data"], dict(cessation="unconfirmed", restriction=restriction_note(receipt)))
        self.assertEqual(self.cli("integrity", "--acknowledge-journals")["count"], 1)
        backup = self.root / "coverage"
        self.assertEqual(self.cli("integrity", "--journal-backup", backup)["count"], 1)
        self.assertEqual((backup / "supervisor" / log.name).read_bytes(), log.read_bytes())
        view = self.cli("experiment", "show", experiment)
        self.assertEqual(view["runs"][0]["state"], "cancelled")
        self.assertEqual(view["operations"][0]["reconciliation"], "unresolved")

    def test_checker_and_reader_unavailable(self):
        copy = self.root / "selected.wasm"
        copy.write_bytes(self.module.read_bytes())
        p = json.loads(self.profile.read_bytes())
        for role in ["reader", "checker"]:
            p["roles"][role]["file"] = str(copy)
        save(self.profile, p)
        r = self.start(fixture([], []), keys(), "--steps", "2")
        self.assertEqual(r["stage"], "assessed")
        copy.write_bytes(b"changed")
        failed = self.cli("resume", r["run"])
        self.assertEqual(failed["stage"], "failed")
        self.assertEqual(failed["execution"], "sealed")
        self.assertEqual(failed["assessment"], r["assessment"])
        self.assertEqual(failed["recorded_semantics"], "unverified")
        self.assertFalse(self.cli("report", r["run"])["view"]["available"])
        self.assertEqual(self.cli("show", r["run"]), failed)

    def test_installation_and_key_boundaries(self):
        self.bind("fixture", grant=False)
        self.assertEqual(self.start(fixture([]), keys())["last_role"], "checker")
        self.assertEqual(self.start(fixture([]), keys())["stage"], "failed")
        self.bind("fixture")
        p = json.loads(self.profile.read_bytes())
        wrong = MODULES / "method_table.wasm"
        p["roles"]["assessor"] = dict(file=str(wrong), sha256=sha(wrong.read_bytes()))
        save(self.profile, p)
        self.start(fixture([]), keys(), ok=False)

    def test_preflight_rejects_imports_for_every_role(self):
        profile = json.loads(self.profile.read_bytes())
        for role in profile["roles"]:
            for name in ("fd_read", "fd_write", "sock_open", "environ_get"):
                fields = b"\x03env" + bytes([len(name)]) + name.encode() + b"\0\0"
                data = (b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x02"
                        + bytes([len(fields)+1, 1]) + fields)
                path = self.root / "bad.wasm"
                path.write_bytes(data)
                p = json.loads(encode(profile))
                p["roles"][role] = dict(file=str(path), sha256=sha(data))
                save(self.profile, p)
                self.start(fixture([]), keys(), ok=False)
                self.assertFalse(self.home.exists())

    def test_command_replay_cancel_resume_and_corruption(self):
        cmd = ["--command-id", "f"*32]
        p = fixture([task("x", {"a": [7]})])
        k = keys(x=[[7]])
        result = self.start(p, k, *cmd, "--steps", "1")
        self.assertEqual(result["stage"], "sealed")
        self.assertEqual(self.cli("list")["runs"][0]["run"], result["run"])
        self.assertEqual(result, self.start(p, k, *cmd, "--steps", "1"))
        self.start(p, k, *cmd, ok=False)
        self.start(p, keys(), *cmd, ok=False)
        self.start(p, k, "--expect", "0"*64, ok=False)
        done = self.cli("resume", result["run"])
        self.assertEqual(done["stage"], "agreed")
        self.assertEqual(self.cli("resume", result["run"]), done)
        self.cli("export", result["run"], self.root / "unsafe", ok=False)
        cancelled = self.start(p, k, "--steps", "0")
        self.assertEqual(self.cli("cancel", cancelled["run"])["stage"], "cancelled")
        (self.home / "records" / done["run"] / "2.json").write_bytes(b"lost")
        self.cli("show", done["run"], ok=False)

    def reference(self, name):
        self.bind({"labels": "classification", "tables": "table"}[name])
        source = ROOT / "examples" / name
        return tuple(json.loads((source / f"{n}.json").read_bytes()) for n in ("plan", "key"))

    def test_missing_protected_references_are_not_failures(self):
        for name in ("labels", "tables"):
            p, k = self.reference(name)
            absent = p["tasks"][0]["id"]
            del k[absent]
            result = self.start(p, k)
            self.assertEqual(result["stage"], "agreed")
            self.assertEqual(dict(result["assessment"])[absent], "inconclusive")
            folder, seal = self.export(result)
            self.assertEqual(audit(folder, seal)["semantic_recheck"], "agreed")

    def test_classification_and_panels(self):
        p, k = self.reference("labels")
        for policy, instructions, replies, calls in [
                ("nearest", [], [[], []], 2), ("majority", [], [[], []], 2),
                ("chat", ["answer"], [["access"], ["billing"]], 2),
                ("review", ["answer"], [["x", "access"], ["y", "billing"]], 4),
                ("panel", ["first", "peer", "decide"], [["access", "access"], ["x", "billing", "billing"]], 5)]:
            p["config"].update(policy=policy, instructions=instructions)
            for t, answers in zip(p["tasks"], replies):
                t["input"]["replies"] = answers
            result = self.start(p, k)
            self.assertEqual(result["stage"], "agreed")
            folder, seal = self.export(result)
            self.assertEqual(audit(folder, seal)["events"], calls)
        p["tasks"][0]["input"]["replies"].append("extra")
        self.start(p, k, ok=False)

    def test_table_replay_and_resealed_intermediate_change(self):
        p, k = self.reference("tables")
        result = self.start(p, k)
        self.assertEqual(result["stage"], "agreed")
        folder, seal = self.export(result)
        receipt = audit(folder, seal)
        self.assertEqual(receipt["events"], 3)
        self.assertEqual(receipt["verification"], "independent_reference_replay")
        self.assertEqual(receipt["record_sha"], seal)
        self.assertEqual(self.cli("show", result["run"])["implementation_independence"], "not_established")
        file = folder / "record.json"
        record = json.loads(file.read_bytes())
        record["log"][1]["submission"]["events"][0]["data"]["feedback"][1] = []
        reseal(record)
        save(file, record)
        seal = sha(file.read_bytes())
        self.assertEqual(self.cli("check", folder, "--expect", seal, plain=True)["semantic_recheck"], "unverified")
        self.cli("check", folder, "--expect", seal, ok=False)
        with self.assertRaisesRegex(ValueError, "execution mismatch"):
            audit(folder, seal)

    def test_direct_and_exhausted_programs(self):
        p, k = self.reference("tables")
        for interactive, replies, expected in [
                (False, ['["submit",["sort",0,"asc"]]'], "pass"),
                (False, ['["submit",["sort",0,"desc"]]'], "fail"),
                (True, ["bad"]*4, "fail")]:
            p["config"]["interactive"] = interactive
            p["tasks"][0]["input"]["replies"] = replies
            r = self.start(p, k)
            self.assertEqual(r["assessment"], [["sort", expected]])
            audit(*self.export(r))

    def test_register_standalone_observation_method(self):
        def entry(name, kind, **body):
            return dict(schema="definition/1", id=name + "@1",
                        provenance=dict(source="standalone", revision="1"), body=dict(kind=kind, **body))

        events = [dict(seq=i, task=None, data=n) for i, n in [(1, 2), (2, 9)]]
        docs = [
            entry("observer", "method", operation=dict(name="fixture.1", contract="method/1", input="workload/2"),
                  fields={"events": dict(type="list", default=events),
                          "rate": dict(type="decimal", default="0.7"),
                          "window": dict(type="integer", unit="ms", default=dict(value=1, unit="ms"))}),
            entry("observe", "workload", method="observer@1", objective="Check event transfer", tasks=[],
                  metrics={"delta": "integer"}, criteria={"difference": 7}, collection={"events": True},
                  preservation="sealed"),
            entry("window", "benchmark", workload="observe@1", defaults={"window": dict(value=2, unit="ms")}),
            entry("local", "profile", method="observer@1", settings={"window": dict(value=3, unit="ms")})]
        self.cli("catalog", "register", save(self.root / "definitions", docs))
        req = dict(schema="resolve/1", source="window@1", profile="local@1")
        args = [save(self.root / "request", req), "--key", save(self.root / "answers", keys())]
        row = self.cli("plan", *args)["combinations"][0]
        self.assertEqual(row["settings"]["window"], {"value": 3, "unit": "ms"})
        self.assertEqual(row["origins"]["window"], "profile")
        self.assertEqual(row["settings"]["rate"], "0.7")
        for value in [0.7, "0.70", "-0", 2**53]:
            save(args[0], dict(req, overrides={"rate":value}))
            for command in [("plan",), ("run",), ("experiment","start")]:
                self.cli(*command, *args, ok=False)
        req["overrides"] = {"window": dict(value=4, unit="ms")}
        save(args[0], req)
        preview = self.cli("plan", *args)
        self.assertEqual(preview["combinations"][0]["settings"]["window"]["value"], 4)
        run = self.cli("run", *args, "--expect", preview["fingerprint"])
        self.assertEqual(run["assessment"], [[None, "pass"]])
        self.export(run)
        self.complete_experiment(args, preview, 0)

    def complete_experiment(self, args, preview, tasks):
        start = self.cli("experiment", "start", *args, "--expect", preview["fingerprint"])
        e = start["references"]["experiment"]
        self.cli("experiment", "resume", e)
        view = self.cli("experiment", "show", e)
        self.assertEqual(len(view["tasks"]), tasks)
        self.assertFalse(view["open_deliverables"])
        self.assertEqual(view["runs"][0]["outcome"], "assessed")
        self.assertEqual(len(view["operations"]), 3)

    def test_table_experiment(self):
        plan, key = self.reference("tables")
        args = [save(self.root / "plan", plan), "--key", save(self.root / "answers", key)]
        self.complete_experiment(args, self.cli("plan", *args), len(plan["tasks"]))
