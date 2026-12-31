use crate::{command, process::Group, save};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::*,
    },
    thread,
    time::{Duration, Instant},
};

// Port of WWW server/codex.ts, managed-process.ts and claude.ts. See vendor/WWW-LICENSE.
#[derive(Clone, Default, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Account {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub model: String,
    pub plan: String,
    pub online: bool,
    pub limits: V,
    pub skills: Vec<String>,
    pub plugins: Vec<String>,
    #[serde(skip)]
    pub home: PathBuf,
}
pub fn profiles(dir: &Path) -> Vec<Account> {
    let mut out = vec![];
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let home = entry.path();
        if let Ok(data) = fs::read(home.join("profile.json"))
            && let Ok(mut a) = serde_json::from_slice::<Account>(&data)
            && matches!(a.kind.as_str(), "codex" | "claude")
            && home.file_name() == Some(a.id.as_ref())
        {
            a.home = home;
            a.online = false;
            out.push(a);
        }
    }
    out.sort_by_key(|a| a.id.clone());
    out
}
pub fn new(dir: &Path, kind: &str, label: &str, model: &str) -> Result<Account> {
    ensure!(
        matches!(kind, "codex" | "claude")
            && !label.trim().is_empty()
            && label.chars().count() <= 72,
        "Choose a provider and short profile name"
    );
    ensure!(
        model.len() <= 100
            && model
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-:/".contains(c))
            && !model.starts_with('-'),
        "Invalid model ID"
    );
    let id = format!("{}-{}", kind, crate::now());
    let home = dir.join(&id);
    fs::create_dir_all(dir)?;
    fs::create_dir(&home)?;
    let a = Account {
        kind: kind.into(),
        label: label.trim().into(),
        id,
        home,
        model: model.into(),
        ..Default::default()
    };
    save(&a.home.join("profile.json"), &a)?;
    Ok(a)
}
impl Account {
    fn cli(&self) -> Command {
        let mut c = command(&self.kind);
        c.current_dir(&self.home)
            .env_clear()
            .envs(std::env::vars_os().filter(|(key, _)| {
                matches!(
                    key.to_string_lossy().to_ascii_uppercase().as_str(),
                    "PATH"
                        | "PATHEXT"
                        | "SYSTEMROOT"
                        | "WINDIR"
                        | "COMSPEC"
                        | "TEMP"
                        | "TMP"
                        | "TMPDIR"
                        | "USERPROFILE"
                        | "HOME"
                        | "HOMEDRIVE"
                        | "HOMEPATH"
                        | "LOCALAPPDATA"
                        | "APPDATA"
                        | "PROGRAMFILES"
                        | "PROGRAMFILES(X86)"
                        | "PROGRAMW6432"
                        | "NUMBER_OF_PROCESSORS"
                        | "PROCESSOR_ARCHITECTURE"
                        | "LANG"
                        | "LC_ALL"
                        | "LC_CTYPE"
                        | "TERM"
                        | "COLORTERM"
                        | "SHELL"
                        | "HTTP_PROXY"
                        | "HTTPS_PROXY"
                        | "NO_PROXY"
                        | "SSL_CERT_FILE"
                        | "SSL_CERT_DIR"
                )
            }))
            .env("NO_COLOR", "1")
            .env("RUST_LOG", "error")
            .stderr(Stdio::null());
        if self.kind == "codex" {
            c.env("CODEX_HOME", &self.home);
        } else {
            c.env("HOME", &self.home)
                .env("USERPROFILE", &self.home)
                .env("CLAUDE_CONFIG_DIR", self.home.join(".claude"))
                .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
                .env("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1")
                .env("CLAUDE_CODE_ENABLE_TELEMETRY", "0")
                .env("DISABLE_AUTOUPDATER", "1");
        }
        c
    }
    pub fn refresh(&mut self, login: bool) -> Result<()> {
        self.online = false;
        self.limits = V::Null;
        if self.kind == "codex" {
            let mut p = Pipe::open(self.cli().args([
                "app-server",
                "--listen",
                "stdio://",
                "-c",
                "cli_auth_credentials_store=\"file\"",
                "-c",
                "forced_login_method=\"chatgpt\"",
                "-c",
                "analytics.enabled=false",
            ]))?;
            p.rpc(1,"initialize",json!({"clientInfo":{"name":"kivuno_code","title":"Kivuno_Code","version":"0.1.0"},"capabilities":{"experimentalApi":true}}))?;
            p.write(json!({"method":"initialized","params":{}}))?;
            if login {
                let r = p.rpc(2, "account/login/start", json!({"type":"chatgpt"}))?;
                let u = url::Url::parse(r["authUrl"].as_str().context("Login URL unavailable")?)?;
                ensure!(
                    u.scheme() == "https"
                        && matches!(
                            u.host_str(),
                            Some("auth.openai.com" | "auth0.openai.com" | "chatgpt.com")
                        ),
                    "Unexpected sign-in host"
                );
                #[cfg(windows)]
                command("rundll32.exe")
                    .arg("url.dll,FileProtocolHandler")
                    .arg(u.as_str())
                    .spawn()?;
                #[cfg(not(windows))]
                command(if cfg!(target_os = "macos") {
                    "open"
                } else {
                    "xdg-open"
                })
                .arg(u.as_str())
                .spawn()?;
                let until = Instant::now() + Duration::from_secs(360);
                loop {
                    let v = p.next(until, None)?;
                    if v["method"] == "account/login/completed"
                        && v["params"]["loginId"] == r["loginId"]
                    {
                        ensure!(v["params"]["success"] == true, "Sign-in was cancelled");
                        break;
                    }
                }
            }
            let r = p.rpc(3, "account/read", json!({"refreshToken":false}))?;
            ensure!(
                r["account"]["type"] == "chatgpt",
                "Please sign in with ChatGPT"
            );
            self.plan = string(&r["account"]["planType"]);
            if let Ok(r) = p.rpc(4, "account/rateLimits/read", json!({})) {
                self.limits = json!({"primary":r["rateLimits"]["primary"],"secondary":r["rateLimits"]["secondary"],"allowed":r["ordinaryUsageAllowed"]});
            }
            if self.model.is_empty()
                && let Ok(r) = p.rpc(5, "model/list", json!({}))
                && let Some(m) = items(&r["data"]).find(|m| m["isDefault"] == true)
            {
                self.model = string(&m["model"]);
            }
            let plugins = p
                .rpc(6, "plugin/installed", json!({"cwds":[self.home]}))
                .unwrap_or_default();
            self.plugins = items(&plugins["marketplaces"])
                .flat_map(|m| items(&m["plugins"]))
                .filter(|p| {
                    p["installed"] == true && p["enabled"] == true && p["disabledReason"].is_null()
                })
                .map(|p| string(&p["name"]))
                .collect();
            let skills = p
                .rpc(
                    7,
                    "skills/list",
                    json!({"cwds":[self.home],"forceReload":true}),
                )
                .unwrap_or_default();
            self.skills = items(&skills["data"])
                .flat_map(|m| items(&m["skills"]))
                .filter(|s| s["enabled"] == true)
                .map(|s| string(&s["name"]))
                .collect();
        } else {
            if login {
                let mut p = Pipe::open(self.cli().args(["auth", "login", "--claudeai"]))?;
                // The CLI opens the browser, which must stay open. The CLI itself ends with
                // this window.
                if let Some(group) = &p.group {
                    group.keep_children();
                }
                p.stdin.take();
                p.wait(360)?;
                if let Some(group) = p.group.take() {
                    group.release();
                }
            }
            let mut p = Pipe::open(self.cli().args(["auth", "status", "--json"]))?;
            p.stdin.take();
            let mut data = String::new();
            while let Ok(line) = p.rx.recv_timeout(Duration::from_secs(15)) {
                data += &line;
            }
            let r: V = serde_json::from_str(&data).context("Claude account check unavailable")?;
            ensure!(
                r["loggedIn"] == true && r["authMethod"] == "claude.ai",
                "Sign in with your Claude subscription"
            );
            self.plan = string(&r["subscriptionType"]);
            let base = self.home.join(".claude");
            self.skills = fs::read_dir(base.join("skills"))
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().join("SKILL.md").is_file())
                .map(|e| e.file_name().to_string_lossy().into())
                .collect();
            let installed: V = serde_json::from_slice(
                &fs::read(base.join("plugins/installed_plugins.json")).unwrap_or_default(),
            )
            .unwrap_or_default();
            self.plugins = installed["plugins"]
                .as_object()
                .into_iter()
                .flat_map(|v| v.keys().cloned())
                .collect();
        }
        self.online = true;
        Ok(())
    }
    pub fn ready(&self) -> bool {
        self.online
            && self.limits["allowed"] != false
            && ["primary", "secondary"]
                .iter()
                .all(|k| self.limits[k]["usedPercent"].as_f64().unwrap_or_default() < 100.)
    }
    pub fn turn(
        &self,
        cwd: &Path,
        prompt: &str,
        resume: &str,
        cancel: &AtomicBool,
        mut report: impl FnMut(&str, &str),
    ) -> Result<Answer> {
        ensure!(self.ready(), "Subscription unavailable or at limit");
        #[cfg(test)]
        if self.kind == "fixture" {
            return crate::fixture::reply(self, prompt, resume);
        }
        let mut c = self.cli();
        c.current_dir(cwd);
        if self.kind == "codex" {
            c.args([
                "exec",
                "--sandbox",
                "read-only",
                "--skip-git-repo-check",
                "--ignore-user-config",
                "--ignore-rules",
                "--no-subagents",
                "-c",
                "forced_login_method=\"chatgpt\"",
                "-c",
                "cli_auth_credentials_store=\"file\"",
                "--json",
            ]);
            if !resume.is_empty() {
                c.args(["resume", resume]);
            }
        } else {
            c.args([
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--restricted",
                "--tools",
                "Read,Grep,Glob",
                "--setting-sources",
                "",
                "--strict-mcp-config",
                "--permission-mode",
                "dontAsk",
                "--settings",
                r#"{"disableAllHooks":true}"#,
            ]);
            if !resume.is_empty() {
                c.args(["--resume", resume]);
            }
        }
        if !self.model.is_empty() {
            c.args(["--model", &self.model]);
        }
        if self.kind == "codex" {
            c.arg("-");
        }
        let mut p = Pipe::open(&mut c)?;
        report("pid", &p.child.id().to_string());
        p.send(prompt);
        let until = Instant::now() + Duration::from_secs(600);
        let mut ans = Answer {
            model: self.model.clone(),
            ..Default::default()
        };
        loop {
            let v = p.next(until, Some(cancel))?;
            if let Some(id) = v["thread_id"].as_str().or(v["session_id"].as_str()) {
                ans.session = id.into();
            }
            if let Some(m) = v["model"].as_str().or(v["message"]["model"].as_str()) {
                ans.model = m.into();
            }
            match v["type"].as_str().unwrap_or_default() {
                "assistant" => {
                    for part in items(&v["message"]["content"]) {
                        if part["type"] == "tool_use" {
                            report(
                                "command",
                                &format!("{} {}", string(&part["name"]), part["input"]),
                            );
                        }
                    }
                }
                "item.started" | "item.completed" => {
                    let item = &v["item"];
                    if item["type"] == "command_execution" {
                        if v["type"] == "item.started" {
                            report("command", &string(&item["command"]));
                        } else {
                            report("output", &string(&item["aggregated_output"]));
                        }
                    } else if item["type"] == "agent_message" {
                        ans.text = string(&item["text"]);
                    }
                }
                "result" | "turn.completed" => {
                    ensure!(
                        v["is_error"] != true,
                        "Provider reported an error, check sign-in and limits"
                    );
                    if v["type"] == "result" {
                        ans.text = string(&v["result"]);
                    }
                    (ans.input, ans.output) = tokens(&v["usage"]);
                    break;
                }
                "turn.failed" => bail!("Provider turn failed. Check sign-in, sandbox and model."),
                _ => {}
            }
        }
        ensure!(!ans.text.trim().is_empty(), "Empty provider response");
        Ok(ans)
    }
}
/// Input and output of a turn. Codex includes cached input in `input_tokens`. Claude reports
/// it in two more fields, which Codex does not have.
fn tokens(usage: &V) -> (u64, u64) {
    let n = |key: &str| usage[key].as_u64().unwrap_or_default();
    let input = [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
    ];
    (input.into_iter().map(n).sum(), n("output_tokens"))
}
fn items(v: &V) -> impl Iterator<Item = &V> {
    v.as_array().into_iter().flatten()
}
pub fn string(v: &V) -> String {
    v.as_str().unwrap_or_default().into()
}
#[derive(Default, Debug, Serialize, Deserialize)]
pub struct Answer {
    pub text: String,
    pub model: String,
    pub session: String,
    pub input: u64,
    pub output: u64,
}

