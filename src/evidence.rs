//! Host evidence. A test run counts only when Kivuno's own runner or reporter recorded
//! the outcome of each test. Exit codes and console text cannot establish that tests ran.
use crate::{command, now, process::Group, project::*};
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

/// The check that the user declares before any agent starts.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Suite {
    kind: String,
    path: String,
    required: BTreeSet<String>,
    minimum: usize,
}
impl Suite {
    pub fn new(
        root: &Path,
        kind: &str,
        path: &str,
        required: &[String],
        minimum: usize,
    ) -> Result<Self> {
        ensure!(
            matches!(kind, "diff" | "cargo" | "python" | "node"),
            "Select a test suite"
        );
        let path = path.trim().replace('\\', "/");
        let path = path.trim_start_matches("./").trim_end_matches('/');
        let path = if path.is_empty() { "." } else { path };
        if path != "." {
            ensure!(!path.starts_with('-'), "Invalid test folder");
            safe_path(root, path)?;
        }
        let required: BTreeSet<_> = required
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        ensure!(required.len() <= 500, "Too many required tests");
        Ok(Self {
            kind: kind.into(),
            path: path.into(),
            required,
            minimum: minimum.max(1),
        })
    }
    pub fn functional(&self) -> bool {
        self.kind != "diff"
    }
    /// Cargo cannot use `--locked` in a project that does not commit its lock file.
    fn locked(&self, root: &Path) -> bool {
        let manifest = root.join(&self.path).join("Cargo.toml");
        let found = command("cargo")
            .current_dir(root)
            .args(["locate-project", "--workspace", "--message-format=plain"])
            .arg("--manifest-path")
            .arg(manifest)
            .output();
        let found = found.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
        let folder = found
            .ok()
            .and_then(|f| Some(Path::new(&f).parent()?.to_owned()));
        folder
            .is_none_or(|f| git(&f, &["ls-files", "--", "Cargo.lock"]).is_ok_and(|l| !l.is_empty()))
    }
    pub fn command(&self, root: &Path) -> String {
        let locked = if self.kind == "cargo" && !self.locked(root) {
            ""
        } else {
            " --locked"
        };
        match (self.kind.as_str(), self.path.as_str()) {
            ("diff", _) => "git diff --cached --check".into(),
            ("python", p) => format!("python -B -m unittest discover -s {p} -v"),
            ("node", ".") => "node --test".into(),
            ("node", p) => {
                format!("node --require node_exit.cjs node_folder.mjs \"{p}\" report.json")
            }
            (_, ".") => format!("cargo test{locked} --offline"),
            (_, p) => format!("cargo test{locked} --offline --manifest-path {p}/Cargo.toml"),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Passed,
    ExpectedFailure,
    Skipped,
    Failed,
    Error,
}
/// What a runner recorded, before any judgment.
#[derive(Deserialize, Default)]
struct Report {
    runner: String,
    discovered: Vec<String>,
    outcomes: BTreeMap<String, Outcome>,
    /// Additional executions with the same public test ID.
    #[serde(default)]
    repeated: Vec<(String, Outcome)>,
    /// Discovered tests, or whole test files, that ended without a result. A process can
    /// end early with status 0.
    unfinished: Vec<String>,
    /// Project files that came from another checkout and not from the tested tree.
    #[serde(default)]
    strays: Vec<String>,
    #[serde(default)]
    unverified_child: bool,
}
impl Report {
    fn note(&mut self, id: String, outcome: Outcome) {
        use std::collections::btree_map::Entry;
        match self.outcomes.entry(id) {
            Entry::Occupied(old) => self.repeated.push((old.key().clone(), outcome)),
            Entry::Vacant(slot) => {
                slot.insert(outcome);
            }
        }
    }
}
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Counts {
    pub discovered: usize,
    /// Tests whose body produced a result. Skipped and unreached tests are excluded.
    pub executed: usize,
    pub passed: usize,
    pub failed: usize,
    pub errors: usize,
    pub skipped: usize,
    pub expected_failures: usize,
    pub not_run: usize,
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    #[default]
    None,
    Format,
    Functional,
    Acceptance,
}
/// Evidence for one exact tree. Fields stay private so that other modules cannot
/// build a passing receipt without running `check`.
#[derive(Serialize, Clone, Debug, Default)]
pub struct Receipt {
    class: Class,
    tree: String,
    command: String,
    runner: String,
    exit: String,
    success: bool,
    suite: Suite,
    counts: Option<Counts>,
    outcomes: BTreeMap<String, Outcome>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    repeated: Vec<(String, Outcome)>,
    acceptance: BTreeMap<String, V>,
    /// Problems the host saw outside the test results.
    problems: Vec<String>,
    log: String,
}
impl Receipt {
    fn load(&mut self, report: Report) {
        // Count executions, even when several cases share a public ID.
        let mut missing = BTreeMap::<_, usize>::new();
        for id in &report.discovered {
            *missing.entry(id).or_default() += 1;
        }
        let results = || {
            report
                .outcomes
                .iter()
                .chain(report.repeated.iter().map(|(id, o)| (id, o)))
        };
        for (id, _) in results() {
            if let Some(n) = missing.get_mut(id) {
                *n = n.saturating_sub(1);
            }
        }
        let not_run = missing.values().sum::<usize>();
        let finished = report.outcomes.len() + report.repeated.len();
        let count = |o| results().filter(|(_, v)| **v == o).count();
        let skipped = count(Outcome::Skipped);
        self.counts = Some(Counts {
            discovered: finished + not_run,
            executed: finished - skipped,
            passed: count(Outcome::Passed),
            failed: count(Outcome::Failed),
            errors: count(Outcome::Error),
            skipped,
            expected_failures: count(Outcome::ExpectedFailure),
            not_run,
        });
        if !report.unfinished.is_empty() {
            let few = report.unfinished.iter().take(5).cloned();
            self.problems.push(format!(
                "{} discovered tests did not finish: {}",
                report.unfinished.len(),
                few.collect::<Vec<_>>().join(", ")
            ));
        }
        if report.unverified_child {
            self.problems.push(
                "Cannot verify a Python child using paths from another checkout without import tracking. Run it in the tested tree".into()
            );
        }
        if let Some(file) = report.strays.first() {
            self.problems.push(format!(
                "The tests imported {file} from another checkout, which does not have the changes. Put the project folder first on sys.path"
            ));
        }
        self.runner = report.runner;
        self.outcomes = report.outcomes;
        self.repeated = report.repeated;
        // Required IDs must pass every time. Keep the worst result under
        // the public ID and preserve all other outcomes in the receipt.
        for (id, outcome) in &mut self.repeated {
            let worst = self.outcomes.entry(id.clone()).or_insert(*outcome);
            if *outcome > *worst {
                std::mem::swap(worst, outcome);
            }
        }
    }
    /// Every reason this receipt does not establish tested behavior.
    pub fn defects(&self) -> Vec<String> {
        if self.class != Class::Functional {
            return vec!["No behavioral verification".into()];
        }
        let mut d = self.problems.clone();
        let Some(c) = &self.counts else {
            if d.is_empty() {
                d.push("No structured test results".into());
            }
            return d;
        };
        if c.discovered == 0 {
            d.push(format!("No tests discovered in {}", self.suite.path));
        } else if c.executed == 0 {
            d.push(format!("None of the {} tests ran", c.discovered));
        } else if c.passed == 0 {
            d.push("No effective passes".into());
        }
        if c.failed + c.errors > 0 {
            d.push(format!("{} failed, {} errors", c.failed, c.errors));
        }
        if c.passed > 0 && c.passed < self.suite.minimum {
            d.push(format!(
                "{} effective passes, {} required",
                c.passed, self.suite.minimum
            ));
        }
        for id in &self.suite.required {
            match self.outcomes.get(id) {
                Some(Outcome::Passed) => {}
                Some(o) => d.push(format!("Required test {id}: {}", json!(o))),
                None => d.push(format!("Required test {id}: not run")),
            }
        }
        if !self.success {
            d.push(format!("Test command reported {}", self.exit));
        }
        d
    }
    /// The functional gate. `tree` is the tree about to be accepted or published.
    pub fn qualify(&self, tree: &str) -> Result<()> {
        let defects = self.defects();
        ensure!(
            defects.is_empty(),
            "Functional verification missing. {}",
            defects.join(". ")
        );
        ensure!(
            !tree.is_empty() && self.tree == tree,
            "Stale test receipt. Tests ran on tree {}, current tree is {tree}",
            self.tree
        );
        Ok(())
    }
    pub fn headline(&self) -> String {
        match self.class {
            Class::None => return "No checks ran".into(),
            Class::Format => {
                return format!(
                    "Format checked · {} · no behavioral verification",
                    self.command
                );
            }
            Class::Acceptance => {
                return format!(
                    "Acceptance evidence recorded for {} tasks · no automated tests",
                    self.acceptance.len()
                );
            }
            Class::Functional => {}
        }
        let defects = self.defects();
        let counts = self.counts.as_ref().map_or(String::new(), |c| {
            format!(
                "\n{} discovered · {} executed · {} passed · {} failed · {} errors · {} skipped · {} expected failures · {} not run",
                c.discovered, c.executed, c.passed, c.failed, c.errors, c.skipped, c.expected_failures, c.not_run
            )
        });
        format!(
            "{} · {}{counts}{}",
            if defects.is_empty() {
                "Functional tests passed"
            } else {
                "NOT VERIFIED"
            },
            self.command,
            if defects.is_empty() {
                String::new()
            } else {
                format!("\n{}", defects.join("\n"))
            }
        )
    }
    /// Everything except the per-test map and the log, for events and reviewers.
    pub fn summary(&self) -> V {
        let mut v = self.full();
        for key in ["outcomes", "repeated", "log"] {
            v.as_object_mut().unwrap().remove(key);
        }
        v
    }
    pub fn full(&self) -> V {
        let mut v = json!(self);
        let defects = self.defects();
        v["qualified"] = json!(defects.is_empty());
        v["defects"] = json!(defects);
        v
    }
    pub fn log(&self) -> &str {
        &self.log
    }
    /// Non-code work is accepted against its own criteria, not against unit tests.
    pub fn accepted(tasks: BTreeMap<String, V>) -> Self {
        Self {
            class: Class::Acceptance,
            acceptance: tasks,
            ..Default::default()
        }
    }
}
/// One checkable statement that supports a non-code result.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Acceptance {
    /// The acceptance criterion that this item supports.
    criterion: String,
    /// A file path, URL or record that a reader can open.
    source: String,
    /// What that source shows.
    observed: String,
}
pub fn substantiated(items: &[Acceptance]) -> bool {
    !items.is_empty()
        && items.iter().all(|e| {
            [&e.criterion, &e.source, &e.observed]
                .iter()
                .all(|s| !s.trim().is_empty())
        })
}

pub fn check(
    root: &Path,
    suite: &Suite,
    tree: &str,
    stop: &AtomicBool,
    dir: &Path,
) -> Result<Receipt> {
    let limit = Duration::from_secs(30 * 60);
    collect(root, suite, &suite.kind, tree, stop, dir, limit)
}
/// `program` differs from the suite kind only when tests simulate a missing interpreter.
fn collect(
    root: &Path,
    suite: &Suite,
    program: &str,
    tree: &str,
    stop: &AtomicBool,
    dir: &Path,
    limit: Duration,
) -> Result<Receipt> {
    let mut r = Receipt {
        class: Class::Functional,
        tree: tree.into(),
        command: suite.command(root),
        suite: suite.clone(),
        ..Default::default()
    };
    if !suite.functional() {
        whitespace(root)?;
        r.class = Class::Format;
        r.success = true;
        return Ok(r);
    }
    if let Err(e) = settled(root, tree, true) {
        r.problems.push(e.to_string());
        return Ok(r);
    }
    let start = if suite.path == "." {
        root.to_owned()
    } else {
        safe_path(root, &suite.path)?
    };
    if !start.is_dir() {
        r.problems
            .push(format!("Test folder {} does not exist", suite.path));
        return Ok(r);
    }
    // Outside the worktree, new for every run.
    let bay = dir.join(format!("check-{}", now()));
    fs::create_dir(&bay)?;
    let report = bay.join("report.json");
    let Some(mut cmd) = prepare(root, suite, program, &bay, &report)? else {
        r.problems.push(format!(
            "{program} is unavailable. No tests ran. Install it or add it to PATH"
        ));
        return Ok(r);
    };
    let top = git(root, &["rev-parse", "--show-toplevel"])?;
    let checkouts = git(root, &["worktree", "list", "--porcelain"])?;
    let checkouts = checkouts
        .lines()
        .filter_map(|l| l.strip_prefix("worktree "));
    let others: Vec<_> = checkouts.filter(|c| *c != top).collect();
    let log = bay.join("output.log");
    let out = fs::File::create(&log)?;
    let child = cmd
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(out.try_clone()?)
        .stderr(out)
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            r.problems.push(format!(
                "{program} is unavailable ({e}). No tests ran. Install it or add it to PATH"
            ));
            return Ok(r);
        }
    };
    let group = Group::of(&child);
    if let Some(mut input) = child.stdin.take()
        && suite.kind == "python"
    {
        // A runner that already exited leaves no report, which is handled below.
        let _ = write!(
            input,
            "{}",
            json!({"path":suite.path,"report":report,"top":top,"others":others})
        );
    }
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let stopped = stop.load(Ordering::Relaxed);
        if stopped || start.elapsed() > limit {
            drop(group);
            let _ = child.kill();
            let _ = child.wait();
            r.log = tail(&log, 4000)?;
            clear(&top, &bay, &mut r.log)?;
            ensure!(!stopped, "Test stopped");
            r.problems.push(format!(
                "The tests, with any build, did not end within {} minutes",
                limit.as_secs() / 60
            ));
            return Ok(r);
        }
        thread::sleep(Duration::from_millis(150));
    };
    // Whatever the tests left running could still write to the tree that they tested.
    drop(group);
    r.log = tail(&log, 4000)?;
    clear(&top, &bay, &mut r.log)?;
    r.exit = status.to_string();
    r.success = status.success();
    let results = if suite.kind == "cargo" {
        libtest(&bay)
    } else {
        fs::read(&report)
            .map_err(anyhow::Error::from)
            .and_then(|b| Ok(serde_json::from_slice(&b)?))
    };
    match results {
        Ok(v) => r.load(v),
        Err(_) => r.problems.push(format!(
            "{program} left no structured test results ({status})"
        )),
    }
    if let Err(e) = settled(root, tree, false) {
        r.problems.push(e.to_string());
    }
    Ok(r)
}

