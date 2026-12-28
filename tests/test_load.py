"""Exact qualification cuts over governed streamed requests and resource windows."""
import hashlib
import json
import subprocess
import sys
import time

from test_admission import Reviewed
from test_inference import ROOT, BIN, EX
from test_measurement import fmt, proof, work
from test_runtime import Resident
from test_streaming import StreamingFixture, events


def profile(**changes):
    load = dict(schema="load/1", model="weights@1", engine_settings=dict(batch=1),
                allocation=dict(hosts=1), resource="local-chat", context_tokens=256,
                prompt_bytes=len("Reply with only the word BLUE."), concurrency=1,
                pattern="closed_loop", criterion="chat.1", eligibility="diagnostic",
                max_elapsed_ns="5000000000", max_first_ns="5000000000",
                max_occupied_bytes="999999999999", require_phases=True)
    return load | changes


def definitions(load):
    model = dict(kind="model", artifact_sha=hashlib.sha256(b"synthetic").hexdigest(),
                 settings=dict(quantization="test"))
    base = dict(schema="definition/1", provenance=dict(source="synthetic", revision="1"))
    return [dict(base, id="weights@1", body=model),
            dict(base, id="load@1", body=dict(kind="profile", method="chat@1", settings={},
                 components=["gateway@1"], load=load))]