struct Pipe {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<String>,
    group: Option<Group>,
}
impl Pipe {
    fn open(c: &mut Command) -> Result<Self> {
        let mut child = c
            .stdout(Stdio::piped())
            .stdin(Stdio::piped())
            .spawn()
            .context("Cannot start official provider CLI. Check PATH.")?;
        let group = Some(Group::of(&child));
        let output = child.stdout.take().unwrap();
        let stdin = child.stdin.take();
        let (tx, rx) = sync_channel(128);
        thread::spawn(move || {
            const LIMIT: u64 = 16_000_000;
            let mut output = BufReader::new(output);
            loop {
                let mut line = vec![];
                match output.by_ref().take(LIMIT).read_until(b'\n', &mut line) {
                    Ok(n) if n > 0 && (n as u64) < LIMIT => {}
                    _ => break,
                }
                if tx.send(String::from_utf8_lossy(&line).into()).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            stdin,
            rx,
            group,
        })
    }
    /// Write the whole input without waiting for it. A CLI that does not read must not
    /// block Stop or the timeout. One that ends early is reported by `next`.
    fn send(&mut self, text: &str) {
        if let Some(mut stdin) = self.stdin.take() {
            let text = text.to_owned();
            thread::spawn(move || {
                let _ = stdin.write_all(text.as_bytes());
            });
        }
    }
    fn wait(&mut self, seconds: u64) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < end {
            if let Some(status) = self.child.try_wait()? {
                ensure!(status.success(), "Sign-in did not complete");
                return Ok(());
            }
            let _ = self.rx.recv_timeout(Duration::from_millis(100));
        }
        bail!("Sign-in timed out")
    }
    fn write(&mut self, v: V) -> Result<()> {
        writeln!(self.stdin.as_mut().unwrap(), "{v}")?;
        Ok(())
    }
    fn next(&self, until: Instant, cancel: Option<&AtomicBool>) -> Result<V> {
        loop {
            ensure!(
                !cancel.is_some_and(|c| c.load(Ordering::Relaxed)),
                "Stopped by user"
            );
            ensure!(Instant::now() < until, "Provider timeout");
            match self.rx.recv_timeout(Duration::from_millis(150)) {
                Ok(s) => {
                    if let Ok(v) = serde_json::from_str(&s) {
                        return Ok(v);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    bail!("CLI closed. Check version, subscription and workspace permissions.")
                }
                _ => {}
            }
        }
    }
    fn rpc(&mut self, id: u32, method: &str, params: V) -> Result<V> {
        self.write(json!({"id":id,"method":method,"params":params}))?;
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let v = self.next(end, None)?;
            if v["id"] == id {
                ensure!(v["error"].is_null(), "Codex rejected {method}");
                return Ok(v["result"].clone());
            }
        }
    }
}
impl Drop for Pipe {
    fn drop(&mut self) {
        self.group.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A stand-in for a provider CLI.
    fn fake(script: &str) -> Pipe {
        Pipe::open(command("python").args(["-c", script])).unwrap()
    }
    #[test]
    fn stop_reaches_a_cli_that_ignores_its_input() {
        let mut p = fake("import time; print('{\"ready\":1}', flush=True); time.sleep(300)");
        let until = Instant::now() + Duration::from_secs(120);
        assert_eq!(p.next(until, None).unwrap()["ready"], 1);
        let (tx, rx) = channel();
        thread::spawn(move || {
            p.send(&"x".repeat(1 << 20));
            let error = p.next(until, Some(&AtomicBool::new(true))).unwrap_err();
            tx.send(error.to_string()).unwrap();
        });
        let error = rx.recv_timeout(Duration::from_secs(20));
        assert_eq!(error.as_deref(), Ok("Stopped by user"));
    }
    #[test]
    fn cached_input_is_counted() {
        let claude = json!({"input_tokens":4,"cache_creation_input_tokens":900,"cache_read_input_tokens":12000,"output_tokens":50});
        assert_eq!(tokens(&claude), (12904, 50));
        let codex = json!({"input_tokens":12904,"cached_input_tokens":12000,"output_tokens":50});
        assert_eq!(tokens(&codex), (12904, 50));
    }
    #[test]
    fn unreadable_output_is_skipped() {
        let p = fake(
            "import sys; sys.stdout.buffer.write(b'warning \\xff\\n{\"text\":\"\\xc4\\x90\"}\\n')",
        );
        let v = p.next(Instant::now() + Duration::from_secs(120), None);
        assert_eq!(v.unwrap()["text"], "Đ");
    }
}
