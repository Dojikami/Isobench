"""Scope, attribution and replaceability checks on the real supervisor."""
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

import test_delegation
from test_agent import AgentFixture
from test_inference import ADAPTER
from test_measurement import fmt, metric, proof
from test_methods import frozen
from test_runtime import Resident


class Services(Resident, AgentFixture):
    pin_observer = test_delegation.Delegated.pin_observer
    guest = test_delegation.Delegated.guest

    def test_install_alternate_services_and_repeat_offers(self):
        pins = frozen()
        fixture = Path(__file__).with_name("service_fixture.py")
        for name, backend in (("inference","provider"), ("tool","lookup")):
            service = self.binding[name]
            service.update(args=["-I","-B",str(fixture),str(ADAPTER),service["destination"],
                                 str(self.journal),backend],
                           dependencies=list(map(str, (fixture, ADAPTER, ADAPTER.with_name("tool.py")))))
        self.start()
        cmd = [*self.run_agent, "--command-id", "4"*32]
        self.assertEqual(self.cli(*cmd), self.cli(*cmd))
        self.cli(*self.resume)
        view = self.show()
        self.assertEqual(view["inference_budget"]["consumed"], 2)
        self.assertEqual(view["tool_budget"]["consumed"], 2)
        self.assertEqual(self.cli("show", self.run_id)["stage"], "agreed")
        self.assertFalse(self.server.paths)
        effects = self.root / "effects"
        original = effects.read_bytes()
        self.assertEqual([row.split()[1] for row in original.decode().splitlines()],
                         [call["operation"] for call in view["agent_calls"]])
        for call in view["agent_calls"][:2]:
            config = self.binding[call["action"]]
            journal = self.journal / call["operation"]
            raw = (journal / "assign").read_bytes()
            for message in [raw, raw.replace(call["parameters_sha"].encode(), b"1"*64)]:
                replay = subprocess.run([sys.executable, *config["args"]], input=message+b"\n",
                                        capture_output=True, timeout=5)
                self.assertNotEqual(replay.returncode, 0)
                self.assertFalse(replay.stdout)
            self.assertEqual((journal / "assign").read_bytes(), raw)
        self.assertEqual(effects.read_bytes(), original)
        self.assertEqual(frozen(), pins)
        self.cli("integrity")

    def test_alternate_route_cannot_claim_executor_mediation(self):
        self.profile.write_text(json.dumps(self.binding))
        description = self.cli("describe")
        required = [cap for cap in description["capabilities"] if cap["name"] == "mediation"]
        self.assertEqual({c["operation"] for c in required}, {"generate", "invoke"})
        workload = json.loads((self.example / "definitions.json").read_bytes())[2]
        workload["body"]["requires"] = dict(capabilities=required)
        workload["id"] = "protected@1"
        d = self.root / "definition"
        d.write_text(json.dumps(workload))
        self.cli("catalog", "register", d)
        plan = self.root / "plan"
        plan.write_text(json.dumps(dict(json.loads((self.example / "preview.json").read_bytes()),
                                        source=workload["id"])))
        args = [plan, "--key", self.example / "key.json"]
        p = subprocess.run([*self.cmd, "plan", *args], capture_output=True, text=True, timeout=10)
        self.assertNotEqual(p.returncode, 0)
        scope = re.search(r"configuration ([0-9a-f]{64})", p.stderr)[1]
        evidence = self.root / "evidence"
        evidence.write_bytes(b"synthetic executor-only scope")
        reviews = [dict(file=evidence.name, review=dict(schema="qualification/1",
                   configuration=scope, target=description["target"], capability=cap, issuer="fixture",
                   limitations="fixture only", evidence_sha=hashlib.sha256(evidence.read_bytes()).hexdigest()))
                   for cap in required]
        self.binding["reviews"] = reviews
        self.profile.write_text(json.dumps(self.binding))
        self.assertEqual(len(self.cli("plan", *args)["reviews"]), 2)
        self.guest()
        # This custom launcher has ambient network access outside the import-free guest.
        self.binding["reviews"] = []
        self.profile.write_text(json.dumps(self.binding))
        external = self.cli("describe")
        self.assertFalse(any(c["name"] == "mediation" for c in external["capabilities"]))
        for cmd in [["plan"], ["experiment", "start"]]:
            self.cli(*cmd, *args, error="capability_unverified")
        for link in reviews:
            link["review"]["target"] = external["target"]
        self.binding["reviews"] = reviews
        self.profile.write_text(json.dumps(self.binding))
        self.cli("plan", *args, error="out-of-scope")
        self.assertFalse(self.server.paths)
        self.assertFalse(self.journal.exists())

    def test_sealed_action_readings_and_request_binding(self):
        self.start()
        self.cli(*self.run_agent)
        self.cli(*self.resume)
        before = self.show()
        calls = before["agent_calls"]
        self.assertEqual(len(calls), 6)
        doc = self.root / "change"
        def apply(schema, error=None, **args):
            doc.write_text(json.dumps(dict(schema=schema+"/1", **args)))
            result = self.cli("experiment", "measure", self.e, doc, error=error)
            return result and result["references"]

        apply("collection", maximum=65536, reserve=4096)
        us = fmt("us", 0)
        tokens = fmt("tokens", 0)
        for action, field, form in [("tool","service_us",us), ("inference","service_us",us),
                                    ("inference","completion_tokens",tokens)]:
            name = action + field
            src = dict(id=name, action=action, collector="local", clock="sequence", accuracy_ns="0",
                       priority="essential", capture=field, kinds={field:form}, run=self.run_id,
                       qualification=proof())
            if form == tokens:
                apply("source", registration=dict(src, action="tool"), error="invalid capture declaration")
            apply("source", registration=src)
            result = apply("capture", source=name)
            self.assertTrue(result["complete"])
            self.assertEqual([r["seq"] for r in result["records"]], ["1","2","3"])
            raw = (self.home / "measurements" / result["batch_sha"]).read_bytes()
            events = list(map(json.loads, raw.splitlines()))
            self.assertEqual([(ev["operation"], ev["request"], ev["capture_seq"]) for ev in events],
                             [(c["operation"], c["parameters_sha"], str(c["seq"])) for c in calls
                              if c["action"] == action])
            self.assertTrue(all(r["status"]=="duplicate" for r in apply("capture", source=name)["records"]))

        def compute(field, sources, output):
            apply("metric", metric=metric(name=field, event=field, sources=sources, group="action", output=output))
            key = apply("compute", name=field, revision=1)["measurement"]
            args = ["experiment", "measurement", self.e, key, "--replay"]
            result = self.cli(*args)["output"]
            self.stop()
            self.serve()
            self.assertEqual(self.cli(*args)["output"], result)
            return {g["group"]:int(g["value"]) for g in result["groups"]}

        times = compute("service_us", ["toolservice_us", "inferenceservice_us"], us)
        self.assertEqual(times, {a:sum(c["elapsed_us"] for c in calls if c["action"]==a)
                                 for a in ["inference","tool"]})
        self.assertEqual(compute("completion_tokens", ["inferencecompletion_tokens"], tokens),
                         {"inference":before["inference_budget"]["reported_completion_tokens"]})
        apply("source", registration=dict(id="meter", action="tool", collector="local", clock="clock",
              accuracy_ns="100", priority="optional", kinds={"elapsed":us}, run=self.run_id))
        for op, request, error in [(1,1,True), (0,1,True), (0,0,False)]:
            doc.write_text(json.dumps(dict(schema="observation/1", event="elapsed", source="meter",
                run=self.run_id, seq="1", clock="clock", t_ns="42", unit="us", value="11",
                operation=calls[op]["operation"], request=calls[request]["parameters_sha"])))
            self.cli("experiment","ingest",self.e,"meter",doc,error="operation binding mismatch" if error else None)
        after = self.show()
        for key in ("charges","balances","agent_calls","operations"):
            self.assertEqual(before[key], after[key])
        self.cli("integrity")
