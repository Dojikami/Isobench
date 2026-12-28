"""Governed observation and reduction acceptance on disposable controllers."""
import hashlib
import json
import subprocess
import time
import unittest

import test_governance as gov
import test_methods as methods
import test_inference


def digest(data):
    return hashlib.sha256(data).hexdigest()


def proof(issuer="lab"):
    record = "Known samples checked against a separate local reference"
    return dict(issuer=issuer, conditions="fixture only", limitations="bounded", evidence=record,
                evidence_sha=digest(record.encode()), expires=int(time.time()) + 3600)


def fmt(unit="joule", scale=2):
    return dict(unit=unit, precision=18, scale=scale, rounding="half_even")


def metric(**changes):
    return dict(name="energy", revision=1, sources=["probe"], event="energy",
                output=fmt(), reduction="sum", group="experiment", attribution="operation",
                missing="strict", qualification=proof()) | changes


def timing(**changes):
    return dict(start="sent", end="first", observer="meter", clock="ticks", time="event",
                max_error_ns="100", overlap="merge") | changes


def work(**changes):
    rule = dict(criteria=["classification.1"], eligibility="diagnostic", perspective="original",
                rate=fmt("tasks_per_hour", 3)) | changes
    return metric(name="credit", event=None, sources=[], work=rule, reduction="work",
                  group="planned_run", attribution="planned_task", output=fmt("tasks", 0))