/// Move files that the tests left out of the worktree, where they would stop the next check.
/// There were none before the tests. A file that is in use stays and is named by that check.
fn clear(top: &str, bay: &Path, log: &mut String) -> Result<()> {
    let top = Path::new(top);
    let names = git(top, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    for name in names.split_terminator('\0') {
        log.push_str(&format!(
            "\nMoved {name}, which the tests left, to {}",
            bay.display()
        ));
        let to = bay.join("left").join(name);
        fs::create_dir_all(to.parent().unwrap_or(bay))?;
        let _ = fs::rename(top.join(name.trim_end_matches('/')), to);
    }
    Ok(())
}
/// The end of a log. Tests can print more than fits in memory.
fn tail(path: &Path, limit: u64) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let start = file.metadata()?.len().saturating_sub(limit);
    file.seek(SeekFrom::Start(start))?;
    let mut text = vec![];
    file.take(limit).read_to_end(&mut text)?;
    Ok(String::from_utf8_lossy(&text).into())
}
/// Build the host-controlled command. `None` means the toolchain is missing.
fn prepare(
    root: &Path,
    suite: &Suite,
    program: &str,
    bay: &Path,
    report: &Path,
) -> Result<Option<Command>> {
    let mut c = command(program);
    match suite.kind.as_str() {
        "python" => {
            let runner = bay.join("unittest_run.py");
            fs::write(&runner, include_str!("harness/unittest_run.py"))?;
            fs::write(
                bay.join("import_watch.py"),
                include_str!("harness/import_watch.py"),
            )?;
            // -B blocks writes only. Use a fresh lookup path for this
            // interpreter and its children to avoid stale ignored bytecode.
            c.env("PYTHONPYCACHEPREFIX", bay.join("pycache"))
                .arg("-B")
                .arg(runner);
        }
        "node" => {
            let reporter = bay.join("node_reporter.mjs");
            fs::write(&reporter, include_str!("harness/node_reporter.mjs"))?;
            let preload = bay.join("node_exit.cjs");
            fs::write(&preload, include_str!("harness/node_exit.cjs"))?;
            c.arg("--require").arg(preload);
            if suite.path == "." {
                let url = url::Url::from_file_path(&reporter)
                    .map_err(|_| anyhow::anyhow!("Invalid run folder"))?;
                let mut target = std::ffi::OsString::from("--test-reporter-destination=");
                target.push(report);
                c.arg("--test")
                    .arg(format!("--test-reporter={url}"))
                    .arg(target);
            } else {
                let runner = bay.join("node_folder.mjs");
                fs::write(&runner, include_str!("harness/node_folder.mjs"))?;
                c.arg(runner).arg(&suite.path).arg(report);
            }
        }
        "cargo" => {
            let Ok(info) = command("rustc").current_dir(root).arg("-vV").output() else {
                return Ok(None);
            };
            let info = String::from_utf8_lossy(&info.stdout).into_owned();
            let Some(host) = info.lines().find_map(|l| l.strip_prefix("host: ")) else {
                return Ok(None);
            };
            // Cargo starts each test binary through this wrapper, which asks libtest to
            // write outcomes to a new file beside it and then lists all tests of the binary.
            let wrapper = bay.join("kivuno-libtest.cmd");
            fs::write(
                &wrapper,
                include_str!("harness/libtest.cmd").replace('\n', "\r\n"),
            )?;
            // The variable replaces a runner of the project, where a `--config` value fails to
            // merge with it. Cargo splits the value at spaces, so the folder goes on PATH.
            let mut paths = vec![bay.to_owned()];
            paths.extend(std::env::split_paths(
                &std::env::var_os("PATH").unwrap_or_default(),
            ));
            let triple = host.to_uppercase().replace(['-', '.'], "_");
            c.env("PATH", std::env::join_paths(paths)?).env(
                format!("CARGO_TARGET_{triple}_RUNNER"),
                "kivuno-libtest.cmd",
            );
            let top = git(root, &["rev-parse", "--show-toplevel"])?;
            let target = Path::new(&top).parent().unwrap_or(root);
            let target = target.join("cargo-target");
            // A folder shared between checkouts can hold a fresh-looking binary that was
            // built from another tree. JSON string escapes are valid in a TOML basic string.
            c.arg("--config")
                .arg(format!("build.build-dir={}", json!(target)))
                .arg("test");
            if suite.locked(root) {
                c.arg("--locked");
            }
            c.arg("--offline").arg("--target-dir").arg(target);
            if suite.path != "." {
                c.arg("--manifest-path")
                    .arg(format!("{}/Cargo.toml", suite.path));
            }
        }
        _ => bail!("Select a test suite"),
    }
    Ok(Some(c))
}

