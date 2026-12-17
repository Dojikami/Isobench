"""Read one status from an operator-controlled, independently verified export.

The deployment must verify the source, export and manifest before retiring
the adapter. Keep them outside workload control. No launch or network mode.
"""
from pathlib import Path
import hashlib
import re
import runpy
import sys


def main(archive, inventory):
    chat = runpy.run_path(str(Path(__file__).with_name("chat.py")))
    require, decode = chat["require"], chat["decode"]
    message = decode(sys.stdin.buffer.readline(4097))
    require(set(message) == {"schema", "operation", "offer_sha"})
    op, sha = message["operation"], message["offer_sha"]
    require(re.fullmatch("[0-9a-f]{32}", op) and re.fullmatch("[0-9a-f]{64}", sha))
    require(message["schema"] in ("tool.status/1", "chat.status/1"))
    root = Path(archive) / op
    manifest = Path(inventory)
    require(not root.is_symlink() and not root.parent.is_symlink() and
            not manifest.is_symlink() and manifest.stat().st_size <= 4194304)
    expected = {name: digest for name, digest in decode(manifest.read_bytes()).items()
                if name.startswith(op + "/")}
    actual = {}
    for path in root.iterdir():
        require(path.is_file() and not path.is_symlink() and path.stat().st_size <= 1048576)
        actual[op + "/" + path.name] = hashlib.sha256(path.read_bytes()).hexdigest()
    require(expected == actual and expected[op + "/assign"] == sha)
    offer = decode((root / "assign").read_bytes())
    if message["schema"] == "tool.status/1":
        tool = runpy.run_path(str(Path(__file__).with_name("tool.py")))
        result = tool["status"](root, op, sha, offer["destination"])
    else:
        require(offer["schema"] == "chat.assign/1")
        result = chat["status"](root, op, sha)
    chat["send"](result)


if __name__ == "__main__":
    main(*sys.argv[1:])
