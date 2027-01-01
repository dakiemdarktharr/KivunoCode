"""Host-owned runner behind `python -B -m unittest discover -s PATH -v`.

Kivuno sends the suite folder and a new report path on stdin. The report comes from
the unittest result object. Text printed by the project never reaches it. The host
derives all counts and the verdict from the recorded outcomes.
"""
import json
import os
import sys
import unittest

# The worst outcome stands when subtests or fixtures report more than one.
RANK = ("passed", "expected_failure", "skipped", "failed", "error")


class Outcomes(unittest.TextTestResult):
    seen = {}
    skipped_groups = []

    def note(self, test, outcome):
        key = getattr(test, "test_case", test).id()
        self.seen[key] = max(self.seen.get(key, outcome), outcome, key=RANK.index)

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
            self.skipped_groups.append(test.id().partition("(")[2].rstrip(")") + ".")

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
        if test.id() not in self.seen:
            self.note(test, "error")


def ids(suite):
    for item in suite:
        if isinstance(item, unittest.TestSuite):
            yield from ids(item)
        else:
            yield item.id()


class Runner(unittest.TextTestRunner):
    resultclass = Outcomes
    discovered = []

    def run(self, test):
        Runner.discovered = list(ids(test))
        result = super().run(test)
        for key in Runner.discovered:
            if key.startswith(tuple(Outcomes.skipped_groups)):
                Outcomes.seen.setdefault(key, "skipped")
        return result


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
        name = counterpart(file, top, others) if isinstance(file, str) else None
        if name:
            yield name.replace(os.sep, "/")


def main():
    spec = json.loads(sys.stdin.buffer.read().decode("utf-8"))
    # The host reads the log as UTF-8. Child processes keep the system encoding.
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="backslashreplace")
    here = os.path.dirname(os.path.abspath(__file__))
    # `python -m unittest` puts the working directory first, not this script's folder.
    sys.path[:] = [os.getcwd()] + [p for p in sys.path if os.path.abspath(p) != here]
    redirect(spec["top"], spec["others"])
    done = unittest.main(
        module=None,
        argv=["python -m unittest", "discover", "-s", spec["path"], "-v"],
        testRunner=Runner,
        exit=False,
    )
    report = {
        "runner": "Python " + sys.version.split()[0],
        "discovered": Runner.discovered,
        "outcomes": Outcomes.seen,
        "unfinished": [i for i in Runner.discovered if i not in Outcomes.seen],
        "strays": sorted(strays(spec["top"], spec["others"])),
    }
    with open(spec["report"], "x", encoding="utf-8") as f:
        json.dump(report, f)
    sys.exit(not done.result.wasSuccessful())


if __name__ == "__main__":
    main()
