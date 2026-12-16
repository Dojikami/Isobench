"""Synthetic catalog revisions. No service bindings, deployments or external effects."""
from copy import deepcopy
import hashlib
import json
from pathlib import Path
import os
import sqlite3
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / "target/release" / ("isobench.exe" if os.name == "nt" else "isobench")
EXAMPLES = ROOT / "examples/catalog"


def definition(key, kind, **kwargs):
    return dict(schema="definition/1", id=key, provenance=dict(source="example", revision="1"),
                body=dict(kind=kind, **kwargs))


class Catalog(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.home = self.root / "data"
        self.defs = json.loads((EXAMPLES / "definitions.json").read_bytes())

    def cli(self, *args, error=None):
        result = subprocess.run([APP, "--home", self.home, *args], capture_output=True,
                                timeout=30, cwd=self.root, text=True)
        if error is not None:
            self.assertNotEqual(result.returncode, 0, (args, result.stdout))
            self.assertIn(error, result.stderr)
            return
        self.assertEqual(result.returncode, 0, (args, result.stderr))
        return json.loads(result.stdout)

    def save(self, name, data):
        path = self.root / name
        path.write_text(json.dumps(data), encoding="utf8")
        return path

    def register(self, defs, **kw):
        return self.cli("catalog", "register", self.save("register.json", defs), **kw)

    def snapshot(self):
        return {p.relative_to(self.home): (p.stat().st_mtime_ns, hashlib.sha256(p.read_bytes()).digest())
                for p in self.home.rglob("*") if p.is_file()}

    def test_catalog_queries_are_read_only(self):
        self.home = self.root / "with # and %23"
        self.register(self.defs)
        before = self.snapshot()
        self.cli("catalog", "list")
        self.cli("catalog", "inspect", "example@1")
        self.assertEqual(self.snapshot(), before)
        (self.home / "controller.sqlite-wal").write_bytes(b"pending")
        self.cli("catalog", "inspect", "example@1", error="writer recovery")

    def test_immutable_closure_and_provision(self):
        op = dict(name="serve", contract="inference/1", input="request/1")
        model = definition("model@2", "model", artifact_sha=hashlib.sha256(b"example").hexdigest(), settings={})
        engine = definition("engine@3", "engine", operations=[op], settings={"slots": 1})
        tool = definition("tool@4", "tool", operations=[dict(op, name="format")], settings={})
        profile = self.defs[-1]
        profile["body"]["components"] = ["engine@3", "tool@4"]
        engine["dependencies"] = ["model@2"]
        docs = [model, engine, tool, *self.defs]
        registered = self.register(docs)
        self.assertEqual(self.register(docs), registered)
        rows = self.cli("catalog", "list")["definitions"]
        self.assertEqual({r["id"]: r["sha"] for r in rows}, registered["registered"])
        closure = self.cli("catalog", "inspect", "offline@1")["definitions"]
        self.assertEqual(set(closure), {"model@2", "engine@3", "tool@4", "offline@1", "labels@1"})
        self.assertEqual(closure["engine@3"]["pins"]["model@2"], registered["registered"]["model@2"])
        self.assertEqual(closure["model@2"]["definition"]["provenance"], model["provenance"])
        model["body"]["settings"]["modified"] = True
        self.register(model, error="immutable revision conflict")
        self.cli("catalog", "inspect", "model", error="exact")
        con = sqlite3.connect(self.home / "controller.sqlite")
        self.addCleanup(con.close)
        for stmt in ["UPDATE definitions SET sha=sha", "DELETE FROM definitions"]:
            with self.assertRaises(sqlite3.IntegrityError):
                con.execute(stmt)

    def test_rollback_invalid_dependency_and_typed_metadata(self):
        doc = deepcopy(self.defs[0])
        doc["id"] = "other@1"
        doc["dependencies"] = ["unknown@1"]
        self.register([*self.defs, doc], error="missing definition")
        self.assertFalse(self.cli("catalog", "list")["definitions"])
        doc["dependencies"] = ["other@1"]
        self.register(doc, error="cyclic")
        self.register([self.defs[0], dict(self.defs[-1], body=dict(self.defs[-1]["body"], file="x"))],
                      error="unknown field")
        self.register(dict(self.defs[0], provenance={"source": "", "revision": "1"}), error="provenance")
        self.register(dict(self.defs[0], id="bad@01"), error="invalid revision")
        self.register([*self.defs, definition("bad@1", "benchmark", workload="labels@1", defaults={})],
                      error="expected workload")
        self.assertFalse(self.cli("catalog", "list")["definitions"])
