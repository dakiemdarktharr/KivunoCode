use crate::{engine::*, project::*, provider::*, *};
use serde_json::json;
pub fn reply(a: &Account, prompt: &str, resume: &str) -> Result<Answer> {
    if prompt.contains("take two seconds") {
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    let goal = |s: &str| prompt.contains(&format!("Goal: {s}"));
    let planner = prompt.contains("sole orchestrator");
    ensure!(!(planner && goal("broken plan")), "provider error");
    ensure!(
        !planner || !goal("recall") || prompt.contains("invoices"),
        "earlier goal lost"
    );
    let creates = prompt.contains("Assignment: create") && !prompt.contains("Repair this");
    ensure!(!(creates && goal("broken edit")), "provider error");
    // A goal can carry the exact edits of a single scripted task.
    let script = prompt
        .split_once("<edits>")
        .and_then(|(_, s)| s.split_once("</edits>"));
    let value = if prompt.starts_with("Independent checker") {
        ensure!(resume.is_empty(), "checker reused an author session");
        if prompt.contains("unverified draft") {
            json!({"verdict":"FAIL","observed":"test required"})
        } else {
            json!({"verdict":"PASS","observed":"fixture checked"})
        }
    } else if let Some((edits, _)) = script {
        if prompt.contains("sole orchestrator") {
            json!({"summary":"scripted","tasks":[{"id":"edit","title":"edit","priority":3,"instruction":"edit","needs":[],"check":"edited","account":"worker"}]})
        } else {
            json!({"summary":"edited","edits":serde_json::from_str::<V>(edits)?})
        }
    } else if prompt.contains("sole orchestrator") {
        if prompt.contains("follow up") {
            ensure!(resume == "session-primary", "missing native resume");
            json!({"summary":"continue","tasks":[{"id":"edit","title":"edit","priority":3,"instruction":"continue","needs":[],"check":"updated","account":"primary"}]})
        } else if prompt.contains("cite sources") {
            json!({"summary":"research","tasks":[{"id":"cite","title":"cite","priority":3,"instruction":"cite","needs":[],"check":"names a source","account":"worker"}]})
        } else {
            json!({"summary":"fork","tasks":[
 {"id":"edit","title":"edit","priority":3,"instruction":"create","needs":[],"check":"file","account":"worker"},
 {"id":"audit","title":"audit","priority":2,"instruction":"analyze","needs":[],"check":"report","account":"primary"},
 {"id":"join","title":"join","priority":1,"instruction":"combine","needs":["edit","audit"],"check":"summary","account":"worker"}]})
        }
    } else if prompt.contains("Assignment: create") {
        if prompt.contains("Repair this") {
            json!({"summary":"verified result","edits":[{"path":"hello.txt","find":"","replace":"hello\n"}]})
        } else {
            json!({"summary":"unverified draft"})
        }
    } else if prompt.contains("Assignment: cite") {
        if prompt.contains("Repair this") && !prompt.contains("without evidence") {
            json!({"summary":"sourced","evidence":[{"criterion":"names a source","source":"README.md","observed":"The start section lists one command"}]})
        } else {
            json!({"summary":"All checks passed","evidence":[{"criterion":"names a source","source":" ","observed":"PASS"}]})
        }
    } else if prompt.contains("Assignment: continue") {
        ensure!(
            a.id == "worker" && resume == "session-worker",
            "wrong routing"
        );
        json!({"summary":"continued","edits":[{"path":"hello.txt","find":"hello","replace":"hi"}]})
    } else {
        if prompt.contains("Assignment: combine") {
            ensure!(
                prompt.contains("verified result") && prompt.contains("other result"),
                "bad handoff"
            )
        }
        json!({"summary":"other result"})
    };
    let text = if planner && goal("invalid task") {
        json!({"summary":"bad-task-plan","tasks":[]}).to_string()
    } else if prompt.contains("Assignment: create") && goal("empty summary") {
        json!({"summary":"","edits":[{"path":"file.txt","find":"","replace":"proposal-content"}]})
            .to_string()
    } else if planner && goal("oversized reply") {
        format!("{}reply-end", "x".repeat(25000))
    } else if creates && goal("garbled edit") {
        "I could not finish {".into()
    } else if goal("with prose") {
        format!("I read `fn main() {{` first.\n{value}\nThat is all {{}}.")
    } else {
        value.to_string()
    };
    Ok(Answer {
        text,
        model: "fixture".into(),
        input: 5,
        output: 3,
        session: format!("session-{}", a.id),
    })
}

#[test]
fn fork_check_repair_join_resume() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let base = tmp.path();
    let root = base.join("src");
    fs::create_dir(&root)?;
    git(&root, &["init"])?;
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
    )?;
    let team = ["primary", "worker"].map(|id| Account {
        kind: "fixture".into(),
        id: id.into(),
        online: true,
        ..Default::default()
    });
    let mut req = Request {
        goal: "do work".into(),
        mode: "code".into(),
        accounts: vec!["primary".into(), "worker".into()],
        suite: "diff".into(),
        ..Default::default()
    };
    let run = |id: &str, r: &Request| -> Result<()> {
        let d = base.join(id);
        fs::create_dir(&d)?;
        execute(
            &root,
            r,
            &team,
            Journal::new(d, Arc::new(|_| {})),
            &AtomicBool::new(false),
        )
    };
    run("100", &req)?;
    let rows = events(&base.join("100"));
    assert_eq!(rows.iter().filter(|e| e["tag"] == "retry").count(), 1);
    assert_eq!(rows.iter().filter(|e| e["tag"] == "pass").count(), 3);
    assert_eq!(rows.last().unwrap()["tag"], "complete");
    assert_eq!(
        fs::read_to_string(base.join("100/work/hello.txt"))?,
        "hello\n"
    );
    assert!(!root.join("hello.txt").exists());
    req.parent = "100".into();
    req.goal = "follow up".into();
    req.lead = "worker".into();
    run("101", &req)?;
    assert_eq!(fs::read_to_string(base.join("100/work/hello.txt"))?, "hi\n");
    assert!(run("102", &req).is_err());
    req.parent = "101".into();
    save(&base.join("101/push.json"), &json!({"outcome":"unknown"}))?;
    assert!(run("103", &req).is_err());
    Ok(())
}

