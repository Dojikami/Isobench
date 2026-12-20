"""Local scripted tests only. Replace the guest container with a child process."""
import json
import os
from pathlib import Path
import subprocess
import sys

broker, root, executor, images, run, op, instance, *position = sys.argv[1:]
if position and position != [instance[0]]:
    # Synthetic inventory encodes the expected position in its first digit.
    raise SystemExit("guest position mismatch")
sys.path.insert(0, str(Path(broker).parent))
import session

images = json.loads(images)
folder = Path(root) / ("guest-" + instance)
folder.mkdir()


class Synthetic:
    def __init__(self, image):
        self.argv = images[image]

    def launch(self, directory, stopped, mark):
        session.require(not stopped.is_set())
        env = {k: os.environ[k] for k in ("SYSTEMROOT",) if k in os.environ}
        env.update(TEMP=str(folder), TMP=str(folder), TMPDIR=str(folder))
        self.child = subprocess.Popen([sys.executable, "-I", "-B", *self.argv],
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                      cwd=directory, env=env)
        return self.child

    def confirm(self):
        session.require(self.child.returncode == 0)

    def stop(self):
        self.child.kill()


class Desktop(session.Container):
    """Separate test deployment on the local Docker Desktop Linux engine."""
    def __init__(self, image):
        session.require(self.command("context", "show") == "desktop-linux")
        self.verify_image(image)

    @staticmethod
    def source_matches(source, directory):
        # Desktop may report the Linux VM's translation of the Windows bind.
        if os.name == "nt" and directory.drive:
            path = directory.drive[0].lower() + directory.as_posix()[2:]
            if source in ("/run/desktop/mnt/host/" + path, "/host_mnt/" + path):
                return True
        return session.Container.source_matches(source, directory)


def select(image):
    return Desktop(image) if images[image] == "desktop-linux" else Synthetic(image)


try:
    session.run(dict(run=run, operation=op, instance_sha=instance, environment_sha="d"*64,
                     executor=executor, images=images), folder, select)
except Exception as exc:
    (folder / "error").write_text(repr(exc))
    raise
