"""Exercise paired feasibility using a local endpoint sensitive to the token limit."""
import json

from test_inference import ServiceFixture
from test_optimization import REV, policy


class PairedFeasibility(ServiceFixture):
    def setUp(self):
        super().setUp()
        definitions = json.loads((self.example / "definitions.json").read_bytes())
        held = next(d for d in definitions if d["body"]["kind"] == "workload")
        held["id"] = "validation@1"
        held["body"]["tasks"][0]["input"] = "Respond with BLUE."
        self.file = self.root / "request.json"
        self.file.write_text(json.dumps(held))
        self.cli("catalog", "register", self.file)
        template = self.server.result

        def respond(n):
            limit = json.loads(self.server.requests[n - 1])["max_tokens"]
            answer = "BLUE" if limit >= 64 else "RED"
            choice = dict(message=dict(role="assistant", content=answer), finish_reason="stop")
            return dict(template, id=f"reply-{n}", choices=[choice])

        self.server.result = respond

    def apply(self, op, error=None, **fields):
        if op != "open":
            fields["search"] = self.opened["search"]
        self.file.write_text(json.dumps(dict(schema=f"search.{op}/1", **fields)))
        result = self.cli("experiment", "optimize", self.file, error=error)
        if result:
            return result["references"]

    def compare(self, minimum, tolerance=0):
        space = {k: dict(limit=dict(value=n, unit="tokens")) for k, n in
                 (("cheap", 32), ("quality", 64))}
        self.opened = self.apply("open", policy=policy(
            method=self.method, resources=dict(admissions=9, requests=3), space=space, baseline="cheap", independent=False,
            objectives=[dict(metric="passes", direction="max", tolerance=0, minimum=minimum),
                        dict(metric="token_limit", direction="min", tolerance=tolerance)]))
        offer = self.apply("offer", strategy=dict(name="sweep", revision=REV, settings={}))
        proposal = self.apply("propose", offer=offer["event"], candidate="quality",
                              reason="Test a higher limit")

        def score(phase, selection, source):
            trial = self.apply("trial", phase=phase, selection=selection, source="synthetic",
                               input=dict(schema="resolve/1", source=source, profile="single@1"),
                               key="BLUE")
            for arm in (trial, trial["reference"]):
                if arm:
                    self.cli("experiment", "resume", arm["experiment"])
            return self.apply("score", trial=trial["trial"])

        score("explore", proposal["proposal"], "text@1")
        frozen = self.apply("freeze", candidate="quality", expected=self.opened["baseline"],
                            reason="Compare quality under both limits")
        scored = score("validate", frozen["comparison"], "validation@1")
        self.assertEqual([json.loads(r)["max_tokens"] for r in self.server.requests], [64, 64, 32])
        metrics = [s["metrics"] for s in scored["scores"]]
        self.assertEqual([(m["passes"], m["token_limit"]) for m in metrics], [(1, 64), (0, 32)])
        self.decision = dict(comparison=frozen["comparison"], expected=self.opened["baseline"],
                             validation=scored["trial"], rule=self.opened["rule"],
                             reason="Apply the frozen quality floor and cost tolerance")
        return scored["accepted"]

    def test_restoring_feasibility_permits_higher_cost(self):
        self.assertTrue(self.compare(minimum=1))
        result = self.apply("decide", promote=True, **self.decision)
        self.assertTrue(result["promoted"])
        view = self.cli("experiment", "search", self.opened["search"])
        self.assertEqual(view["candidate"], "quality")
        self.assertEqual(view["baseline"], result["baseline"])

    def test_feasible_reference_protects_cost_beyond_tolerance(self):
        self.assertFalse(self.compare(minimum=0, tolerance=31))
        self.apply("decide", promote=True, error="acceptance_failed", **self.decision)
        retained = self.apply("decide", promote=False, **self.decision)
        self.assertEqual(retained["baseline"], self.opened["baseline"])

    def test_cost_at_tolerance_boundary_permits_quality_gain(self):
        self.assertTrue(self.compare(minimum=0, tolerance=32))
        self.assertTrue(self.apply("decide", promote=True, **self.decision)["promoted"])
