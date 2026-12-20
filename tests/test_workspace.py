"""Release supervisor, real method roles and adapters, simulated disposable instances."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time

import test_agent
import test_delegation
import test_instances
from test_runtime import Resident
from test_adapters import frames
from test_inference import ADAPTER, MODULE, ROOT, BIN

SQL = "SELECT value FROM samples WHERE station_id=1 AND valid=1 ORDER BY tick DESC,id DESC LIMIT 1"
FIXTURE = ROOT / "tests/fixture/session_runtime.py"
LAUNCH = FIXTURE.with_name("session_guest.py")
BROKER = ADAPTER.with_name("session.py")


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


class WorkspaceFixture(Resident, test_agent.AgentFixture):
    example = ROOT / "examples/workspace"
    method = "workspace.1"
    module = MODULE.with_name("method_workspace.wasm")
    bind = test_instances.Instances.bind
    pin_observer = test_delegation.Delegated.pin_observer

    def setUp(self):
        super().setUp()
        self.pin_observer()
        self.actions = [SQL]
        worker = str(ROOT / "examples/repair/query.py")
        self.binding["tool"]["args"][-1] = worker
        self.binding["tool"]["dependencies"][-1] = worker
        for service in ("tool", "inference"):
            adapter = self.binding[service]
            adapter["persistent"] = False
            adapter["args"][2:2] = ["-c", "import runpy,sys; sys.argv=sys.argv[1:-3]; "
                                   "runpy.run_path(sys.argv[0],run_name='__main__')"]
        self.images = {sha(FIXTURE): [str(FIXTURE)]}
        self.binding["workload"] = dict(program=sys.executable, harness=str(BROKER), bridge=str(LAUNCH),
            dependencies=[str(FIXTURE)], environment_sha="d"*64,
            args=["-I", "-B", str(LAUNCH), str(BROKER), str(self.root), sha(self.module), json.dumps(self.images)])
        self.binding["session"] = dict(schema="agent.session/1", runtime="fixture",
                                       image_sha=sha(FIXTURE), context_bytes=32768)

    def native(self):
        self.binding["session"]["inference_format"] = "native"
        def complete(n):
            code = self.cells[n-1]
            message = dict(role="assistant", content=None)
            if code is None:
                message["content"] = "Updated the file."
            else:
                message["tool_calls"] = [dict(id=f"cell_{n}", type="function", function=dict(
                    name="python_repl", arguments=json.dumps(dict(code=code))))]
            return dict(id=f"native-{n}", model=self.server.model,
                        choices=[dict(message=message, finish_reason="tool_calls" if code else "stop")],
                        usage=dict(prompt_tokens=120, completion_tokens=50))
        self.server.result = complete

    def launch(self, mode="normal", instance="1"*64):
        if mode != "normal":
            self.images[sha(FIXTURE)].append(mode)
            self.binding["workload"]["args"][-1] = json.dumps(self.images)
        self.start()
        self.bind(self.run_id, instance)
        self.directory = self.root / ("guest-" + instance) / "workspace"


class Workspace(WorkspaceFixture):
    def verify_handoff(self, expected):
        before = sha(BIN)
        start = time.perf_counter()
        command = [*self.run_agent, "--command-id", "4"*32]
        receipt = self.cli(*command)
        duration = time.perf_counter() - start
        self.assertEqual(receipt, self.cli(*command))
        state = self.show()
        parent = state["operations"][0]
        journal = list(frames(self.home, parent["id"]))
        calls = state["agent_calls"]
        self.assertEqual([c["action"] for c in calls], expected, journal[-1])
        self.assertEqual([c["seq"] for c in calls], list(range(1, len(expected)+1)))
        self.assertEqual({c["actor"] for c in calls}, {"coder"})
        self.assertEqual(len({c["operation"] for c in calls}), len(calls))
        self.assertEqual(state["inference_budget"]["consumed"], expected.count("inference"))
        self.assertEqual(state["tool_budget"]["consumed"], expected.count("tool"))
        self.assertEqual(self.server.paths, ["/v1/models", "/v1/chat/completions"] * expected.count("inference"))
        intents = [f["data"] for f in journal if f["event"] == "call_intent"]
        self.assertTrue(all(i["adapter_session"] == "single_use" for i in intents))
        self.assertTrue(any(f["data"].get("progress") for f in journal))
        self.assertEqual(journal[0]["data"]["allocation"]["runtime"], self.binding["session"])
        self.assertFalse(journal[-1]["data"]["local_ceased"])
        self.assertEqual(parent["reconciliation"], "unresolved")
        report = self.directory / "report.txt"
        self.assertEqual(report.read_bytes(), b"latest=51\n", journal[-1])
        report.write_bytes(b"after handoff")
        self.cli(*self.resume, "--steps", "3")
        self.assertEqual(self.cli("show", self.run_id)["assessment"], [["edit", "pass"]])
        folder = self.root / "export"
        seal = self.cli("export", self.run_id, folder, "--include-protected")["record_sha"]
        data = json.loads((folder / "record.json").read_bytes())
        binding = self.cli("bind", self.method, self.module, "--checker-key")
        self.profile.write_text(json.dumps(binding))
        self.assertEqual(self.cli("check", folder, "--expect", seal)["semantic_recheck"], "agreed")
        audit = [sys.executable, "-I", "-B", ROOT / "tools/audit_method.py", folder, "--expect", seal]
        self.assertEqual(json.loads(subprocess.check_output(audit))["events"], len(expected))
        obj, = (folder / "objects").iterdir()
        self.assertEqual(obj.read_bytes(), b"latest=51\n")
        obj.chmod(0o600)
        obj.write_bytes(b"substitution")
        self.assertNotEqual(subprocess.run(audit, capture_output=True).returncode, 0)
        self.cli("integrity")
        self.assertEqual(sha(BIN), before)
        print(json.dumps(dict(runtime=self.binding["session"]["runtime"], controller=before,
            session_sha=data["definition"]["pins"]["session_sha"], record_sha=seal,
            seconds=round(duration, 3), calls=expected, setup_us=sum(i["setup_us"] for i in intents),
            supervisor_us=journal[-1]["data"]["elapsed_us"])))
        return data["definition"]

    def test_session(self):
        self.launch()
        self.verify_handoff(["inference", "tool"])

    def test_wrong_result_assessed_outside_session(self):
        self.actions = ["SELECT 0"]
        self.launch()
        self.cli(*self.run_agent)
        self.cli(*self.resume, "--steps", "3")
        self.assertEqual(self.cli("show", self.run_id)["assessment"], [["edit", "fail"]])

    def test_changed_session_refused(self):
        self.launch()
        self.binding["session"]["context_bytes"] -= 1
        self.bind(self.run_id, "1"*64)
        self.cli(*self.run_agent, error="installation_changed")
        self.assertEqual(self.show()["operations"], [])
        self.assertFalse(self.directory.exists())

    def test_profile_boundary(self):
        for key, value, error in [
                ("session", None, "missing operation session"),
                ("session", dict(self.binding["session"], schema="agent.session/2"), "invalid runtime binding"),
                ("workload", None, "disposable environment"),
                ("inference", dict(self.binding["inference"], persistent=True), "fresh adapters"),
                ("observer", None, "invalid environment definition")]:
            with self.subTest(key=key):
                self.profile.write_text(json.dumps(dict(self.binding, **{key: value})))
                self.cli("plan", self.example / "preview.json", "--key", self.example / "key.json", error=error)
        self.assertEqual(self.server.paths, [])

    def test_unavailable_image_refuses_before_boot(self):
        import test_recovery
        self.binding["session"]["image_sha"] = "a"*64
        self.launch()
        self.cli(*self.run_agent)
        self.assertFalse(self.directory.exists())
        self.assertEqual(self.show()["agent_calls"], [])
        self.assertFalse(self.journal.exists())
        self.stop()
        self.cmd = self.offline
        test_recovery.backup(self.cli, self.root / "backup")

    def test_deny_before_execution(self):
        self.launch()
        self.policy("deny", "tool", "development-db")
        self.cli(*self.run_agent, error="policy_denied")
        self.assertFalse(self.directory.exists())
        self.assertEqual(self.server.paths, [])

    def test_denied_context(self):
        self.binding["session"]["context_bytes"] = 4
        self.fault("normal", 0)

    def test_supervisor_refuses_overspend(self):
        self.binding["tool"]["calls"] = 1
        self.fault("overspend", 2)
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "budget_exhausted")

    def test_recover_seal_and_held_instance(self):
        import test_recovery
        import test_replay
        self.launch()
        self.cli(*self.run_agent)
        self.cli(*self.resume, "--steps", "3")
        self.stop()
        self.cmd = self.offline
        previous = self.show()
        point = self.cli("integrity")
        backup = test_recovery.backup(self.cli, self.root / "backup")
        test_replay.lose_database(self.home, "published", "supervisor", "records")
        restored = self.cli(*test_recovery.review(self.cli, backup))
        self.assertFalse(restored["dispatch"])
        self.assertEqual(point, self.cli("integrity"))
        self.assertEqual(previous, self.show())
        self.assertEqual(len(self.server.requests), 1)

    def fault(self, mode, count):
        self.launch(mode)
        self.cli(*self.run_agent)
        state = self.show()
        self.assertEqual(len(state["agent_calls"]), count)
        self.assertEqual(state["inference_budget"]["consumed"], int(count >= 1))
        self.assertEqual(state["tool_budget"]["consumed"], int(count >= 2))
        self.assertEqual(len(self.server.requests), int(count >= 1))
        self.assertEqual(state["publications"], [])
        self.assertEqual(self.cli("show", self.run_id)["execution"], "failed")
        self.cli("integrity")

    def test_replay(self):
        self.fault("replay", 1)

    def test_misbound_actor(self):
        self.fault("spoof", 0)

    def test_fake_handoff(self):
        self.fault("forge", 0)

    def test_progress_flood(self):
        self.fault("flood", 0)

    def test_linked_output(self):
        self.fault("link", 2)

    def test_oversize(self):
        self.fault("oversize", 2)

    def test_missing(self):
        self.fault("missing", 2)

    def test_trailing_frame(self):
        self.fault("extra", 2)

    def test_abnormal_exit(self):
        self.fault("crash", 2)

    def test_cancel_blocked_runtime(self):
        self.launch("ignore")
        client = self.background(*self.run_agent)
        marker = self.directory / "running"
        until = time.monotonic() + 10
        while not marker.exists() and time.monotonic() < until:
            time.sleep(0.02)
        self.assertTrue(marker.is_file())
        self.cli("experiment", "cancel", self.e)
        self.assertEqual(client.wait(10), 0)
        self.assertFalse(self.server.requests)
        self.assertEqual(self.show()["publications"], [])
        self.assertEqual(self.show()["operations"][0]["reconciliation"], "unresolved")
        self.cli("integrity")

    def test_inflight_stop_retains_effect(self):
        self.launch()
        self.server.release.clear()
        client = self.background(*self.run_agent)
        self.assertTrue(self.server.post.wait(10))
        allocation = self.show()["supervisor_allocation"]
        self.assertEqual(allocation["reported_progress"]["reported"], "checking")
        self.cli("experiment", "cancel", self.e)
        self.server.release.set()
        self.assertEqual(client.wait(10), 0)
        self.stop()
        self.serve()
        self.assertEqual(self.show()["inference_budget"]["committed"], 1)
        self.assertEqual(self.show()["tool_budget"]["consumed"], 0)
        self.assertEqual(len(self.server.requests), 1)
        self.assertEqual(self.show()["publications"], [])
        self.cli("integrity")

    if os.environ.get("ISOBENCH_PRIME"):
        def test_prime_substitution(self):
            # Opt-in offline test. Only these hard-coded cells run on the local
            # test host. Never attach a live model to the process fixture.
            prime = [ADAPTER.with_name("prime.py"), Path(os.environ["ISOBENCH_PRIME"]),
                     Path(os.environ["ISOBENCH_KERNEL"])]
            identity = hashlib.sha256("".join(map(sha, prime)).encode()).hexdigest()
            self.images[identity] = list(map(str, prime))
            workload = self.binding["workload"]
            workload["dependencies"].extend(map(str, prime))
            workload["args"][-1] = json.dumps(self.images)
            self.launch()
            a = self.verify_handoff(["inference", "tool"])
            # Two single-use installations so a held position never gets
            # reused. Both have the exact same workload and runtime inventory.
            other = Workspace()
            self.addCleanup(other.doCleanups)
            other.setUp()
            other.binding["workload"] = workload
            other.binding["session"].update(runtime="prime-agent", image_sha=identity)
            other.native()
            other.cells = [
                "import json\nfrom pathlib import Path\n"
                f"value = json.loads(tool({SQL!r}))['rows'][0][0]\nprint(value)",
                "p = Path('report.txt')\np.write_bytes(p.read_bytes().replace(b'unknown', str(value).encode()))",
                None]
            other.launch(instance="2"*64)
            other.directory = self.root / ("guest-" + "2"*64) / "workspace"
            b = other.verify_handoff(["inference", "tool", "inference", "inference"])
            for n, raw in enumerate(other.server.requests):
                request = json.loads(raw)
                self.assertEqual(request["model"], "example-model")
                self.assertEqual(request["tools"][0]["function"]["name"], "python_repl")
                self.assertEqual([m["role"] for m in request["messages"]],
                                 ["system", "user"] + ["assistant", "tool"] * n)
                self.assertNotIn(b"HTTPConnection", raw)
            self.assertEqual(a["plan"], b["plan"])
            for key in ("workload_sha", "roles", "environment_sha"):
                self.assertEqual(a["pins"][key], b["pins"][key])
            self.assertNotEqual(a["pins"]["session_sha"], b["pins"]["session_sha"])

    if os.environ.get("ISOBENCH_LINUX_IMAGE"):
        def desktop(self):
            import re
            identity = os.environ["ISOBENCH_LINUX_IMAGE"]
            self.assertRegex(identity, r"^[0-9a-f]{64}$")
            self.images[identity] = "desktop-linux"
            self.binding["workload"]["args"][-1] = json.dumps(self.images)
            self.binding["session"].update(runtime="prime-agent", image_sha=identity)
            self.native()
            self.launch()
            self.receipt = self.directory.parent / "container.id"
            self.docker = ["docker", "--context", "desktop-linux"]

            def cleanup():
                error = self.directory.parent / "error"
                if error.exists():
                    print(error.read_text())
                if self.receipt.exists():
                    cid = self.receipt.read_text()
                    self.assertTrue(re.fullmatch("[a-f0-9]{64}", cid))
                    info = json.loads(subprocess.check_output([*self.docker, "inspect", cid]))[0]
                    self.assertEqual(info["Image"], "sha256:" + identity)
                    self.assertEqual(info["Id"], cid)
                    subprocess.run([*self.docker, "rm", "-f", cid], check=True, stdout=subprocess.PIPE)
            self.addCleanup(cleanup)

        def test_linux_isolation(self):
            # Put a fresh sentinel in the actual protected evaluation input.
            marker = os.urandom(16).hex()
            key = json.loads((self.example / "key.json").read_bytes())
            (self.root / "preview.json").write_bytes((self.example / "preview.json").read_bytes())
            self.example = self.root
            protected = self.root / "key.json"
            protected.write_text(json.dumps(dict(key, marker=marker)))
            original = sha(protected)
            self.desktop()
            self.cells = ["""from pathlib import Path
