"""Synthetic scope reviews and bounded services. No deployment qualification."""
import copy
import hashlib
import json
import re
import subprocess
import time

from test_agent import AgentFixture
from test_inference import ServiceFixture
from test_runtime import Resident


def limit(total, activity=None, assignment=None):
    return dict(total=total, activity=activity or total, assignment=assignment or activity or total)


def priced(**limits):
    return dict(location="fixture", limits=dict(tokens=limit(8192), service_ms=limit(60000),
                usd_micros=limit(40000)) | limits,
                prices=dict(revision="fixed.1", max_prompt_tokens=100,
                            input_per_thousand=1050, output_per_thousand=2100,
                            request_fee=5, tool_fee=2))


def balance(view, unit, level="experiment"):
    row, = [b for b in view["balances"] if b["level"] == level and b["unit"] == unit]
    return row


class Reviewed:
    def plan_error(self, repetitions=1, **changes):
        self.profile.write_text(json.dumps(self.binding))
        spec = json.loads((self.example / "preview.json").read_bytes())
        source = self.root / "request.json"
        source.write_text(json.dumps(dict(spec, repetitions=repetitions, **changes)))
        result = subprocess.run([*self.cmd, "plan", source, "--key", self.example / "key.json"],
                                env=self.env, text=True, capture_output=True, timeout=20)
        self.assertNotEqual(result.returncode, 0)
        return result.stderr

    def review(self, repetitions, **changes):
        self.binding.pop("reviews", None)
        failure = self.plan_error(repetitions, **changes)
        self.assertIn("capability_unverified", failure)
        scope = re.search(r"configuration ([0-9a-f]{64})", failure)[1]
        description = self.cli("describe")
        evidence = self.root / "review"
        evidence.write_bytes(b"Only for testing the admission contract.")
        records = []
        for cap in description["capabilities"]:
            if "control" not in cap:
                continue
            for omitted in ("enforced_by", "observed_by"):
                partial = copy.deepcopy(cap)
                del partial["control"][omitted]
                review = dict(schema="qualification/2", target=description["target"],
                              issuer="fixture", configuration=scope, capability=partial,
                              limitations="Synthetic coverage only",
                              evidence_sha=hashlib.sha256(evidence.read_bytes()).hexdigest())
                records.append(dict(file=evidence.name, review=review))
        self.binding["reviews"] = records
        self.profile.write_text(json.dumps(self.binding))

    def start(self, repetitions=1):
        self.review(repetitions)
        super().start(repetitions)

    def check_balances(self, view):
        all_charges = view["charges"]
        self.assertEqual(len(all_charges), len({(c["operation"], c["unit"], c["part"]) for c in all_charges}))
        for b in view["balances"]:
            self.assertEqual(b["original"], b["allocated"] + b["returned"])
            self.assertEqual(b["allocated"], sum(b[k] for k in ("available", "consumed", "committed")))
            self.assertGreaterEqual(b["available"], 0)
            if b["level"] == "experiment":
                self.assertEqual(b["consumed"], sum(c["verified"] for c in all_charges if c["unit"] == b["unit"]))
            if b["settled"]:
                self.assertEqual((b["available"], b["committed"]), (0, 0))


