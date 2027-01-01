//! Regression tests for the host evidence gate. They run whole workflows with fixture
//! provider replies, real temporary Git worktrees and the real python, node and cargo.
//! Requests are JSON so that this file also compiles against older revisions.
use crate::{engine::*, project::*, provider::*, *};
use serde_json::json;
use std::io::Write;

struct Lab {
    tmp: tempfile::TempDir,
    team: Vec<Account>,
}
impl Lab {
    fn new(files: &[(&str, &str)]) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let lab = Self {
            tmp,
            team: ["primary", "worker"]
                .map(|id| Account {
                    kind: "fixture".into(),
                    id: id.into(),
                    online: true,
                    ..Default::default()
                })
                .into(),
        };
        let root = lab.root();
        for (name, text) in files.iter().chain(&[("README.md", "fixture\n")]) {
            let file = root.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        // No network. A push attempt reaches this command and fails.
        for args in [
            &["init"][..],
            &["config", "user.name", "test"],
            &["config", "user.email", "test@example.org"],
            &["config", "ssh.variant", "simple"],
            &["config", "core.sshCommand", "exit 1 #"],
            &["remote", "add", "origin", "git@github.com:org/repo.git"],
            &["add", "."],
            &["commit", "-m", "base"],
        ] {
            git(&root, args).unwrap();
        }
        lab
    }
    // Spaces and accents occur in Windows profile paths.
    fn base(&self) -> PathBuf {
        self.tmp.path().join("thư mục runs")
    }
    fn root(&self) -> PathBuf {
        self.base().join("src")
    }
    fn run(&self, id: &str, request: V) -> Result<()> {
        self.run_in(&self.root(), id, request)
    }
    fn run_in(&self, root: &Path, id: &str, request: V) -> Result<()> {
        self.watched(root, id, request, &AtomicBool::new(false), Arc::new(|_| {}))
    }
    fn watched(
        &self,
        root: &Path,
        id: &str,
        request: V,
        stop: &AtomicBool,
        ui: SendUi,
    ) -> Result<()> {
        let mut v = json!({"goal":"do work","mode":"code","accounts":["primary","worker"]});
        for (key, value) in request.as_object().unwrap() {
            v[key] = value.clone();
        }
        let dir = self.base().join(id);
        fs::create_dir(&dir)?;
        execute(
            root,
            &serde_json::from_value(v)?,
            &self.team,
            Journal::new(dir, ui),
            stop,
        )
    }
    fn event(&self, id: &str, tag: &str) -> V {
        events(&self.base().join(id))
            .into_iter()
            .rfind(|e| e["id"] != "review" && e["tag"] == tag)
            .unwrap_or_default()
    }
    fn counts(&self, id: &str) -> V {
        self.event(id, "check")["meta"]["counts"].clone()
    }
    /// The run must stop on the host check, before the workflow reports completion.
    fn rejected(&self, id: &str, request: V, reason: &str) -> V {
        let result = self.run(id, request);
        let error = result.expect_err("unqualified evidence was accepted");
        assert!(error.to_string().contains(reason), "{error}");
        assert_eq!(self.event(id, "complete"), V::Null);
        let check = self.event(id, "check");
        assert_eq!(check["meta"]["qualified"], false, "{check}");
        assert!(string(&check["text"]).starts_with("NOT VERIFIED"));
        self.counts(id)
    }
}
/// A goal that makes the fixture worker propose exactly these edits.
fn edits(list: V) -> String {
    format!("<edits>{list}</edits>")
}
fn case(body: &str) -> String {
    format!("import os, sys, unittest\nclass T(unittest.TestCase):\n{body}")
}
const PASS: &str = "    def test_ok(self): self.assertEqual(1 + 1, 2)\n";
const SKIP: &str = "    @unittest.skip('later')\n    def test_skip(self): self.fail()\n";
const FOLDER: &str = "skills/megazerg/tests";
const FILE: &str = "skills/megazerg/tests/test_sample.py";

