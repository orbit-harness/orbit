"""POSIX storage kernel: path guards, advisory flock, atomic replace, snapshot/update."""

from contextlib import contextmanager
import hashlib
import math
import os
from pathlib import Path
import re
import stat
import tempfile
import time

try:
    import fcntl
except ImportError:
    fcntl = None

from .claims import parse_claims
from .errors import LOCKS_DIR, MAX_BYTES, ROOT_INDEX, SHARED, STATE_DIR, TASKS_INDEX, CoordinationError
from .templates import _render_tasks_index
from .validation import check_task, revision


class BaseStore:
    def _get_fcntl(self):
        return fcntl

    def __init__(self, root, timeout=2):
        if self._get_fcntl() is None or not hasattr(os, "O_NOFOLLOW"):
            raise CoordinationError("local POSIX filesystem support is required; unsupported platform")
        self.root = Path(root).expanduser().absolute()
        if self.root != self.root.resolve():
            raise CoordinationError("use the real canonical root, without symlinks or dot segments")
        if not math.isfinite(timeout) or not 0 <= timeout <= 30:
            raise CoordinationError("lock timeout must be between 0 and 30 seconds")
        self.timeout = timeout
        # Do not silently resolve aliases: every writer must use the same real root.
        for path in (*reversed(self.root.parents), self.root):
            if path.is_symlink() or not path.is_dir():
                raise CoordinationError("coordination root and its parents must be real directories")
        self.device = self.root.stat().st_dev

    def target(self, name):
        valid = name in (ROOT_INDEX, SHARED, TASKS_INDEX)
        match = re.fullmatch(rf"{re.escape(STATE_DIR)}/tasks/([^/]+)/state\.md", name)
        if match:
            check_task(match[1])
            valid = True
        if not valid:
            raise CoordinationError(
                f"target must be {ROOT_INDEX}, {SHARED}, "
                f"{TASKS_INDEX}, or {STATE_DIR}/tasks/<task_id>/state.md"
            )
        return self.safe_path(name)

    def safe_path(self, relative, create_parents=False):
        path = self.root
        parts = Path(relative).parts
        if Path(relative).is_absolute() or any(p in (".", "..") for p in parts):
            raise CoordinationError("unsafe relative path")
        for index, part in enumerate(parts):
            path = path / part
            if path.is_symlink():
                raise CoordinationError("symlink destinations and parents are not supported")
            if not path.exists():
                if create_parents and index < len(parts) - 1:
                    path.mkdir(mode=0o700, exist_ok=True)
                else:
                    continue
            info = path.lstat()
            if info.st_dev != self.device:
                raise CoordinationError("coordination paths cannot cross mounts")
            if index < len(parts) - 1 and not stat.S_ISDIR(info.st_mode):
                raise CoordinationError("non-directory parent")
            if index == len(parts) - 1 and (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1):
                raise CoordinationError("target must be a regular, non-hardlinked file")
        return path

    def read(self, name):
        path = self.target(name)
        try:
            fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
        except FileNotFoundError:
            return None
        with os.fdopen(fd, "rb") as stream:
            if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
                raise CoordinationError("not a regular file")
            content = stream.read(MAX_BYTES + 1)
        if len(content) > MAX_BYTES:
            raise CoordinationError("board exceeds 2 MiB limit")
        content.decode("utf-8")
        return content

    @contextmanager
    def lock(self, name):
        mod_fcntl = self._get_fcntl()
        if mod_fcntl is None:
            raise CoordinationError("OS advisory locking requires POSIX; unsupported platform")
        self.target(name)
        key = hashlib.sha256(name.encode()).hexdigest()
        path = self.safe_path(f"{LOCKS_DIR}/{key}.lock", create_parents=True)
        fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
        try:
            info = os.fstat(fd)
            if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
                raise CoordinationError("unsafe lock file")
            deadline = time.monotonic() + self.timeout
            while True:
                try:
                    mod_fcntl.flock(fd, mod_fcntl.LOCK_EX | mod_fcntl.LOCK_NB)
                    break
                except BlockingIOError:
                    if time.monotonic() >= deadline:
                        raise CoordinationError("coordination lock busy; retry later", 4)
                    time.sleep(0.01)
            yield
        finally:
            os.close(fd)  # Closing releases flock; never unlink the persistent lock file.

    def replace(self, name, content):
        self.target(name)
        path = self.safe_path(name, create_parents=True)
        if len(content) > MAX_BYTES:
            raise CoordinationError("board exceeds 2 MiB limit")
        mode = stat.S_IMODE(path.stat().st_mode) if path.exists() else 0o600
        fd, temporary = tempfile.mkstemp(prefix=".coord-", dir=path.parent)
        try:
            with os.fdopen(fd, "wb") as stream:
                os.fchmod(stream.fileno(), mode)
                stream.write(content)
                stream.flush()
                os.fsync(stream.fileno())
            self.target(name)
            os.replace(temporary, path)
            directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
            try:
                os.fsync(directory)
            finally:
                os.close(directory)
        finally:
            if os.path.exists(temporary):
                os.unlink(temporary)

    def _ensure_tasks_index(self):
        if self.read(TASKS_INDEX) is not None:
            return False
        with self.lock(TASKS_INDEX):
            if self.read(TASKS_INDEX) is not None:
                return False
            self.replace(TASKS_INDEX, _render_tasks_index().encode("utf-8"))
            return True

    def snapshot(self, name):
        content = self.read(name)
        if name == SHARED and content is not None:
            parse_claims(content.decode())
        return {"revision": revision(content), "content": None if content is None else content.decode()}

    def update(self, name, expected, content):
        encoded = content.encode("utf-8")
        if len(encoded) > MAX_BYTES:
            raise CoordinationError("board exceeds 2 MiB limit")
        with self.lock(name):
            previous = self.read(name)
            if revision(previous) != expected:
                raise CoordinationError("stale revision; snapshot again and merge, do not retry unchanged", 3)
            if name == SHARED:
                old_claims = [] if previous is None else parse_claims(previous.decode())
                if parse_claims(content) != old_claims:
                    raise CoordinationError("generic update cannot change claims; use claim, annotate or release")
            if previous != encoded:
                self.replace(name, encoded)
        return {"revision": revision(encoded), "changed": previous != encoded}
