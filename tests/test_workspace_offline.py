"""Replay a sealed workspace after the installation's private dependencies retire."""
import json

from test_inference import ServiceFixture
from test_workspace import WorkspaceFixture, sha


class OfflineWorkspace(WorkspaceFixture):
    def test_sealed_admission_survives_service_retirement(self):
        method = self.cli("bind", self.method, self.module, "--checker-key")
        private = self.root / "service-config"
        private.write_text("fixture")
        for adapter in ("inference", "tool", "workload", "observer"):
            self.binding[adapter]["dependencies"].append(str(private))
        budget = dict(calls=1, requests=1)
        self.binding["admission"] = dict(actors=dict(coder=budget))
        self.launch()
        self.cli(*self.run_agent)
        self.cli(*self.resume, "--steps", "3")
        folder = self.root / "export"
        seal = self.cli("export", self.run_id, folder, "--include-protected")["record_sha"]
        record = folder / "record.json"
        original = record.read_bytes()
        data = json.loads(original)
        pins = data["definition"]["pins"]
        self.assertEqual(pins["admission"]["actors"]["coder"], budget)
        self.stop()
        self.cmd = [self.offline[0], "--profile", self.profile]
        check = ["check", folder, "--expect", seal]

        # A supplied service profile must still match the full original pins.
        self.assertEqual(self.cli(*check)["semantic_recheck"], "agreed")
        self.profile.write_text(json.dumps(dict(self.binding, admission=None)))
        self.cli(*check, error="different method revision")
        self.profile.write_text(json.dumps(self.binding))
        private.unlink()
        self.cli(*check, error="expected absolute adapter file")

        # Copying the service limits into a method-only profile is invalid.
        self.profile.write_text(json.dumps(dict(method, admission=self.binding["admission"])))
        self.cli(*check, error="invalid actor budget")
        self.profile.write_text(json.dumps(method))
        result = self.cli(*check)
        self.assertEqual((result["integrity"], result["semantic_recheck"]), ("verified", "agreed"))
        self.assertEqual(result["record_sha"], seal)
        self.assertEqual(record.read_bytes(), original)
        self.assertEqual(len(self.server.requests), 1)

        for changed in (dict(method, checker_key=False), dict(method, admission={})):
            self.profile.write_text(json.dumps(changed))
            self.cli(*check, error="different method revision")
        checker = method["roles"]["checker"]
        roles = dict(method["roles"], checker=dict(checker, sha256="f"*64))
        self.profile.write_text(json.dumps(dict(method, roles=roles)))
        self.cli(*check, error="different method revision")
        self.profile.write_text(json.dumps(method))

        # Even a new outer digest cannot hide a change to the pinned policy.
        tampered = self.root / "tampered"
        tampered.mkdir()
        altered = tampered / "record.json"
        pins["admission"]["actors"]["coder"]["calls"] = 2
        altered.write_bytes(json.dumps(data, separators=(",", ":")).encode())
        self.assertNotEqual(sha(altered), seal)
        self.cli("check", tampered, "--expect", seal, error="digest mismatch")
        self.cli("check", tampered, "--expect", sha(altered), error="resolution drift")


class OfflineChat(ServiceFixture):
    def test_non_session_admission_still_required(self):
        self.binding["admission"] = dict(actors=dict(local=dict(requests=1)))
        self.profile.write_text(json.dumps(self.binding))
        self.start()
        self.cli(*self.resume)
        folder = self.root / "export"
        seal = self.cli("export", self.run_id, folder, "--include-protected")["record_sha"]
        del self.binding["inference"], self.binding["admission"]
        self.profile.write_text(json.dumps(self.binding))
        self.cli("check", folder, "--expect", seal, error="different method revision")
