use crate::{command, now, save};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

pub fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = command("git")
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["-c", "core.hooksPath=NUL", "-c", "commit.gpgSign=false"])
        .args(args)
        .output()?;
    ensure!(
        out.status.success(),
        "git {} failed. Check your branch, permissions and Git configuration.",
        args[0]
    );
    Ok(String::from_utf8(out.stdout)?.trim_end().to_owned())
}
pub fn github(root: &Path) -> Option<String> {
    let url = git(root, &["remote", "get-url", "--push", "--all", "origin"]).ok()?;
    let path = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("git@github.com:"))?;
    let repo = path.strip_suffix(".git").unwrap_or(path);
    let parts: Vec<_> = repo.split('/').collect();
    (parts.len() == 2
        && parts.iter().all(|s| {
            !s.is_empty()
                && !s.starts_with('.')
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        }))
    .then(|| repo.to_owned())
}
pub fn worktree(root: &Path, dir: &Path, branch: &str) -> Result<()> {
    ensure!(
        git(root, &["status", "--porcelain"])?.is_empty(),
        "Commit or stash changes first. Code starts from a clean Git HEAD."
    );
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            branch,
            dir.to_str().context("Invalid worktree path")?,
            "HEAD",
        ],
    )?;
    Ok(())
}
#[derive(Serialize, Deserialize, Debug)]
pub struct Edit {
    pub path: String,
    pub find: String,
    pub replace: String,
}
fn safe_path(root: &Path, name: &str) -> Result<PathBuf> {
    let mut current = root.to_path_buf();
    ensure!(!name.is_empty() && name.len() <= 220, "Invalid path length");
    for s in name.split('/') {
        let lower = s.to_lowercase();
        ensure!(
            !s.is_empty()
                && !s.starts_with('.')
                && !s.ends_with(['.', ' '])
                && s.chars().all(|c| c.is_alphanumeric() || " _-.".contains(c))
                && !matches!(
                    lower.split('.').next().unwrap(),
                    "con" | "prn" | "aux" | "nul" | "com1" | "lpt1"
                )
                && !matches!(
                    lower.as_str(),
                    "node_modules" | "target" | "credentials" | "auth.json"
                )
                && !lower.ends_with(".pem"),
            "Protected path {name}"
        );
        current.push(s);
        if let Ok(meta) = current.symlink_metadata() {
            ensure!(
                !meta.is_symlink() && current.canonicalize()?.starts_with(root.canonicalize()?),
                "Linked path {name}"
            );
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(meta.file_attributes() & 0x400 == 0, "Reparse point {name}");
            }
        }
    }
    Ok(current)
}
pub type Changes = BTreeMap<String, String>;
pub fn apply(root: &Path, edits: &[Edit], seen: &mut Changes) -> Result<()> {
    ensure!(edits.len() <= 40, "Too many edits");
    let mut staged = BTreeMap::<String, String>::new();
    for e in edits {
        let file = safe_path(root, &e.path)?;
        ensure!(
            !e.replace.trim().is_empty() && e.replace != e.find,
            "Empty, destructive or unchanged edit"
        );
        let value = staged.entry(e.path.clone());
        let content = match value {
            std::collections::btree_map::Entry::Occupied(v) => v.into_mut(),
            std::collections::btree_map::Entry::Vacant(v) => {
                ensure!(
                    !seen.keys().any(|k| k.eq_ignore_ascii_case(&e.path)),
                    "Overlapping task ownership for {}",
                    e.path
                );
                let existing = if file.exists() {
                    ensure!(file.metadata()?.len() < 2_000_000, "File too large");
                    fs::read_to_string(file)?
                } else {
                    String::new()
                };
                ensure!(
                    !e.find.is_empty() || !root.join(&e.path).exists(),
                    "Cannot overwrite existing file"
                );
                v.insert(existing)
            }
        };
        if e.find.is_empty() {
            ensure!(content.is_empty(), "File already exists");
            *content = e.replace.clone();
        } else {
            let (find, replace) = if content.contains("\r\n") {
                (
                    e.find.replace("\r\n", "\n").replace('\n', "\r\n"),
                    e.replace.replace("\r\n", "\n").replace('\n', "\r\n"),
                )
            } else {
                (e.find.clone(), e.replace.clone())
            };
            ensure!(
                content.matches(&find).count() == 1,
                "Expected one matching block in {}",
                e.path
            );
            *content = content.replacen(&find, &replace, 1);
        }
    }
    let unique: BTreeSet<_> = staged.keys().map(|k| k.to_lowercase()).collect();
    ensure!(unique.len() == staged.len(), "Conflicting case");
    for (name, content) in staged {
        let file = safe_path(root, &name)?;
        fs::create_dir_all(file.parent().unwrap())?;
        let mut tmp = tempfile::NamedTempFile::new_in(file.parent().unwrap())?;
        use std::io::Write;
        tmp.write_all(content.as_bytes())?;
        if file.exists() {
            tmp.as_file()
                .set_permissions(file.metadata()?.permissions())?;
        }
        tmp.persist(file)?;
        seen.insert(name, hash(content.as_bytes()));
    }
    Ok(())
}
pub fn verify(root: &Path, seen: &Changes) -> Result<()> {
    for (name, digest) in seen {
        ensure!(
            &hash(&fs::read(safe_path(root, name)?)?) == digest,
            "Stale evidence for {name}"
        );
    }
    Ok(())
}
pub fn stage(root: &Path, seen: &Changes) -> Result<String> {
    for name in seen.keys() {
        git(root, &["add", "--", name])?;
    }
    git(root, &["diff", "--cached", "--check"])?;
    let names = git(
        root,
        &[
            "-c",
            "core.quotepath=false",
            "diff",
            "--cached",
            "--name-only",
            "-z",
        ],
    )?;
    let files = names.split_terminator('\0').collect::<BTreeSet<_>>();
    ensure!(
        files == seen.keys().map(|s| s.as_str()).collect(),
        "Staged paths differ from worker outputs"
    );
    ensure!(
        git(
            root,
            &["diff", "--cached", "--name-only", "--diff-filter=D"]
        )?
        .is_empty(),
        "File deletion denied"
    );
    git(root, &["write-tree"])
}
pub fn check(root: &Path, kind: &str, stop: &AtomicBool, dir: &Path) -> Result<String> {
    let mut cmd: Command = match kind {
        "cargo" => {
            let mut c = command("cargo");
            c.args(["test", "--locked", "--offline"]);
            c
        }
        "python" => {
            let mut c = command("python");
            c.args(["-B", "-m", "unittest", "discover", "-v"]);
            c
        }
        "node" => {
            let mut c = command("node");
            c.arg("--test");
            c
        }
        "diff" => {
            git(root, &["diff", "--cached", "--check"])?;
            return Ok("git diff --cached --check passed".into());
        }
        _ => bail!("Select a test suite"),
    };
    let log = dir.join(format!("check-{}.log", now()));
    let f = fs::File::create(&log)?;
    let mut child = cmd
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(f.try_clone()?)
        .stderr(f)
        .spawn()?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if stop.load(Ordering::Relaxed) || start.elapsed() > Duration::from_secs(600) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Test stopped. Inspect subprocesses before retrying.")
        }
        thread::sleep(Duration::from_millis(150));
    };
    let log = fs::read(log)?;
    let tail = String::from_utf8_lossy(&log[log.len().saturating_sub(4000)..]);
    ensure!(status.success(), "Tests failed ({status})\n{tail}");
    Ok(format!("{kind} · {status}\n{tail}"))
}
pub fn publish(root: &Path, branch: &str, repo: &str, tree: &str, dir: &Path) -> Result<String> {
    ensure!(
        !repo.is_empty() && github(root).as_deref() == Some(repo),
        "GitHub origin changed"
    );
    ensure!(
        git(root, &["branch", "--show-current"])? == branch && branch.starts_with("kivuno/"),
        "Branch changed"
    );
    ensure!(
        git(root, &["write-tree"])? == tree,
        "Staged tree changed after checks"
    );
    git(root, &["commit", "-m", "Kivuno_Code verified workflow"])?;
    let sha = git(root, &["rev-parse", "HEAD"])?;
    ensure!(
        git(root, &["rev-parse", "HEAD^{tree}"])? == tree,
        "Commit differs from verified tree"
    );
    let receipt = dir.join("push.json");
    ensure!(!receipt.exists(), "Prior push needs reconciliation");
    save(
        &receipt,
        &serde_json::json!({"repo":repo,"sha":sha,"branch":branch,"outcome":"unknown"}),
    )?;
    git(
        root,
        &["push", "origin", &format!("{sha}:refs/heads/{branch}")],
    )?;
    save(
        &receipt,
        &serde_json::json!({"repo":repo,"sha":sha,"branch":branch,"outcome":"pushed"}),
    )?;
    Ok(sha)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn boundaries() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        for p in [
            "../a",
            "/a",
            "C:/a",
            "a\\b",
            ".git/config",
            ".github/workflows/a",
            "a/.env",
            "x:secret",
            "file.",
        ] {
            assert!(safe_path(d, p).is_err(), "{p}");
        }
        let mut seen = Changes::new();
        let edit = Edit {
            path: "src/a.txt".into(),
            find: "".into(),
            replace: "hello".into(),
        };
        apply(d, std::slice::from_ref(&edit), &mut seen).unwrap();
        assert!(apply(d, &[edit], &mut seen).is_err());
        verify(d, &seen).unwrap();
        fs::write(d.join("src/a.txt"), "other").unwrap();
        assert!(verify(d, &seen).is_err());
    }
    #[test]
    fn isolated_git() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let root = d.join("root");
        fs::create_dir(&root).unwrap();
        git(&root, &["init"]).unwrap();
        git(
            &root,
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.org",
                "commit",
                "--allow-empty",
                "-m",
                "base",
            ],
        )
        .unwrap();
        let work = d.join("work");
        worktree(&root, &work, "kivuno/test").unwrap();
        let mut seen = Changes::new();
        apply(
            &work,
            &[Edit {
                path: "demo.txt".into(),
                find: "".into(),
                replace: "hello\n".into(),
            }],
            &mut seen,
        )
        .unwrap();
        assert!(!root.join("demo.txt").exists());
        assert!(!stage(&work, &seen).unwrap().is_empty());
        assert!(publish(&work, "kivuno/test", "org/repo", "bad", d).is_err());
        assert!(!d.join("push.json").exists());
    }
}
