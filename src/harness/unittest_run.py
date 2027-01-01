"""Host-owned runner behind `python -B -m unittest discover -s PATH -v`.

Kivuno sends the suite folder and a new report path on stdin. The report comes from
the unittest result object. Text printed by the project never reaches it. The host
derives all counts and the verdict from the recorded outcomes.
"""
from collections import Counter
import json
import os
import sys
import unittest

# The worst outcome stands when subtests or fixtures report more than one.
RANK = ("passed", "expected_failure", "skipped", "failed", "error")


class Outcomes(unittest.TextTestResult):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.active = None
        self.seen = {}
        self.repeated = []
        self.skipped_groups = set()
        self.finished = Counter()

    def startTest(self, test):
        super().startTest(test)
        self.active = test
        self.current = None

    def record(self, key, outcome):
        if key in self.seen:
            self.repeated.append((key, outcome))
        else:
            self.seen[key] = outcome

    def note(self, test, outcome):
        # A normal TestCase can itself have a method named test_case.
        parent = test.test_case if isinstance(test, unittest.case._SubTest) else test
        if parent is self.active:
            self.current = max(self.current or outcome, outcome, key=RANK.index)
        else:
            # Fixture errors can occur outside startTest / stopTest.
            self.record(parent.id(), outcome)

    def addSuccess(self, test):
        super().addSuccess(test)
        self.note(test, "passed")

    def addFailure(self, test, err):
        super().addFailure(test, err)
        self.note(test, "failed")

    def addError(self, test, err):
        super().addError(test, err)
        self.note(test, "error")

    def addSkip(self, test, reason):
        super().addSkip(test, reason)
        if isinstance(test, unittest.TestCase):
            self.note(test, "skipped")
        else:
            # `setUpClass (module.Class)` or `setUpModule (module)` stands for its tests.
            self.skipped_groups.add(test.id())

    def addExpectedFailure(self, test, err):
        super().addExpectedFailure(test, err)
        self.note(test, "expected_failure")

    def addUnexpectedSuccess(self, test):
        super().addUnexpectedSuccess(test)
        self.note(test, "failed")

    def addSubTest(self, test, subtest, err):
        super().addSubTest(test, subtest, err)
        if err is not None:
            self.note(test, "failed" if issubclass(err[0], test.failureException) else "error")

    def stopTest(self, test):
        super().stopTest(test)
        case = identity(test)
        self.finished[case] += 1
        self.record(case[0], self.current or "error")
        self.active = None


def identity(test):
    # A public ID may be arbitrary or shared across classes.
    cls = type(test)
    return test.id(), cls.__module__, cls.__qualname__


def cases(suite):
    for item in suite:
        if isinstance(item, unittest.BaseTestSuite):
            yield from cases(item)
        else:
            yield identity(item)


class Runner(unittest.TextTestRunner):
    resultclass = Outcomes
    discovered = []

    def run(self, test):
        discovered = list(cases(test))
        Runner.discovered = [key for key, _, _ in discovered]
        result = super().run(test)
        missing = Counter(discovered) - result.finished
        result.unfinished = []
        for key, module, cls in missing.elements():
            if (f"setUpModule ({module})" in result.skipped_groups or
                    f"setUpClass ({module}.{cls})" in result.skipped_groups):
                result.record(key, "skipped")
            else:
                result.unfinished.append(key)
        return result


def redirect(top, others):
    """Import project code from the tested tree, also in the processes that tests start.

    `pip install -e` puts the original checkout on the import path of every process.
    """
    found = []
    for i, path in enumerate(sys.path):
        name = path and counterpart(path, top, others)
        if name:
            sys.path[i] = os.path.normpath(os.path.join(top, name))
            found.append(sys.path[i])
    # Setuptools can map packages to folders in place of a path entry.
    for name, module in list(sys.modules.items()):
        folders = getattr(module, "MAPPING", None) if name.startswith("__editable__") else None
        for package, folder in (folders or {}).items():
            name = counterpart(folder, top, others)
            if name and os.path.basename(folder) == package:
                found.append(os.path.dirname(os.path.normpath(os.path.join(top, name))))
                sys.path.append(found[-1])
    if found:
        inherited = []
        for path in filter(None, os.environ.get("PYTHONPATH", "").split(os.pathsep)):
            name = counterpart(path, top, others)
            inherited.append(os.path.normpath(os.path.join(top, name)) if name else path)
        os.environ["PYTHONPATH"] = os.pathsep.join(dict.fromkeys(inherited + found))