/// The script of the window, against a stand-in for the page.
#[test]
fn page_script() {
    let out = command("node")
        .args(["--test", "ui/app.test.mjs"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}
#[test]
fn python_empty_root() {
    // Root discovery does not reach this folder. Python 3.10 and 3.11 still exit 0.
    let lab = Lab::new(&[(FILE, &case(PASS))]);
    let counts = lab.rejected("1", json!({"suite":"python"}), "No tests discovered in .");
    assert_eq!(counts["discovered"], 0);
}
#[test]
fn python_explicit_folder() -> Result<()> {
    let lab = Lab::new(&[(FILE, &case(PASS))]);
    lab.run(
        "1",
        json!({"suite":"python","suite_path":FOLDER,"required":["test_sample.T.test_ok"]}),
    )?;
    assert_eq!(
        lab.counts("1"),
        json!({"discovered":1,"executed":1,"passed":1,"failed":0,"errors":0,"skipped":0,"expected_failures":0,"not_run":0})
    );
    let check = lab.event("1", "check");
    let tree = git(&lab.base().join("1/work"), &["write-tree"])?;
    assert_eq!(check["meta"]["qualified"], true);
    assert_eq!(check["meta"]["tree"], tree);
    assert_eq!(
        check["meta"]["command"],
        "python -B -m unittest discover -s skills/megazerg/tests -v"
    );
    assert_eq!(
        lab.event("1", "complete")["meta"]["verification"],
        "functional"
    );
    let saved: V = serde_json::from_slice(&fs::read(lab.base().join("1/check.json"))?)?;
    assert_eq!(saved["outcomes"]["test_sample.T.test_ok"], "passed");
    Ok(())
}
#[test]
fn python_failures() {
    let fail = "    def test_bad(self): self.fail()\n    def test_error(self): 1/0\n";
    let lab = Lab::new(&[(FILE, &case(&format!("{PASS}{fail}")))]);
    let counts = lab.rejected(
        "1",
        json!({"suite":"python","suite_path":FOLDER}),
        "1 failed, 1 errors",
    );
    assert_eq!(
        (&counts["passed"], &counts["executed"]),
        (&json!(1), &json!(3))
    );
}
#[test]
fn python_all_skipped() {
    let lab = Lab::new(&[(FILE, &case(SKIP))]);
    let counts = lab.rejected(
        "1",
        json!({"suite":"python","suite_path":FOLDER}),
        "None of the 1 tests ran",
    );
    assert_eq!(
        (&counts["skipped"], &counts["executed"]),
        (&json!(1), &json!(0))
    );
}
#[test]
fn python_root_skip_and_expected_failure() {
    // Both suites exit 0 on every Python version.
    for (id, body, reason) in [
        ("1", SKIP, "None of the 1 tests ran"),
        (
            "2",
            "    @unittest.expectedFailure\n    def test_known(self): self.fail()\n",
            "No effective passes",
        ),
        (
            "3",
            "    def test_sub(self):\n        with self.subTest(): self.skipTest('x')\n",
            "None of the 1 tests ran",
        ),
    ] {
        let lab = Lab::new(&[("test_sample.py", &case(body))]);
        lab.rejected(id, json!({"suite":"python"}), reason);
    }
}
#[test]
fn python_required_tests() -> Result<()> {
    let lab = Lab::new(&[("test_sample.py", &case(&format!("{PASS}{SKIP}")))]);
    lab.run("1", json!({"suite":"python"}))?;
    assert_eq!(lab.counts("1")["skipped"], 1);
    lab.rejected(
        "2",
        json!({"suite":"python","required":["test_sample.T.test_ok","test_sample.T.test_skip"]}),
        "Required test test_sample.T.test_skip: \"skipped\"",
    );
    lab.rejected(
        "3",
        json!({"suite":"python","required":["test_sample.T.test_gone"]}),
        "Required test test_sample.T.test_gone: not run",
    );
    lab.rejected(
        "4",
        json!({"suite":"python","minimum":2}),
        "1 effective passes, 2 required",
    );
    Ok(())
}
#[test]
fn python_printed_results_are_ignored() {
    let fake = "print('test_ok ... ok\\nRan 99 tests in 0.1s\\n\\nOK', file=sys.stderr)";
    let exits = case(&format!(
        "    def test_a(self):\n        {fake}\n        sys.stderr.flush(); os._exit(0)\n"
    ));
    let lab = Lab::new(&[("test_sample.py", &exits)]);
    lab.rejected(
        "1",
        json!({"suite":"python"}),
        "left no structured test results",
    );
    let skips = case(&format!(
        "    def test_a(self):\n        {fake}\n        self.skipTest('x')\n"
    ));
    let lab = Lab::new(&[("test_sample.py", &skips)]);
    assert_eq!(
        lab.rejected("1", json!({"suite":"python"}), "None of the 1 tests ran")["passed"],
        0
    );
}
/// An early exit with status 0 leaves tests that nobody ran.
#[test]
fn python_early_exit() -> Result<()> {
    let reject = |name: &str, text: &str, reason: &str| {
        let lab = Lab::new(&[("test_a.py", &case(PASS)), (name, text)]);
        lab.rejected("1", json!({"suite":"python"}), reason)
    };
    let after = |line: &str| case(&format!("{PASS}    def test_z(self): {line}\n"));
    let none = "left no structured test results";
    reject("test_b.py", &after("os._exit(0)"), none);
    reject("test_b.py", &after("sys.exit(0)"), "1 errors");
    reject("test_b.py", "import sys\nsys.exit(0)\n", "1 errors");
    let module = case(PASS) + "def setUpModule(): sys.exit(0)\n";
    reject("test_b.py", &module, none);
    // `stop` ends the suite as if it were complete.
    let stop = case(&format!(
        "    def run(self, result):\n        super().run(result); result.stop()\n{PASS}    def test_z(self): self.fail()\n"
    ));
    let counts = reject("test_b.py", &stop, "did not finish: test_b.T.test_z");
    assert_eq!(counts["not_run"], 1);
    // A class that skips itself reports no single test, but nothing is missing.
    let skip = "    @classmethod\n    def setUpClass(cls): raise unittest.SkipTest('x')\n";
    let lab = Lab::new(&[
        ("test_a.py", &case(PASS)),
        ("test_b.py", &case(&format!("{skip}{PASS}"))),
    ]);
    lab.run("1", json!({"suite":"python"}))?;
    let counts = lab.counts("1");
    assert_eq!(
        (
            &counts["discovered"],
            &counts["skipped"],
            &counts["not_run"]
        ),
        (&json!(2), &json!(1), &json!(0))
    );
    Ok(())
}
#[test]
fn node_early_exit() -> Result<()> {
    let head = "const {test} = require('node:test');\ntest('one', () => {});\n";
    let bad = "test('bad', () => { throw 1; });\n";
    let wait = "await new Promise(r => setTimeout(r, 50));";
    let good = ("checks/good.js", head);
    for (name, text) in [
        (
            "test",
            format!("{head}test('two', () => process.exit(0));\n{bad}"),
        ),
        (
            "later",
            format!("{head}test('two', async () => {{ {wait} process.exit(0); }});\n{bad}"),
        ),
        ("top", format!("{head}{bad}process.exit(0);\n")),
        ("first", format!("process.exit(0);\n{head}{bad}")),
        (
            "comment",
            format!("// node:test\nprocess.exit(0);\n{head}{bad}"),
        ),
        (
            "quoted",
            format!("const url = 'https://local/'; process.exit(0); {head}{bad}"),
        ),
        (
            "pattern",
            format!("const re = /[/*]/; process.exit(0); {head}{bad} /* end */"),
        ),
        (
            "return_pattern",
            format!("function f() {{ return /b[/*]/; }} process.exit(0); {head}{bad} /* end */"),
        ),
        (
            "ratio",
            format!("const a=3,b=2; const c=a/b; // node:test\nprocess.exit(0); {head}{bad}"),
        ),
    ] {
        let file = format!("checks/{name}.js");
        let lab = Lab::new(&[good, (&file, &text)]);
        lab.rejected(
            "1",
            json!({"suite":"node","suite_path":"checks"}),
            &format!("did not finish: {file}"),
        );
    }
    // A helper has no tests, and a script that a test starts can end as it likes.
    let start = "test('child', () => require('child_process').execFileSync(process.execPath, [require('path').join(__dirname, 'helper.js')]));\n";
    let lab = Lab::new(&[
        ("checks/good.js", &format!("{head}{start}")),
        ("checks/helper.js", "process.exit(0);\n"),
    ]);
    lab.run("1", json!({"suite":"node","suite_path":"checks"}))
}
#[test]
fn cargo_early_exit() {
    let lab = Lab::new(&[
        (
            "Cargo.toml",
            "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        (
            "Cargo.lock",
            "version = 4\n\n[[package]]\nname = \"sample\"\nversion = \"0.1.0\"\n",
        ),
        // One thread, so that the first test has a result before the second ends the run.
        (".cargo/config.toml", "[env]\nRUST_TEST_THREADS = \"1\"\n"),
        (
            "src/lib.rs",
            "#[test]\nfn a() {}\n#[test]\nfn b() { std::process::exit(0) }\n#[test]\nfn c() { panic!() }\n",
        ),
    ]);
    let counts = lab.rejected(
        "1",
        json!({"suite":"cargo"}),
        "2 discovered tests did not finish: sample::b, sample::c",
    );
    assert_eq!(
        (&counts["discovered"], &counts["passed"], &counts["not_run"]),
        (&json!(3), &json!(1), &json!(2))
    );
}
/// `pip install -e` puts the original checkout on the import path.
#[test]
fn python_original_checkout() {
    let test = r#"import subprocess, sys, unittest
git = ["git", "rev-parse", "--path-format=absolute", "--git-common-dir"]
top = subprocess.check_output(git, text=True, encoding="utf-8").strip()[: -len("/.git")]
sys.path.append(top + "/src")
import sample
class T(unittest.TestCase):
    def test_one(self): self.assertEqual(sample.one(), 1)
"#;
    let lab = Lab::new(&[
        ("src/sample/__init__.py", "def one(): return 1\n"),
        ("tests/test_sample.py", test),
    ]);
    let goal = edits(json!([
        {"path":"src/sample/__init__.py","find":"return 1","replace":"return 2"}
    ]));
    lab.rejected(
        "1",
        json!({"goal":goal,"suite":"python","suite_path":"tests"}),
        "from another checkout",
    );
}
/// Run each correct project and name the ones that are refused.
fn accepted(cases: Vec<(&str, Lab, V)>) {
    let mut refused = vec![];
    for (name, lab, request) in cases {
        if let Err(e) = lab.run("1", request) {
            refused.push(format!("{name}: {e}"));
        }
    }
    assert!(refused.is_empty(), "{}", refused.join("\n\n"));
}
#[test]
fn cargo_project_settings() {
    let manifest = "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    let harness = format!("{manifest}[[test]]\nname = \"own\"\nharness = false\n");
    let lock = "version = 4\n\n[[package]]\nname = \"sample\"\nversion = \"0.1.0\"\n";
    let unit = "#[test]\nfn unit() {}\n";
    let args = "/// ```\n/// assert_eq!(std::env::args().count(), 1);\n/// ```\npub fn a() {}\n#[test]\nfn unit() {}\n";
    let own = "fn main() { assert_eq!(std::env::args().count(), 1); }\n";
    let host = command("rustc").arg("-vV").output().unwrap().stdout;
    let host = String::from_utf8(host).unwrap();
    let host = host.lines().find_map(|l| l.strip_prefix("host: ")).unwrap();
    let runner = format!("[target.{host}]\nrunner = 'cmd /c call'\n");
    let shared = tempfile::tempdir().unwrap();
    let elsewhere = shared.path().join("build");
    let build = format!("[build]\nbuild-dir = {}\n", json!(elsewhere));
    let lab = |manifest: &str, code: &str, more: &[(&str, &str)]| {
        let mut files = vec![("Cargo.toml", manifest), ("src/lib.rs", code)];
        files.extend(more);
        Lab::new(&files)
    };
    let request = json!({"suite":"cargo","required":["sample::unit"]});
    let locked = ("Cargo.lock", lock);
    accepted(vec![
        (
            "runner",
            lab(manifest, unit, &[locked, (".cargo/config.toml", &*runner)]),
            request.clone(),
        ),
        (
            "doctest arguments",
            lab(manifest, args, &[locked]),
            request.clone(),
        ),
        (
            "own harness",
            lab(&harness, unit, &[locked, ("tests/own.rs", own)]),
            request.clone(),
        ),
        (
            "ignored lock file",
            lab(manifest, unit, &[(".gitignore", "Cargo.lock\n")]),
            request.clone(),
        ),
        (
            "build folder",
            lab(manifest, unit, &[locked, (".cargo/config.toml", &*build)]),
            request,
        ),
    ]);
    // Another checkout can leave its own test program in a shared folder.
    assert!(!elsewhere.exists());
}
#[test]
fn python_child_processes() -> Result<()> {
    // The child uses the system encoding, as it does outside of Kivuno.
    let plain = r#"import os, subprocess, sys, unittest
class T(unittest.TestCase):
    def test_child(self):
        self.assertNotIn("PYTHONIOENCODING", os.environ)
        open("left.txt", "w").close()
"#;
    let lab = Lab::new(&[("test_sample.py", plain)]);
    lab.run("1", json!({"suite":"python"}))?;
    // A file that the tests left does not block the next run.
    lab.run(
        "2",
        json!({"suite":"python","parent":"1","goal":adds("a.txt")}),
    )?;
    assert!(!lab.base().join("1/work/left.txt").exists());
    Ok(())
}
/// An editable install puts the original `src` on the path of every Python process.
#[test]
fn python_path_of_another_checkout() {
    let runner = include_str!("harness/unittest_run.py");
    let tmp = tempfile::tempdir().unwrap();
    let (other, top) = (tmp.path().join("other"), tmp.path().join("top"));
    for (dir, value) in [(&other, 1), (&top, 2)] {
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/sample.py"), format!("value = {value}\n")).unwrap();
    }
    let test = r#"import subprocess, sys, unittest
from unittest import mock
class T(unittest.TestCase):
    def test_child(self):
        code = "import sample; print(sample.value)"
        self.assertEqual(subprocess.check_output([sys.executable, "-c", code]).strip(), b"2")
    def test_import(self):
        with mock.patch.dict(sys.modules):
            import sample
            self.assertEqual(sample.value, 2)
"#;
    fs::write(top.join("test_sample.py"), test).unwrap();
    fs::write(tmp.path().join("run.py"), runner).unwrap();
    fs::write(
        tmp.path().join("import_watch.py"),
        include_str!("harness/import_watch.py"),
    )
    .unwrap();
    let report = tmp.path().join("report.json");
    let mut child = command("python")
        .arg(tmp.path().join("run.py"))
        .current_dir(&top)
        .env("PYTHONPATH", other.join("src"))
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let spec = json!({"path":".","report":report,"top":top,"others":[other]});
    write!(child.stdin.take().unwrap(), "{spec}").unwrap();
    assert!(child.wait().unwrap().success());
    let report: V = serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
    assert_eq!(report["strays"], json!([]));
}
#[test]
fn node_expected_failure_event_is_never_a_pass() {
    // Cover this reporter event even on runtimes that cannot generate it yet.
    let script = r#"
        import report from './src/harness/node_reporter.mjs';
        const data = { name: 'adds', file: 'checks/a.js', nesting: 0, expectFailure: true };
        const events = [{ type: 'test:start', data }, { type: 'test:pass', data }];
        for await (const result of report(events)) process.stdout.write(result);
    "#;
    let out = command("node")
        .args(["--input-type=module", "-e", script])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: V = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        report["outcomes"],
        json!({"checks/a.js > adds": "expected_failure"})
    );
}
#[test]
fn node_outcomes_and_names() {
    let head = "const {test} = require('node:test');\n";
    let wrong =
        format!("{head}test('adds', {{expectFailure: true}}, () => {{ throw new Error(); }});\n");
    let lab = Lab::new(&[("checks/a.js", &wrong)]);
    let request = json!({"suite":"node","suite_path":"checks"});
    // Node 22 treats this as a regular failure. Runtimes that implement
    // expectFailure report a pass with the flag set. Neither is a real pass.
    let native = command("node")
        .current_dir(lab.root())
        .args(["--test", "checks/a.js"])
        .output()
        .unwrap();
    let counts = lab.rejected("1", request.clone(), "No effective passes");
    assert_eq!(counts["passed"], 0);
    match native.status.code() {
        Some(0) => {
            assert_eq!(counts["expected_failures"], 1);
            assert_eq!(counts["failed"], 0);
        }
        Some(1) => {
            assert_eq!(counts["expected_failures"], 0);
            assert_eq!(counts["failed"], 1);
        }
        code => panic!("Unexpected Node status {code:?}"),
    }
    let named = format!("{head}test(__filename, () => {{}});\n");
    accepted(vec![(
        "named like its file",
        Lab::new(&[("checks/a.js", &named)]),
        request,
    )]);
    // The records folder can be reached through a junction, where Node reports real paths.
    let lab = Lab::new(&[("checks/a.js", &format!("{head}test('one', () => {{}});\n"))]);
    let real = lab.base().with_file_name("real");
    fs::rename(lab.base(), &real).unwrap();
    let link = command("cmd")
        .args(["/c", "mklink", "/J"])
        .args([lab.base(), real])
        .output();
    assert!(link.unwrap().status.success());
    let request = json!({"suite":"node","suite_path":"checks","required":["checks/a.js > one"]});
    lab.run("1", request).unwrap();
}
#[test]
fn a_sparse_checkout_is_tested_whole() -> Result<()> {
    let slow = case("    def test_slow(self): self.fail()\n");
    let lab = Lab::new(&[
        ("test_a.py", &case(PASS)),
        ("slow/test_b.py", &slow),
        ("slow/__init__.py", ""),
    ]);
    let patterns = ["sparse-checkout", "set", "--no-cone", "/*", "!/slow/"];
    git(&lab.root(), &patterns)?;
    lab.rejected("1", json!({"suite":"python"}), "1 failed");
    // The checkout of the user stays sparse.
    assert!(!lab.root().join("slow").exists());
    assert!(git(&lab.root(), &["status", "--porcelain"])?.is_empty());
    Ok(())
}
#[test]
fn whitespace_rules_follow_the_text() -> Result<()> {
    let add = |path: &str, text: &str| json!({"suite":"diff","goal":edits(json!([{"path":path,"find":"","replace":text}]))});
    let attributes = Lab::new(&[(".gitattributes", "*.txt whitespace=trailing-space\n")]);
    let strict = Lab::new(&[]);
    git(&strict.root(), &["config", "core.autocrlf", "true"])?;
    git(&strict.root(), &["config", "core.safecrlf", "true"])?;
    accepted(vec![
        ("heading", Lab::new(&[]), add("a.md", "Install\n=======\n")),
        ("line endings", attributes, add("a.txt", "one\r\ntwo\r\n")),
        ("safecrlf", strict, add("a.txt", "one\n")),
    ]);
    let lab = Lab::new(&[]);
    let conflict = "a\n<<<<<<< one\nb\n=======\nc\n>>>>>>> two\n";
    let error = lab.run("1", add("a.md", conflict)).unwrap_err().to_string();
    assert!(
        error.contains("a.md:4: leftover conflict marker"),
        "{error}"
    );
    let lab = Lab::new(&[]);
    let both = edits(json!([
        {"path":"+b.md","find":"","replace":"one \n"},
        {"path":"+a.md","find":"","replace":"one\n\n"},
    ]));
    let error = lab.run("1", json!({"suite":"diff","goal":both}));
    let error = error.unwrap_err().to_string();
    assert!(error.contains("+a.md:2: new blank line"), "{error}");
    assert!(error.contains("+b.md:1: trailing whitespace"), "{error}");
    Ok(())
}
#[test]
fn cargo_documentation_tests() -> Result<()> {
    let manifest = |edition: &str| {
        format!("[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n")
    };
    let lock = "version = 4\n\n[[package]]\nname = \"sample\"\nversion = \"0.1.0\"\n";
    let code = |value: &str| {
        format!(
            "/// ```\n/// assert_eq!(sample::one(), {value});\n/// ```\n/// ```\n/// std::process::exit(0);\n/// ```\npub fn one() -> u8 {{ 1 }}\n#[test]\nfn unit() {{}}\n"
        )
    };
    for (id, edition) in [("1", "2021"), ("2", "2024")] {
        let files = |value: &str| {
            Lab::new(&[
                ("Cargo.toml", &*manifest(edition)),
                ("Cargo.lock", lock),
                ("src/lib.rs", &*code(value)),
            ])
        };
        let lab = files("1");
        lab.run(id, json!({"suite":"cargo","required":["sample::unit"]}))?;
        println!("{edition} {}", lab.counts(id));
        assert_eq!(lab.counts(id)["passed"], 1);
        files("2").rejected(id, json!({"suite":"cargo"}), "Test command reported");
    }
    Ok(())
}
#[test]
fn format_only() -> Result<()> {
    let lab = Lab::new(&[]);
    lab.run("1", json!({"suite":"diff"}))?;
    for tag in ["check", "complete"] {
        let text = string(&lab.event("1", tag)["text"]);
        assert!(text.contains("Format checked"), "{text}");
        assert!(text.contains("no behavioral verification"), "{text}");
    }
    assert_eq!(lab.event("1", "check")["meta"]["qualified"], false);
    assert_eq!(lab.event("1", "complete")["meta"]["verification"], "format");
    assert!(
        lab.run("2", json!({"suite":"diff","repo":"org/repo"}))
            .is_err()
    );
    Ok(())
}
#[test]
fn unqualified_tests_never_push() -> Result<()> {
    let lab = Lab::new(&[("test_sample.py", &case(SKIP))]);
    let result = lab.run("1", json!({"suite":"python","repo":"org/repo"}));
    let head = |dir: &str| git(&lab.base().join(dir), &["rev-parse", "HEAD"]);
    assert_eq!(
        head("1/work")?,
        head("src")?,
        "unverified tree was committed"
    );
    assert!(
        !lab.base().join("1/push.json").exists(),
        "a push was attempted"
    );
    assert!(result.is_err());
    Ok(())
}
#[test]
fn node_results() -> Result<()> {
    let lab = Lab::new(&[]);
    let counts = lab.rejected("1", json!({"suite":"node"}), "No tests discovered in .");
    assert_eq!(counts["discovered"], 0);
    let head = "const {test, describe} = require('node:test');\n";
    let skip = "test('later', {skip: true}, () => {});\n";
    let fake = "console.log('ok 1 - fake\\n# tests 9\\n# pass 9\\n# fail 0');\n";
    let lab = Lab::new(&[
        ("test/skip.test.js", &format!("{head}{fake}{skip}")),
        ("test/empty.test.js", fake),
        (
            "test/group.test.js",
            &format!(
                "{head}test('group', async t => {{ await t.test('inner', {{skip: true}}, () => {{}}); }});\n"
            ),
        ),
        (
            "test/todo.test.js",
            &format!("{head}test('todo', {{todo: true}}, () => {{ throw 1; }});\n"),
        ),
    ]);
    let counts = lab.rejected("1", json!({"suite":"node"}), "No effective passes");
    assert_eq!(counts["passed"], 0);
    let pass = format!(
        "{head}{skip}describe('math', () => {{ test('adds', () => require('assert').equal(1 + 1, 2)); }});\n"
    );
    let lab = Lab::new(&[("checks/unit/math.js", &pass)]);
    lab.run(
        "1",
        json!({"suite":"node","suite_path":"checks/unit","required":["checks/unit/math.js > math > adds"]}),
    )?;
    let counts = lab.counts("1");
    assert_eq!(
        (&counts["passed"], &counts["skipped"]),
        (&json!(1), &json!(1))
    );
    lab.rejected(
        "2",
        json!({"suite":"node","suite_path":"checks/unit","required":["checks/unit/math.js > later"]}),
        "Required test checks/unit/math.js > later: \"skipped\"",
    );
    let folder = "app/(shop)/[id]/{a}";
    let lab = Lab::new(&[(&*format!("{folder}/math.js"), &*pass)]);
    lab.run("1", json!({"suite":"node","suite_path":folder}))?;
    let lab = Lab::new(&[(
        "test/bad.test.js",
        &format!("{head}test('bad', () => {{ throw new Error('x'); }});\n"),
    )]);
    let counts = lab.rejected("1", json!({"suite":"node"}), "1 failed, 0 errors");
    assert_eq!(counts["discovered"], 1);
    Ok(())
}
#[test]
fn cargo_results() -> Result<()> {
    let lab = |tests: &str| {
        Lab::new(&[
            (
                "Cargo.toml",
                "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            ),
            (
                "Cargo.lock",
                "version = 4\n\n[[package]]\nname = \"sample\"\nversion = \"0.1.0\"\n",
            ),
            (
                ".cargo/config.toml",
                "[build]\ntarget-dir = \"../../shared\"\n",
            ),
            ("src/lib.rs", tests),
        ])
    };
    let ignored = "#[test]\n#[ignore = \"later\"]\nfn later() {}\n";
    let fake = "#[test]\nfn adds() {\n    use std::io::Write;\n    std::io::stdout().write_all(b\"\\ntest result: ok. 9 passed\\nok fake\\n\").unwrap();\n    assert_eq!(1 + 1, 2);\n}\n";
    lab("").rejected("1", json!({"suite":"cargo"}), "No tests discovered in .");
    let counts = lab(ignored).rejected("1", json!({"suite":"cargo"}), "None of the 1 tests ran");
    assert_eq!(counts["skipped"], 1);
    let mixed = lab(&format!("{ignored}{fake}"));
    mixed.run("1", json!({"suite":"cargo","required":["sample::adds"]}))?;
    let counts = mixed.counts("1");
    assert_eq!(
        (&counts["discovered"], &counts["passed"], &counts["skipped"]),
        (&json!(2), &json!(1), &json!(1))
    );
    // Binaries for this tree must not come from a target folder shared with other checkouts.
    assert!(!mixed.base().join("shared").exists());
    // libtest writes the second failure on several lines.
    let panics =
        "#[test]\n#[should_panic(expected = \"left\")]\nfn wrong() { panic!(\"right\") }\n";
    let counts = lab(&format!("{panics}{}", fake.replace("1 + 1", "1 + 2"))).rejected(
        "1",
        json!({"suite":"cargo"}),
        "2 failed, 0 errors",
    );
    assert_eq!(counts["executed"], 2);
    Ok(())
}
#[test]
fn research_needs_acceptance_evidence() -> Result<()> {
    let lab = Lab::new(&[]);
    lab.run("1", json!({"mode":"research","goal":"cite sources"}))?;
    let check = lab.event("1", "check");
    assert_eq!(check["meta"]["class"], "acceptance");
    assert_eq!(
        check["meta"]["qualified"], false,
        "not a functional receipt"
    );
    let task = &check["meta"]["acceptance"]["cite"];
    assert_eq!(task["requirement"], "names a source");
    assert_eq!(task["evidence"][0]["source"], "README.md");
    let bare = lab.run(
        "2",
        json!({"mode":"research","goal":"cite sources without evidence"}),
    );
    assert!(
        bare.unwrap_err()
            .to_string()
            .contains("No acceptance evidence")
    );
    assert_eq!(lab.event("2", "complete"), V::Null);
    Ok(())
}
#[test]
fn project_in_a_subfolder() -> Result<()> {
    // The repository root has its own passing suite, which is not the declared one.
    let bad = "    def test_bad(self): self.fail()\n";
    let lab = Lab::new(&[
        ("test_outer.py", &case(PASS)),
        ("app/test_inner.py", &case(bad)),
        ("lib/test_inner.py", &case(PASS)),
    ]);
    let app = lab.root().join("app");
    let result = lab.run_in(&app, "1", json!({"suite":"python"}));
    assert!(result.is_err(), "{}", lab.event("1", "check"));
    let goal = edits(json!([{"path":"new.txt","find":"","replace":"x\n"}]));
    lab.run_in(
        &lab.root().join("lib"),
        "2",
        json!({"suite":"python","goal":goal,"required":["test_inner.T.test_ok"]}),
    )?;
    assert!(lab.base().join("2/work/lib/new.txt").exists());
    let goal = edits(json!([{"path":"new.txt","find":"x","replace":"y"}]));
    lab.run_in(
        &lab.root().join("lib"),
        "3",
        json!({"suite":"python","goal":goal,"parent":"2"}),
    )
}
#[test]
fn crlf_file_passes_the_format_check() -> Result<()> {
    let lab = Lab::new(&[(".gitattributes", "* -text\n"), ("a.txt", "a\r\nb\r\n")]);
    let goal = edits(json!([{"path":"a.txt","find":"a\nb","replace":"a\nc"}]));
    lab.run("1", json!({"suite":"diff","goal":goal}))?;
    assert_eq!(
        fs::read_to_string(lab.base().join("1/work/a.txt"))?,
        "a\r\nc\r\n"
    );
    Ok(())
}
#[test]
fn format_defects_are_named() {
    let lab = Lab::new(&[]);
    let goal = edits(json!([{"path":"a.txt","find":"","replace":"one \n"}]));
    let error = lab
        .run("1", json!({"suite":"diff","goal":goal}))
        .unwrap_err()
        .to_string();
    assert!(error.contains("a.txt:1: trailing whitespace"), "{error}");
}
#[test]
fn long_paths() -> Result<()> {
    // Fits in the checkout. The copy inside the run folder passes 260 characters.
    let lab = Lab::new(&[]);
    let mut room = 257 - lab.root().to_string_lossy().encode_utf16().count();
    let mut name = String::new();
    while room > 60 {
        name += &format!("{}/", "d".repeat(39));
        room -= 40;
    }
    name += &"f".repeat(room);
    let file = lab.root().join(&name);
    fs::create_dir_all(file.parent().unwrap())?;
    fs::write(&file, "x\n")?;
    git(&lab.root(), &["add", "."])?;
    git(&lab.root(), &["commit", "-m", "deep"])?;
    lab.run("1", json!({"suite":"diff"}))?;
    assert!(lab.base().join("1/work").join(name).exists());
    Ok(())
}
#[test]
fn undone_edit_can_continue() -> Result<()> {
    let lab = Lab::new(&[("a.txt", "hello\n")]);
    let swap = |a: &str, b: &str| edits(json!([{"path":"a.txt","find":a,"replace":b}]));
    lab.run("1", json!({"suite":"diff","goal":swap("hello", "hi")}))?;
    lab.run(
        "2",
        json!({"suite":"diff","parent":"1","goal":swap("hi", "hello")}),
    )?;
    lab.run(
        "3",
        json!({"suite":"diff","parent":"2","goal":swap("hello", "bye")}),
    )
}
#[test]
fn refused_follow_up_keeps_the_previous_run() -> Result<()> {
    let lab = Lab::new(&[]);
    let make = |name: &str| edits(json!([{"path":name,"find":"","replace":"one\n"}]));
    lab.run("1", json!({"suite":"diff","goal":make("a.txt")}))?;
    let file = lab.base().join("1/work/a.txt");
    fs::write(&file, "manual\n")?;
    let next = json!({"suite":"diff","parent":"1","goal":make("b.txt")});
    let error = lab.run("2", next.clone()).unwrap_err().to_string();
    assert!(error.contains("Stale evidence"), "{error}");
    fs::write(&file, "one\n")?;
    lab.run("3", next)?;
    let files: V = serde_json::from_slice(&fs::read(lab.base().join("3/changes.json"))?)?;
    assert_eq!(files.as_object().unwrap().len(), 2);
    Ok(())
}
/// One new file per run.
fn adds(name: &str) -> String {
    edits(json!([{"path":name,"find":"","replace":"one\n"}]))
}
#[test]
fn reviewed_manual_changes_can_continue() -> Result<()> {
    type Change = (&'static str, fn(&Path));
    let change: [Change; 4] = [
        ("restored with other line endings", |work| {
            fs::write(work.join("a.txt"), "manual\n").unwrap();
            git(work, &["restore", "a.txt"]).unwrap();
            assert_eq!(fs::read(work.join("a.txt")).unwrap(), b"one\r\n");
        }),
        ("corrected and committed", |work| {
            fs::write(work.join("a.txt"), "better\n").unwrap();
            git(work, &["commit", "-am", "mine"]).unwrap();
        }),
        ("corrected and staged", |work| {
            fs::write(work.join("a.txt"), "better\n").unwrap();
            git(work, &["add", "a.txt"]).unwrap();
        }),
        ("removed", |work| {
            git(work, &["rm", "-f", "a.txt"]).unwrap();
        }),
    ];
    for (name, change) in change {
        let lab = Lab::new(&[]);
        git(&lab.root(), &["config", "core.autocrlf", "true"])?;
        lab.run("1", json!({"suite":"diff","goal":adds("a.txt")}))?;
        let work = lab.base().join("1/work");
        change(&work);
        let before = fs::read(work.join("a.txt")).ok();
        let next = json!({"suite":"diff","parent":"1","goal":adds("b.txt")});
        lab.run("2", next).with_context(|| name)?;
        assert_eq!(fs::read(work.join("a.txt")).ok(), before, "{name}");
    }
    let lab = Lab::new(&[]);
    lab.run("1", json!({"suite":"diff","goal":adds("a.txt")}))?;
    fs::remove_file(lab.base().join("1/work/a.txt"))?;
    let next = json!({"suite":"diff","parent":"1","goal":adds("b.txt")});
    let error = lab.run("2", next).unwrap_err().to_string();
    assert!(error.contains("a.txt"), "{error}");
    Ok(())
}
#[test]
fn context_outlives_a_failed_follow_up() -> Result<()> {
    let lab = Lab::new(&[]);
    lab.run("1", json!({"suite":"diff","goal":"do work"}))?;
    let next = |goal: &str, parent: &str| json!({"suite":"diff","goal":goal,"parent":parent});
    lab.run("2", next("broken plan", "1")).unwrap_err();
    // The fixture checks the session and the profile of each task.
    lab.run("3", next("follow up", "2"))?;
    // A session that failed twice in a row may be gone. A fresh one can continue.
    lab.run("4", next("broken plan", "3")).unwrap_err();
    lab.run("5", next("broken plan", "4")).unwrap_err();
    let error = lab.run("6", next("follow up", "5")).unwrap_err();
    assert_eq!(error.to_string(), "missing native resume");
    Ok(())
}
#[test]
fn first_goal_outlives_a_failed_plan() -> Result<()> {
    let lab = Lab::new(&[]);
    lab.run(
        "1",
        json!({"suite":"diff","goal":"broken plan for invoices"}),
    )
    .unwrap_err();
    lab.run("2", json!({"suite":"diff","goal":"recall","parent":"1"}))
}
#[test]
fn finished_work_outlives_a_failed_neighbor() {
    let lab = Lab::new(&[]);
    let error = lab.run("1", json!({"suite":"diff","goal":"broken edit"}));
    assert_eq!(error.unwrap_err().to_string(), "provider error");
    assert_eq!(lab.event("1", "pass")["id"], "audit");
    assert!(lab.base().join("1/task-audit-1.json").exists());
    let rows = events(&lab.base().join("1"));
    let ended = rows
        .iter()
        .position(|e| e["id"] == "edit" && e["tag"] == "turn_failed");
    let check = rows
        .iter()
        .position(|e| e["id"] == "review" && e["tag"] == "claim");
    assert!(
        ended.is_some() && ended < check,
        "failed worker still active during review"
    );
}
#[test]
fn replies_with_prose_are_read() -> Result<()> {
    let lab = Lab::new(&[]);
    lab.run("1", json!({"suite":"diff","goal":"with prose"}))?;
    // An unreadable reply gets the one repair and stays on record.
    let lab = Lab::new(&[]);
    lab.run("1", json!({"suite":"diff","goal":"garbled edit"}))?;
    let rows = events(&lab.base().join("1"));
    let kept = |e: &&V| string(&e["text"]).contains("I could not finish {");
    assert!(rows.iter().any(|e| kept(&e)));
    Ok(())
}
#[test]
fn stop_before_a_push_is_a_plain_stop() -> Result<()> {
    let lab = Lab::new(&[("test_a.py", &case(PASS))]);
    let stop = Arc::new(AtomicBool::new(false));
    let late = stop.clone();
    let ui: SendUi = Arc::new(move |v| {
        if v["data"]["id"] == "review" && string(&v["data"]["text"]).starts_with("integration") {
            let late = late.clone();
            thread::spawn(move || {
                thread::sleep(std::time::Duration::from_millis(30));
                late.store(true, Ordering::SeqCst);
            });
        }
    });
    let request = json!({"suite":"python","repo":"org/repo","goal":adds("a.txt")});
    let error = lab.watched(&lab.root(), "1", request, &stop, ui);
    let error = format!("{:#}", error.unwrap_err());
    assert!(error.contains("Stopped"), "{error}");
    assert!(!lab.base().join("1/push.json").exists(), "{error}");
    lab.run(
        "2",
        json!({"suite":"diff","parent":"1","goal":adds("b.txt")}),
    )
}
#[test]
fn a_committed_result_can_be_pushed() -> Result<()> {
    let lab = Lab::new(&[("test_a.py", &case(PASS))]);
    lab.run("1", json!({"suite":"python","goal":adds("a.txt")}))?;
    let work = lab.base().join("1/work");
    git(&work, &["commit", "-m", "mine"])?;
    let next = json!({"suite":"python","repo":"org/repo","parent":"1","goal":"<edits>[]</edits>"});
    let error = lab.run("2", next).unwrap_err().to_string();
    assert!(error.contains("git push failed"), "{error}");
    let receipt: V = serde_json::from_slice(&fs::read(lab.base().join("2/push.json"))?)?;
    assert_eq!(receipt["sha"], git(&work, &["rev-parse", "HEAD"])?);
    Ok(())
}
#[test]
fn a_live_run_is_shown_as_running() -> Result<()> {
    let lab = Lab::new(&[]);
    let (base, seen) = (lab.base(), Arc::new(Mutex::new(vec![])));
    let list = seen.clone();
    let ui: SendUi = Arc::new(move |v| {
        if v["data"]["tag"] == "claim" {
            list.lock()
                .unwrap()
                .push(string(&history(&base)[0]["state"]));
        }
    });
    let request = json!({"suite":"diff","goal":"do work"});
    lab.watched(&lab.root(), "1", request, &AtomicBool::new(false), ui)?;
    assert_eq!(seen.lock().unwrap()[0], "running");
    Ok(())
}
#[test]
fn partly_applied_edits_can_continue() -> Result<()> {
    let lab = Lab::new(&[("taken", "a file\n")]);
    let make = |names: &[&str]| {
        let list = names.iter();
        edits(
            list.map(|n| json!({"path":n,"find":"","replace":"one\n"}))
                .collect(),
        )
    };
    // The second file needs a folder where a file is.
    let first = json!({"suite":"diff","goal":make(&["a.txt", "taken/b.txt"])});
    lab.run("1", first).unwrap_err();
    assert!(lab.base().join("1/work/a.txt").exists());
    // The record comes before the files, so an interrupted write leaves none unknown.
    let known = fs::read_to_string(lab.base().join("1/changes.json"))?;
    assert!(known.contains("taken/b.txt"), "{known}");
    lab.run(
        "2",
        json!({"suite":"diff","parent":"1","goal":make(&["c.txt"])}),
    )?;
    let staged = git(
        &lab.base().join("1/work"),
        &["diff", "--cached", "--name-only"],
    )?;
    assert_eq!(staged, "a.txt\nc.txt");
    Ok(())
}
#[test]
fn plan_chooses_the_profile_when_the_earlier_one_is_gone() -> Result<()> {
    let mut lab = Lab::new(&[]);
    let make = |name: &str| edits(json!([{"path":name,"find":"","replace":"one\n"}]));
    let owner = |lab: &Lab, id: &str| {
        let rows = events(&lab.base().join(id));
        let claim = rows
            .iter()
            .find(|e| e["id"] == "edit" && e["tag"] == "claim");
        string(&claim.unwrap()["meta"]["account"])
    };
    let everyone = json!(["primary", "former", "other", "worker"]);
    lab.team[1].id = "former".into();
    lab.run(
        "1",
        json!({"suite":"diff","accounts":everyone,"goal":make("a.txt")}),
    )?;
    assert_eq!(owner(&lab, "1"), "former");
    lab.team[1].id = "other".into();
    lab.team.push(Account {
        id: "worker".into(),
        ..lab.team[0].clone()
    });
    // The scripted plan names `worker`.
    lab.run(
        "2",
        json!({"suite":"diff","accounts":everyone,"parent":"1","goal":make("b.txt")}),
    )?;
    assert_eq!(owner(&lab, "2"), "worker");
    Ok(())
}
#[test]
fn unfinished_line_keeps_earlier_events() -> Result<()> {
    let lab = Lab::new(&[]);
    lab.run("1", json!({"suite":"diff"}))?;
    let before = events(&lab.base().join("1")).len();
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(lab.base().join("1/events.jsonl"))?;
    // A crash can cut a line inside a character.
    file.write_all("{\"text\":\"thư".as_bytes().split_last().unwrap().1)?;
    assert_eq!(events(&lab.base().join("1")).len(), before);
    Ok(())
}
#[test]
fn history_reads_the_last_event() -> Result<()> {
    let lab = Lab::new(&[]);
    lab.run("1", json!({"suite":"diff"}))?;
    let state = |lab: &Lab| {
        let run = history(&lab.base()).remove(0);
        (run["state"].clone(), run["verification"].clone())
    };
    let done = (json!("complete"), json!("format"));
    assert_eq!(state(&lab), done);
    let path = lab.base().join("1/events.jsonl");
    let add = |line: &str| -> Result<()> {
        let mut file = fs::OpenOptions::new().append(true).open(&path)?;
        Ok(file.write_all(line.as_bytes())?)
    };
    // A cut line after the result, longer than one read.
    add(&format!(
        "{{\"tag\":\"blocked\",\"text\":\"{}",
        "é".repeat(90_000)
    ))?;
    assert_eq!(state(&lab), done);
    add("\"}\n")?;
    assert_eq!(state(&lab).0, "blocked");
    add("{\"tag\":\"output\"}\n")?;
    assert_eq!(state(&lab).0, "interrupted");
    Ok(())
}
#[test]
fn auto_prefers_the_least_used_profile() -> Result<()> {
    let mut lab = Lab::new(&[]);
    for (account, used) in lab.team.iter_mut().zip([json!(20), json!(3.5)]) {
        account.limits = json!({"primary":{"usedPercent":used}});
    }
    lab.run("1", json!({"suite":"diff"}))?;
    assert_eq!(history(&lab.base())[0]["lead"], "worker");
    Ok(())
}
#[test]
fn unchanged_tree_is_not_published() {
    let lab = Lab::new(&[("test_sample.py", &case(PASS)), ("a.txt", "a\n")]);
    let goal = edits(json!([
        {"path":"a.txt","find":"a","replace":"b"},
        {"path":"a.txt","find":"b","replace":"a"},
    ]));
    let error = lab
        .run("1", json!({"suite":"python","goal":goal,"repo":"org/repo"}))
        .unwrap_err();
    assert_eq!(error.to_string(), "No edits to publish");
    assert!(!lab.base().join("1/push.json").exists());
}
#[test]
fn python_prints_any_language() -> Result<()> {
    let body = "    def test_print(self): print('Đã kiểm tra ✓')\n";
    let lab = Lab::new(&[("test_sample.py", &case(body))]);
    lab.run("1", json!({"suite":"python"}))
}

#[test]
fn case_rename_keeps_index_spelling() -> Result<()> {
    for commit in [false, true] {
        let lab = Lab::new(&[]);
        lab.run("1", json!({"suite":"diff","goal":adds("Notes.txt")}))?;
        let work = lab.base().join("1/work");
        if commit {
            git(&work, &["commit", "-m", "mine"])?;
        }
        fs::rename(work.join("Notes.txt"), work.join("NOTES.txt"))?;
        lab.run(
            "2",
            json!({"suite":"diff","parent":"1","goal":adds("b.txt")}),
        )?;
        let edit = edits(json!([{"path":"NOTES.txt","find":"one","replace":"two"}]));
        lab.run("3", json!({"suite":"diff","parent":"2","goal":edit}))?;
        assert_eq!(git(&work, &["show", ":Notes.txt"])?, "two");
        assert_eq!(git(&work, &["ls-files", "--", "NOTES.txt"])?, "");
    }
    Ok(())
}

#[test]
fn interrupted_tip_preserves_the_latest_run() -> Result<()> {
    let lab = Lab::new(&[]);
    lab.run("1", json!({"suite":"diff","goal":adds("a.txt")}))?;
    let tip = lab.base().join("1/latest.json");
    fs::remove_file(&tip)?;
    let next = |parent: &str| json!({"suite":"diff","parent":parent,"goal":adds("b.txt")});
    lab.run("2", next("1"))?;
    assert_eq!(serde_json::from_slice::<String>(&fs::read(&tip)?)?, "2");
    fs::remove_file(&tip)?;
    let refused = lab.run("3", next("1")).unwrap_err();
    assert!(refused.to_string().contains("most recent"), "{refused}");
    lab.run(
        "4",
        json!({"suite":"diff","parent":"2","goal":adds("c.txt")}),
    )
}

#[test]
fn mixed_directory_case_stages_the_edited_bytes() -> Result<()> {
    let lab = Lab::new(&[("Docs/a.md", "one\n")]);
    let root = lab.root();
    let blob = git(&root, &["rev-parse", "HEAD:Docs/a.md"])?;
    git(
        &root,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{blob},docs/b.md"),
        ],
    )?;
    git(&root, &["commit", "-m", "mixed"])?;
    git(&root, &["reset", "--hard"])?;
    let edit = edits(json!([{"path":"Docs/b.md","find":"one","replace":"two"}]));
    lab.run("1", json!({"suite":"diff","goal":edit}))?;
    let work = lab.base().join("1/work");
    assert_eq!(git(&work, &["show", ":docs/b.md"])?, "two");
    Ok(())
}

#[test]
fn replaced_or_ignored_outputs_stay_out_of_the_index() -> Result<()> {
    let lab = Lab::new(&[]);
    let create = edits(json!([
        {"path":"scripts","find":"","replace":"one\n"},
        {"path":"report.txt","find":"","replace":"two\n"}
    ]));
    lab.run("1", json!({"suite":"diff","goal":create}))?;
    let w = lab.base().join("1/work");
    git(&w, &["rm", "-f", "scripts"])?;
    git(&w, &["rm", "--cached", "report.txt"])?;
    fs::create_dir(w.join("scripts"))?;
    fs::write(w.join("scripts/run.txt"), "keep\n")?;
    fs::write(w.join(".gitignore"), "report.txt\n")?;
    git(&w, &["add", "."])?;
    git(&w, &["commit", "-m", "mine"])?;
    lab.run(
        "2",
        json!({"suite":"diff","parent":"1","goal":adds("new.txt")}),
    )?;
    assert_eq!(git(&w, &["diff", "--cached", "--name-only"])?, "new.txt");
    assert_eq!(fs::read_to_string(w.join("report.txt"))?, "two\n");
    Ok(())
}

#[test]
fn staged_correction_of_a_pushed_output_is_reviewed() -> Result<()> {
    let lab = Lab::new(&[]);
    lab.run("1", json!({"suite":"diff","goal":adds("a.txt")}))?;
    let w = lab.base().join("1/work");
    git(&w, &["commit", "-m", "verified"])?;
    let sha = git(&w, &["rev-parse", "HEAD"])?;
    save(
        &lab.base().join("1/push.json"),
        &json!({"sha":sha,"outcome":"pushed"}),
    )?;
    fs::write(w.join("a.txt"), "better\n")?;
    git(&w, &["add", "a.txt"])?;
    lab.run(
        "2",
        json!({"suite":"diff","parent":"1","goal":adds("b.txt")}),
    )?;
    assert_eq!(git(&w, &["show", ":a.txt"])?, "better");
    Ok(())
}

#[cfg(windows)]
#[test]
fn locked_edit_keeps_finished_neighbors() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let lab = Lab::new(&[("hello.txt", "")]);
    // Fail the first plan so the worktree exists without any edits.
    lab.run("1", json!({"suite":"diff","goal":"broken plan"}))
        .unwrap_err();
    let file = lab.base().join("1/work/hello.txt");
    let _held = fs::OpenOptions::new().read(true).share_mode(1).open(file)?;
    let error = lab
        .run("2", json!({"suite":"diff","parent":"1"}))
        .unwrap_err();
    assert!(error.to_string().contains("persist"), "{error}");
    assert_eq!(lab.event("2", "pass")["id"], "audit");
    Ok(())
}