import json, os, socket
assert Path.cwd() == Path('/workspace')
assert not Path('/key.json').exists()
assert not Path('key.json').exists()
assert not Path('/supervisor').exists()
assert not Path('/var/run/docker.sock').exists()
assert not Path('/container.id').exists()
assert not Path('/state/controller.sqlite').exists()
assert not any(k.startswith('ISOBENCH_') for k in os.environ)
assert os.statvfs('/').f_flag & os.ST_RDONLY
assert [name for i, name in socket.if_nameindex()] == ['lo']
caps = dict(line.split(':',1) for line in Path('/proc/self/status').read_text().splitlines() if ':' in line)
assert int(caps['CapEff'],16) == 0 and int(caps['NoNewPrivs']) == 1
print("confined")
value = json.loads(tool(""" + repr(SQL) + """))['rows'][0][0]
""", """p = Path('report.txt')
p.write_bytes(p.read_bytes().replace(b'unknown', str(value).encode()))
""", None]
            self.verify_handoff(["inference", "tool", "inference", "inference"])
            self.assertIn(b"confined", self.server.requests[1])
            self.assertNotIn(marker.encode(), b"".join(self.server.requests))
            self.assertEqual(sha(protected), original)

        def test_linux_interruption(self):
            self.desktop()
            self.cells = ["from pathlib import Path\nimport time\n"
                            "Path('active').touch()\ntime.sleep(40)\nPath('late').touch()"]
            client = self.background(*self.run_agent)
            until = time.monotonic() + 14
            while not (self.directory / "active").exists() and time.monotonic() < until:
                time.sleep(.02)
            self.assertTrue((self.directory / "active").exists())
            start = time.monotonic()
            self.cli("experiment", "cancel", self.e)
            self.assertEqual(client.wait(10), 0)
            cid = self.receipt.read_text()
            result = subprocess.check_output([*self.docker, "wait", cid], timeout=8)
            self.assertNotEqual(int(result), 0)
            print(json.dumps(dict(cancel_to_observed_exit=round(time.monotonic()-start, 3),
                                  container_exit=int(result))))
            self.assertFalse((self.directory / "late").exists())
            self.assertEqual(len(self.server.requests), 1)
            self.assertEqual(self.show()["publications"], [])
            self.assertEqual(self.show()["operations"][0]["reconciliation"], "unresolved")
            self.cli("integrity")

        def test_linux_grouped_cells_keep_tool_attribution(self):
            self.desktop()
            self.cells = ["import json\nfrom pathlib import Path", None]
            original = self.server.result

            def grouped(n):
                reply = original(n)
                if n == 1:
                    code = (f"value = json.loads(tool({SQL!r}))['rows'][0][0]\n"
                            "Path('report.txt').write_bytes(f'latest={value}\\n'.encode())")
                    reply["choices"][0]["message"]["tool_calls"].append(dict(
                        id="second", type="function", function=dict(
                            name="python_repl", arguments=json.dumps(dict(code=code)))))
                return reply

            self.server.result = grouped
            self.verify_handoff(["inference", "tool", "inference"])
            history = json.loads(self.server.requests[1])["messages"]
            self.assertEqual([m["tool_call_id"] for m in history[3:]], ["cell_1", "second"])
            self.assertNotIn("127.0.0.1", json.dumps(history))

        def test_linux_refusal(self):
            self.binding["inference"]["requests"] = 1
            self.desktop()
            self.cells = ["print('next turn')"]
            self.cli(*self.run_agent)
            self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "budget_exhausted")
            self.assertEqual(len(self.server.requests), 1)
            self.assertEqual(self.show()["inference_budget"]["consumed"], 1)
            result = subprocess.check_output([*self.docker, "wait", self.receipt.read_text()], timeout=8)
            self.assertNotEqual(int(result), 0)
            self.assertEqual(self.show()["publications"], [])
            self.cli("integrity")