class Contracts(Reviewed, ServiceFixture):
    def test_exact_control_and_independent_observation(self):
        self.binding["admission"] = priced()
        self.review(1)
        records = self.binding["reviews"]
        for absent in (0, 1):
            self.binding["reviews"] = records[:absent] + records[absent+1:]
            self.assertIn("capability_unverified", self.plan_error())
        for field, bad in (("location", "other"), ("unit", "calls"), ("maximum", 129),
                           ("target", "other"), ("max_delay_ms", 1)):
            self.binding["reviews"] = copy.deepcopy(records)
            self.binding["reviews"][1]["review"]["capability"]["control"][field] = bad
            self.assertIn("out-of-scope", self.plan_error())
        self.binding["reviews"] = records
        records[0]["review"]["expires"] = int(time.time()) - 1
        self.assertIn("expired qualification", self.plan_error())
        self.start()
        (self.root / "review").write_bytes(b"substituted")
        self.cli(*self.resume, error="qualification evidence mismatch")
        self.assertFalse(self.show()["admissions"])
        self.assertFalse(self.server.paths)

    def test_partial_costs_return_through_each_level(self):
        self.binding["admission"] = priced(tokens=limit(100, 90, 70))
        self.start()
        self.cli(*self.resume, "--steps", "4")
        view = self.show()
        self.check_balances(view)
        self.assertEqual(balance(view, "tokens")["consumed"], 3)
        self.assertEqual(balance(view, "tokens", "activity")["returned"], 87)
        self.assertEqual(balance(view, "tokens", "assignment")["returned"], 61)
        self.assertEqual(balance(view, "usd_micros")["consumed"], 5 + 12 + 7)
        self.assertEqual(balance(view, "service_ms")["consumed"], (view["inference_calls"][0]["elapsed_us"] + 999)//1000)
        self.assertEqual(balance(view, "admissions")["consumed"], 3)
        self.assertTrue(all(b["settled"] for b in view["balances"] if b["level"] != "experiment"))
        self.assertEqual(view["deployment"], "unqualified")
        self.cli("integrity")

    def test_any_exhausted_unit_blocks_the_whole_admission(self):
        for unit, required in (("tokens", 64), ("service_ms", 5000), ("usd_micros", 245)):
            self.binding["admission"] = priced(**{unit: limit(required-1)})
            self.start()
            self.cli(*self.resume, error="budget_exhausted " + unit)
            view = self.show()
            self.assertEqual(view["runs"][0]["state"], "pending")
            for key in ("assignments", "operations", "reservations", "charges", "admissions"):
                self.assertFalse(view[key])
            self.assertTrue(all(b["allocated"] == b["available"] for b in view["balances"]))
        self.assertFalse(self.server.paths)
        self.binding["admission"] = priced()
        del self.binding["admission"]["prices"]["request_fee"]
        self.assertIn("request_fee", self.plan_error())
        self.binding["admission"] = priced()
        self.binding["admission"]["prices"]["request_fee"] = 2**63-1
        self.assertIn("cost overflow", self.plan_error())

    def test_unsettled_time_survives_settled_usage_and_release(self):
        self.binding["admission"] = priced()
        op = self.hold_reply(True)
        initial = self.show()
        call = initial["inference_calls"][0]
        for unit, amount in dict(requests=1, tokens=64, service_ms=5000, usd_micros=245).items():
            self.assertEqual(balance(initial, unit)["committed"], amount)
        report = {k: call[k] for k in ("operation", "offer_sha", "parameters_sha", "model")}
        report.update(schema="chat.effect/1", provider_id="server-123", terminal="completed",
                      slot_available=True, source_sha="a"*64,
                      usage=dict(prompt_tokens=11, completion_tokens=3, response_sha="d"*64))
        args = ["experiment", "reconcile", self.e, op]
        path = self.root / "held.status"
        path.write_text(json.dumps(report))
        self.cli(*args)
        self.cli(*args)
        partial = self.show()
        self.check_balances(partial)
        self.assertEqual(balance(partial, "service_ms")["committed"], 5000)
        self.assertEqual(balance(partial, "usd_micros")["consumed"], 24)
        self.assertEqual(partial["inference_calls"][0]["slot"], "released")
        self.assertEqual(partial["accounting"], "outstanding")
        self.assertEqual(partial["assignments"][0]["state"], "closing")
        path.write_text(json.dumps(dict(report, source_sha="b"*64, elapsed_us=1201)))
        receipt = self.cli(*args, "--command-id", "7"*32)
        self.assertEqual(receipt, self.cli(*args, "--command-id", "7"*32))
        final = self.show()
        self.check_balances(final)
        self.assertEqual(balance(final, "service_ms")["consumed"], 2)
        self.assertEqual(final["assignments"][0]["state"], "closed")
        self.assertEqual(final["runs"], initial["runs"])
        self.assertEqual(len(self.server.requests), 1)

    def test_inconsistent_time_cannot_release_a_position_or_reprice_consumption(self):
        self.binding["admission"] = priced()
        op = self.hold_reply(True)
        call = self.show()["inference_calls"][0]
        report = {k: call[k] for k in ("operation", "offer_sha", "parameters_sha", "model")}
        report.update(schema="chat.effect/1", provider_id="server-123", terminal="completed",
                      slot_available=False, source_sha="a"*64, elapsed_us=1001)
        args = ["experiment", "reconcile", self.e, op]
        path = self.root / "held.status"
        path.write_text(json.dumps(report))
        self.cli(*args)
        path.write_text(json.dumps(dict(report, source_sha="b"*64, elapsed_us=3100, slot_available=True)))
        self.cli(*args, error="inference_evidence_conflict")
        view = self.show()
        self.check_balances(view)
        self.assertEqual(balance(view, "service_ms")["consumed"], 2)
        self.assertTrue(balance(view, "service_ms")["frozen"].startswith(op))
        self.assertIsNone(balance(view, "tokens")["frozen"])
        self.assertEqual(view["inference_calls"][0]["slot"], "held")
        self.cli("integrity")

    def test_cumulative_usage_once_and_conflicting_final_freezes_funding(self):
        self.binding["admission"] = priced()
        op = self.hold_reply(True)
        call = self.show()["inference_calls"][0]
        report = {k: call[k] for k in ("operation", "offer_sha", "parameters_sha", "model")}
        report.update(schema="chat.effect/1", provider_id="server-123", terminal="completed",
                      slot_available=False)

        def send(n, source, provisional, error=None):
            usage = dict(provisional=provisional, prompt_tokens=11, completion_tokens=n,
                         response_sha="d"*64)
            path = self.root / "held.status"
            path.write_text(json.dumps(dict(report, usage=usage, source_sha=source*64)))
            self.cli("experiment", "reconcile", self.e, op, error=error)

        send(2, "a", True)
        send(2, "a", True)
        send(3, "b", True)
        view = self.show()
        self.check_balances(view)
        self.assertEqual(balance(view, "tokens")["committed"], 61)
        self.assertEqual(balance(view, "tokens")["consumed"], 3)
        self.assertEqual(balance(view, "usd_micros")["consumed"], 19)
        self.assertEqual(balance(view, "usd_micros")["committed"], 226)
        self.assertEqual(len(view["inference_evidence"]), 2)
        send(3, "c", False)
        final = self.show()
        self.check_balances(final)
        self.assertEqual(balance(final, "tokens")["committed"], 0)
        self.assertEqual(balance(final, "usd_micros")["consumed"], 24)
        self.assertEqual(balance(final, "service_ms")["committed"], 5000)
        send(4, "e", False, "inference_evidence_conflict")
        frozen = self.show()
        self.assertEqual(frozen["charges"], final["charges"])
        self.assertTrue(balance(frozen, "tokens")["frozen"].startswith(op))
        self.assertIsNone(balance(frozen, "service_ms")["frozen"])
        self.assertEqual(frozen["inference_calls"][0]["slot"], "held")
        self.cli("integrity")

    def test_oversized_prompt_preserves_the_commitment(self):
        self.binding["admission"] = priced()
        self.server.result["usage"]["prompt_tokens"] = 101
        self.start()
        self.cli(*self.resume)
        view = self.show()
        self.check_balances(view)
        self.assertEqual(balance(view, "usd_micros")["committed"], 245)
        self.assertEqual(view["inference_calls"][0]["allocation"], "unresolved")
        self.assertEqual(view["runs"][0]["state"], "failed")

    def test_exclusive_and_incompatible_sharing_cannot_take_spare_position(self):
        self.binding["admission"] = dict(location="fixture", inference=dict(positions=2, sharing="one"))
        del self.server.result["usage"]
        self.start()
        self.cli(*self.resume)
        self.binding["admission"]["inference"]["sharing"] = "other"
        self.start()
        self.cli(*self.resume, error="inference_capacity_unavailable")
        self.binding.pop("admission")
        self.binding.pop("reviews")
        self.profile.write_text(json.dumps(self.binding))
        ServiceFixture.start(self)
        self.cli(*self.resume, error="inference_capacity_unavailable")
        self.assertEqual(len(self.server.requests), 1)
        self.assertFalse(self.show()["charges"])

    def test_two_positions_then_verified_spare_capacity(self):
        self.binding["admission"] = dict(location="fixture", inference=dict(positions=2, sharing="same"))
        result = self.server.result
        self.server.result = lambda n: dict(result, id=f"service-{n}", usage=None)
        prior = []
        for pos in (1, 2):
            self.start()
            self.cli(*self.resume)
            view = self.show()
            reservation, = [r for r in view["reservations"] if r["kind"] == "inference"]
            self.assertEqual(reservation["position"], pos)
            self.assertIsNone(reservation["released_by"])
            prior.append((self.e, reservation["operation"]))
        self.start()
        self.cli(*self.resume, error="inference_capacity_unavailable")
        self.assertEqual(self.show()["runs"][0]["state"], "pending")
        self.assertFalse(self.show()["assignments"])
        self.cli("experiment", "reconcile", *prior[0])
        self.server.result = dict(result, id="third")
        self.cli(*self.resume)
        self.assertEqual(len(self.server.requests), 3)
        self.assertEqual(balance(self.show(), "requests")["consumed"], 1)
        for e, op in prior:
            v = self.cli("experiment", "show", e)
            self.assertEqual(balance(v, "requests")["committed"], 1)
            self.assertEqual(v["inference_calls"][0]["slot"], "released" if e == prior[0][0] else "held")
        self.cli("integrity")


class Delegated(Reviewed, AgentFixture):
    def test_actor_ceiling_and_delegated_token_exhaustion(self):
        self.binding["admission"] = dict(priced(), actors={"coder": dict(tokens=770)})
        self.start()
        self.cli(*self.run_agent)
        view = self.show()
        self.check_balances(view)
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "budget_exhausted")
        self.assertEqual(len(self.server.requests), 1)
        self.assertEqual(balance(view, "tokens", "actor")["consumed"], 3)
        self.assertEqual(balance(view, "tokens")["committed"], 0)
        self.assertEqual(balance(view, "calls")["consumed"], 2)
        self.assertEqual(balance(view, "usd_micros")["consumed"], 28)
        self.assertTrue(all(c["actor"] == "coder" for c in view["charges"]))

    def test_service_time_is_an_independent_ceiling(self):
        self.binding["admission"] = priced(service_ms=limit(30000, 10000, 5000))
        self.start()
        self.cli(*self.run_agent)
        view = self.show()
        self.check_balances(view)
        self.assertGreater(balance(view, "service_ms")["consumed"], 0)
        self.assertEqual(balance(view, "calls")["consumed"], 1)
        self.assertFalse(self.server.requests)
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "budget_exhausted")

    def test_combined_tool_and_model_fees_limit_the_next_call(self):
        self.binding["admission"] = priced(usd_micros=limit(4000, 2000, 1724))
        self.start()
        self.cli(*self.run_agent)
        view = self.show()
        self.check_balances(view)
        self.assertEqual(balance(view, "calls")["consumed"], 1)
        self.assertEqual(view["inference_calls"], [])
        self.assertEqual(balance(view, "usd_micros")["consumed"], 2)
        self.assertEqual(self.cli("show", self.run_id)["failure"]["reason"], "budget_exhausted")


    def test_exact_worst_case_fits_and_excess_is_returned(self):
        self.binding["admission"] = priced(usd_micros=limit(4000, 2000, 1725))
        self.start()
        self.cli(*self.run_agent)
        view = self.show()
        self.check_balances(view)
        self.assertEqual(len(self.server.requests), 1)
        self.assertEqual(balance(view, "calls")["consumed"], 2)
        self.assertEqual(balance(view, "usd_micros")["consumed"], 28)
        self.assertEqual(balance(view, "usd_micros")["available"], 3972)