#[cfg(windows)]
#[test]
fn locked_second_edit_preserves_unstaged_work() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let lab = Lab::new(&[("taken", "file\n")]);
    let create = edits(json!([
        {"path":"a.txt","find":"","replace":"one\n"},
        {"path":"taken/b.txt","find":"","replace":"two\n"}
    ]));
    lab.run("1", json!({"suite":"diff","goal":create}))
        .unwrap_err();
    let w = lab.base().join("1/work");
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(w.join("a.txt"))?;
    let edit = edits(json!([{"path":"a.txt","find":"one","replace":"two"}]));
    let error = lab
        .run("2", json!({"suite":"diff","parent":"1","goal":edit}))
        .unwrap_err();
    assert!(error.to_string().contains("persist"), "{error}");
    drop(held);
    lab.run(
        "3",
        json!({"suite":"diff","parent":"2","goal":adds("new.txt")}),
    )?;
    assert_eq!(git(&w, &["show", ":a.txt"])?, "one");
    Ok(())
}

#[test]
fn python_optional_module_is_not_imported_by_the_runner() -> Result<()> {
    let body = r#"import sys, types, unittest
class Missing(types.ModuleType):
    def __getattr__(self, name):
        raise ImportError('optional dependency')
sys.modules['optional'] = Missing('optional')
class T(unittest.TestCase):
    def test_one(self): self.assertEqual(1, 1)
"#;
    Lab::new(&[("test_a.py", body)]).run("1", json!({"suite":"python"}))
}

