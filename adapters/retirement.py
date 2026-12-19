"""Status-only observer for independently collected workspace retirement records.

Pin this script and chat.py. The lifecycle authority must protect its records
separately from the archive, the workload and the party performing disposal.
"""
import json
from pathlib import Path
import re
import runpy
import stat
import sys


chat = runpy.run_path(str(Path(__file__).with_name("chat.py")))
require, decode, sha = chat["require"], chat["decode"], chat["sha"]


def fingerprint(value):
    return sha(json.dumps(value, sort_keys=True, separators=(",", ":"),
                          ensure_ascii=False, allow_nan=False).encode())


def checked(path, directory):
    info = path.lstat()
    require(not getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT)
    if directory:
        require(stat.S_ISDIR(info.st_mode))
    else:
        require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_size <= 4194304)


def inventory(root):
    # Never follow a path from a receipt or from the workload.
    files = {}
    remaining = 128 * 1024 * 1024

    def visit(folder, depth):
        nonlocal remaining
        require(depth <= 3)
        checked(folder, True)
        count = 0
        for item in folder.iterdir():
            count += 1
            require(re.fullmatch("[a-zA-Z0-9_-][a-zA-Z0-9_.-]{0,95}", item.name))
            if stat.S_ISDIR(item.lstat().st_mode):
                visit(item, depth + 1)
            else:
                checked(item, False)
                data = item.read_bytes()
                remaining -= len(data)
                require(remaining >= 0 and len(files) < 4096)
                files[item.relative_to(root).as_posix()] = sha(data)
        require(count > 0)

    visit(root, 0)
    return files


def verify_export(root, files, permit):
    # Reconstruct the controller's receipt using the exact manifest bytes,
    # then bind every retained object to the authorized manifest.
    manifests = [name for name in files if name.startswith("export/manifests/")]
    require(len(manifests) == 1)
    name, = manifests
    raw = (root / name).read_bytes()
    manifest = decode(raw)
    publication = manifest["publication"]
    identifier = fingerprint(["manifest/1", publication])
    require(name == f"export/manifests/{identifier}.json" and sha(raw) == files[name])
    require(permit["receipt"] == fingerprint(["verified/1", publication, identifier, sha(raw),
                                              "private_local_volume", "restricted", "operator_managed"]))
    expected = {name: sha(raw), "export/record.json": permit["record_sha"]}
    for entry in manifest["entries"]:
        expected["export/objects/" + entry["artifact"]] = entry["sha256"]
    require({k: v for k, v in files.items() if k.startswith("export/")} == expected)


def observe(query, control, retained):
    require(set(query) == {"schema", "operation", "assignment", "request_sha",
                           "run", "ownership", "instance_sha"})
    instance = query["instance_sha"]
    require(query["schema"] == "execution.status/2" and re.fullmatch("[0-9a-f]{64}", instance))
    for root in (control, retained):
        require(root.is_absolute() and ".." not in root.parts)
        for folder in (root, *root.parents):
            checked(folder, True)
    require(control != retained and control not in retained.parents and retained not in control.parents)
    path = control / (instance + ".json")
    checked(path, False)
    data = path.read_bytes()
    source = decode(data)
    require(source["schema"] == "execution.ceased/2" and "source_sha" not in source)
    require(all(source[k] == v for k, v in query.items() if k != "schema"))
    # An unapproved disappearance has no disposition or archive proof.
    if "retirement" in source:
        proof = source["retirement"]
        root = retained / instance
        files = inventory(root)
        require(fingerprint(files) == proof["inventory_sha"])
        require("authorization.json" in files and any(k.startswith("evidence/") for k in files))
        raw = (root / "authorization.json").read_bytes()
        require(sha(raw) == files["authorization.json"])
        permit = decode(raw)
        require(permit.pop("authorization") == proof["authorization"] == fingerprint(permit))
        require(permit["schema"] == "retirement/1")
        require(all(permit[k] == source[k] for k in ("run", "operation", "instance_sha")))
        if permit["decision"] == "verified_export":
            verify_export(root, files, permit)
        else:
            require(permit["decision"] == "rejected_disposal" and
                    not any(k.startswith("export/") for k in files))
    return dict(source, source_sha=sha(data))


if __name__ == "__main__":
    query = decode(sys.stdin.buffer.readline(4097))
    kind = query["schema"]
    if kind in ("chat.status/1", "tool.status/1"):
        result = dict(schema=kind.replace("status", "unknown"), offer_sha=query["offer_sha"])
    else:
        try:
            result = observe(query, *map(Path, sys.argv[1:]))
        except (OSError, ValueError, TypeError, KeyError, RecursionError):
            result = dict(schema="execution.unknown/2")
    chat["send"](chat["encode"](result))