class Measurement(unittest.TestCase):
    def setUp(self):
        self.g = gov.Governance("test_framed_authority_and_revocation")
        self.addCleanup(self.g.doCleanups)
        self.g.setUp()
        self.cli = self.g.cli
        self.root, self.home = self.g.root, self.g.home
        refs = self.g.start()["references"]
        self.e = refs["experiment"]
        self.run = refs["runs"][0]
        self.g.actor("meter")
        self.g.grant("meter", "read", self.e)
        self.grant = self.g.grant("meter", "collect", self.e)

    def action(self, verb, *args, **opts):
        return self.cli("experiment", verb, self.e, *args, **opts)

    def apply(self, schema, *args, actor=None, error=None, **fields):
        doc = self.g.save(dict(schema=schema+"/1", **fields))
        return self.action("measure", doc, *args, actor=actor, error=error)

    def register(self, name="probe", **changes):
        src = dict(id=name, collector="meter", clock="ticks", priority="essential",
                   kinds=dict(sent=None, first=None, energy=fmt()), accuracy_ns="100",
                   qualification=proof()) | changes
        return self.apply("source", registration=src)

    def setup_meter(self, maximum=1048576, reserve=4096, resume=True, **kw):
        self.apply("collection", maximum=maximum, reserve=reserve)
        self.register(**kw)
        if resume:
            self.action("resume")
            self.op = self.action("show")["operations"][0]

    def point(self, n, kind="energy", value="2.50", **changes):
        row = dict(schema="observation/1", source="probe", seq=str(n), event=kind,
                   t_ns=str(n*1000000), clock="ticks")
        if "resource" not in changes:
            row.update(run=self.run, operation=self.op["id"], request=self.op["request_sha"])
        if kind == "energy":
            row.update(unit="joule", value=value)
        return row | changes

    def batch(self, *points, source="probe", actor="meter", error=None, command=None):
        data = self.root / "events.jsonl"
        data.write_bytes("".join(json.dumps(p)+"\n" for p in points).encode())
        v = self.action("ingest", source, data, *(["--command-id",command] if command else []),
                        actor=actor, error=error)
        if v:
            return v["references"]

    def close(self, end, source="probe", **kw):
        r = self.apply("close", source=source, tail=str(end), actor="meter", **kw)
        return r and r["references"]

    def calculate(self, m, error=None):
        v = self.apply("compute", name=m["name"], revision=m["revision"], error=error)
        if v:
            self.last = v["references"]["measurement"]
            return self.action("measurement", self.last, "--replay")

    def compute(self, m):
        self.apply("metric", metric=m)
        return self.calculate(m)["output"]

    def test_out_of_order_tail_replay_conflict_and_scope(self):
        self.setup_meter()
        a,b,c = [self.point(i, kind) for i,kind in enumerate(("sent","energy","first"),1)]
        cmd = "a"*32
        ack = self.batch(a,c,command=cmd)
        self.assertEqual((ack["through"],ack["missing"]), ("1",[["2","2"]]))
        self.assertFalse(ack["complete"])
        self.assertEqual(self.batch(a,c,command=cmd), ack)
        self.batch(b,command=cmd,error="command_conflict")
        self.assertEqual(self.batch(c)["records"][0]["status"],"duplicate")
        self.assertEqual(self.close(4)["missing"],[["2","2"],["4","4"]])
        self.close(3,error="invalid source closure")
        self.batch(self.point(5),error="past source closure")
        self.assertEqual(self.batch(b)["records"][0]["status"],"delayed")
        self.assertEqual(self.compute(metric())["status"],"missing")
        early = self.last
        self.assertTrue(self.batch(self.point(4,"first"))["complete"])
        done = self.calculate(metric())
        self.assertEqual(done["output"]["groups"][0]["value"], "2.50")
        self.assertEqual(self.action("measurement",early,"--replay")["output"]["status"],"missing")
        self.assertEqual(self.batch(dict(b,value="4.75"))["records"][0]["status"],"conflict")
        self.assertEqual(self.action("measurement",self.last,"--replay")["coverage_changed_since_cutoff"],["probe"])
        invalid = self.calculate(metric())
        self.assertEqual(invalid["output"]["status"],"invalid")
        self.assertIn("source_conflict",invalid["output"]["invalid"])
        self.assertEqual(self.action("measurements", "--detail")["sources"][0]["coverage"]["conflicts"],1)
        self.cli("integrity")

    def test_wrong_actor_revoked_grant_and_atomic_validation(self):
        self.setup_meter()
        a,b = self.point(1),self.point(2)
        self.batch(a,actor=None,error="collector mismatch")
        self.apply("metric",metric=metric(),actor="meter",error="role_denied")
        for bad,err in [(dict(b,operation="a"*32),"operation binding"),(dict(b,run="b"*32),"operation binding"),
                        (dict(b,request="c"*32),"operation binding"),(dict(b,actor="other"),"unknown field"),
                        (dict(b,unit="watts"),"unit mismatch"),(dict(b,seq="02"),"noncanonical"),
                        (dict(b,clock="substitute"),"observation binding"),(dict(b,value="2.5"),"fixed decimal"),
                        (dict(b,value=2.5),"expected a string"),(dict(b,value="02.50"),"noncanonical")]:
            self.batch(a,bad,error=err)
        self.batch(*([a]*129),error="batch limit exceeded")
        self.assertEqual(self.action("measurements", "--detail")["collection"]["used"],0)
        self.assertFalse((self.home/"measurements").exists())
        self.g.revoke(self.grant)
        self.batch(a,error="grant_denied")

    def test_gap_priority_and_blocked_admission(self):
        self.setup_meter(maximum=600,reserve=550,resume=False,resource="grid",priority="optional")
        self.register("core",resource="grid")
        opt=self.point(1,resource="grid")
        ack=self.batch(opt)
        self.assertEqual((ack["through"],ack["loss"]),("1","storage_limit"))
        self.assertEqual(ack["gaps"][0]["priority"],"optional")
        self.assertIsNone(self.action("measurements", "--detail")["collection"]["blocked"])
        def core(n):
            return self.point(n,source="core",resource="grid")
        self.assertEqual(self.batch(core(1),source="core")["through"],"1")
        self.assertEqual(self.batch(core(2),core(3),core(4),source="core")["loss"],"storage_limit")
        self.assertEqual(self.action("measurements", "--detail")["collection"]["blocked"],"essential_loss")
        self.action("resume",error="essential_capture_unavailable")
        self.assertEqual(self.action("show")["operations"],[])
        self.assertEqual(self.batch(core(1),source="core")["records"][0]["status"], "duplicate")
        self.action("cancel")
        self.cli("integrity")

    def test_break_uses_original_source_priority_and_experiment_scope(self):
        self.setup_meter(resource="board", resume=False)
        a = self.point(1, resource="board")
        self.batch(a)
        self.batch(a)
        self.assertIsNone(self.action("measurements", "--detail")["collection"]["blocked"])
        self.register("next", previous="probe", break_reason="clock_reset",
                      priority="optional", resource="board")
        self.action("resume", error="essential_capture_unavailable")
        self.assertEqual(self.action("show")["operations"], [])
        # The hold is scoped to this experiment.
        peer = self.g.start()["references"]["experiment"]
        self.cli("experiment", "resume", peer)
        self.assertTrue(self.cli("experiment", "show", peer)["operations"])
        self.action("cancel")
        self.cli("integrity")

    def test_conflicting_batch_blocks_once_and_remains_inspectable(self):
        self.setup_meter(resource="board", resume=False)
        a = self.point(1, resource="board")
        b = dict(a, value="3.01")
        ack = self.batch(a, b, command="8"*32)
        self.assertEqual(ack["records"][1]["status"], "conflict")
        self.assertEqual(ack, self.batch(a, b, command="8"*32))
        self.assertEqual(self.batch(b)["records"][0]["status"], "duplicate")
        self.action("resume", error="essential_capture_unavailable")
        self.assertEqual(self.action("show")["operations"], [])
        self.assertEqual(self.close(1)["conflicts"], 1)
        self.assertEqual(self.compute(metric(attribution="shared", group="resource"))["status"], "invalid")
        self.action("cancel")
        self.cli("integrity")

    def test_gap_declared_before_late_delivery_and_rotation(self):
        self.setup_meter(priority="optional")
        self.batch(self.point(1),self.point(4,"sent"))
        gap=dict(source="probe",first="2",last="3",reason="spool_loss",actor="meter")
        self.assertEqual(self.apply("gap",**gap)["references"]["through"],"4")
        self.apply("gap",**gap,error="overlapping gap")
        self.assertFalse(self.close(4)["complete"])
        self.assertEqual(self.compute(metric(missing="available"))["status"],"estimated")
        self.assertEqual(self.batch(self.point(2))["records"][0]["status"],"conflict")
        self.register("next",previous="probe",break_reason="restart")
        inventory = self.action("measurements")
        self.assertNotIn("previous", inventory["sources"][1])
        self.assertNotIn("break_reason", inventory["sources"][1]["registration"])
        detail = self.action("measurements", "--detail")
        self.assertEqual(detail["sources"][1]["previous"], "probe")
        self.assertTrue(detail["sources"][0]["coverage"]["broken"])
        self.assertEqual(detail["sources"][1]["registration"]["break_reason"], "restart")
        self.assertIsNone(detail["collection"]["blocked"])
        self.batch(self.point(3),error="source continuity lost")
        self.assertEqual(self.batch(self.point(1,source="next"),source="next")["through"],"1")

    def test_decimal_roundtrip_shared_attribution_and_tamper(self):
        self.setup_meter(resource="board")
        self.batch(self.point(1,resource="other"),error="shared attribution")
        ack=self.batch(self.point(1,value="9007199254740993.21",resource="board"),
                       self.point(2,value="0.02",resource="board"))
        self.close(2)
        self.apply("metric",metric=metric(),error="incompatible scope")
        m=metric(attribution="shared",group="resource")
        out=self.compute(m)
        self.assertEqual(out["attribution"],"shared")
        self.assertEqual(out["groups"][0]["group"],"board")
        self.assertEqual(out["groups"][0]["value"],"9007199254740993.23")
        revision=dict(m,revision=2,reduction="mean")
        self.assertEqual(self.compute(revision)["groups"][0]["value"],"4503599627370496.62")
        self.apply("metric",metric=m,error="stale metric revision")
        raw=self.home/"measurements"/ack["batch_sha"]
        raw.rename(self.root/"original")
        raw.write_bytes(b"{}")
        raw.chmod(0o400)
        self.action("measurement",self.last,error="measurement evidence changed")
        self.calculate(m,error="measurement evidence changed")
        self.batch(self.point(2,value="0.02",resource="board"),error="measurement evidence changed")

    def test_clock_pairing_coverage_and_precision(self):
        self.setup_meter()
        self.batch(self.point(1,"sent",t_ns="8000000000"),self.point(2,"first",t_ns="8350000000"),
                   self.point(3,value="3.50",t_ns="8350000001"))
        self.close(3)
        m=metric(timing=timing(),event=None,reduction="duration",output=fmt("ms",0))
        self.assertEqual(self.compute(m)["groups"][0]["value"],"350")
        rate=metric(timing=timing(),reduction="rate",output=fmt("joule_per_s"),revision=2)
        result=self.compute(rate)
        self.assertEqual(result["groups"][0]["value"],"10.00")
        self.assertEqual(result["groups"][0]["elapsed_ns"],"350000000")
        self.assertEqual(self.compute(dict(rate,revision=3,timing=timing(max_error_ns="99")))["status"],"unsupported")
        self.apply("metric",metric=dict(rate,revision=4,timing=timing(observer="other")),error="invalid time boundaries")

    def test_lost_clock_and_missing_boundary_retain_counts(self):
        self.setup_meter()
        self.batch(self.point(1,"sent"))
        self.batch(self.point(2))
        self.close(3)
        rate=metric(reduction="rate",output=fmt("joule_per_s"),timing=timing())
        missing=self.compute(rate)
        self.assertEqual((missing["status"],missing["units_seen"]),("missing",1))
        self.batch(self.point(3,"first",t_ns="1"))
        self.assertEqual(self.calculate(rate)["output"]["status"],"invalid")
        broken=self.compute(dict(rate,revision=2,timing=timing(time="receipt",receipt_accuracy_ns="50")))
        self.assertEqual(broken["status"],"invalid")
        self.assertIn("clock_changed",broken["invalid"])

    def test_shared_budget_actor_and_continuity(self):
        self.setup_meter()
        self.register("other")
        a=self.point(1)
        self.batch(a)
        self.close(1)
        b=dict(a,source="other")
        self.batch(b,source="other")
        self.close(1,source="other")
        sources=["probe","other"]
        result=self.compute(metric(sources=sources))
        self.assertEqual(result["groups"][0]["value"],"2.50")
        self.assertEqual(len(result["groups"][0]["observations"]),2)
        self.register("dissent")
        self.batch(dict(a,source="dissent",value="3.00"),source="dissent")
        self.close(1,source="dissent")
        result=self.compute(metric(sources=sources+["dissent"],revision=2))
        self.assertEqual(result["invalid"],["conflicting_reports"])
        self.register("untested",qualification=None)
        self.batch(dict(a,source="untested"),source="untested")
        self.close(1,source="untested")
        self.assertEqual(self.compute(metric(sources=["untested"],revision=3))["status"],"unsupported")
        self.register("myself",collector="local")
        self.batch(dict(a,source="myself"),source="myself",actor=None)
        self.close(1,source="myself",error="collector mismatch")
        self.apply("close",source="myself",tail="1")
        self.assertIn("self_report",self.compute(metric(sources=["myself"],revision=4))["unsupported"])

    def test_merge_intervals_by_observed_operation(self):
        self.setup_meter()
        execute,assess,check = self.action("show")["operations"]
        def at(n,o,event):
            return self.point(n,event,operation=o["id"],request=o["request_sha"])
        self.batch(at(1,execute,"sent"),at(2,assess,"sent"),at(3,execute,"first"),at(4,assess,"first"))
        self.close(4)
        m=metric(timing=timing(),event=None,reduction="duration",output=fmt("ms",0))
        self.assertEqual(self.compute(m)["groups"][0]["value"],"3")
        self.assertEqual(self.compute(dict(m,revision=2,timing=timing(overlap="sum")))["groups"][0]["value"],"4")
        self.assertEqual(len(self.compute(dict(m,revision=3,group="operation"))["groups"]),2)

    def test_external_reduction_on_unchanged_controller_and_wrong_output(self):
        self.setup_meter(resource="board")
        self.batch(self.point(1,value="1.25",resource="board"),self.point(2,value="0.45",resource="board"))
        self.close(2)
        frozen=methods.frozen()
        for i,folder in enumerate(["reducer","wrong"],1):
            build=gov.ROOT/"target"/folder
            subprocess.run(["cargo","build","--manifest-path","tests/reducer/Cargo.toml","--target-dir",build,
                            "--release","--target","wasm32-unknown-unknown","--locked","--offline",
                            *(["--features","wrong"] if i==2 else [])],cwd=gov.ROOT,check=True)
            self.assertEqual(methods.frozen(),frozen)
            module=build/"wasm32-unknown-unknown/release/reducer_fixture.wasm"
            pin=dict(revision="peak.1",sha256=digest(module.read_bytes()))
            self.g.app[-1]=module
            m=metric(reduction="external",revision=i,attribution="shared",group="resource",external=pin)
            self.apply("metric",metric=m)
            if i==1:
                result=self.calculate(m)
                self.assertEqual(result["output"]["groups"][0]["value"],"1.25")
            else:
                self.action("measurement",self.last,"--replay",error="reducer substitution")
                self.calculate(m,error="wrong reduction binding")
        self.assertEqual(len(self.action("measurements")["measurements"]),1)
        self.assertEqual(methods.frozen(),frozen)

    def test_failed_work_retry_keeps_original_interval_and_one_counting_unit(self):
        self.action("resume","--steps","1")
        target=self.home/"published"/self.run/"submission.json"
        target.parent.mkdir(parents=True)
        target.write_bytes(b"conflict")
        self.action("resume")
        m=work()
        initial=self.compute(m)
        self.assertEqual(initial["groups"][0]["count"],"0")
        self.assertIn("inconclusive",initial["groups"][0]["tasks"].values())
        first=self.last
        self.action("retry",self.run)
        self.action("resume")
        revised=self.calculate(m)
        self.assertEqual(len(revised["input"]["data"]["runs"]),2)
        group,=revised["output"]["groups"]
        self.assertEqual((group["status"],group["count"]),("diagnostic","2"))
        self.assertEqual((group["rate_status"],group["rate"]),("invalid",None))
        self.assertEqual(self.action("measurement",first,"--replay")["output"],initial)

    def test_verified_publication_alone_does_not_prove_qualification(self):
        self.action("resume")
        report=self.action("show")["evaluations"][0]
        m=work(eligibility="independent")
        group,=self.compute(m)["groups"]
        self.assertEqual((group["status"],group["count"],group["rate"]),("unsupported","0",None))
        self.apply("qualification",evaluation=report["id"],method_sha=report["method_sha"],
                   report_sha=report["report_sha"],proof=proof("local"),error="independent review required")
        self.assertEqual(self.action("measurements")["qualifications"],[])
        path=self.home/"reports"/(report["id"]+".json")
        path.rename(self.root/"removed")
        self.action("measurement",self.last,error="missing")