#[test]
fn a_staged_deletion_is_not_hidden_by_an_identical_addition() -> Result<()> {
    let lab = Lab::new(&[("base.txt", "one\n")]);
    lab.run("1", json!({"suite":"diff","goal":adds("first.txt")}))?;
    let w = lab.base().join("1/work");
    git(&w, &["rm", "base.txt"])?;
    let error = lab
        .run(
            "2",
            json!({"suite":"diff","parent":"1","goal":adds("next.txt")}),
        )
        .unwrap_err();
    assert!(error.to_string().contains("deletion"), "{error}");
    Ok(())
}

#[test]
fn rejected_provider_replies_are_preserved() {
    let lab = Lab::new(&[]);
    let mut missing = vec![];
    for (id, goal, marker) in [
        ("1", "invalid task", "bad-task-plan"),
        ("2", "empty summary", "proposal-content"),
        ("3", "oversized reply", "reply-end"),
    ] {
        lab.run(id, json!({"suite":"diff","goal":goal}))
            .unwrap_err();
        let rows = events(&lab.base().join(id));
        if !rows
            .iter()
            .any(|e| e["tag"] == "output" && string(&e["text"]).contains(marker))
        {
            missing.push(marker);
        }
    }
    assert!(missing.is_empty(), "{missing:?}");
}