/// Read libtest log files. IDs are `target::module::test`. Doctests are not included.
fn libtest(bay: &Path) -> Result<Report> {
    let mut r = Report {
        runner: "libtest".into(),
        ..Default::default()
    };
    let mut files = 0;
    for entry in fs::read_dir(bay)? {
        let path = entry?.path();
        if path.extension().is_none_or(|e| e != "libtest") {
            continue;
        }
        files += 1;
        let stem = path.file_stem().unwrap().to_string_lossy();
        let target = stem.rsplit_once('-').map_or(&*stem, |(name, _)| name);
        // `ok NAME`, `failed NAME`, `ignored: reason NAME`, `failed: reason NAME`
        let mut records: Vec<String> = vec![];
        for line in fs::read_to_string(&path)?.lines() {
            let word = line.split([':', ' ']).next().unwrap_or_default();
            match records.last_mut() {
                _ if matches!(word, "ok" | "failed" | "ignored") => records.push(line.into()),
                // A reason can span lines, as for `should_panic` with another message.
                Some(r) if r.starts_with("failed:") || r.starts_with("ignored:") => {
                    r.push('\n');
                    r.push_str(line);
                }
                _ => bail!("Unreadable libtest log"),
            }
        }
        let mut done = BTreeSet::new();
        for record in &records {
            let (state, name) = record.rsplit_once(' ').unwrap_or((record, ""));
            let outcome = match state.split([':', ' ']).next().unwrap_or_default() {
                "ok" if state == "ok" => Outcome::Passed,
                "failed" => Outcome::Failed,
                "ignored" => Outcome::Skipped,
                _ => bail!("Unreadable libtest log"),
            };
            ensure!(!name.is_empty(), "Unreadable libtest log");
            done.insert(name);
            r.note(format!("{target}::{name}"), outcome);
        }
        // `NAME: test` or `NAME: benchmark`
        for line in fs::read_to_string(path.with_extension("list"))?.lines() {
            let Some((name, "test" | "benchmark")) = line.rsplit_once(": ") else {
                bail!("Unreadable libtest list");
            };
            let id = format!("{target}::{name}");
            // A library and a program can share the target name.
            if !done.contains(name) {
                r.unfinished.push(id.clone());
            }
            r.discovered.push(id);
        }
    }
    ensure!(files > 0, "No libtest logs");
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Bench {
        tmp: tempfile::TempDir,
    }
    impl Bench {
        /// A `kivuno/test` branch whose GitHub origin is a local bare repository.
        fn new() -> Self {
            let b = Self {
                tmp: tempfile::tempdir().unwrap(),
            };
            fs::create_dir_all(b.root().join("checks")).unwrap();
            fs::write(
                b.root().join("checks/test_one.py"),
                "import unittest\nclass T(unittest.TestCase):\n    def test_ok(self): self.assertTrue(True)\n",
            )
            .unwrap();
            let remote = b.tmp.path().join("remote.git");
            git(b.tmp.path(), &["init", "--bare", remote.to_str().unwrap()]).unwrap();
            let transport = format!(
                "git receive-pack '{}' #",
                remote.to_string_lossy().replace('\\', "/")
            );
            for args in [
                &["init"][..],
                &["config", "user.name", "test"],
                &["config", "user.email", "test@example.org"],
                &["config", "ssh.variant", "simple"],
                &["config", "core.sshCommand", &transport],
                &["remote", "add", "origin", "git@github.com:org/repo.git"],
                &["checkout", "-b", "kivuno/test"],
                &["commit", "--allow-empty", "-m", "base"],
                &["add", "."],
            ] {
                git(&b.root(), args).unwrap();
            }
            b
        }
        fn root(&self) -> std::path::PathBuf {
            self.tmp.path().join("root")
        }
        fn tree(&self) -> String {
            git(&self.root(), &["write-tree"]).unwrap()
        }
        fn check(&self, kind: &str, program: &str) -> Receipt {
            let suite = Suite::new(&self.root(), kind, "checks", &[], 1).unwrap();
            collect(
                &self.root(),
                &suite,
                program,
                &self.tree(),
                &AtomicBool::new(false),
                self.tmp.path(),
                Duration::from_secs(600),
            )
            .unwrap()
        }
        fn publish(&self, receipt: &Receipt) -> Result<String> {
            publish(
                &self.root(),
                "kivuno/test",
                "org/repo",
                receipt,
                self.tmp.path(),
                &AtomicBool::new(false),
            )
        }
        fn pushed(&self) -> Option<String> {
            git(
                &self.tmp.path().join("remote.git"),
                &["rev-parse", "refs/heads/kivuno/test"],
            )
            .ok()
        }
    }

    #[test]
    fn stale_receipt_cannot_push() {
        let b = Bench::new();
        let receipt = b.check("python", "python");
        let tested = b.tree();
        receipt.qualify(&tested).unwrap();
        // An unstaged edit, then a new staged tree.
        fs::write(b.root().join("more.txt"), "a\n").unwrap();
        git(&b.root(), &["add", "."]).unwrap();
        let error = b.publish(&receipt).unwrap_err().to_string();
        assert!(error.contains("Stale test receipt"), "{error}");
        assert!(receipt.qualify("").is_err());
        git(&b.root(), &["rm", "-qf", "more.txt"]).unwrap();
        assert_eq!(b.tree(), tested);
        fs::write(b.root().join("checks/test_one.py"), "changed\n").unwrap();
        assert!(b.publish(&receipt).is_err());
        assert!(!b.tmp.path().join("push.json").exists());
        assert_eq!(b.pushed(), None);
    }
    #[test]
    fn qualified_receipt_pushes_the_tested_tree() {
        let b = Bench::new();
        let receipt = b.check("python", "python");
        let sha = b.publish(&receipt).unwrap();
        assert_eq!(b.pushed().as_deref(), Some(sha.as_str()));
        assert_eq!(
            git(&b.root(), &["rev-parse", &format!("{sha}^{{tree}}")]).unwrap(),
            receipt.tree
        );
    }
    #[test]
    fn other_receipts_cannot_push() {
        let b = Bench::new();
        let format = b.check("diff", "diff");
        assert!(format.success);
        for r in [
            format,
            Receipt::default(),
            Receipt::accepted(BTreeMap::from([("a".into(), V::Null)])),
        ] {
            assert!(r.qualify(&b.tree()).is_err());
            let error = b.publish(&r).unwrap_err().to_string();
            assert!(error.contains("No behavioral verification"), "{error}");
        }
        assert_eq!(b.pushed(), None);
    }
    #[test]
    fn unavailable_interpreter() {
        let b = Bench::new();
        for kind in ["python", "node", "cargo"] {
            let r = b.check(kind, "kivuno-missing-interpreter");
            assert_eq!(r.counts, None, "{kind}");
            assert_eq!(r.defects().len(), 1, "{:?}", r.defects());
            assert!(r.headline().starts_with("NOT VERIFIED"));
            assert!(r.defects()[0].contains("is unavailable"));
            assert!(b.publish(&r).is_err());
        }
    }
    #[test]
    fn untracked_files_disqualify() {
        let b = Bench::new();
        fs::write(b.root().join("checks/helper.py"), "x = 1\n").unwrap();
        let r = b.check("python", "python");
        assert!(
            r.defects()[0].contains("checks/helper.py"),
            "{:?}",
            r.defects()
        );
        assert!(r.counts.is_none());
    }
    #[test]
    fn tests_that_edit_the_tree_disqualify() {
        let b = Bench::new();
        fs::write(
            b.root().join("checks/test_one.py"),
            "import unittest\nclass T(unittest.TestCase):\n    def test_ok(self):\n        with open(__file__, 'a') as f: f.write('# edited')\n",
        )
        .unwrap();
        git(&b.root(), &["add", "."]).unwrap();
        let r = b.check("python", "python");
        assert_eq!(r.counts.as_ref().unwrap().passed, 1);
        assert!(
            r.defects()[0].contains("Working copy differs"),
            "{:?}",
            r.defects()
        );
    }
    #[test]
    fn suite_declaration() {
        let tmp = tempfile::tempdir().unwrap();
        let new = |kind: &str, path: &str| Suite::new(tmp.path(), kind, path, &[], 0);
        for path in ["../x", "/x", "C:/x", ".git", "-s", "a/../b", "node_modules"] {
            assert!(new("python", path).is_err(), "{path}");
        }
        assert!(new("", "").is_err());
        assert!(new("make", "").is_err());
        let s = new("python", ".\\skills\\megazerg\\tests\\").unwrap();
        assert_eq!((s.path.as_str(), s.minimum), ("skills/megazerg/tests", 1));
    }
    #[test]
    fn libtest_logs() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(libtest(tmp.path()).is_err());
        let log = tmp.path().join("app-0123456789abcdef.libtest");
        fs::write(
            &log,
            "ok a::b\nignored: not now c\nfailed: message d\nfailed e\nfailed: panic did not contain expected string\n      panic message: \"right\"\n expected substring: \"left\" f\nok g\n",
        )
        .unwrap();
        assert!(libtest(tmp.path()).is_err(), "no list");
        let list = log.with_extension("list");
        fs::write(&list, "a::b: test\nc: test\nleft: test\nslow: benchmark\n").unwrap();
        let r = libtest(tmp.path()).unwrap();
        assert_eq!(r.unfinished, ["app::left", "app::slow"]);
        // A library and a program can share a name.
        let other = tmp.path().join("app-0000000000000000.libtest");
        fs::write(&other, "ok left\n").unwrap();
        fs::write(other.with_extension("list"), "left: test\nslow: test\n").unwrap();
        let mut unfinished = libtest(tmp.path()).unwrap().unfinished;
        unfinished.sort();
        assert_eq!(unfinished, ["app::left", "app::slow", "app::slow"]);
        fs::remove_file(&other).unwrap();
        assert_eq!(r.outcomes["app::a::b"], Outcome::Passed);
        assert_eq!(r.outcomes["app::c"], Outcome::Skipped);
        assert_eq!(r.outcomes["app::d"], Outcome::Failed);
        assert_eq!(r.outcomes["app::e"], Outcome::Failed);
        assert_eq!(r.outcomes["app::f"], Outcome::Failed);
        assert_eq!(r.outcomes["app::g"], Outcome::Passed);
        assert_eq!(r.outcomes.len(), 6);
        fs::write(&list, "running 3 tests\n").unwrap();
        assert!(libtest(tmp.path()).is_err());
        fs::write(&list, "").unwrap();
        for unreadable in ["ok a b\n", "ok a\nmore b\n", "more b\n", "\n"] {
            fs::write(&log, unreadable).unwrap();
            assert!(libtest(tmp.path()).is_err(), "{unreadable:?}");
        }
    }
    /// A test that starts a process which keeps writing `beat`, then runs `last`.
    fn helper(b: &Bench, last: &str) -> std::path::PathBuf {
        let beat = b.tmp.path().join("beat");
        let child = "import sys, time\nwhile True:\n    open(sys.argv[1], 'a').write('x')\n    time.sleep(0.05)\n";
        let body = format!(
            "import os, subprocess, sys, time, unittest\nBEAT = {}\nclass T(unittest.TestCase):\n    def test_ok(self):\n        subprocess.Popen([sys.executable, '-c', {}, BEAT])\n        while not os.path.exists(BEAT): time.sleep(0.05)\n        {last}\n",
            json!(beat),
            json!(child)
        );
        fs::write(b.root().join("checks/test_one.py"), body).unwrap();
        git(&b.root(), &["add", "."]).unwrap();
        beat
    }
    fn quiet(beat: &Path) {
        let size = || fs::metadata(beat).unwrap().len();
        let before = size();
        thread::sleep(Duration::from_secs(2));
        assert_eq!(size(), before, "a process survived the check");
    }
    #[test]
    fn a_time_limit_is_named() {
        let b = Bench::new();
        helper(&b, "open('left.txt', 'w').close(); time.sleep(300)");
        let suite = Suite::new(&b.root(), "python", "checks", &[], 1).unwrap();
        let (stop, limit) = (AtomicBool::new(false), Duration::from_secs(8));
        let r = collect(
            &b.root(),
            &suite,
            "python",
            &b.tree(),
            &stop,
            b.tmp.path(),
            limit,
        );
        let error = r.unwrap().qualify(&b.tree()).unwrap_err().to_string();
        assert!(error.contains("did not end within"), "{error}");
        assert!(!b.root().join("left.txt").exists());
    }
    #[test]
    fn stopped_tests_leave_no_process() {
        let b = Bench::new();
        let beat = helper(&b, "time.sleep(300)");
        let suite = Suite::new(&b.root(), "python", "checks", &[], 1).unwrap();
        let stop = AtomicBool::new(false);
        thread::scope(|s| {
            s.spawn(|| {
                let end = Instant::now() + Duration::from_secs(120);
                while !beat.exists() && Instant::now() < end {
                    thread::sleep(Duration::from_millis(50));
                }
                stop.store(true, Ordering::Relaxed);
            });
            let r = check(&b.root(), &suite, &b.tree(), &stop, b.tmp.path());
            assert!(r.unwrap_err().to_string().contains("Test stopped"));
        });
        quiet(&beat);
    }
    #[test]
    fn finished_tests_leave_no_process() {
        let b = Bench::new();
        let beat = helper(&b, "pass");
        b.check("python", "python").qualify(&b.tree()).unwrap();
        quiet(&beat);
    }
    #[test]
    fn stop_ends_a_waiting_push() {
        let b = Bench::new();
        let receipt = b.check("python", "python");
        let mark = b.tmp.path().join("waiting");
        let wait = format!(
            "touch '{}'; sleep 300 #",
            mark.to_string_lossy().replace('\\', "/")
        );
        git(&b.root(), &["config", "core.sshCommand", &wait]).unwrap();
        let stop = AtomicBool::new(false);
        let start = Instant::now();
        thread::scope(|s| {
            s.spawn(|| {
                while !mark.exists() && start.elapsed() < Duration::from_secs(120) {
                    thread::sleep(Duration::from_millis(50));
                }
                stop.store(true, Ordering::Relaxed);
            });
            let error = publish(
                &b.root(),
                "kivuno/test",
                "org/repo",
                &receipt,
                b.tmp.path(),
                &stop,
            )
            .unwrap_err();
            assert!(
                error.to_string().contains("Push outcome unknown"),
                "{error}"
            );
        });
        assert!(start.elapsed() < Duration::from_secs(200));
        let push: V =
            serde_json::from_slice(&fs::read(b.tmp.path().join("push.json")).unwrap()).unwrap();
        assert_eq!(push["outcome"], "unknown");
    }
    #[test]
    fn log_tail() {
        let tmp = tempfile::tempdir().unwrap();
        let log = tmp.path().join("output.log");
        fs::write(&log, "short").unwrap();
        assert_eq!(tail(&log, 4000).unwrap(), "short");
        // A sparse file far beyond available memory.
        let mut file = fs::OpenOptions::new().write(true).open(&log).unwrap();
        #[cfg(windows)]
        {
            let mut set = command("fsutil");
            set.args(["sparse", "setflag"]).arg(&log);
            assert!(set.status().unwrap().success());
        }
        file.seek(SeekFrom::Start(1 << 40)).unwrap();
        file.write_all(b"the end").unwrap();
        let text = tail(&log, 4000).unwrap();
        assert!(text.len() == 4000 && text.ends_with("the end"));
    }
    /// Point KIVUNO_MEGAZERG at a clean clone of dakiemdarktharr/MEGAZERG.
    #[test]
    #[ignore = "Requires a local MEGAZERG checkout"]
    fn megazerg_checkout() {
        let root = std::path::PathBuf::from(std::env::var_os("KIVUNO_MEGAZERG").unwrap());
        let tmp = tempfile::tempdir().unwrap();
        let tree = git(&root, &["rev-parse", "HEAD^{tree}"]).unwrap();
        let run = |path: &str, required: &[String]| {
            let suite = Suite::new(&root, "python", path, required, 1).unwrap();
            let r = check(&root, &suite, &tree, &AtomicBool::new(false), tmp.path()).unwrap();
            println!("{}\n{}", r.runner, r.headline());
            r
        };
        let required = ["test_workflow.Ledger.test_full_and_stale".to_owned()];
        run("skills/megazerg/tests", &required)
            .qualify(&tree)
            .unwrap();
        assert!(run(".", &[]).qualify(&tree).is_err());
    }
}