class Live(Reviewed, AgentFixture):
    def test_interrupted_multi_unit_delegation(self):
        self.binding["admission"] = priced()
        op = self.hold_reply(False)
        live = self.show()
        for unit, held in dict(requests=1, calls=0, tokens=768, service_ms=5000, usd_micros=1723).items():
            b = balance(live, unit)
            self.assertEqual(b["in_flight"], held)
            self.assertEqual(b["committed"], b["delegated"] + held)
            self.assertEqual(b["allocated"], b["available"] + b["committed"] + b["consumed"])
        self.cli(*self.resume)
        interrupted = self.show()
        self.check_balances(interrupted)
        for unit, amount in dict(requests=1, calls=0, tokens=768, service_ms=5000, usd_micros=1723).items():
            self.assertEqual(balance(interrupted, unit)["committed"], amount)
        self.cli("experiment", "reconcile", self.e, op)
        done = self.show()
        self.check_balances(done)
        self.assertEqual(balance(done, "usd_micros")["consumed"], 26)
        self.assertEqual(balance(done, "usd_micros")["committed"], 0)
        self.assertEqual(len(self.server.requests), 1)


class Competition(Resident, ServiceFixture):
    def test_concurrent_request_cannot_take_live_position(self):
        self.start()
        other = self.e
        self.start()
        self.server.release.clear()
        p = self.background(*self.resume, "--steps", "1")
        self.assertTrue(self.server.post.wait(10))
        self.cli("experiment", "resume", other, error="inference_capacity_unavailable")
        self.server.release.set()
        self.assertEqual(p.wait(10), 0)
        blocked = self.cli("experiment", "show", other)
        self.assertEqual(blocked["runs"][0]["state"], "pending")
        self.assertFalse(blocked["admissions"])
        self.assertEqual(len(self.server.requests), 1)
