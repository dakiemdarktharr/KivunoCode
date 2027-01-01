"""Remember project code executed from another checkout, even after unloading."""

import os
import sys


def real(path):
    return os.path.normcase(os.path.realpath(path))


def counterpart(path, top, others):
    """The name in the tested tree `top` of a path in another checkout, if it exists there."""
    path = real(path)
    if path == real(top) or path.startswith(real(top) + os.sep):
        return None
    for other in map(real, others):
        name = os.path.relpath(path, other) if (path + os.sep).startswith(other + os.sep) else None
        # A virtual environment in the original checkout has no counterpart.
        if name and os.path.exists(os.path.join(top, name)):
            return name
    return None


def watch(top, others, marker):
    if not others:
        return
    seen = set()

    def record(event, args):
        if event != "exec":
            return
        file = args[0].co_filename
        if not os.path.isabs(file) or file in seen:
            return
        seen.add(file)
        name = counterpart(file, top, others)
        if name:
            # One counterexample from any interpreter disqualifies the run.
            try:
                with open(marker, "x", encoding="utf-8") as out:
                    out.write(name.replace(os.sep, "/"))
            except FileExistsError:
                pass

    sys.addaudithook(record)