class Captured(test_inference.ServiceFixture):
    def test_supervisor_field_bound_to_publication(self):
        self.start()
        self.cli(*self.resume)
        before = self.show()
        doc = self.root / "change.json"
        def apply(schema, **kw):
            doc.write_text(json.dumps(dict(schema=schema+"/1", **kw)))
            return self.cli("experiment", "measure", self.e, doc)["references"]
        apply("collection", maximum=8192, reserve=4096)
        tokens = fmt("tokens", 0)
        apply("source", registration=dict(id="probe", collector="local", clock="sequence",
              priority="essential", kinds=dict(completion_tokens=tokens), accuracy_ns="0",
              qualification=proof(), run=self.run_id, capture="completion_tokens"))
        self.cli("experiment", "ingest", self.e, "probe", doc, error="sealed source only")
        self.assertTrue(apply("capture", source="probe")["complete"])
        self.assertEqual(apply("capture", source="probe")["records"][0]["status"], "duplicate")
        apply("metric", metric=metric(name="tokens", event="completion_tokens", output=tokens))
        key = apply("compute", name="tokens", revision=1)["measurement"]
        result = self.cli("experiment", "measurement", self.e, key, "--replay")
        self.assertEqual(result["output"]["groups"][0]["value"],
                         str(before["inference_budget"]["reported_completion_tokens"]))
        after = self.show()
        for field in ("operations", "inference_budget", "publications", "assessments"):
            self.assertEqual(before[field], after[field])
        self.assertEqual(len(self.server.requests), 1)
