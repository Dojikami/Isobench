"""Disposable instance selection on simulated guests, with real agent calls."""
import json
import socket
import test_delegation
from test_agent import QUERY
from test_adapters import frames
from test_runtime import Resident, AgentFixture


class Instances(Resident, AgentFixture):
    guest = test_delegation.Delegated.guest
    pin_observer = test_delegation.Delegated.pin_observer

    def setup_instances(self, mismatch=False, repetitions=2):
        self.guest()
        environment = "d"*64
        self.binding["workload"]["environment_sha"] = environment
        # The test bridge stands in for an operator adapter verifying an
        # owned instance. Only the adapter may supply its ready response.
        source = self.guest_path.read_text().replace(
            'schema:"workload.ready/1"',
            'schema:"workload.ready/2", environment_sha:"' + environment +
            '",run:process.argv[6],operation:process.argv[7],instance_sha:' +
            ('"wrong"' if mismatch else 'process.argv[8]'))
        self.guest_path.write_text(source)
        self.actions = ["TEST\n" + QUERY, "SUBMIT"]
        self.routes = self.root / "routes"
        for name in ("inference", "tool"):
            adapter = self.binding[name]
            adapter["args"][2:2] = ["-c", (
                "import sys,runpy; f=open(sys.argv[1],'a'); "
                "print(*sys.argv[-3:],file=f); f.close(); "
                "sys.argv=sys.argv[2:-3]; runpy.run_path(sys.argv[0],run_name='__main__')"
            ), str(self.routes)]
        self.start(repetitions)

    def bind(self, run, key):
        self.binding["instance"] = dict(run=run, instance_sha=key)
        self.profile.write_text(json.dumps(self.binding))

    def discovery_fault(self, error, phase, gets):
        # Windows can take about two seconds to return ECONNREFUSED.
        limit = 900 if gets else 5000
        self.binding["inference"]["timeout_ms"] = limit
        self.setup_instances(repetitions=1)
        self.bind(self.run_id, "1"*64)
        self.cli(*self.run_agent)
        self.cli(*self.resume)
        state = self.show()
        self.assertEqual(self.server.paths, ["/v1/models"] * gets)
        self.assertFalse(self.server.requests)
        call, = state["inference_calls"]
        self.assertEqual(call["allocation"], "returned")
        self.assertEqual(state["inference_budget"]["committed"], 0)
        self.assertEqual(state["inference_budget"]["consumed"], 0)
        self.assertEqual(state["tool_budget"]["consumed"], 1)
        root = self.journal / call["operation"]
        self.assertEqual({f.name for f in root.iterdir()}, {"assign", "trace"})
        events = json.loads((root/"trace").read_bytes())["events"]
        faults = [e for e in events if e["phase"] == "discovery_error"]
        self.assertEqual([e["status"] for e in faults],
                         [dict(phase=phase, error=error, attempt=i+1) for i in range(max(gets, 1))])
        self.assertEqual(events[0]["status"], limit)
        self.assertLess(events[-1]["elapsed_us"], (limit+500)*1000)
        parent = state["operations"][0]["id"]
        journal = list(frames(self.home, parent))
        self.assertEqual(sum(f["event"] == "call_intent" for f in journal), 1)
        self.check_prevented_offer(state, journal)
        self.cli("integrity")

    def check_prevented_offer(self, state, journal):
        call = state["agent_calls"][-1]
        request = state["inference_calls"][-1]
        self.assertEqual(request["operation"], call["operation"])
        self.assertEqual((request["outcome"], request["allocation"], request["slot"]),
                         ("prevented", "returned", "released"))
        for field in ("activated_revision", "offer_sha", "observed_revision", "result_sha"):
            self.assertIsNone(call[field])
        # No acceptance challenge reached the supervisor. Authenticate the
        # assignment against the reservation, before an intent digest exists.
        self.assertEqual([f["event"] for f in journal[-2:]], ["reserved", "finished"])
        offer = journal[-2]["data"]["offer"]
        self.assertEqual(offer["operation"], call["operation"])
        self.assertEqual(offer["parameters_sha"], call["parameters_sha"])
        folder = self.journal / call["operation"]
        self.assertEqual(json.loads((folder / "assign").read_bytes()), offer)
        self.assertFalse((folder / "dispatch_intent").exists())
        self.assertEqual(journal[-1]["data"]["diagnostic"]["phase"], "discovery")
        self.assertEqual(journal[-1]["data"]["failure"], "unconfirmed")

    def test_actual_discovery_timeout(self):
        self.server.accept.clear()
        self.discovery_fault("TimeoutError", "headers", 2)

    def test_second_discovery_timeout_preserves_prior_effects(self):
        self.binding["inference"]["timeout_ms"] = 1600
        self.setup_instances(repetitions=1)
        self.bind(self.run_id, "1"*64)
        respond = self.server.result

        def stall_next_discovery(number):
            self.server.accept.clear()
            return respond(number)

        self.server.result = stall_next_discovery
        cmd = [*self.run_agent, "--command-id", "b"*32]
        receipt = self.cli(*cmd)
        self.cli(*self.resume)
        before = self.show()
        self.assertEqual(before["runs"][0]["outcome"], "inconclusive")
        self.assertEqual(before["inference_budget"]["consumed"], 1)
        self.assertEqual(before["tool_budget"]["consumed"], 2)
        self.assertEqual(before["inference_budget"]["committed"], 0)
        self.assertEqual(before["tool_budget"]["committed"], 0)
        self.assertEqual(before["publications"], [])
        journal = list(frames(self.home, before["operations"][0]["id"]))
        self.check_prevented_offer(before, journal)
        self.assertEqual([f["data"]["operation"] for f in journal if f["event"] == "call_intent"],
                         [c["operation"] for c in before["agent_calls"][:-1]])
        self.stop()
        self.serve()
        self.assertEqual(self.cli(*cmd), receipt)
        self.assertEqual(self.show(), before)
        self.assertEqual(self.server.paths, ["/v1/models", "/v1/chat/completions",
                                             "/v1/models", "/v1/models"])
        self.assertEqual(len(self.server.requests), 1)

    def test_stalled_discovery_recovered_once_before_activation(self):
        self.binding["inference"]["timeout_ms"] = 1600
        self.setup_instances(repetitions=1)
        self.bind(self.run_id, "1"*64)
        self.server.accept.clear()
        client = self.background(*self.run_agent)
        self.assertTrue(self.server.discovered.wait(8))
        self.server.discovered.clear()
        self.assertTrue(self.server.discovered.wait(4))
        self.server.accept.set()
        self.assertEqual(client.wait(15), 0)
        state = self.show()
        self.assertEqual(len(self.server.requests), 2)
        self.assertEqual(self.server.paths.count("/v1/models"), 3)
        self.assertEqual(state["inference_budget"]["consumed"], 2)
        call = state["inference_calls"][0]
        trace = json.loads((self.journal / call["operation"] / "trace").read_bytes())
        phases = [e["phase"] for e in trace["events"]]
        for phase in ("discovery_retry", "activated", "post_start"):
            self.assertEqual(phases.count(phase), 1)
        self.assertLess(phases.index("discovery_retry"), phases.index("activated"))

    def test_permitted_cancellation_does_not_settle_child(self):
        self.setup_instances(repetitions=1)
        self.bind(self.run_id, "1"*64)
        self.server.release.clear()
        client = self.background(*self.run_agent)
        self.assertTrue(self.server.post.wait(10))
        self.cli("experiment", "cancel", self.e)
        self.server.release.set()
        self.assertEqual(client.wait(10), 0)
        before = self.show()
        op = before["operations"][0]
        self.cli("authorize-retirement", self.run_id, "--instance-sha", "1"*64,
                 "--reject", "cancelled")
        fact = dict(schema="execution.ceased/1", operation=op["id"], assignment=op["assignment"],
                    request_sha=op["request_sha"], ownership=1, run=self.run_id, terminal="cancelled",
                    source_sha="6"*64, instance_sha="1"*64)
        self.report.write_text(json.dumps(fact))
        self.cli("experiment", "reconcile", self.e, op["id"])
        state = self.show()
        self.assertEqual(state["inference_budget"]["committed"], 1)
        self.assertEqual(state["inference_calls"][0]["slot"], "held")
        self.assertEqual([r["kind"] for r in state["reservations"] if not r["released_by"]], ["inference"])
        for key in ("balances", "charges", "inference_calls"):
            self.assertEqual(before[key], state[key])
        self.cli("integrity")

    def test_publication_is_required_at_authorization_and_release(self):
        self.setup_instances(repetitions=1)
        self.bind(self.run_id, "1"*64)
        self.cli(*self.run_agent)
        out = self.root / "copy"
        permit = ["authorize-retirement", self.run_id, "--instance-sha", "1"*64]
        self.assertEqual(self.show()["publications"][0]["state"], "pending")
        self.cli(*permit, "--reject", "execution_failed", error="rejected handoff")
        self.cli(*permit, "--export", out, error="verified publication required")
        self.cli(*self.resume)
        before = self.show()
        self.cli("export", self.run_id, out, "--include-protected")
        self.cli(*permit, "--export", out)
        op = before["operations"][0]
        self.report.write_text(json.dumps(dict(schema="execution.ceased/1", operation=op["id"],
            assignment=op["assignment"], request_sha=op["request_sha"], ownership=1,
            run=self.run_id, terminal="completed", source_sha="6"*64, instance_sha="1"*64)))
        args = ["experiment", "reconcile", self.e, op["id"]]
        manifest, = (self.home / "published" / self.run_id / "manifests").iterdir()
        missing = self.root / "missing"
        manifest.rename(missing)
        try:
            self.cli(*args, error="Error")
            self.assertEqual(self.show()["reservations"], before["reservations"])
        finally:
            missing.rename(manifest)
        self.cli(*args)
        self.assertTrue(all(r["released_by"] for r in self.show()["reservations"]))
        self.cli("integrity")

    def test_retirement_binds_published_prefix_across_assessment(self):
        self.setup_instances(repetitions=1)
        self.bind(self.run_id, "1"*64)
        self.cli(*self.run_agent)
        self.cli(*self.resume, "--steps", "1")
        op = self.show()["operations"][0]
        held = self.show()["reservations"]
        self.assertEqual(sorted(r["kind"] for r in held if not r["released_by"]), ["guest", "method"])

        def export(stage, length):
            view = self.cli("show", self.run_id)
            self.assertEqual(view["stage"], stage)
            folder = self.root / stage
            self.cli("export", self.run_id, folder, "--include-protected")
            record = json.loads((folder / "record.json").read_bytes())
            self.assertEqual(len(record["log"]), length)
            return record, view["record_sha"]

        sealed, sha = export("sealed", 2)
        path = self.root / "sealed" / "record.json"
        raw = path.read_bytes()
        permit = ["authorize-retirement", self.run_id, "--instance-sha", "1"*64, "--export", path.parent]
        bad = json.loads(raw)
        bad["log"][0]["operation"] = "0"*32
        path.chmod(0o600)
        path.write_bytes(json.dumps(bad).encode())
        path.chmod(0o400)
        self.cli(*permit, error="unverified export")
        self.assertEqual(self.show()["reservations"], held)
        path.chmod(0o600)
        path.write_bytes(raw)
        path.chmod(0o400)
        decision = self.cli(*permit)
        self.assertEqual(decision["record_sha"], sha)
        self.cli(*self.resume, "--steps", "2")
        agreed, new_sha = export("agreed", 6)
        self.assertNotEqual(new_sha, sha)
        self.assertEqual(dict(agreed, log=agreed["log"][:2]), sealed)
        self.stop()
        self.serve()
        self.assertEqual(self.show()["reservations"][:len(held)], held)
        self.report.write_text(json.dumps(dict(schema="execution.ceased/1", operation=op["id"],
            assignment=op["assignment"], request_sha=op["request_sha"], ownership=1,
            run=self.run_id, terminal="completed", source_sha="6"*64, instance_sha="1"*64)))
        self.cli("experiment", "reconcile", self.e, op["id"])
        after = self.show()
        self.assertTrue(all(r["released_by"] for r in after["reservations"]))
        self.assertEqual(self.cli("show", self.run_id)["record_sha"], new_sha)
        self.cli("integrity")

    def test_actual_discovery_connection_refused(self):
        with socket.socket() as reserved:
            reserved.bind(("127.0.0.1", 0))
            self.binding["inference"]["args"][4] = str(reserved.getsockname()[1])
            self.discovery_fault("ConnectionRefusedError", "connect", 0)

    def test_unauthorized_disappearance_cannot_be_relabelled(self):
        self.setup_instances(repetitions=1)
        self.bind(self.run_id, "1"*64)
        self.cli(*self.run_agent)
        self.cli(*self.resume)
        before = self.show()
        op = before["operations"][0]
        out = self.root / "copy"
        self.cli("export", self.run_id, out, "--include-protected")
        fact = dict(schema="execution.ceased/1", operation=op["id"], assignment=op["assignment"],
                    request_sha=op["request_sha"], ownership=1, run=self.run_id, terminal="completed",
                    source_sha="6"*64, instance_sha="1"*64)
        self.report.write_text(json.dumps(fact))
        args = ["experiment", "reconcile", self.e, op["id"]]
        command = args + ["--command-id", "9"*32]
        result = self.cli(*command)
        self.assertEqual(result, self.cli(*command))
        self.assertEqual(result["references"]["reason"], "cessation_without_authorization")
        self.cli(*args, error="execution_evidence_conflict")
        self.cli("authorize-retirement", self.run_id, "--instance-sha", "1"*64, "--export", out,
                 error="cessation_without_authorization")
        self.stop()
        self.serve()
        after = self.show()
        self.assertEqual(after["disposable_sources"][0]["disposition"], "cessation_without_authorization")
        publication, = after["publications"]
        self.assertEqual(publication["retirement"], "cessation_without_authorization")
        self.assertEqual(dict(publication, retirement="retain_source"), before["publications"][0])
        self.assertEqual(after["operations"][0]["reconciliation"], "unresolved")
        self.assertEqual(sorted(r["kind"] for r in after["reservations"] if not r["released_by"]),
                         ["guest", "method"])
        fact, = after["execution_evidence"]
        self.assertEqual(fact["slot_available"], 0)
        for field in ("charges","reservations","balances","operations","assignments","agent_calls",
                      "inference_calls", "tool_budget", "inference_budget"):
            self.assertEqual(before[field], after[field])
        self.cli("experiment", "retry", self.e, self.run_id, error="retry_unavailable")
        self.cli("integrity")

    def test_discovery_failure_retirement_and_measured_retry(self):
        from test_measurement import work

        self.binding["preservation"] = dict(boundary="tool_then_submission", selection="all")
        self.setup_instances(repetitions=1)
        self.bind(self.run_id, "1"*64)
        model = self.server.model
        self.server.model = "unavailable"
        self.cli(*self.run_agent)
        self.cli(*self.resume)
        self.assertEqual(self.server.paths, ["/v1/models"])
        before = self.show()
        self.assertEqual(before["runs"][0]["outcome"], "inconclusive")
        self.assertEqual(before["capture_gaps"][0]["boundary"], "submission")
        self.assertEqual(before["tool_budget"]["consumed"], 1)
        self.assertEqual(before["inference_calls"][0]["allocation"], "returned")
        self.assertEqual(before["publications"], [])
        self.cli("export", self.run_id, self.root / "partial", "--include-protected",
                 error="submission not published")
        permit = self.cli("authorize-retirement", self.run_id, "--instance-sha", "1"*64,
                          "--reject", "execution_failed")
        self.assertIsNone(permit["receipt"])
        parent = before["operations"][0]
        reconcile = ["experiment", "reconcile", self.e, parent["id"]]
        retry = ["experiment", "retry", self.e, self.run_id]
        self.report.write_text(json.dumps({"schema": "execution.unknown/1"}))
        self.stop()
        self.serve()
        self.cli(*reconcile, error="execution_evidence_unavailable")
        self.cli(*retry, error="retry_unavailable")
        self.assertEqual(self.show()["reservations"], before["reservations"])
        fact = dict(schema="execution.ceased/1", operation=parent["id"], assignment=parent["assignment"],
                    request_sha=parent["request_sha"], ownership=1, run=self.run_id, terminal="failed",
                    source_sha="7"*64, instance_sha="1"*64)
        self.report.write_text(json.dumps(fact))
        self.cli(*reconcile)
        closed = self.show()
        self.assertTrue(all(r["released_by"] for r in closed["reservations"]))
        for field in ("runs", "attempts", "capture_gaps", "charges", "balances"):
            self.assertEqual(closed[field], before[field])

        def measure(schema, **fields):
            path = self.root / "measure.json"
            path.write_text(json.dumps(dict(schema=schema+"/1", **fields)))
            return self.cli("experiment", "measure", self.e, path)["references"]

        def replay(key):
            result = self.cli("experiment", "measurement", self.e, key, "--replay")
            group, = result["output"]["groups"]
            return group

        measure("metric", metric=work(criteria=["repair.1"]))
        first = measure("compute", name="credit", revision=1)["measurement"]
        original = replay(first)
        self.assertEqual(original["tasks"], {"latest": "inconclusive"})
        self.server.model = model
        run = self.cli(*retry)["references"]["run"]
        self.bind(run, "1"*64)
        self.cli(*self.run_agent, error="environment_instance_used")
        self.bind(run, "2"*64)
        self.cli(*self.run_agent)
        self.cli(*self.resume)
        latest = replay(measure("compute", name="credit", revision=1)["measurement"])
        self.assertEqual((latest["count"], latest["status"], latest["rate"]), ("1", "diagnostic", None))
        self.assertEqual(replay(first), original)
        self.assertEqual(self.show()["capture_gaps"], before["capture_gaps"])
        self.assertEqual(len(self.server.requests), 2)
        self.cli("integrity")

    def test_successive_environments_and_retry(self):
        self.setup_instances()
        original = self.show()
        first, second = [r["run"] for r in original["runs"]]
        self.cli(*self.run_agent, error="environment_instance_required")
        self.bind(second, "1"*64)
        self.cli(*self.run_agent, error="environment_instance_mismatch")
        self.bind(first, "../invalid")
        self.cli(*self.run_agent, error="environment_instance_mismatch")
        self.assertEqual(self.show()["operations"], [])
        self.binding["workload"]["environment_sha"] = "e"*64
        self.bind(first, "1"*64)
        self.cli(*self.run_agent, error="installation_changed")
        self.binding["workload"]["environment_sha"] = "d"*64
        runs = [first, second]
        for n in range(1, 4):
            if n == 3:
                retry = self.cli("experiment", "retry", self.e, first)["references"]
                self.assertEqual(retry["predecessor"], first)
                runs.append(retry["run"])
            run = runs[n-1]
            if n > 1:
                self.cli(*self.run_agent, error="environment_instance_mismatch")
                self.bind(run, "1"*64)
                self.cli(*self.run_agent, error="environment_instance_used")
            instance = str(n)*64
            self.bind(run, instance)
            self.cli(*self.run_agent)
            self.cli(*self.resume)
            current = self.show()
            self.assertEqual(current["preview_sha"], original["preview_sha"])
            op, = [p for p in current["operations"] if p["run"] == run and p["action"] == "execute"]
            self.assertEqual(op["reconciliation"], "unresolved")
            admission, = [v for v in current["admissions"] if v["operation"] == op["id"]]
            self.assertEqual(admission["instance_sha"], instance)
            self.assertEqual(self.routes.read_text().splitlines()[-1].split(), [run, op["id"], instance])
            self.cli("experiment","retry",self.e,run,error="retry_unavailable")
            rec = self.cli("show",run)
            self.assertEqual(rec["stage"],"agreed")
            out = self.root / instance
            retire = ["authorize-retirement", run, "--instance-sha", instance, "--export", out]
            self.assertEqual(current["disposable_sources"][n-1]["disposition"], "retain_source")
            self.cli(*retire, error="unverified export")
            self.cli(*retire[:4], "--reject", "execution_failed", error="rejected handoff")
            self.cli("export", run, out, "--include-protected")
            self.cli("authorize-retirement", run, "--instance-sha", "b"*64, "--export", out,
                     error="environment_instance_mismatch")
            self.cli("--on-behalf-of", "coder", *retire, error="denied")
            if n > 1:
                self.cli(*retire[:-1], self.root / ("1"*64), error="unverified export")
            obj, = (out / "objects").iterdir()
            original_bytes = obj.read_bytes()
            obj.chmod(0o600)
            obj.write_bytes(b"x")
            obj.chmod(0o400)
            self.cli(*retire, error="unverified export")
            obj.chmod(0o600)
            obj.write_bytes(original_bytes)
            obj.chmod(0o400)
            permit = self.cli(*retire)
            self.assertEqual(permit["decision"], "verified_export")
            self.assertEqual(permit["operation"], op["id"])
            self.assertEqual(self.cli(*retire), permit)
            self.assertEqual(self.show()["reservations"], current["reservations"])
            self.assertEqual(self.show()["disposable_sources"][n-1]["disposition"], "verified_export")
            self.assertEqual(json.loads((out/"record.json").read_bytes())["log"][0]["instance_sha"], instance)
            args = ["experiment","reconcile",self.e,op["id"]]
            fact = dict(schema="execution.ceased/1", operation=op["id"], assignment=op["assignment"],
                        request_sha=op["request_sha"], ownership=1, run=run, terminal="completed",
                        source_sha=str(n+4)*64)
            for bad in (fact, dict(fact, instance_sha="a"*64)):
                self.report.write_text(json.dumps(bad))
                self.cli(*args, error="invalid execution evidence")
            self.report.write_text(json.dumps(dict(fact, instance_sha=instance)))
            command = args + ["--command-id", str(n)*32]
            self.assertEqual(self.cli(*command), self.cli(*command))
            self.cli(*args, error="reconciliation_unavailable")
            self.assertEqual(rec, self.cli("show",run))
            self.stop()
            self.serve()
        final = self.show()
        self.assertEqual(len(self.server.requests),6)
        self.assertEqual(len(final["execution_evidence"]),3)
        self.assertTrue(all(r["released_by"] for r in final["reservations"]))
        self.cli("integrity")

    def test_wrong_environment_fails_before_activation(self):
        self.setup_instances(mismatch=True)
        self.bind(self.run_id, "1"*64)
        self.cli(*self.run_agent)
        self.assertFalse(self.server.requests)
        self.assertFalse(self.routes.exists())
        reject = ["authorize-retirement", self.run_id, "--instance-sha", "1"*64, "--reject"]
        self.cli(*reject, "restricted", error="incorrect rejection")
        decision = self.cli(*reject, "execution_failed")
        self.assertEqual(decision["decision"], "rejected_disposal")
        self.assertIsNone(decision["receipt"])
        self.assertEqual(self.cli(*reject, "execution_failed"), decision)
        self.assertEqual(self.show()["runs"][0]["state"], "failed")
        self.assertEqual(self.show()["inference_budget"]["committed"], 0)
        self.assertEqual({r["kind"] for r in self.show()["reservations"] if not r["released_by"]},
                         {"method", "guest"})
        self.cli("integrity")
