"""Remember project code executed from another checkout, even after unloading."""

import importlib.machinery
import os
import re
import sys


def real(path):
    return os.path.normcase(os.path.realpath(path))


def project_path(path, top, others):
    """Find code from a different checkout, including files moved or removed here."""
    path = real(path)
    top = real(top)
    if path == top or path.startswith(top + os.sep):
        return None
    for other in map(real, others):
        if path != other and not path.startswith(other + os.sep):
            continue
        name = os.path.relpath(path, other)
        # A venv can live inside the original checkout. Check its actual
        # layout and marker, not the name the user chose for the folder.
        folder = other
        interpreter = ("Scripts", "python.exe") if os.name == "nt" else ("bin", "python")
        for part in name.split(os.sep):
            if (
                part.lower() in ("lib", "lib64", "scripts", "bin")
                and os.path.isfile(os.path.join(folder, "pyvenv.cfg"))
                and os.path.isfile(os.path.join(folder, *interpreter))
                and not os.path.exists(os.path.join(top, name))
            ):
                return None
            folder = os.path.join(folder, part)
        return name
    return None


def counterpart(path, top, others):
    """Redirect only paths that also exist in the tested checkout."""
    name = project_path(path, top, others)
    return name if name and os.path.exists(os.path.join(top, name)) else None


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
        if arg == "-":
            break
        if arg == "--" or not arg.startswith("-"):
            script = os.fsdecode(next(options, "")) if arg == "--" else arg
            break
        if arg == "--check-hash-based-pycs":
            next(options, None)
            continue
        # Short options can be grouped. c/m end option parsing, and W/X
        # take the rest of this argument or the following argument as data.
        flags, *operand = re.split(r"([cmWX])", arg[1:], maxsplit=1)
        if "E" in flags or "I" in flags:
            paths = []
            watched = False
        if "S" in flags:
            watched = False
        if operand:
            option, value = operand
            if option in ("c", "m"):
                break
            if not value:
                next(options, None)
    if watched:
        # A project can prepend another sitecustomize module or package.
        # Resolve search entries from the child's cwd without importing it.
        earlier = [os.path.abspath(os.path.join(cwd, p)) for p in paths[:paths.index(startup)]]
        if not earlier:
            return False
        spec = importlib.machinery.PathFinder.find_spec("sitecustomize", earlier)
        if spec is None or spec.loader is None:
            return False
    # All relative paths are interpreted in the child's working directory.
    locations = [cwd, *(os.path.join(cwd, p) for p in paths if p)]
    if script:
        locations.append(os.path.join(cwd, script))
    return any(project_path(path, top, others) for path in locations)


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
        if not file or (file.startswith("<") and file.endswith(">")):
            return
        # SourceFileLoader and runpy can retain a relative filename. Resolve
        # it here, before the caller changes directory or unloads the module.
        file = os.path.abspath(file)
        if file in seen:
            return
        seen.add(file)
        name = project_path(file, top, others)
        if name:
            # One counterexample from any interpreter disqualifies the run.
            try:
                with open(marker, "x", encoding="utf-8") as out:
                    out.write(name.replace(os.sep, "/"))
            except FileExistsError:
                pass

    sys.addaudithook(record)