fn foreign_import(body: &str) {
    let test = format!(
        r#"import importlib.util, pathlib, subprocess, sys, unittest
from unittest import mock
class T(unittest.TestCase):
    def test_old(self):
        git = ["git","rev-parse","--path-format=absolute","--git-common-dir"]
        other = pathlib.Path(subprocess.check_output(git, text=True, encoding="utf-8").strip()).parent
        {body}
"#
    );
    let lab = Lab::new(&[("sample.py", "x = 1\n"), ("test_a.py", &test)]);
    let goal = edits(json!([{"path":"sample.py","find":"x = 1","replace":"x = 2"}]));
    lab.rejected(
        "1",
        json!({"suite":"python","goal":goal}),
        "from another checkout",
    );
}

#[test]
fn audit_python_transient_import() {
    foreign_import(
        r#"with mock.patch.dict(sys.modules):
            sys.path.insert(0, str(other))
            import sample
            self.assertEqual(sample.x, 1)"#,
    );
}

#[test]
fn audit_python_spec_import() {
    foreign_import(
        r#"spec = importlib.util.spec_from_file_location("old", other / "sample.py")
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        self.assertEqual(mod.x, 1)"#,
    );
}

#[test]
fn audit_python_child_import() {
    foreign_import(
        r#"subprocess.run([sys.executable,"-B","-c","import sample; assert sample.x == 1"], cwd=other, check=True)"#,
    );
}

#[test]
fn audit_python_test_case_method() -> Result<()> {
    let body = case(
        "    def test_case(self): self.assertTrue(True)\n    def test_value(self): self.test_case = 'fixture'\n",
    );
    let lab = Lab::new(&[("test_a.py", &body)]);
    lab.run(
        "1",
        json!({"suite":"python","required":["test_a.T.test_case","test_a.T.test_value"]}),
    )
}

#[test]
fn audit_node_before_exit() {
    let body = r#"const {test} = require("node:test");
test("one", () => {});
test("two", () => new Promise(() => {}));
process.once("beforeExit", () => process.exit(0));
test("bad", () => { throw Error(); });
"#;
    let lab = Lab::new(&[("pending/main.cjs", body)]);
    lab.rejected(
        "1",
        json!({"suite":"node","suite_path":"pending"}),
        "did not finish: pending/main.cjs",
    );
}

#[test]
fn audit_node_hidden_failure() {
    let lab = Lab::new(&[
        ("hidden/x.cjs", "require('node:test')('ok', () => {});\n"),
        (
            "hidden/.bad.js",
            "require('node:test')('bad', () => {throw Error()});\n",
        ),
    ]);
    let counts = lab.rejected(
        "1",
        json!({"suite":"node","suite_path":"hidden"}),
        "1 failed",
    );
    assert_eq!(counts["passed"], 1);
}

#[test]
fn audit_node_braces() -> Result<()> {
    let lab = Lab::new(&[(
        "checks/{aa,bb}/x.cjs",
        "require('node:test')('one', () => {});\n",
    )]);
    let request = json!({
        "suite":"node", "suite_path":"checks/{aa,bb}",
        "required":["checks/{aa,bb}/x.cjs > one"]
    });
    lab.run("1", request)
}

#[test]
fn audit_node_first_column() -> Result<()> {
    let lab = Lab::new(&[(
        "single/x.mjs",
        "test(import.meta.filename,()=>{}); import test from 'node:test';\n",
    )]);
    lab.run("1", json!({"suite":"node","suite_path":"single"}))?;
    assert_eq!(lab.counts("1")["passed"], 1);
    Ok(())
}

#[cfg(windows)]
#[test]
fn audit_node_junction_alias() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let real = tmp.path().join("real");
    let alias = tmp.path().join("alias");
    fs::create_dir_all(real.join("checks"))?;
    fs::write(real.join("checks/a.js"), "")?;
    let link = command("cmd")
        .args(["/c", "mklink", "/J"])
        .args([&alias, &real])
        .output()?;
    assert!(link.status.success());
    fs::write(
        real.join("reporter.mjs"),
        include_str!("harness/node_reporter.mjs"),
    )?;
    let script = r#"
        import report from './reporter.mjs';
        const data = { name:'one', file:process.argv[1], nesting:0, line:2 };
        for await (const result of report([{type:'test:pass',data}])) process.stdout.write(result);
    "#;
    let out = command("node")
        .current_dir(&real)
        .args(["--input-type=module", "-e", script])
        .arg(alias.join("checks/a.js"))
        .output()?;
    assert!(out.status.success());
    let report: V = serde_json::from_slice(&out.stdout)?;
    assert_eq!(report["outcomes"], json!({"checks/a.js > one":"passed"}));
    Ok(())
}

#[test]
fn audit_overlapping_matches_are_ambiguous() -> Result<()> {
    let lab = Lab::new(&[("a.txt", "aaa")]);
    let goal = edits(json!([{"path":"a.txt","find":"aa","replace":"X"}]));
    let error = lab
        .run("1", json!({"suite":"diff","goal":goal}))
        .unwrap_err();
    assert!(
        error.to_string().contains("Expected one matching block"),
        "{error}"
    );
    assert_eq!(fs::read_to_string(lab.base().join("1/work/a.txt"))?, "aaa");
    Ok(())
}

#[test]
fn python_spawn_reloads_the_runner_without_its_private_path() -> Result<()> {
    let test = r#"import multiprocessing, unittest
def child():
    pass
class T(unittest.TestCase):
    def test_child(self):
        process = multiprocessing.get_context("spawn").Process(target=child)
        process.start()
        process.join(30)
        self.assertEqual(process.exitcode, 0)
"#;
    Lab::new(&[("test_spawn.py", test)]).run("1", json!({"suite":"python"}))
}

#[test]
fn node_suites_cannot_satisfy_the_minimum() {
    for title in ["'group/x.mjs'", "import.meta.filename"] {
        let body = format!(
            "describe({title}, () => {{it('one',()=>{{}})}})\nimport {{describe, it}} from 'node:test'\n"
        );
        let lab = Lab::new(&[("group/x.mjs", &body)]);
        let counts = lab.rejected(
            "1",
            json!({"suite":"node","suite_path":"group","minimum":2}),
            "1 effective passes, 2 required",
        );
        assert_eq!(counts["discovered"], 1);
    }
}

#[test]
fn node_repeated_titles_count_each_execution() -> Result<()> {
    let body = "const {test} = require('node:test');\nfor (const i of [1,2]) test('positive', () => require('node:assert')(i > 0));\n";
    let lab = Lab::new(&[("checks/demo.cjs", body)]);
    lab.run("1",json!({"suite":"node","suite_path":"checks","minimum":2,"required":["checks/demo.cjs > positive"]}))?;
    let counts = lab.counts("1");
    assert_eq!(counts["discovered"], 2);
    assert_eq!(counts["executed"], 2);
    assert_eq!(counts["passed"], 2);
    Ok(())
}

#[test]
fn node_repeated_required_title_keeps_the_worst_result() {
    for tests in [
        "test.skip('same',()=>{}); test('same',()=>{});",
        "test('same',()=>{}); test.skip('same',()=>{});",
    ] {
        let body = format!("const {{test}}=require('node:test');\n{tests}\n");
        let lab = Lab::new(&[("test/demo.cjs", &body)]);
        let counts = lab.rejected(
            "1",
            json!({"suite":"node","required":["test/demo.cjs > same"]}),
            "Required test test/demo.cjs > same: \"skipped\"",
        );
        assert_eq!(counts["passed"], 1);
        assert_eq!(counts["skipped"], 1);
        assert_eq!(counts["executed"], 1);
    }
}

