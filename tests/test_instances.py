"""Disposable instance selection on simulated guests, with real agent calls."""
import json
import test_delegation
from test_agent import QUERY
from test_runtime import Resident, AgentFixture


class Instances(Resident, AgentFixture):
    guest = test_delegation.Delegated.guest
    pin_observer = test_delegation.Delegated.pin_observer

    def setup_instances(self, mismatch=False):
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
        self.start(2)

    def bind(self, run, key):
        self.binding["instance"] = dict(run=run, instance_sha=key)
        self.profile.write_text(json.dumps(self.binding))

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
            self.cli(*args)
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
