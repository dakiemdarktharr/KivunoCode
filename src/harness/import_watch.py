"""Remember project code executed from another checkout, even after unloading."""

import os
import re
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


def unverified_child(args, startup, top, others):
    """Notice direct Python launches that cannot load the child import hook.

    Do not change the child's command, environment or working directory.
    Only the interpreter options and script path matter, never the code after -c.
    """
    executable, command, cwd, env = args
    # subprocess audits a Windows command line or a list on POSIX.
    if isinstance(command, str):
        command = [s.strip('"') for s in re.findall(r'"[^"]*"|\S+', command)]
    if not command:
        return False
    name = os.path.basename(os.fsdecode(executable or command[0]))
    if not re.fullmatch(r"pythonw?(?:\d+(?:\.\d+)?)?(?:\.exe)?", name, re.I):
        return False
    cwd = os.fsdecode(cwd) if cwd else os.getcwd()
    if env is not None and os.name == "nt":
        # A custom dict can preserve mixed case even though Windows treats
        # these as the same key. Do not change the child's environment.
        values = [env[k] for k in env if k.upper() == "PYTHONPATH"]
    else:
        values = [(os.environ if env is None else env).get("PYTHONPATH", "")]
    paths = [p for value in values for p in value.split(os.pathsep)]
    watched = len(values) == 1 and startup in paths
    script = None
    options = iter(command[1:])
    for item in options:
        arg = os.fsdecode(item)
        if arg in ("-c", "-m", "-"):
            break
        if arg in ("-W", "-X", "--check-hash-based-pycs"):
            next(options, None)
        elif arg == "--" or not arg.startswith("-"):
            script = os.fsdecode(next(options, "")) if arg == "--" else arg
            break
        elif re.fullmatch(r"-[a-zA-Z]+", arg):
            if "E" in arg or "I" in arg:
                paths = []
                watched = False
            if "S" in arg:
                watched = False
    if watched:
        return False
    # All relative paths are interpreted in the child's working directory.
    locations = [cwd, *(os.path.join(cwd, p) for p in paths if p)]
    if script:
        locations.append(os.path.join(cwd, script))
    return any(counterpart(path, top, others) for path in locations)


def watch(top, others, marker):
    if not others:
        return
    seen = set()
    here = os.path.dirname(marker)
    startup = os.path.join(here, "startup")

    def record(event, args):
        if event == "subprocess.Popen" and unverified_child(args, startup, top, others):
            # An unobserved child is not evidence of an actual foreign import.
            with open(os.path.join(here, "unverified-child"), "a"):
                pass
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