#[test]
fn python_repeated_id_cannot_hide_an_unfinished_case() {
    let body = r#"import unittest
class T(unittest.TestCase):
    def run(self, result):
        super().run(result)
        result.stop()
    def test_once(self): pass
def load_tests(loader, tests, pattern):
    return unittest.TestSuite([T("test_once"), T("test_once")])
"#;
    let lab = Lab::new(&[("test_twice.py", body)]);
    let counts = lab.rejected(
        "1",
        json!({"suite":"python"}),
        "did not finish: test_twice.T.test_once",
    );
    assert_eq!(counts["discovered"], 2);
    assert_eq!(counts["not_run"], 1);
    assert_eq!(counts["passed"], 1);
}

#[test]
fn python_repeated_ids_count_cases_not_subtests() -> Result<()> {
    let body = r#"import unittest
class T(unittest.TestCase):
    def test_pair(self):
        for n in [1,2]:
            with self.subTest(n=n): self.assertTrue(n)
def load_tests(loader, tests, pattern):
    return unittest.TestSuite([T("test_pair"), T("test_pair")])
"#;
    let lab = Lab::new(&[("test_pairs.py", body)]);
    lab.run(
        "1",
        json!({"suite":"python","minimum":2,"required":["test_pairs.T.test_pair"]}),
    )?;
    assert_eq!(lab.counts("1")["passed"], 2);
    Ok(())
}

#[test]
fn cargo_repeated_target_ids_count_both_binaries() -> Result<()> {
    let lab = Lab::new(&[
        (
            "Cargo.toml",
            "[package]\nname='sample'\nversion='0.1.0'\nedition='2024'\n",
        ),
        ("src/main.rs", "fn main() {}\n#[test]\nfn one() {}\n"),
        ("src/lib.rs", "#[test]\nfn one() {}\n"),
    ]);
    lab.run(
        "1",
        json!({"suite":"cargo","minimum":2,"required":["sample::one"]}),
    )?;
    assert_eq!(lab.counts("1")["passed"], 2);
    Ok(())
}

#[test]
fn python_ignores_stale_bytecode_in_tests_modules_and_children() -> Result<()> {
    let body = r#"import unittest, sample, sys, subprocess
class T(unittest.TestCase):
    def test_local(self): self.assertEqual(sample.x,1)
    def test_child(self):
        self.assertEqual(subprocess.check_output([sys.executable,'-c','import sample;print(sample.x)']).strip(),b'1')
    def test_source(self): self.assertEqual(2,1)
"#;
    let lab = Lab::new(&[
        ("sample.py", "x=2\n"),
        ("test_a.py", body),
        (".gitignore", "__pycache__/\n"),
    ]);
    lab.run("1", json!({"suite":"diff","goal":"<edits>[]</edits>"}))?;
    let work = lab.base().join("1/work");
    // Seed the ignored cache with older, same-size code at the same timestamp.
    let prepare = r#"import os, pathlib, py_compile
for name in ['sample.py','test_a.py']:
    p = pathlib.Path(name)
    data, stat = p.read_bytes(), p.stat()
    old = data.replace(b'x=2',b'x=1').replace(b'Equal(2,1)',b'Equal(1,1)')
    assert data != old and len(data) == len(old)
    p.write_bytes(old)
    os.utime(p, ns=(stat.st_atime_ns,stat.st_mtime_ns))
    py_compile.compile(name,doraise=True,invalidation_mode=py_compile.PycInvalidationMode.TIMESTAMP)
    p.write_bytes(data)
    os.utime(p, ns=(stat.st_atime_ns,stat.st_mtime_ns))
"#;
    assert!(
        command("python")
            .current_dir(&work)
            .args(["-B", "-c", prepare])
            .status()?
            .success()
    );
    let counts = lab.rejected(
        "2",
        json!({"suite":"python","parent":"1","goal":"<edits>[]</edits>"}),
        "3 failed",
    );
    assert_eq!(counts["passed"], 0);
    Ok(())
}

#[test]
fn python_project_owns_the_import_watch_name() -> Result<()> {
    let body = case(
        "    def test_watch(self):\n        import import_watch\n        self.assertEqual(import_watch.value,123)\n",
    );
    let lab = Lab::new(&[
        ("import_watch.py", "value = 123\n"),
        ("test_value.py", &body),
    ]);
    lab.run(
        "1",
        json!({"suite":"python","required":["test_value.T.test_watch"]}),
    )
}

#[test]
fn subfolder_mixed_index_spelling_survives_staged_follow_up() -> Result<()> {
    let lab = Lab::new(&[("Docs/a.md", "one\n")]);
    let root = lab.root();
    let blob = git(&root, &["rev-parse", "HEAD:Docs/a.md"])?;
    git(
        &root,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{blob},docs/b.md"),
        ],
    )?;
    git(&root, &["commit", "-m", "mixed"])?;
    git(&root, &["restore", "--worktree", "."])?;
    let sub = root.join("Docs");
    let edit = edits(json!([{"path":"b.md","find":"one","replace":"two"}]));
    lab.run_in(&sub, "1", json!({"suite":"diff","goal":edit}))?;
    let work = lab.base().join("1/work");
    assert_eq!(git(&work, &["show", ":docs/b.md"])?, "two");
    fs::write(work.join("Docs/b.md"), "three\n")?;
    git(&work, &["add", "--", "docs/b.md"])?;
    let next = edits(json!([{"path":"b.md","find":"three","replace":"four"}]));
    lab.run_in(&sub, "2", json!({"suite":"diff","goal":next,"parent":"1"}))?;
    assert_eq!(git(&work, &["show", ":docs/b.md"])?, "four");
    assert_eq!(
        git(&work, &["diff", "--cached", "--name-only"])?,
        "docs/b.md"
    );
    Ok(())
}

#[test]
fn python_private_child_env_in_other_checkout() {
    foreign_import(
        r#"subprocess.run([sys.executable,"-B","-c","import sample; assert sample.x == 1"], cwd=other, check=True, env={"APP_MODE":"test"})"#,
    );
}

#[test]
fn python_isolated_child_in_other_checkout() {
    foreign_import(
        r#"subprocess.run([sys.executable,"-BS","-c","import sample; assert sample.x == 1"], cwd=other, check=True)"#,
    );
}

#[test]
fn python_private_child_env_in_tested_tree_is_untouched() -> Result<()> {
    let test = case(
        r#"    def test_child(self):
        import subprocess
        code = "import os,sample; assert sample.x == 2; assert 'PYTHONPATH' not in os.environ"
        subprocess.run([sys.executable,'-B','-c',code],check=True,env={'APP_MODE':'test'})
"#,
    );
    Lab::new(&[("sample.py", "x = 2\n"), ("test_env.py", &test)])
        .run("1", json!({"suite":"python"}))
}

#[test]
fn python_no_environment_child_in_other_checkout() {
    foreign_import(
        r#"subprocess.run([sys.executable,"-E","-B","-c","import sample; assert sample.x == 1"], cwd=other, check=True)"#,
    );
}

#[test]
fn python_private_env_script_from_other_checkout() {
    foreign_import(
        r#"subprocess.run([sys.executable,"-B",other / "sample.py"], check=True, env={"APP_MODE":"test"})"#,
    );
}

#[test]
fn subfolder_case_changed_on_disk_is_still_a_project() -> Result<()> {
    let lab = Lab::new(&[("Docs/a.md", "one\n")]);
    let root = lab.root();
    fs::rename(root.join("Docs"), root.join("docs"))?;
    let edit = edits(json!([{"path":"a.md","find":"one","replace":"two"}]));
    lab.run_in(&root.join("docs"), "1", json!({"suite":"diff","goal":edit}))?;
    assert_eq!(
        git(&lab.base().join("1/work"), &["show", ":Docs/a.md"])?,
        "two"
    );
    Ok(())
}

#[test]
fn python_private_child_path_points_to_other_checkout() {
    foreign_python_path("PYTHONPATH");
}

#[cfg(windows)]
#[test]
fn python_mixed_case_child_path() {
    foreign_python_path("PythonPath");
    foreign_python_path("pythonpath");
}

fn foreign_python_path(key: &str) {
    let test = r#"import pathlib, subprocess, sys, unittest
class T(unittest.TestCase):
    def test_old(self):
        git = ["git","rev-parse","--path-format=absolute","--git-common-dir"]
        other = pathlib.Path(subprocess.check_output(git, text=True, encoding="utf-8").strip()).parent
        subprocess.run([sys.executable,"-B","-c","import sample; assert sample.x == 1"],
                       check=True,env={"PYTHONPATH":str(other / "src")})
"#;
    let test = test.replace("PYTHONPATH", key);
    let lab = Lab::new(&[("src/sample.py", "x = 1\n"), ("test_a.py", &test)]);
    let goal = edits(json!([{"path":"src/sample.py","find":"x = 1","replace":"x = 2"}]));
    lab.rejected(
        "1",
        json!({"suite":"python","goal":goal}),
        "another checkout",
    );
}

fn check_changed_index_flag(flag: &str) {
    let test = format!(
        r#"import pathlib, subprocess, unittest
class T(unittest.TestCase):
    def test_generated_config(self):
        subprocess.run(["git", "update-index", "{flag}", "sample.txt"], check=True)
        path = pathlib.Path("sample.txt")
        path.write_text("0")
        self.assertEqual(path.read_text(), "0")
"#
    );
    let lab = Lab::new(&[("sample.txt", "1"), ("test_generated.py", &test)]);
    let counts = lab.rejected(
        "1",
        json!({"suite":"python","goal":adds("edit.txt")}),
        "Git does not compare sample.txt with its tree",
    );
    assert_eq!(counts["passed"], 1);
}

#[test]
fn index_flag_assume_unchanged_during_tests() {
    check_changed_index_flag("--assume-unchanged");
}

#[test]
fn index_flag_skip_worktree_during_tests() {
    check_changed_index_flag("--skip-worktree");
}

#[test]
fn node_helper_comments_are_not_tests() -> Result<()> {
    let lab = Lab::new(&[
        ("extra/good.cjs", "require('node:test')('ok', () => {});\n"),
        (
            "extra/helper.cjs",
            "// Helper for node:test cases.\nprocess.exit(0);\n",
        ),
        (
            "extra/block.js",
            "/*\n require('node:test')('example',()=>{});\n*/\nprocess.exit(0);\n",
        ),
        (
            "extra/trailing.mjs",
            "process.exit(0); // node:test helper\n",
        ),
        (
            "extra/template.cjs",
            "const s = `https://local/`; // node:test\nprocess.exit(0);\n",
        ),
        (
            "extra/math.js",
            "const n = 3 / 2; // node:test\nprocess.exit(0);\n",
        ),
        (
            "extra/regex.js",
            "const re = /[/*]/; // node:test\nprocess.exit(0);\n",
        ),
    ]);
    lab.run(
        "1",
        json!({"suite":"node","suite_path":"extra","required":["extra/good.cjs > ok"]}),
    )?;
    assert_eq!(lab.counts("1")["passed"], 1);
    Ok(())
}

fn relocated_python_module(body: &str) -> Result<()> {
    let test = format!(
        r#"import pathlib, subprocess, sys, unittest
class T(unittest.TestCase):
    def test_old(self):
        git = ["git","rev-parse","--path-format=absolute","--git-common-dir"]
        other = pathlib.Path(subprocess.check_output(git, text=True, encoding="utf-8").strip()).parents[1] / "legacy"
        {body}
"#
    );
    let lab = Lab::new(&[("sample.py", "x = 1\n"), ("test_a.py", &test)]);
    let root = lab.root();
    let legacy = lab.base().join("legacy");
    git(
        &root,
        &[
            "worktree",
            "add",
            "-b",
            "legacy",
            legacy.to_str().unwrap(),
            "HEAD",
        ],
    )?;
    fs::create_dir(root.join("src"))?;
    git(&root, &["mv", "sample.py", "src/sample.py"])?;
    fs::write(root.join("src/sample.py"), "x = 2\n")?;
    git(&root, &["commit", "-am", "move module"])?;
    let counts = lab.rejected(
        "1",
        json!({"suite":"python","required":["test_a.T.test_old"]}),
        "from another checkout",
    );
    assert_eq!(counts["passed"], 1);
    Ok(())
}

#[test]
fn python_relocated_module_in_other_tree() -> Result<()> {
    relocated_python_module(
        r#"sys.path.insert(0, str(other))
        import sample
        self.assertEqual(sample.x, 1)"#,
    )
}