class Fixture(Resident, StreamingFixture):
    def save(self, doc):
        path = self.root / "doc.json"
        path.write_text(json.dumps(doc))
        return path

    def apply(self, schema, error=None, **attrs):
        r = self.action("measure", self.save(dict(schema=schema + "/1", **attrs)), error=error)
        if not error:
            return r["references"]

    def action(self, verb, *args, **kwargs):
        return self.cli("experiment", verb, self.e, *args, **kwargs)

    def configure(self, repetitions=1, axes=None, **changes):
        self.binding["inference"]["requests"] = 16
        self.profile.write_text(json.dumps(self.binding))
        self.cli("catalog", "register", self.save(definitions(profile(**changes))))
        self.example = self.root / "example"
        self.example.mkdir()
        spec = dict(schema="resolve/1", source="text@1", profile="load@1",
                    repetitions=repetitions, axes=axes or [])
        (self.example / "preview.json").write_text(json.dumps(spec))
        (self.example / "key.json").write_bytes((EX / "key.json").read_bytes())

    def begin(self, repetitions=1, **changes):
        self.configure(repetitions, **changes)
        if self.binding.get("admission"):
            Reviewed.review(self, repetitions)
        self.input = self.example / "preview.json"
        args = [self.input, "--key", self.example / "key.json"]
        self.preview = self.cli("plan", *args)["fingerprint"]
        refs = self.cli("experiment", "start", *args, "--expect", self.preview)["references"]
        self.e = refs["experiment"]
        self.run_id = refs["runs"][0]
        self.resume = ["experiment", "resume", self.e]
        self.schedule = self.action("load")
        self.point = self.schedule["points"][0]
        self.apply("collection", maximum=10000000, reserve=100000)
        self.sources = []

    plan_error = Reviewed.plan_error

    def driver(self, **kw):
        return subprocess.run([sys.executable, "-I", "-B", ROOT / "tools/run_load.py", self.e,
                               "--app", BIN, "--home", self.home, "--profile", self.profile,
                               "--expect", self.preview], capture_output=True, text=True,
                              env=self.env, timeout=45, **kw)

    def source(self, name, **kw):
        registration = dict(id=name, collector="local", resource="local-chat", clock="fixture-clock",
                            priority="essential", accuracy_ns="100", qualification=proof(),
                            kinds=dict(occupied_bytes=fmt("bytes", 0)))
        return registration | kw

    def window(self, name, times, **kw):
        self.apply("source", registration=self.source(name, **kw))
        self.sources.append(name)
        self.apply("batch", source=name, data=self.payload(name, times))
        return self.apply("close", source=name, tail=str(len(times)))

    @staticmethod
    def payload(name, times):
        return "".join(json.dumps(dict(schema="observation/1", source=name, clock="fixture-clock",
            seq=str(i), t_ns=str(t), resource="local-chat", event="occupied_bytes",
            value="4096", unit="bytes"))+"\n" for i, t in enumerate(times, 1))

    def times(self):
        series = []
        for item in self.show()["inference_calls"]:
            obs = json.loads((self.journal / item["operation"] / "finished").read_bytes())["observation"]
            st = obs["stream"]
            start, end = int(st["start_ns"]), int(st["end_ns"])
            series.extend([start-10000, (start+end)//2, end+10000])
        return sorted(series)

    def definition(self, rev=1, **changes):
        metric = work(criteria=["chat.1"])
        rule = dict(preview_sha=self.preview, clock="fixture-clock", adapter_accuracy_ns="1000",
                    max_error_ns="2000000", max_sample_gap_ns="30000000000", provider_phases=True)
        return dict(metric, name="range", reduction="inference", group="configuration", attribution="shared",
                    sources=self.sources, output=fmt("tokens_per_s", 3), revision=rev, inference=rule | changes)

    def compute(self, rev=1, **changes):
        self.apply("metric", metric=self.definition(rev, **changes))
        self.cut = self.apply("compute", name="range", revision=rev)["measurement"]
        return self.action("measurement", self.cut, "--replay")

    def query(self, limit=64, error=None):
        return self.action("range", self.cut, "--configuration", self.point["configuration"],
                           "--max-tokens", str(limit), "--context-tokens", "256", "--concurrency", "1",
                           error=error)


class Operating(Fixture):
    def test_two_points_hardware_windows_replay_and_scope(self):
        self.begin(axes=[dict(field="limit", values=[dict(value=v, unit="tokens") for v in [64, 32]])])
        result = self.driver()
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        self.assertNotEqual(self.driver().returncode, 0)
        self.assertEqual(len(self.server.requests), 2)
        times = self.times()
        self.window("meter", times[:2])
        self.window("next", times[2:], continues="meter")
        self.apply("metric", metric=self.definition(preview_sha="0"*64), error="invalid inference metric")
        cut = self.compute()
        output = cut["output"]
        self.assertEqual(output["covered"], [p["configuration"] for p in self.schedule["points"]], output)
        self.assertEqual(output["meter"]["status"], "measured")
        self.assertEqual(output["energy"]["status"], "unsupported")
        for point, run in zip(output["points"], cut["input"]["data"]["runs"]):
            req, = point["requests"]
            stream = run["capture"]["observation"]["stream"]
            self.assertEqual(int(req["first_token_ns"]), int(stream["chunks"][0]["at_ns"])-int(stream["sent_ns"]))
            self.assertEqual(int(req["end_to_end_ns"]), int(stream["end_ns"])-int(stream["start_ns"]))
            self.assertEqual(req["prefill"]["tokens_per_s"], "648035.642")
            self.assertEqual(req["generation"]["tokens_per_s"], "93750.000")
            self.assertEqual(point["shared_peak_bytes"], "4096")
        self.assertEqual(self.query()["point"], output["points"][0])
        self.query(32, error="outside qualified")
        self.query(63, error="outside qualified")
        self.assertIn(self.cut, self.action("impact", "source", "meter")["measurements"])
        self.assertIn(self.cut, self.action("impact", "criterion", "chat.1")["measurements"])
        self.apply("batch", source="next", data=self.payload("next", [times[-1]+1]))
        self.assertEqual(self.action("measurement", self.cut, "--replay")["output"], output)
        self.query(error="stale or unavailable")
        self.assertEqual(self.compute(2)["output"]["covered"], [])
        self.cli("integrity")

    def test_heterogeneous_failures_remain_in_denominator(self):
        self.begin(2)
        self.server.events = lambda n: events(self.server.model, f"response-{n}")[:(-1 if n == 2 else None)]
        self.cli(*self.resume)
        self.cli(*self.resume)
        result = self.compute()["output"]
        self.assertFalse(result["covered"])
        self.assertEqual(result["points"][0]["reliability"],
                         dict(planned=2, positions=2, offers=2, dispatched=1, prevented=0,
                              uncertain_dispatch=1, sealed_responses=1, quality_passes=1))
        self.assertEqual([r["dispatch"] for r in result["points"][0]["requests"]],
                         ["confirmed", "uncertain"])
        self.assertIn("missing_stream", result["points"][0]["gaps"])
        self.assertEqual(self.show()["inference_budget"]["committed"], 1)
        self.assertEqual(len(self.server.requests), 2)

    def test_limits_clocks_and_unsupported_phases(self):
        self.begin(max_occupied_bytes="4095", max_first_ns="1")
        self.cli(*self.resume)
        self.window("meter", self.times())
        result = self.compute()["output"]["points"][0]
        self.assertEqual(result["status"], "limit_exceeded", result)
        self.assertEqual(result["limiting_constraints"], ["first_token", "shared_memory"])
        self.assertEqual(self.compute(2, clock="other")["output"]["points"][0]["status"], "evidence_gap")
        out = self.compute(3, provider_phases=False)["output"]["points"][0]
        self.assertIn("phase_coverage", out["gaps"])
        self.assertNotIn("tokens_per_s", out["requests"][0]["generation"])

    def test_missing_quality_and_broken_continuity(self):
        self.begin()
        self.cli(*self.resume, "--steps", "2")
        times = self.times()
        self.window("first", times[:2])
        self.apply("source", registration=self.source("wrong", clock="other", continues="first"),
                   error="incompatible observation window")
        self.window("last", [times[0]], continues="first")
        out = self.compute()["output"]
        self.assertIn("quality_not_established", out["points"][0]["gaps"])
        self.assertIn("meter_clock_regressed", out["meter"]["gaps"])
        self.apply("source", registration=self.source("break", previous="last", break_reason="reset"))
        self.cli(*self.resume, error="essential_capture_unavailable")

    def test_shape_and_capacity_are_plan_constraints(self):
        self.configure(prompt_bytes=12)
        self.cli("plan", self.example / "preview.json", "--key", self.example / "key.json",
                 error="matching request shape")
        self.assertFalse(self.server.paths)

    def test_discovery_failure_stops_before_next_position(self):
        self.begin(3)
        self.server.model = "different"
        self.assertNotEqual(self.driver().returncode, 0)
        self.assertEqual(self.server.paths, ["/v1/models"])
        self.assertEqual(len(self.show()["inference_calls"]), 1)
        self.assertEqual(self.show()["inference_budget"]["consumed"], 0)
        point, = self.compute()["output"]["points"]
        self.assertEqual(point["reliability"], dict(planned=3, positions=3, offers=1, dispatched=0,
                         prevented=1, uncertain_dispatch=0, sealed_responses=0, quality_passes=0))
        self.assertEqual([r["dispatch"] for r in point["requests"]], ["prevented", "no_offer", "no_offer"])

    def test_refused_discovery_is_recoverable_without_activation(self):
        import test_recovery as recovery
        import test_replay as replay
        from test_adapters import frames
        self.binding["inference"]["timeout_ms"] = 1000
        self.begin(2)
        self.server.accept.clear()
        self.assertNotEqual(self.driver().returncode, 0)
        self.server.accept.set()
        self.assertEqual(self.server.paths, ["/v1/models"] * 2)
        self.stop()
        self.cmd = self.offline
        initial = self.show()
        call, = initial["inference_calls"]
        self.assertEqual(call["allocation"], "returned")
        self.assertIsNone(call["offer_sha"])
        self.assertEqual(initial["inference_budget"]["consumed"], 0)
        self.assertFalse(initial["unresolved_operations"])
        recovery.backup(self.cli, self.root / "unacknowledged")
        op = call["operation"]
        self.assertEqual([f["event"] for f in frames(self.home, op)], ["received", "refused"])
        self.assertEqual(self.cli("integrity", "--acknowledge-journals")["count"], 1)
        self.assertEqual(self.cli("integrity", "--journal-backup", self.root / "copy")["count"], 1)
        before = self.show()
        checkpoint, = before["supervisor_checkpoints"]
        self.assertEqual((checkpoint["operation"], checkpoint["seq"]), (op, 2))
        self.assertEqual(checkpoint["processed"]["prefix"], checkpoint["recoverable"]["prefix"])
        self.assertEqual(checkpoint["processed"]["prefix"]["head"], checkpoint["head"])
        log = self.home / "supervisor" / (op + ".log")
        raw = log.read_bytes()
        log.write_bytes(raw + b"extra")
        self.cli("recovery", "backup", self.root / "bad", "--rpo-seconds", "3600",
                 "--rto-seconds", "120", error="supervisor checkpoint mismatch")
        log.write_bytes(raw)
        backup = recovery.backup(self.cli, self.root / "set")
        replay.lose_database(self.home, "records", "supervisor")
        restored = self.cli(*recovery.review(self.cli, backup))
        self.assertFalse(restored["dispatch"])
        self.assertEqual(self.show(), before)
        self.assertFalse(self.server.requests)
        self.cli("integrity")

    def test_shared_direct_scheduling(self):
        self.binding["admission"] = dict(location="fixture", inference=dict(positions=2, sharing="fixture"))
        self.begin(2, concurrency=2, pattern="waves")
        def slow(n):
            until = time.monotonic() + 3
            while len(self.server.requests) < 2 and time.monotonic() < until:
                time.sleep(.01)
            time.sleep(.05)
            return events(self.server.model, f"unique-{n}")
        self.server.events = slow
        proc = self.driver()
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.window("meter", self.times())
        result = self.compute()["output"]
        self.assertEqual(result["points"][0]["observed_peak_concurrency"], 2)
        self.assertEqual(result["covered"], [self.point["configuration"]], result)
        self.assertTrue(all(r["released_by"] for r in self.show()["reservations"]))

    def test_hardware_collector_windows(self):
        self.begin()
        directory = self.root / "readings"
        registration = self.save(dict(schema="source/1", registration=self.source("mem", accuracy_ns="50000000")))
        proc = subprocess.run([sys.executable, "-I", "-B", ROOT / "tools/collect_memory.py",
                               self.e, registration, directory, "mem", "mem2", "--app", BIN, "--home", self.home,
                               "--period-ms", "2", "--window", "150"], capture_output=True, text=True,
                              timeout=30, env=self.env)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        for i, src in enumerate(self.action("measurements", "--detail")["sources"]):
            self.assertTrue(src["coverage"]["complete"])
            self.assertEqual(src["batches"], 2)
            samples = (directory / f"{i}.jsonl").read_text().splitlines()
            ticks = (directory / f"{i}.times").read_text().splitlines()
            self.assertEqual(len(samples), 150)
            for raw, row in zip(samples, ticks, strict=True):
                _, start, end, total, available = map(int, row.split())
                event = json.loads(raw)
                self.assertEqual(int(event["value"]), total-available)
                self.assertEqual(int(event["t_ns"]), (start+end)//2)
        self.sources = ["mem", "mem2"]
        summary = self.compute(max_error_ns="100000000")["output"]
        self.assertEqual(summary["meter"]["status"], "measured")
        self.assertFalse(summary["covered"])

    def test_windows_roll_during_one_active_request(self):
        self.binding["inference"]["timeout_ms"] = 15000
        self.begin()
        registration = self.save(dict(schema="source/1", registration=self.source("mem", accuracy_ns="50000000")))
        reader = subprocess.Popen([sys.executable, "-I", "-B", ROOT / "tools/collect_memory.py",
                                   self.e, registration, self.root / "readings", "mem", "mem2",
                                   "--app", BIN, "--home", self.home, "--period-ms", "10", "--window", "100"],
                                  env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.addCleanup(self.retire, reader)
        self.assertEqual(json.loads(reader.stdout.readline()), {"registered": "mem"})
        self.server.release.clear()
        client = self.background(*self.resume)
        self.assertTrue(self.server.post.wait(6))
        _, err = reader.communicate(timeout=12)
        self.assertEqual(reader.returncode, 0, err)
        self.assertIsNone(client.poll())
        self.server.release.set()
        _, err = client.communicate(timeout=15)
        self.assertEqual(client.returncode, 0, err)
        summary = self.action("measurements", "--detail")
        self.assertEqual(len(summary["sources"]), 2)
        self.assertTrue(all(s["coverage"]["complete"] for s in summary["sources"]))
        self.assertIsNone(summary["collection"]["blocked"])
        self.assertEqual(len(self.server.requests), 1)

    def test_recovery_restores_the_mixed_cut_and_its_source_objects(self):
        import test_recovery as recovery
        import test_replay as replay
        self.begin()
        self.cli(*self.resume)
        self.window("meter", self.times())
        before = self.compute()
        self.stop()
        self.cmd = self.offline
        folder = self.root / "package"
        sent = self.cli("portable", "export", self.run_id, folder, "--include-protected",
                        "--recipient", "7"*32, "--measurement", self.cut)
        self.cli("portable", "inspect", folder, "--expect", sent["manifest_sha"],
                 "--sender", sent["sender"], "--recipient", "7"*32)
        backup = recovery.backup(self.cli, self.root / "set")
        replay.lose_database(self.home, "measurements", "records", "published", "reports", "supervisor")
        restored = self.cli(*recovery.review(self.cli, backup))
        self.assertFalse(restored["dispatch"])
        self.assertEqual(before, self.action("measurement", self.cut, "--replay"))
        self.assertEqual(len(self.server.requests), 1)
        self.cli("integrity")
