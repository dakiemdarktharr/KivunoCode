use crate::{command, evidence::Receipt, process::bounded, save};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

pub fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    text(args, git_command(dir, args).output()?)
}
fn git_command(dir: &Path, args: &[&str]) -> Command {
    let mut c = command("git");
    c.current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        // Names such as `[id].ts` are names, not patterns.
        .arg("--literal-pathspecs")
        .args(["-c", "core.hooksPath=NUL", "-c", "commit.gpgSign=false"])
        // Run folders are deep enough to push repository paths past 260 characters.
        .args(["-c", "core.longpaths=true", "-c", "core.quotepath=false"])
        .args(args);
    c
}
fn text(args: &[&str], out: Output) -> Result<String> {
    if !out.status.success() {
        // `diff --check` explains itself on standard output.
        let text = [out.stderr, out.stdout].concat();
        let text = String::from_utf8_lossy(&text);
        let reason: String = text.trim().chars().take(1500).collect();
        bail!(
            "git {} failed. {}",
            args.iter()
                .find(|a| !a.contains('=') && **a != "-c")
                .unwrap_or(&""),
            if reason.is_empty() {
                "Check your branch, permissions and Git configuration."
            } else {
                &reason
            }
        );
    }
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
/// Folder for the records of the project at `root`. Windows opens one folder under many
/// spellings, so the name comes from the real path. Records made under the given spelling
/// stay in use.
pub fn records(base: &Path, root: &Path) -> PathBuf {
    let name = |p: &Path| {
        let p = p.to_string_lossy();
        base.join(hash(p.trim_start_matches(r"\\?\").as_bytes()))
    };
    let given = name(root);
    match root.canonicalize().map(|p| name(&p)) {
        Ok(real) if real.exists() || !given.exists() => real,
        _ => given,
    }
}
/// Create the worktree in `dir` and return the folder in it that matches `root`, which can
/// be below the top of the repository.
pub fn worktree(root: &Path, dir: &Path, branch: &str) -> Result<PathBuf> {
    ensure!(
        git(root, &["status", "--porcelain", "--untracked-files=all"])?.is_empty(),
        "Commit or stash changes first. Code starts from a clean Git HEAD."
    );
    let mut prefix = git(root, &["rev-parse", "--show-prefix"])?;
    if !prefix.is_empty() && git(root, &["rev-parse", "--verify", "HEAD:./"]).is_err() {
        // A case-only rename on disk can leave the index and HEAD unchanged.
        // Only accept a committed directory resolving to the very same folder.
        let top = PathBuf::from(git(root, &["rev-parse", "--show-toplevel"])?);
        let real = root.canonicalize()?;
        let wanted = prefix.trim_end_matches('/').to_lowercase();
        let trees = git(&top, &["ls-tree", "-r", "-d", "-z", "--name-only", "HEAD"])?;
        prefix = trees
            .split_terminator('\0')
            .find(|path| {
                path.to_lowercase() == wanted
                    && top.join(path).canonicalize().as_ref().ok() == Some(&real)
            })
            .context("Commit the project folder first")?
            .to_owned();
    }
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
    // Git copies the patterns of a sparse checkout. Tests need every file.
    if git(
        dir,
        &[
            "config",
            "--type=bool",
            "--default=false",
            "core.sparseCheckout",
        ],
    )? == "true"
    {
        git(dir, &["sparse-checkout", "disable"])?;
    }
    Ok(dir.join(prefix.trim_end_matches('/')))
}
#[derive(Serialize, Deserialize, Debug)]
pub struct Edit {
    pub path: String,
    pub find: String,
    pub replace: String,
}
/// Names that Windows maps to a device in every folder, with or without an extension.
fn device(lower: &str) -> bool {
    let stem = lower.split('.').next().unwrap().trim_end();
    let port = |p| {
        stem.strip_prefix(p).is_some_and(|n: &str| {
            let mut n = n.chars();
            matches!(n.next(), Some('1'..='9' | '¹' | '²' | '³')) && n.next().is_none()
        })
    };
    matches!(stem, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || port("com")
        || port("lpt")
}
/// Characters that Windows allows in names and that show as themselves. `~` is left out
/// because short names such as `GIT~1` reach protected folders.
fn plain(c: char) -> bool {
    let hidden = matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    let space = c.is_whitespace() && c != ' ';
    !(c.is_control() || hidden || space || r#"<>:"|?*\~"#.contains(c))
}
pub fn safe_path(root: &Path, name: &str) -> Result<PathBuf> {
    let mut current = root.to_path_buf();
    ensure!(!name.is_empty() && name.len() <= 220, "Invalid path length");
    for s in name.split('/') {
        let lower = s.to_lowercase();
        ensure!(
            !s.is_empty()
                && !s.starts_with('.')
                && !s.ends_with(['.', ' '])
                && s.chars().all(plain)
                && !device(&lower)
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
/// The spelling of `name` on disk. Windows opens a file under any letter case, while Git and
/// the record of changes know one.
fn spelled(root: &Path, name: &str, new: &Edited) -> String {
    let mut out = String::new();
    for s in name.split('/') {
        if !out.is_empty() {
            out.push('/');
        }
        let start = out.len();
        out.push_str(s);
        let real = root.join(&out).canonicalize().ok();
        if let Some(real) = real.and_then(|p| Some(p.file_name()?.to_str()?.to_owned())) {
            out.replace_range(start.., &real);
        } else if let Some(folder) = new.keys().find_map(|k| {
            let (folder, _) = k.split_at_checked(out.len())?;
            (k[out.len()..].starts_with('/') && folder.to_lowercase() == out.to_lowercase())
                .then(|| folder.to_owned())
        }) {
            // Another file of this proposal creates the folder.
            out = folder;
        }
    }
    out
}
pub type Changes = BTreeMap<String, String>;
/// New content by file name.
pub type Edited = BTreeMap<String, String>;
pub fn digests(files: &Edited) -> Changes {
    let list = files.iter();
    list.map(|(name, text)| (name.clone(), hash(text.as_bytes())))
        .collect()
}
/// The files that `edits` produce. Nothing is written yet.
pub fn proposed(root: &Path, edits: &[Edit], seen: &Changes) -> Result<Edited> {
    ensure!(edits.len() <= 40, "Too many edits");
    let mut staged = Edited::new();
    for e in edits {
        let file = safe_path(root, &e.path)?;
        let path = spelled(root, &e.path, &staged);
        ensure!(
            !e.replace.trim().is_empty() && e.replace != e.find,
            "Empty, destructive or unchanged edit"
        );
        let value = staged.entry(path.clone());
        let content = match value {
            std::collections::btree_map::Entry::Occupied(v) => v.into_mut(),
            std::collections::btree_map::Entry::Vacant(v) => {
                ensure!(
                    !seen.keys().any(|k| k.to_lowercase() == path.to_lowercase()),
                    "Overlapping task ownership for {path}"
                );
                let existing = if file.exists() {
                    ensure!(file.metadata()?.len() < 2_000_000, "File too large");
                    fs::read_to_string(file)?
                } else {
                    String::new()
                };
                v.insert(existing)
            }
        };
        if e.find.is_empty() {
            ensure!(content.is_empty(), "File already exists");
            *content = e.replace.clone();
        } else {
            // Keep the line endings around the block, also in a file that mixes them.
            let lf = |s: &str| s.replace("\r\n", "\n");
            let crlf = |s: &str| lf(s).replace('\n', "\r\n");
            let normalized = lf(content);
            let needle = lf(&e.find);
            let start = normalized
                .find(&needle)
                .filter(|&i| normalized.rfind(&needle) == Some(i))
                .with_context(|| format!("Expected one matching block in {path}"))?;
            // Map the unique normalized match back to whole line endings in
            // the original text, even if this block mixes CRLF and LF.
            let original = |offset: usize| {
                offset
                    + content
                        .match_indices("\r\n")
                        .enumerate()
                        .take_while(|(removed, (at, _))| at - removed < offset)
                        .count()
            };
            let range = original(start)..original(start + needle.len());
            let block = &content[range.clone()];
            let replace = if content.contains("\r\n") && block == needle.replace('\n', "\r\n") {
                crlf(&e.replace)
            } else if block == needle {
                lf(&e.replace)
            } else {
                // A mixed block has no single convention to impose.
                e.replace.clone()
            };
            content.replace_range(range, &replace);
        }
    }
    let unique: BTreeSet<_> = staged.keys().map(|k| k.to_lowercase()).collect();
    ensure!(unique.len() == staged.len(), "Conflicting case");
    // Git would refuse to stage these later, with the files already written.
    // This command takes names and not patterns, and it refuses the option that says so.
    let mut check = vec!["--no-literal-pathspecs", "check-ignore", "--"];
    check.extend(staged.keys().map(String::as_str));
    let out = git_command(root, &check).output()?;
    // Status 1 means that no file is ignored.
    if !staged.is_empty() && out.status.code() != Some(1) {
        let names = text(&check[1..], out)?;
        bail!("Git ignores {names}, so it cannot be part of the result");
    }
    Ok(staged)
}
pub fn write(root: &Path, files: &Edited, applied: &mut Changes) -> Result<()> {
    for (name, content) in files {
        let file = safe_path(root, name)?;
        fs::create_dir_all(file.parent().unwrap())?;
        let mut tmp = tempfile::NamedTempFile::new_in(file.parent().unwrap())?;
        use std::io::Write;
        tmp.write_all(content.as_bytes())?;
        if file.exists() {
            tmp.as_file()
                .set_permissions(file.metadata()?.permissions())?;
        }
        tmp.persist(file)?;
        applied.insert(name.clone(), hash(content.as_bytes()));
    }
    Ok(())
}
#[cfg(test)]
pub fn apply(root: &Path, edits: &[Edit], seen: &mut Changes) -> Result<()> {
    let files = proposed(root, edits, seen)?;
    write(root, &files, seen)
}
pub fn verify(root: &Path, seen: &Changes) -> Result<()> {
    for (name, digest) in seen {
        let data = fs::read(safe_path(root, name)?);
        let data = data.with_context(|| format!("Cannot read {name}"))?;
        ensure!(&hash(&data) == digest, "Stale evidence for {name}");
    }
    Ok(())
}
/// Windows can show a different spelling from Git, even for two paths in the
/// same folder. Git pathspecs must use the index spelling to stage the right bytes.
struct Index {
    top: PathBuf,
    prefix: String,
    names: BTreeMap<String, String>,
}
fn indexed_names(root: &Path, seen: &Changes) -> Result<Index> {
    // Git filters by the exact prefix when invoked below the worktree root.
    let top = PathBuf::from(git(root, &["rev-parse", "--show-toplevel"])?);
    let prefix = git(root, &["rev-parse", "--show-prefix"])?;
    let wanted: BTreeMap<_, _> = seen
        .keys()
        .map(|n| (format!("{prefix}{n}").to_lowercase(), n))
        .collect();
    let mut names = BTreeMap::new();
    if !wanted.is_empty() {
        let files = git(&top, &["ls-files", "-z"])?;
        for name in files.split_terminator('\0') {
            if let Some(path) = wanted.get(&name.to_lowercase()) {
                if name != format!("{prefix}{path}")
                    && root.join(path).canonicalize().ok() != top.join(name).canonicalize().ok()
                {
                    continue;
                }
                ensure!(
                    names.insert(path.to_lowercase(), name.to_owned()).is_none(),
                    "Conflicting case for {name}"
                );
            }
        }
    }
    Ok(Index { top, prefix, names })
}
/// The changes of an earlier run as they are now. A file that differs from its record was
/// reviewed when it matches the Git index, also if it was removed there.
pub fn reviewed(root: &Path, seen: &Changes) -> Result<Changes> {
    let index = indexed_names(root, seen)?;
    let mut out = Changes::new();
    for (name, digest) in seen {
        let name = spelled(root, name, &Edited::new());
        let file = safe_path(root, &name)?;
        let indexed = index.names.get(&name.to_lowercase());
        if indexed.is_none() {
            if file.is_dir() {
                continue;
            }
            // An output explicitly untracked and ignored by the user stays local.
            let args = [
                "--no-literal-pathspecs",
                "check-ignore",
                "--quiet",
                "--",
                &name,
            ];
            let output = git_command(root, &args).output()?;
            if output.status.success() {
                continue;
            }
            if output.status.code() != Some(1) {
                text(&args, output)?;
            }
        }
        let found = fs::read(file).ok().map(|d| hash(&d));
        if found.as_ref() != Some(digest) {
            if indexed.is_none() && found.is_none() {
                continue;
            }
            ensure!(
                indexed.is_some_and(|path| git(&index.top, &["diff", "--name-only", "--", path])
                    .is_ok_and(|s| s.is_empty())),
                "Stale evidence for {name}. Restore the file, or stage your version with Git"
            );
        }
        out.insert(name, found.unwrap_or_default());
    }
    Ok(out)
}
/// `git diff --check` on the staged tree. Edits keep the line endings of a file, so a CRLF
/// ending is not trailing whitespace. A line of `=` alone is a heading and no conflict.
pub fn whitespace(root: &Path) -> Result<()> {
    let rules = git(
        root,
        &["config", "--get", "--default", "", "core.whitespace"],
    )?;
    let rules = format!("core.whitespace={rules},cr-at-eol");
    // git show :path always expects a repository-relative index name,
    // including when diff.relative is set and the project is a subfolder.
    let args = [
        "-c",
        &rules,
        "diff",
        "--no-relative",
        "--no-color",
        "--cached",
        "--check",
    ];
    let out = git_command(root, &args).output()?;
    if out.status.success() {
        return Ok(());
    }
    if out.status.code() != Some(2) {
        return text(&args, out).map(drop);
    }
    let report = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut lines = report.split('\n').peekable();
    let mut found = vec![];
    let mut dividers = vec![];
    while let Some(line) = lines.next() {
        let alone = line.ends_with(" marker") || line.ends_with(" at EOF.");
        let content = lines.next_if(|l| !alone && l.starts_with('+'));
        if let Some(at) = line.strip_suffix(": leftover conflict marker") {
            let (name, number) = at.rsplit_once(':').context("Unreadable git diff")?;
            let staged = git_command(root, &["show", &format!(":{name}")]).output()?;
            let staged_ok = staged.status.success();
            let staged = String::from_utf8_lossy(&staged.stdout);
            let number: usize = number.parse()?;
            let marker = staged.split('\n').nth(number.saturating_sub(1));
            let heading = staged_ok
                && marker.is_some_and(|m| {
                    let text = m.strip_suffix('\r').unwrap_or(m);
                    !text.is_empty() && text.bytes().all(|b| b == b'=')
                });
            dividers.push((name, heading, line));
        } else if let Some(content) = content {
            // An attribute can replace the rule for CRLF.
            let crlf = content.strip_suffix('\r');
            let clean = crlf.is_some_and(|c| !c.ends_with([' ', '\t', '\r']));
            if !(line.ends_with(": trailing whitespace.") && clean) {
                found.extend([line, content]);
            }
        } else if !line.is_empty() {
            found.push(line);
        }
    }
    let conflict = |name: &str| {
        dividers
            .iter()
            .any(|(n, divider, _)| *n == name && !divider)
    };
    found.extend(dividers.iter().filter(|(n, ..)| conflict(n)).map(|d| d.2));
    let found: String = found.join("\n").chars().take(1500).collect();
    ensure!(found.is_empty(), "git diff failed. {found}");
    Ok(())
}
pub fn stage(root: &Path, seen: &Changes) -> Result<String> {
    let index = indexed_names(root, seen)?;
    let edited: BTreeSet<_> = seen
        .keys()
        .map(|n| {
            index
                .names
                .get(&n.to_lowercase())
                .cloned()
                .unwrap_or_else(|| format!("{}{n}", index.prefix))
        })
        .collect();
    let names: Vec<_> = edited.iter().map(String::as_str).collect();
    // Leave room for the project prefix on every path in a Windows command.
    let batch = (30_000 / (index.prefix.len() + 224)).clamp(1, 100);
    for part in names.chunks(batch) {
        let add = ["-c", "core.safecrlf=false", "add", "--"];
        git(&index.top, &[&add, part].concat())?;
    }
    whitespace(&index.top)?;
    let staged = git(&index.top, &["diff", "--cached", "--name-only", "-z"])?;
    let files = staged.split_terminator('\0').collect::<BTreeSet<_>>();
    if let Some(other) = files.iter().find(|f| !edited.contains(**f)) {
        bail!("Staged paths differ from worker outputs: {other}");
    }
    let mut same = true;
    for name in edited.iter().filter(|n| !files.contains(n.as_str())) {
        // An edit that restores the committed text leaves nothing to stage.
        same &= git(root, &["rev-parse", "--verify", &format!(":{name}")]).ok()
            == Some(git(
                root,
                &["rev-parse", "--verify", &format!("HEAD:{name}")],
            )?);
    }
    ensure!(same, "Staged paths differ from worker outputs");
    ensure!(
        git(
            root,
            &[
                "diff",
                "--cached",
                "--no-renames",
                "--name-only",
                "--diff-filter=D"
            ]
        )?
        .is_empty(),
        "File deletion denied"
    );
    git(root, &["write-tree"])
}
/// Confirm that the working copy still is the staged `tree`. Untracked files can change a
/// test result without being part of the tree, so they are rejected before tests run.
pub fn settled(root: &Path, tree: &str, untracked: bool) -> Result<()> {
    ensure!(
        !tree.is_empty() && git(root, &["write-tree"])? == tree,
        "Staged tree changed since checks"
    );
    // Git reports no difference for a file that is left out of the checkout or that it
    // was told to assume unchanged.
    let top = git(root, &["rev-parse", "--show-toplevel"])?;
    let list = git(Path::new(&top), &["ls-files", "-v"])?;
    if let Some(line) = list.lines().find(|l| !l.starts_with('H')) {
        bail!("Git does not compare {} with its tree", &line[2..]);
    }
    let files = if untracked { "all" } else { "no" };
    let status = git(
        root,
        &[
            "status",
            "--porcelain",
            &format!("--untracked-files={files}"),
        ],
    )?;
    if let Some(line) = status.lines().find(|l| l.as_bytes().get(1) != Some(&b' ')) {
        bail!(
            "Working copy differs from tree {tree}: {}. Restore, remove or ignore it",
            line.get(3..).unwrap_or(line)
        );
    }
    Ok(())
}
/// Push the staged tree. Only a qualified functional receipt for that exact tree is accepted.
pub fn publish(
    root: &Path,
    branch: &str,
    repo: &str,
    receipt: &Receipt,
    dir: &Path,
    stop: &AtomicBool,
) -> Result<String> {
    let tree = git(root, &["write-tree"])?;
    receipt.qualify(&tree)?;
    settled(root, &tree, false)?;
    let wanted = || {
        ensure!(!stop.load(Ordering::Relaxed), "Stopped. Nothing was pushed");
        Ok(())
    };
    ensure!(
        !repo.is_empty() && github(root).as_deref() == Some(repo),
        "GitHub origin changed"
    );
    ensure!(
        git(root, &["branch", "--show-current"])? == branch && branch.starts_with("kivuno/"),
        "Branch changed"
    );
    wanted()?;
    // The user, or a run that stopped here, can have committed this tree.
    if git(root, &["rev-parse", "HEAD^{tree}"])? != tree {
        git(root, &["commit", "-m", "Kivuno_Code verified workflow"])?;
    }
    let sha = git(root, &["rev-parse", "HEAD"])?;
    ensure!(
        git(root, &["rev-parse", "HEAD^{tree}"])? == tree,
        "Commit differs from verified tree"
    );
    let receipt = dir.join("push.json");
    ensure!(!receipt.exists(), "Prior push needs reconciliation");
    // From here on the outcome is unknown until the push has ended.
    wanted()?;
    save(
        &receipt,
        &serde_json::json!({"repo":repo,"sha":sha,"branch":branch,"outcome":"unknown"}),
    )?;
    // A push can wait forever, for example on a host key question in a hidden console.
    let args = ["push", "origin", &format!("{sha}:refs/heads/{branch}")];
    let out = bounded(
        &mut git_command(root, &args),
        stop,
        Duration::from_secs(600),
    )
    .context("Push outcome unknown. Check the branch on GitHub")?;
    text(&args, out)?;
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
        git(tmp.path(), &["init"]).unwrap();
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
            "a/nul.txt",
            "com2",
            "src/LPT9.rs",
            "COM¹",
            "conout$",
            // The short name of `.git`.
            "GIT~1/config",
            "a*.txt",
            "a\"b",
            "a\u{202e}txt.exe",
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
        for p in [
            "compile.rs",
            "com10",
            "console/lpt.txt",
            "app/(shop)/[...slug]/+page@2.tsx",
            "routes/$id.{a,b}.tsx",
            "Tom & Jerry's #1, 100%.md",
            // An accent as its own character, as some tools write it.
            "a\u{301}.txt",
        ] {
            assert!(safe_path(d, p).is_ok(), "{p}");
        }
        verify(d, &seen).unwrap();
        fs::write(d.join("src/a.txt"), "other").unwrap();
        assert!(verify(d, &seen).is_err());
    }
    #[test]
    fn edits_keep_line_endings() {
        let tmp = tempfile::tempdir().unwrap();
        git(tmp.path(), &["init"]).unwrap();
        let file = tmp.path().join("a.txt");
        for (text, find, replace, result) in [
            ("a\r\nb\r\n", "a\nb", "a\nc", "a\r\nc\r\n"),
            ("a\nb\n", "a\r\nb", "a\r\nc", "a\nc\n"),
            ("x\r\na\nb\n", "a\nb", "a\nc", "x\r\na\nc\n"),
            ("a\r\nb\r\n", "\nb", "\nc", "a\r\nc\r\n"),
            ("a\r\n", "a", "a\nb", "a\r\nb\r\n"),
            ("a\nb\nx\r\n", "a\nb", "a\nc", "a\nc\nx\r\n"),
        ] {
            fs::write(&file, text).unwrap();
            let edit = Edit {
                path: "a.txt".into(),
                find: find.into(),
                replace: replace.into(),
            };
            apply(tmp.path(), &[edit], &mut Changes::new()).unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), result);
        }
        // The same block with either line ending is ambiguous.
        fs::write(&file, "a\r\nb\r\na\nb\n").unwrap();
        let edit = Edit {
            path: "a.txt".into(),
            find: "a\nb".into(),
            replace: "c".into(),
        };
        assert!(apply(tmp.path(), &[edit], &mut Changes::new()).is_err());
    }
    #[test]
    fn edits_match_mixed_line_endings() {
        let tmp = tempfile::tempdir().unwrap();
        git(tmp.path(), &["init"]).unwrap();
        let file = tmp.path().join("a.txt");
        for (text, find, replace, result) in [
            ("a\r\nb\nc", "a\r\nb\nc", "z", "z"),
            (
                "pre\na\nb\r\nc\r\n",
                "a\nb\r\nc",
                "x\ny\r\nz",
                "pre\nx\ny\r\nz\r\n",
            ),
            ("\u{e9}\r\na\r\nb\nc!", "a\nb\nc", "z", "\u{e9}\r\nz!"),
            ("a\r\nb\nc", "\nb\nc", "z", "az"),
            ("a\nb\r\nc", "a\nb\nc", "z", "z"),
        ] {
            fs::write(&file, text).unwrap();
            let edit = Edit {
                path: "a.txt".into(),
                find: find.into(),
                replace: replace.into(),
            };
            apply(tmp.path(), &[edit], &mut Changes::new()).unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), result);
        }
        fs::write(&file, "a\r\nb\nc\na\nb\nc").unwrap();
        let edit = Edit {
            path: "a.txt".into(),
            find: "a\r\nb\nc".into(),
            replace: "z".into(),
        };
        assert!(apply(tmp.path(), &[edit], &mut Changes::new()).is_err());
    }
    #[test]
    fn existing_empty_file_can_be_filled() {
        let tmp = tempfile::tempdir().unwrap();
        git(tmp.path(), &["init"]).unwrap();
        let file = tmp.path().join("__init__.py");
        fs::write(&file, "").unwrap();
        let edit = |replace: &str| Edit {
            path: "__init__.py".into(),
            find: "".into(),
            replace: replace.into(),
        };
        apply(tmp.path(), &[edit("x = 1\n")], &mut Changes::new()).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "x = 1\n");
        let error = apply(tmp.path(), &[edit("y = 1\n")], &mut Changes::new()).unwrap_err();
        assert!(error.to_string().contains("already exists"), "{error}");
    }
    #[test]
    fn file_names_are_not_patterns() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        for (name, text) in [("[ab].txt", "one\n"), ("a.txt", "one\n")] {
            fs::write(d.join(name), text).unwrap();
        }
        git(d, &["init"]).unwrap();
        git(d, &["add", "."]).unwrap();
        let user = ["-c", "user.name=test", "-c", "user.email=test@example.org"];
        git(d, &[&user[..], &["commit", "-m", "base"]].concat()).unwrap();
        let mut seen = Changes::new();
        let edit = Edit {
            path: "[ab].txt".into(),
            find: "one".into(),
            replace: "two".into(),
        };
        apply(d, &[edit], &mut seen).unwrap();
        // Not a worker output, so it must not be staged.
        fs::write(d.join("a.txt"), "manual\n").unwrap();
        stage(d, &seen).unwrap();
        let staged = git(d, &["diff", "--cached", "--name-only"]).unwrap();
        assert_eq!(staged, "[ab].txt");
    }
    /// A repository with these files in its first commit.
    fn repository(files: &[(&str, &str)]) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        for (name, text) in files {
            fs::create_dir_all(d.join(name).parent().unwrap()).unwrap();
            fs::write(d.join(name), text).unwrap();
        }
        git(d, &["init"]).unwrap();
        git(d, &["add", "."]).unwrap();
        let user = ["-c", "user.name=test", "-c", "user.email=test@example.org"];
        git(d, &[&user[..], &["commit", "-m", "base"]].concat()).unwrap();
        tmp
    }
    fn edit(path: &str, find: &str, replace: &str) -> Edit {
        Edit {
            path: path.into(),
            find: find.into(),
            replace: replace.into(),
        }
    }
    #[test]
    fn ignored_files_are_refused_before_they_are_written() {
        let tmp = repository(&[(".gitignore", "lib/\nkept.txt\n")]);
        let d = tmp.path();
        fs::write(d.join("kept.txt"), "one\n").unwrap();
        git(d, &["add", "-f", "kept.txt"]).unwrap();
        let mut seen = Changes::new();
        let error = apply(d, &[edit("lib/util.py", "", "x = 1\n")], &mut seen).unwrap_err();
        assert!(error.to_string().contains("ignores"), "{error}");
        assert!(seen.is_empty() && !d.join("lib").exists());
        // A tracked file stays editable.
        apply(d, &[edit("kept.txt", "one", "two")], &mut seen).unwrap();
        stage(d, &seen).unwrap();
    }
    #[test]
    fn existing_spelling_is_kept() {
        let tmp = repository(&[("README.md", "one\n"), ("docs/a.md", "one\n")]);
        let d = tmp.path();
        let mut seen = Changes::new();
        let edits = [
            edit("Readme.md", "one", "two"),
            edit("README.md", "two", "three"),
            edit("Docs/A.md", "one", "two"),
            edit("DOCS/new/b.md", "", "b\n"),
            edit("docs/New/c.md", "", "c\n"),
        ];
        apply(d, &edits, &mut seen).unwrap();
        stage(d, &seen).unwrap();
        assert_eq!(
            seen.keys().collect::<Vec<_>>(),
            ["README.md", "docs/a.md", "docs/new/b.md", "docs/new/c.md"]
        );
        // A follow-up replaces the entry of the same file.
        let mut owned = Changes::new();
        apply(d, &[edit("DOCS/a.md", "two", "three")], &mut owned).unwrap();
        seen.extend(owned);
        verify(d, &seen).unwrap();
    }
    #[test]
    fn ownership_ignores_letter_case() {
        let tmp = tempfile::tempdir().unwrap();
        git(tmp.path(), &["init"]).unwrap();
        let edit = |path: &str| Edit {
            path: path.into(),
            find: "".into(),
            replace: "x".into(),
        };
        let mut seen = Changes::new();
        apply(tmp.path(), &[edit("Đơn.txt")], &mut seen).unwrap();
        let error = apply(tmp.path(), &[edit("đơn.txt")], &mut seen).unwrap_err();
        assert!(error.to_string().contains("Overlapping"), "{error}");
    }
    #[test]
    #[cfg(windows)]
    fn one_project_has_one_records_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Project");
        let base = tmp.path().join("records");
        fs::create_dir_all(&root).unwrap();
        let first = records(&base, &root);
        fs::create_dir_all(&first).unwrap();
        for spelling in ["PROJECT", "project"] {
            assert_eq!(records(&base, &tmp.path().join(spelling)), first);
        }
        // Records from versions that used the given spelling stay reachable.
        let other = tmp.path().join("OTHER");
        fs::create_dir_all(tmp.path().join("other")).unwrap();
        let old = base.join(hash(other.to_string_lossy().as_bytes()));
        fs::create_dir_all(&old).unwrap();
        assert_eq!(records(&base, &other), old);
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
        assert!(
            publish(
                &work,
                "kivuno/test",
                "org/repo",
                &Receipt::default(),
                d,
                &AtomicBool::new(false)
            )
            .is_err()
        );
        assert!(!d.join("push.json").exists());
    }
}
