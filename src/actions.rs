use crate::{command, process::bounded};
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Workflow {
    head_sha: String,
    head_branch: String,
    workflow_name: Option<String>,
    url: String,
    status: String,
    conclusion: Option<String>,
}

fn parse(raw: &[u8], sha: &str, branch: &str) -> Result<(bool, String)> {
    let workflows: Vec<Workflow> = serde_json::from_slice(raw)?;
    let mut complete = true;
    let mut lines = vec![];
    for w in workflows
        .into_iter()
        .filter(|w| w.head_sha == sha && w.head_branch == branch)
    {
        complete &= w.status == "completed";
        let state = w.conclusion.filter(|s| !s.is_empty()).unwrap_or(w.status);
        lines.push(format!(
            "{} · {} · {}",
            w.workflow_name.as_deref().unwrap_or("Workflow"),
            state,
            w.url
        ));
    }
    if lines.is_empty() {
        return Ok((
            false,
            "No matching Actions run yet. Check the push branch filter.".into(),
        ));
    }
    Ok((complete, lines.join("\n")))
}

// Never rerun a workflow or repeat a push to obtain a receipt.
pub fn monitor(
    repo: &str,
    branch: &str,
    sha: &str,
    stop: &AtomicBool,
    mut report: impl FnMut(&str) -> Result<()>,
) -> Result<()> {
    let mut previous = String::new();
    for step in 0..12 {
        if step > 0 {
            for _ in 0..10 {
                if stop.load(Ordering::Relaxed) {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(400));
            }
        }
        let mut gh = command("gh");
        gh.env("GH_PROMPT_DISABLED", "1").args([
            "run",
            "list",
            "--repo",
            repo,
            "--branch",
            branch,
            "--commit",
            sha,
            "--event",
            "push",
            "--json",
            "headSha,headBranch,workflowName,url,status,conclusion",
        ]);
        let result = bounded(&mut gh, stop, Duration::from_secs(30))?;
        ensure!(result.status.success(), "GitHub Actions lookup unavailable");
        let (done, summary) = parse(&result.stdout, sha, branch)?;
        if summary != previous {
            report(&summary)?;
            previous = summary;
        }
        if done {
            return Ok(());
        }
    }
    report("Actions observation ended. Check GitHub for final deployment status.")
}
#[test]
fn matches_exact_commit_and_branch() {
    let runs=br#"[{"headSha":"abc","headBranch":"main","url":"x","workflowName":"unrelated","status":"completed","conclusion":"success"},{"headSha":"abc","headBranch":"kivuno/1","url":"y","workflowName":"test","status":"in_progress","conclusion":""}]"#;
    let (done, s) = parse(runs, "abc", "kivuno/1").unwrap();
    assert!(!done && s.contains("in_progress") && !s.contains("unrelated"));
    assert!(!parse(runs, "def", "main").unwrap().0);
}