#[test]
fn an_old_limit_does_not_refuse_a_start() {
    let account = |id: &str, online, used| Account {
        id: id.into(),
        online,
        limits: json!({"primary":{"usedPercent":used}}),
        ..Default::default()
    };
    let list = [account("full", true, 100), account("offline", false, 0)];
    let pick = |id: &str| {
        let req = Request {
            accounts: vec![id.into()],
            ..Default::default()
        };
        selected(&list, &req).map(|l| l.len()).ok()
    };
    assert_eq!(pick("full"), Some(1));
    assert_eq!(pick("offline"), None);
    assert_eq!(pick("unknown"), None);
}
#[test]
fn limits_and_profile_isolation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut a = new(tmp.path(), "codex", "first", "")?;
    let b = new(tmp.path(), "claude", "second", "")?;
    assert_ne!(a.home, b.home);
    assert_eq!(profiles(tmp.path()).len(), 2);
    assert!(!a.ready());
    a.online = true;
    a.limits = json!({"primary":{"usedPercent":100}});
    assert!(!a.ready());
    a.limits = json!({"allowed":false});
    assert!(!a.ready());
    // The dialog accepts 40 characters, which take up to three bytes each.
    assert!(new(tmp.path(), "claude", &"ả".repeat(40), "").is_ok());
    assert!(new(tmp.path(), "shell", "third", "").is_err());
    Ok(())
}
#[test]
#[ignore = "Requires installed provider binaries, with isolated empty homes"]
fn signed_out_clis() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    for (kind, expected) in [
        ("codex", "Please sign in with ChatGPT"),
        ("claude", "Sign in with your Claude subscription"),
    ] {
        let mut a = new(tmp.path(), kind, "test", "")?;
        let error = a.refresh(false).unwrap_err().to_string();
        assert_eq!(error, expected, "{kind}");
        assert!(!a.online);
    }
    Ok(())
}
