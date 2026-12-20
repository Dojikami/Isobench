"""Controller-only team evidence and independently authorized endpoints."""
import hashlib
import json
import subprocess
import sys
import time
from pathlib import Path

from test_collaboration import Duo

ROOT = Path(__file__).resolve().parents[1]


class Proof(Duo):
    def members(self, script):
        self.pair(script, define=False)
        self.definition["members"][0]["tools"] = False
        granted = self.cli("governance", "list")["grants"]
        for g in granted:
            if g["subject"] == "coder" and g["action"] == "tool":
                self.apply("grant.revoke/1", grant=g["grant"], revision=g["revision"])
        self.apply(**self.definition)
        self.overlap()
        self.cmd[-1] = self.root / "profile-1.json"

    def test_no_tool_permission_or_reservation_on_coordinator(self):
        self.members("team-success")
        first = self.cli("experiment", "show", self.alpha)
        self.assertEqual(first["runs"][0]["state"], "failed")
        self.assertEqual([c["action"] for c in first["agent_calls"]], ["inference"])
        self.assertFalse(any(c["kind"] == "tool" for c in first["reservations"]))
        self.assertFalse(any(c["action"] == "tool" and c["actor"] == "coder" for c in self.team()["authority"]))
        status = self.cli("governance", "provenance", self.first)["evidence"]
        self.assertFalse(status["sealed"])
        self.assertEqual(status["reconciliation"], "unresolved")
        self.assertEqual(status["proof"]["turns"][-1]["outcome"], "received")
        self.assertEqual(self.cli("experiment", "show", self.beta)["runs"][0]["state"], "completed")

    def test_proof_is_sealed_and_survives_membership_boundary(self):
        self.members("team-no-tool")
        self.cli("experiment", "resume", self.alpha, "--steps", "3")
        self.assertEqual(self.cli("show", self.first)["assessment"], [["edit", "pass"]])
        proof = self.cli("governance", "provenance", self.first)["evidence"]
        self.assertTrue(proof["sealed"])
        self.assertEqual(proof["proof"]["sources"][0]["run"], self.second)
        self.cli("--on-behalf-of", "coder", "governance", "provenance", self.first, error="denied")
        self.apply(**dict(self.definition, previous=self.team()["revision"], members=[], routes=[]))
        self.stop()
        self.serve()
        self.assertEqual(proof["proof"], self.cli("governance", "provenance", self.first)["evidence"]["proof"])
        folder = self.root / "export"
        seal = self.cli("export", self.first, folder, "--include-protected")["record_sha"]
        record = folder / "record.json"
        data = record.read_bytes()
        audit = [sys.executable, "-I", "-B", ROOT / "tools/audit_method.py", folder, "--expect"]
        result = json.loads(subprocess.check_output(audit+[seal]))
        self.assertEqual(result["scope"], "workspace_assessment_and_controller_collaboration")
        self.assertNotIn(b"checked:", data)
        record.chmod(0o600)
        for change in ("remove", "reorder", "alter", "source"):
            r = json.loads(data)
            capture = r["log"][1]["capture"]
            chain = capture["collaboration"]
            if change == "remove":
                del capture["collaboration"]
            elif change == "reorder":
                chain["turns"].reverse()
            elif change == "alter":
                chain["turns"][-1]["terminal_revision"] += 1
            else:
                chain["sources"][0]["sha256"] = "0"*64
            record.write_bytes(json.dumps(r, separators=(",", ":")).encode())
            record.chmod(0o444)
            forged = hashlib.sha256(record.read_bytes()).hexdigest()
            self.assertNotEqual(subprocess.run(audit+[forged], capture_output=True).returncode, 0)
            record.chmod(0o600)
        self.cli("integrity")

    def test_full_copies_require_team_authority_even_with_export_grant(self):
        self.members("team-no-tool")
        self.apply("grant.issue/1", subject="coder", action="export", target=self.alpha,
                   expires=int(time.time()) + 600)
        self.cli("experiment", "resume", self.alpha, "--steps", "3")
        target = self.root / "protected"
        actor = ["--on-behalf-of", "coder"]
        self.cli(*actor, "export", self.first, target, "--include-protected", error="denied")
        self.assertFalse(target.exists())
        self.stop()
        self.cmd.remove("--connect")
        args = ["portable", "export", self.first, target, "--recipient", "a"*32]
        self.cli(*actor, *args, "--include-protected", error="denied")
        self.assertFalse(target.exists())
        full = self.cli(*args, "--include-protected")
        self.assertIn("historical team decisions", full["omissions"][0])
        record = json.loads((target / "records/run.jsonl").read_bytes())
        self.assertEqual(record["log"][1]["capture"]["collaboration"]["run"], self.first)
        args[3] = self.root / "summary"
        self.cli(*actor, *args, "--summary")
        self.assertNotIn(b"collaboration", (args[3] / "records/run.jsonl").read_bytes())