def strays(top, others):
    """Project files that were imported from another checkout than the one under test."""
    for module in list(sys.modules.values()):
        # Optional modules can raise ImportError on any missing attribute.
        # Read the module namespace without invoking lazy import hooks.
        if isinstance(module, type(sys)):
            file = vars(module).get("__file__")
        else:
            file = getattr(module, "__file__", None)
        name = project_path(file, top, others) if isinstance(file, str) else None
        if name:
            yield name.replace(os.sep, "/")


def track_imports(here, spec):
    marker = os.path.join(here, "foreign-import.txt")
    if not spec["others"]:
        return marker
    args = (spec["top"], spec["others"], marker)
    watch(*args)
    # Normal Python children process sitecustomize before running the script.
    # Limit the extra path to this invocation. Let the project's own startup
    # hook run too, without leaving the host folder on the child import path.
    startup = os.path.join(here, "startup")
    os.mkdir(startup)
    helper = os.path.join(here, "import_watch.py")
    with open(os.path.join(startup, "sitecustomize.py"), "x", encoding="utf-8") as f:
        f.write(f"""import importlib.machinery, os, runpy, sys
runpy.run_path({helper!r})["watch"](*{args!r})
sys.path[:] = [p for p in sys.path if os.path.normcase(os.path.abspath(p)) != os.path.normcase({startup!r})]
original = importlib.machinery.PathFinder.find_spec("sitecustomize")
if original and original.loader:
    __file__ = original.origin
    __spec__ = original
    original.loader.exec_module(sys.modules[__name__])
""")
    inherited = os.environ.get("PYTHONPATH")
    os.environ["PYTHONPATH"] = startup + (os.pathsep + inherited if inherited else "")
    return marker


def main():
    spec = json.loads(sys.stdin.buffer.read().decode("utf-8"))
    # The host reads the log as UTF-8. Child processes keep the system encoding.
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="backslashreplace")
    here = os.path.dirname(os.path.abspath(__file__))
    # `python -m unittest` puts the working directory first, not this script's folder.
    sys.path[:] = [os.getcwd()] + [p for p in sys.path if os.path.abspath(p) != here]
    redirect(spec["top"], spec["others"])
    marker = track_imports(here, spec)
    done = unittest.main(
        module=None,
        argv=["python -m unittest", "discover", "-s", spec["path"], "-v"],
        testRunner=Runner,
        exit=False,
    )
    foreign = set(strays(spec["top"], spec["others"]))
    if os.path.exists(marker):
        with open(marker, encoding="utf-8") as f:
            foreign.add(f.read())
    report = {
        "runner": "Python " + sys.version.split()[0],
        "discovered": Runner.discovered,
        "outcomes": done.result.seen,
        "repeated": done.result.repeated,
        "unfinished": done.result.unfinished,
        "strays": sorted(foreign),
        "unverified_child": os.path.exists(os.path.join(here, "unverified-child")),
    }
    with open(spec["report"], "x", encoding="utf-8") as f:
        json.dump(report, f)
    sys.exit(not done.result.wasSuccessful())


if __name__ == "__main__":
    # Windows spawn replays this file as __mp_main__ with the project's path.
    # The host helper is only needed by the interpreter running discovery.
    # Keep the project's import_watch name available for its own modules.
    import runpy
    helper = runpy.run_path(os.path.join(os.path.dirname(__file__), "import_watch.py"))
    counterpart = helper["counterpart"]
    project_path = helper["project_path"]
    watch = helper["watch"]
    main()