#[test]
fn python_relocated_child_module_in_other_tree() -> Result<()> {
    relocated_python_module(
        r#"subprocess.run([sys.executable,"-B","-c","import sample; assert sample.x == 1"], cwd=other, check=True)"#,
    )
}

#[test]
fn python_relocated_unwatched_script_in_other_tree() -> Result<()> {
    relocated_python_module(
        r#"subprocess.run([sys.executable,"-B",other / "sample.py"], env={"APP_MODE":"test"}, check=True)"#,
    )
}

#[test]
fn python_dependency_in_original_virtual_environment() -> Result<()> {
    let test = r#"import pathlib, subprocess, sys, unittest
class T(unittest.TestCase):
    def test_lib(self):
        git = ["git","rev-parse","--path-format=absolute","--git-common-dir"]
        env = pathlib.Path(subprocess.check_output(git, text=True, encoding="utf-8").strip()).parent / "tools" / "runtime"
        libs = env / "Lib" / "site-packages"
        sys.path.insert(0, str(libs))
        import fixture_dependency
        self.assertEqual(fixture_dependency.value, 123)
        code = "import fixture_dependency; assert fixture_dependency.value == 123"
        subprocess.run([sys.executable,"-B","-c",code], env={"PYTHONPATH":str(libs)}, check=True)
"#;
    let lab = Lab::new(&[(".gitignore", "tools/runtime/\n"), ("test_a.py", test)]);
    let env = lab.root().join("tools/runtime");
    assert!(
        command("python")
            .args(["-B", "-m", "venv", "--without-pip"])
            .arg(&env)
            .status()?
            .success()
    );
    fs::write(
        env.join("Lib/site-packages/fixture_dependency.py"),
        "value = 123\n",
    )?;
    lab.run(
        "1",
        json!({"suite":"python","required":["test_a.T.test_lib"]}),
    )
}

#[test]
fn node_division_before_helper_comment() -> Result<()> {
    let lab = Lab::new(&[
        ("extra/good.cjs", "require('node:test')('ok', () => {});\n"),
        (
            "extra/ratio.cjs",
            "const a=3,b=2; const c=a / b; // helper for node:test\nprocess.exit(0);\n",
        ),
        (
            "extra/member.js",
            "const o={x:2,y:3}; const n=o.x/o.y; /* node:test */ process.exit(0);\n",
        ),
    ]);
    lab.run(
        "1",
        json!({"suite":"node","suite_path":"extra","required":["extra/good.cjs > ok"]}),
    )?;
    assert_eq!(lab.counts("1")["passed"], 1);
    Ok(())
}

#[test]
fn checkout_cannot_hide_untracked_tests() -> Result<()> {
    let lab = Lab::new(&[("test_one.py", &case(PASS))]);
    git(&lab.root(), &["config", "status.showUntrackedFiles", "no"])?;
    fs::write(
        lab.root().join("test_local.py"),
        case("    def test_local(self): self.fail()\n"),
    )?;
    let error = lab.run("1", json!({"suite":"python"})).unwrap_err();
    assert!(error.to_string().contains("Commit or stash"), "{error}");
    assert!(!lab.base().join("1/work").exists());
    Ok(())
}

#[test]
fn python_config_file_alone_is_not_a_virtual_environment() {
    let test = r#"import pathlib, subprocess, sys, unittest
class T(unittest.TestCase):
    def test_old(self):
        git = ["git","rev-parse","--path-format=absolute","--git-common-dir"]
        other = pathlib.Path(subprocess.check_output(git, text=True, encoding="utf-8").strip()).parent
        sys.path.insert(0, str(other / "example" / "lib"))
        import part
        self.assertEqual(part.value, 1)
"#;
    let lab = Lab::new(&[
        ("example/pyvenv.cfg", "# example only\n"),
        ("example/lib/part.py", "value = 1\n"),
        ("test_a.py", test),
    ]);
    let goal =
        edits(json!([{"path":"example/lib/part.py","find":"value = 1","replace":"value = 2"}]));
    lab.rejected(
        "1",
        json!({"suite":"python","goal":goal}),
        "from another checkout",
    );
}

#[test]
fn python_relative_source_loader() {
    foreign_import(
        r#"import importlib.machinery, os
        path = os.path.relpath(other / "sample.py")
        loader = importlib.machinery.SourceFileLoader("old", path)
        spec = importlib.util.spec_from_loader(loader.name, loader)
        mod = importlib.util.module_from_spec(spec)
        loader.exec_module(mod)
        self.assertEqual(mod.x, 1)"#,
    );
}

#[test]
fn python_relative_run_path() {
    foreign_import(
        r#"import os, runpy
        path = os.path.relpath(other / "sample.py")
        self.assertEqual(runpy.run_path(path)['x'], 1)"#,
    );
}

#[test]
fn python_relative_child_after_chdir() {
    foreign_import(
        r#"code = "import os,runpy,sys; assert runpy.run_path('sample.py')['x']==2; os.chdir(sys.argv[1]); assert runpy.run_path('sample.py')['x']==1"
        subprocess.run([sys.executable, "-B", "-c", code, other], check=True)"#,
    );
}

#[test]
fn python_relative_and_absolute_import_controls() -> Result<()> {
    foreign_import(
        r#"import runpy
        self.assertEqual(runpy.run_path(str(other / "sample.py"))['x'], 1)"#,
    );
    let body = case(
        r#"    def test_local(self):
        import importlib.machinery, importlib.util, runpy
        loader = importlib.machinery.SourceFileLoader("local", "sample.py")
        spec = importlib.util.spec_from_loader(loader.name, loader)
        mod = importlib.util.module_from_spec(spec)
        loader.exec_module(mod)
        self.assertEqual(mod.x, 2)
        self.assertEqual(runpy.run_path("sample.py")['x'], 2)
"#,
    );
    Lab::new(&[("sample.py", "x = 2\n"), ("test_demo.py", &body)])
        .run("1", json!({"suite":"python"}))
}

fn custom_skip(setup: &str) -> Result<()> {
    let skipped = format!(
        r#"import unittest
class B(unittest.TestCase):
    def id(self): return "external.id"
    def test_optional(self): self.fail()
{setup}
"#
    );
    let lab = Lab::new(&[("test_a.py", &case(PASS)), ("test_b.py", &skipped)]);
    lab.run("1", json!({"suite":"python","minimum":1}))?;
    let counts = lab.counts("1");
    assert_eq!(counts["passed"], 1);
    assert_eq!(counts["skipped"], 1);
    assert_eq!(counts["not_run"], 0);
    lab.rejected(
        "2",
        json!({"suite":"python","required":["external.id"]}),
        "Required test external.id: \"skipped\"",
    );
    Ok(())
}

#[test]
fn python_custom_skip_class() -> Result<()> {
    custom_skip("    @classmethod\n    def setUpClass(cls): raise unittest.SkipTest('offline')")
}

#[test]
fn python_custom_skip_module() -> Result<()> {
    custom_skip("def setUpModule(): raise unittest.SkipTest('offline')")
}

#[test]
fn python_custom_skip_cannot_mask_unfinished_id() {
    let body = r#"import unittest
class A(unittest.TestCase):
    @classmethod
    def setUpClass(cls): raise unittest.SkipTest("offline")
    def test_optional(self): self.fail()
class B(unittest.TestCase):
    def run(self, result):
        super().run(result)
        result.stop()
    def test_ok(self): pass
class C(unittest.TestCase):
    def id(self): return "test_demo.A.test_optional"
    def test_late(self): self.fail()
"#;
    let lab = Lab::new(&[("test_demo.py", body)]);
    let counts = lab.rejected(
        "1",
        json!({"suite":"python"}),
        "did not finish: test_demo.A.test_optional",
    );
    assert_eq!(counts["skipped"], 1);
    assert_eq!(counts["not_run"], 1);
}

#[test]
fn node_helper_interpolation_and_index_division() -> Result<()> {
    let lab = Lab::new(&[
        (
            "checks/good.cjs",
            "require('node:test')('normal',()=>{});\n",
        ),
        (
            "checks/array.cjs",
            "const arr = [42]; const x=arr[0]/2; // helpers for node:test\nprocess.exit(0);\n",
        ),
        (
            "checks/path.mjs",
            "const n=2; const path=`/api/${n}`; // helper for node:test\nprocess.exit(0);\n",
        ),
        (
            "checks/number.js",
            "const x=42/2; // helper for node:test\nprocess.exit(0);\n",
        ),
        (
            "checks/neutral.cjs",
            "const arr=[42]; const x=arr[0]/2; // helpers for tests\nprocess.exit(0);\n",
        ),
    ]);
    lab.run(
        "1",
        json!({"suite":"node","suite_path":"checks","required":["checks/good.cjs > normal"]}),
    )?;
    let counts = lab.counts("1");
    assert_eq!(counts["passed"], 1);
    assert_eq!(counts["executed"], 1);
    Ok(())
}

#[test]
fn node_helper_syntax_cannot_hide_real_early_exit() {
    for expression in [
        "const n='42' / 2;",
        "const n=\"42\" / 2;",
        "const n=`42` / 2;",
        "const n=/42/ / 2;",
        "let n=42; const x=n++ / 2;",
        "const x=Math.floor(42) / 2;",
        "if /* condition */ (Boolean(true)) /[/*]/.test('x');",
        "const x=(42+2) / 2;",
        "if (true) /[/*]/.test('x');",
        "const arr=[42]; const x=arr[0]/2;",
        "const n=2; const path=`/api/${n}`;",
        "const s=`${1} //`;",
    ] {
        let body = format!(
            "{expression} // helper for node:test\nprocess.exit(0);\nrequire('node:test')('late',()=>{{throw 1}});\n"
        );
        let lab = Lab::new(&[
            (
                "checks/good.cjs",
                "require('node:test')('normal',()=>{});\n",
            ),
            ("checks/early.cjs", &body),
        ]);
        lab.rejected(
            "1",
            json!({"suite":"node","suite_path":"checks"}),
            "did not finish: checks/early.cjs",
        );
    }
}

#[test]
fn python_combined_site_and_utf8_options() {
    foreign_import(
        r#"subprocess.run([sys.executable,"-BSXutf8","-c","import sample; assert sample.x == 1"], cwd=other, check=True)"#,
    );
}

#[test]
fn python_combined_site_and_command() {
    foreign_import(
        r#"subprocess.run([sys.executable,"-BScimport sample; assert sample.x == 1"], cwd=other, check=True)"#,
    );
}

#[test]
fn python_combined_site_and_separate_option_value() {
    foreign_import(
        r#"subprocess.run([sys.executable,"-BSX","utf8",other / "sample.py"], check=True)"#,
    );
}

#[test]
fn python_child_arguments_are_not_interpreter_flags() -> Result<()> {
    let body = case(
        r#"    def test_child(self):
        import pathlib, subprocess
        git = ["git","rev-parse","--path-format=absolute","--git-common-dir"]
        other = pathlib.Path(subprocess.check_output(git, text=True, encoding="utf-8").strip()).parent
        for flags in (['-BXSomeSetting','-c','pass'], ['-Bcpass','-S'], ['-BW','ignore','-c','pass']):
            subprocess.run([sys.executable,*flags], cwd=other, check=True)
"#,
    );
    Lab::new(&[("test_child.py", &body)]).run("1", json!({"suite":"python"}))
}

#[test]
fn python_base_test_suite() -> Result<()> {
    let body = case(
        r#"    def test_one(self): self.assertEqual(2+2, 4)
def load_tests(loader, tests, pattern):
    return unittest.BaseTestSuite([T("test_one")])
"#,
    );
    let lab = Lab::new(&[("test_base.py", &body)]);
    lab.run(
        "1",
        json!({"suite":"python","required":["test_base.T.test_one"]}),
    )?;
    assert_eq!(lab.counts("1")["passed"], 1);
    Ok(())
}

#[test]
fn python_nested_base_suite_keeps_unfinished_cases() {
    let body = case(
        r#"    def run(self, result):
        super().run(result)
        result.stop()
    def test_one(self): pass
    def test_two(self): self.fail()
def load_tests(loader, tests, pattern):
    return unittest.BaseTestSuite([unittest.BaseTestSuite([T("test_one"), T("test_two")])])
"#,
    );
    let lab = Lab::new(&[("test_base.py", &body)]);
    let counts = lab.rejected(
        "1",
        json!({"suite":"python"}),
        "did not finish: test_base.T.test_two",
    );
    assert_eq!(counts["passed"], 1);
    assert_eq!(counts["not_run"], 1);
}

#[test]
fn python_shadowed_startup_inherited_path() {
    foreign_import(
        r#"import os
        site = other.parent / 'site'
        site.mkdir()
        (site / 'sitecustomize.py').write_text('# project startup\n')
        os.environ['PYTHONPATH'] = str(site) + os.pathsep + os.environ['PYTHONPATH']
        subprocess.run([sys.executable,'-B','-c','import sample; assert sample.x == 1'], cwd=other, check=True)"#,
    );
}

#[test]
fn python_shadowed_startup_explicit_path() {
    foreign_import(
        r#"import os
        site = other.parent / 'site' / 'sitecustomize'
        site.mkdir(parents=True)
        (site / '__init__.py').write_text('# project startup\n')
        env = os.environ.copy()
        env['PYTHONPATH'] = os.pathsep.join(['../site', env['PYTHONPATH'],str(other)])
        subprocess.run([sys.executable,'-B','-c','import sample; assert sample.x == 1'], cwd=other, env=env, check=True)"#,
    );
}

#[test]
fn python_unrelated_search_path_keeps_tracking() -> Result<()> {
    let body = case(
        r#"    def test_child(self):
        import pathlib, subprocess
        other = pathlib.Path(subprocess.check_output(['git','rev-parse','--path-format=absolute','--git-common-dir'],text=True,encoding='utf-8').strip()).parent
        site = other.parent / 'site'
        site.mkdir()
        env = os.environ.copy()
        env['PYTHONPATH'] = str(site) + os.pathsep + env['PYTHONPATH']
        subprocess.run([sys.executable,'-B','-c','pass'], cwd=other, env=env, check=True)
"#,
    );
    Lab::new(&[("test_child.py", &body)]).run("1", json!({"suite":"python"}))
}

#[test]
fn conflict_divider_with_text_is_not_a_heading() -> Result<()> {
    let lab = Lab::new(&[(".gitattributes", "*.md -text\n")]);
    let goal = edits(json!([
        {"path":"heading.md","find":"","replace":"Title\r\n=======\r\n"},
        {"path":"conflict.txt","find":"","replace":"======= chunk\n"},
        {"path":"another.md","find":"","replace":"======= conflicting content\r\n"}
    ]));
    let error = lab
        .run("1", json!({"suite":"diff","goal":goal}))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("conflict.txt:1: leftover conflict marker"),
        "{error}"
    );
    assert!(
        error.contains("another.md:1: leftover conflict marker"),
        "{error}"
    );
    assert!(!error.contains("heading.md:2:"), "{error}");
    Ok(())
}

#[test]
fn node_grouped_division_before_comment() -> Result<()> {
    let lab = Lab::new(&[
        ("checks/good.cjs", "require('node:test')('math',()=>{});\n"),
        (
            "checks/ratio.cjs",
            "const x=(42+2) / 2; // helper for node:test\nprocess.exit(0);\n",
        ),
    ]);
    lab.run(
        "1",
        json!({"suite":"node","suite_path":"checks","required":["checks/good.cjs > math"]}),
    )?;
    assert_eq!(lab.counts("1")["passed"], 1);
    Ok(())
}

#[test]
fn subfolder_relative_diff_reads_staged_headings() -> Result<()> {
    let lab = Lab::new(&[("sub/old.md", "One\n"), ("deep/project/old.md", "Two\n")]);
    git(&lab.root(), &["config", "diff.relative", "true"])?;
    for (id, folder, name) in [
        ("1", "sub", "heading.md"),
        ("2", "deep/project", "docs/another heading.md"),
    ] {
        let goal = edits(json!([{"path":name,"find":"","replace":"Title\n=======\n"}]));
        lab.run_in(
            &lab.root().join(folder),
            id,
            json!({"suite":"diff","goal":goal}),
        )?;
        let work = lab.base().join(id).join("work");
        assert_eq!(
            git(&work, &["show", &format!(":{folder}/{name}")])?.replace("\r\n", "\n"),
            "Title\n======="
        );
    }
    Ok(())
}

#[test]
fn subfolder_relative_diff_cannot_mask_conflicts() -> Result<()> {
    let lab = Lab::new(&[
        ("heading.md", "Title\n=======\n"),
        ("sub/heading.md", "Title\n"),
    ]);
    let root = lab.root();
    git(&root, &["config", "diff.relative", "true"])?;
    fs::write(root.join("sub/heading.md"), "Title\n======= conflict\n")?;
    git(&root, &["add", "--", "sub/heading.md"])?;
    let error = whitespace(&root.join("sub")).unwrap_err().to_string();
    assert!(
        error.contains("sub/heading.md:2: leftover conflict marker"),
        "{error}"
    );
    Ok(())
}

#[test]
fn node_call_division_before_comment() -> Result<()> {
    let lab = Lab::new(&[
        (
            "comparison/good.cjs",
            "require('node:test')('normal',()=>{});\n",
        ),
        (
            "comparison/nontest.cjs",
            "const x=Math.floor(42) / 2; // helper for node:test\nprocess.exit(0);\n",
        ),
        (
            "comparison/nested.mjs",
            "const x = Math.max(1, Number('42'))/2; /* node:test */ process.exit(0);\n",
        ),
        (
            "comparison/call.js",
            "function value(){return 42} const x=value() /* unit */ / 2; // node:test\nprocess.exit(0);\n",
        ),
        (
            "comparison/inner.cjs",
            "const x=Math.floor((42+2) / 2) / 3; // node:test\nprocess.exit(0);\n",
        ),
        (
            "comparison/chain.cjs",
            "const x=Math.PI / (Math.floor(42)+1) / 2; // node:test\nprocess.exit(0);\n",
        ),
        (
            "comparison/plain.cjs",
            "const x=42 / 2; // helper for node:test\nprocess.exit(0);\n",
        ),
        (
            "comparison/neutral.cjs",
            "const x=Math.floor(42) / 2; // helper\nprocess.exit(0);\n",
        ),
    ]);
    lab.run(
        "1",
        json!({"suite":"node","suite_path":"comparison","required":["comparison/good.cjs > normal"]}),
    )?;
    let counts = lab.counts("1");
    assert_eq!(counts["passed"], 1);
    assert_eq!(counts["executed"], 1);
    Ok(())
}

fn fixture_reentry(setup: &str, stop: bool) -> Lab {
    let body = format!(
        r#"import unittest
from other import Stop

calls = 0
class Optional(unittest.TestCase):
    def test_first(self): self.fail("expected skip")
    def test_second(self): self.fail("reached")
{setup}

def load_tests(loader, tests, pattern):
    return unittest.TestSuite([
        Optional("test_first"), Stop("test_ok"), Optional("test_second")
    ])
"#
    );
    let other = format!(
        r#"import unittest
class Stop(unittest.TestCase):
    def run(self, result):
        super().run(result)
        {}
    def test_ok(self): pass
"#,
        if stop { "result.stop()" } else { "pass" }
    );
    if setup == CLASS_SKIP_ONCE {
        Lab::new(&[(
            "test_sample.py",
            &body.replace("from other import Stop", &other),
        )])
    } else {
        Lab::new(&[("test_sample.py", &body), ("other.py", &other)])
    }
}

const CLASS_SKIP_ONCE: &str = r#"    @classmethod
    def setUpClass(cls):
        global calls
        calls += 1
        if calls == 1: raise unittest.SkipTest("offline")"#;
const MODULE_SKIP_ONCE: &str = r#"def setUpModule():
    global calls
    calls += 1
    if calls == 1: raise unittest.SkipTest("offline")"#;

fn check_fixture_reentry(setup: &str) {
    let lab = fixture_reentry(setup, true);
    let counts = lab.rejected(
        "1",
        json!({"suite":"python"}),
        "did not finish: test_sample.Optional.test_second",
    );
    assert_eq!(counts["passed"], 1);
    assert_eq!(counts["skipped"], 1);
    assert_eq!(counts["not_run"], 1);
}

#[test]
fn python_fixture_class_reentry_after_stop() {
    check_fixture_reentry(CLASS_SKIP_ONCE);
}

#[test]
fn python_fixture_module_reentry_after_stop() {
    check_fixture_reentry(MODULE_SKIP_ONCE);
}

#[test]
fn python_fixture_reentry_without_stop() {
    for setup in [CLASS_SKIP_ONCE, MODULE_SKIP_ONCE] {
        let lab = fixture_reentry(setup, false);
        let counts = lab.rejected("1", json!({"suite":"python"}), "1 failed");
        assert_eq!(counts["passed"], 1);
        assert_eq!(counts["skipped"], 1);
        assert_eq!(counts["not_run"], 0);
    }
}

#[test]
fn python_fixture_skips_consecutive_and_repeated_groups() -> Result<()> {
    let body = r#"import unittest
class Optional(unittest.TestCase):
    @classmethod
    def setUpClass(cls): raise unittest.SkipTest("offline")
    def test_one(self): self.fail()
    def test_two(self): self.fail()
class Normal(unittest.TestCase):
    def test_ok(self): pass
def load_tests(loader, tests, pattern):
    return unittest.TestSuite([Optional("test_one"), Optional("test_two"),
        Normal("test_ok"), unittest.TestSuite([Optional("test_one")])])
"#;
    let lab = Lab::new(&[("test_group.py", body)]);
    lab.run("1", json!({"suite":"python"}))?;
    assert_eq!(lab.counts("1")["skipped"], 3);
    assert_eq!(lab.counts("1")["passed"], 1);
    Ok(())
}

#[test]
fn node_literal_division_before_comment() -> Result<()> {
    let lab = Lab::new(&[
        ("minimal/good.cjs", "require('node:test')('one',()=>{});\n"),
        (
            "minimal/helper.cjs",
            "const n='42' / 2; // helper for node:test\nprocess.exit(0);\n",
        ),
        (
            "minimal/double.js",
            "const n=\"42\" /* number */ / 2; /* node:test */ process.exit(0);\n",
        ),
        (
            "minimal/template.mjs",
            "const n=`4${2}` / 2; // node:test\nprocess.exit(0);\n",
        ),
        (
            "minimal/regex.cjs",
            "const n=/42/ / 2; // node:test\nprocess.exit(0);\n",
        ),
        (
            "minimal/postfix.cjs",
            "let n=42; const x=n++ / 2; // node:test\nprocess.exit(0);\n",
        ),
        (
            "minimal/number.cjs",
            "const n=42 / 2; // node:test\nprocess.exit(0);\n",
        ),
    ]);
    lab.run(
        "1",
        json!({"suite":"node","suite_path":"minimal","required":["minimal/good.cjs > one"]}),
    )?;
    let counts = lab.counts("1");
    assert_eq!(counts["executed"], 1);
    assert_eq!(counts["passed"], 1);
    Ok(())
}

#[test]
fn python_fixture_stop_inside_group() {
    let body = r#"import unittest
class Normal(unittest.TestCase):
    def test_ok(self): pass
class Optional(unittest.TestCase):
    @classmethod
    def setUpClass(cls): raise unittest.SkipTest("offline")
    def test_first(self): self.fail()
    def test_last(self): self.fail()
class StopSuite(unittest.TestSuite):
    def run(self, result):
        super().run(result)
        result.stop()
        return result
def load_tests(loader, tests, pattern):
    return unittest.TestSuite([Normal("test_ok"), StopSuite([Optional("test_first")]),
        Optional("test_last")])
"#;
    let lab = Lab::new(&[("test_group.py", body)]);
    let counts = lab.rejected(
        "1",
        json!({"suite":"python"}),
        "did not finish: test_group.Optional.test_last",
    );
    assert_eq!(counts["skipped"], 1);
    assert_eq!(counts["not_run"], 1);
}

#[test]
fn python_fixture_skip_does_not_cover_base_suite() -> Result<()> {
    let body = r#"import unittest
class T(unittest.TestCase):
    @classmethod
    def setUpClass(cls): raise unittest.SkipTest("offline")
    def test_first(self): self.fail()
    def test_last(self): pass
def load_tests(loader, tests, pattern):
    return unittest.TestSuite([T("test_first"), unittest.BaseTestSuite([T("test_last")])])
"#;
    let lab = Lab::new(&[("test_group.py", body)]);
    lab.run(
        "1",
        json!({"suite":"python","required":["test_group.T.test_last"]}),
    )?;
    assert_eq!(lab.counts("1")["skipped"], 1);
    assert_eq!(lab.counts("1")["passed"], 1);
    Ok(())
}

#[test]
fn python_fixture_unhashable_class() -> Result<()> {
    let body = r#"import unittest
class Meta(type):
    __hash__ = None
class T(unittest.TestCase, metaclass=Meta):
    def test_one(self): pass
"#;
    Lab::new(&[("test_meta.py", body)]).run(
        "1",
        json!({"suite":"python","required":["test_meta.T.test_one"]}),
    )
}
