#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod actions;
mod engine;
mod evidence;
mod project;
mod provider;

use anyhow::{Context, Result, ensure};
use engine::{Journal, Request, SendUi};
use portable_pty::{CommandBuilder, PtySize};
use provider::{Account, string};
use serde_json::{Value as V, json};
use std::{
    collections::{HashMap, HashSet},
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{SystemTime, UNIX_EPOCH},
};
use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::{Fullscreen, WindowBuilder},
};
use wry::WebViewBuilder;

fn command(name: &str) -> Command {
    let mut cmd = Command::new(name);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}
fn now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
}
fn save(path: &Path, data: &impl serde::Serialize) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    serde_json::to_writer_pretty(&mut tmp, data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}
fn page() -> String {
    include_str!("../ui/index.html")
        .replace("/*TERMSTYLE*/", include_str!("../vendor/xterm.css"))
        .replace("/*STYLE*/", include_str!("../ui/style.css"))
        .replace("/*XTERM*/", include_str!("../vendor/xterm.js"))
        .replace("/*FIT*/", include_str!("../vendor/addon-fit.js"))
        .replace("/*ICONS*/", include_str!("../vendor/icons.js"))
        .replace("/*APP*/", include_str!("../ui/app.js"))
}
struct Shell {
    master: Box<dyn portable_pty::MasterPty + Send>,
    input: Box<dyn Write + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
}
impl Drop for Shell {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn size(v: &V) -> PtySize {
    PtySize {
        rows: v["rows"].as_u64().unwrap_or(24).clamp(2, 300) as u16,
        cols: v["cols"].as_u64().unwrap_or(90).clamp(5, 500) as u16,
        pixel_width: 0,
        pixel_height: 0,
    }
}
impl Shell {
    fn start(id: String, cwd: &Path, v: &V, ui: SendUi) -> Result<Self> {
        let p = portable_pty::native_pty_system().openpty(size(v))?;
        let mut cmd = CommandBuilder::new(if cfg!(windows) {
            "powershell.exe"
        } else {
            "/bin/sh"
        });
        if cfg!(windows) {
            cmd.args(["-NoLogo", "-NoProfile"]);
        }
        cmd.cwd(cwd);
        let child = p.slave.spawn_command(cmd)?;
        drop(p.slave);
        let mut read = p.master.try_clone_reader()?;
        let input = p.master.take_writer()?;
        thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n) = read.read(&mut buf) {
                if n == 0 {
                    break;
                }
                ui(json!({"type":"pty","id":id,"bytes":&buf[..n]}));
            }
            ui(json!({"type":"exit","id":id}));
        });
        Ok(Self {
            master: p.master,
            input,
            child,
        })
    }
}
enum Msg {
    Input(V),
    Output(V),
}
struct Host {
    root: PathBuf,
    profiles: PathBuf,
    runs: PathBuf,
    accounts: Arc<Mutex<Vec<Account>>>,
    loading: Arc<Mutex<HashSet<String>>>,
    shells: HashMap<String, Shell>,
    ui: SendUi,
    busy: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    smoke: bool,
}
impl Host {
    fn refresh(&self, mut account: Account, login: bool) {
        let loading = self.loading.clone();
        if !loading.lock().unwrap().insert(account.id.clone()) {
            return;
        }
        let ui = self.ui.clone();
        let accounts = self.accounts.clone();
        ui(json!({"type":"loading","id":account.id,"login":login}));
        thread::spawn(move || {
            let r = account.refresh(login);
            let mut list = accounts.lock().unwrap();
            if let Some(a) = list.iter_mut().find(|a| a.id == account.id) {
                *a = account.clone();
            }
            loading.lock().unwrap().remove(&account.id);
            ui(
                json!({"type":"profiles","data":*list,"id":account.id,"error":r.err().map(|e|format!("{} · {e}",account.label))}),
            );
        });
    }
    fn handle(&mut self, v: V) -> Result<()> {
        let id = string(&v["id"]);
        let op = string(&v["op"]);
        let ui = self.ui.clone();
        match op.as_str() {
            "init" => {
                let list = self.accounts.lock().unwrap().clone();
                ui(
                    json!({"type":"init","root":self.root,"repo":project::github(&self.root),"branch":project::git(&self.root,&["branch","--show-current"]).unwrap_or_default(),"accounts":list,"history":engine::history(&self.runs),"smoke":self.smoke}),
                );
                for a in list {
                    self.refresh(a, false);
                }
            }
            "add" => {
                let a = provider::new(
                    &self.profiles,
                    &string(&v["kind"]),
                    &string(&v["label"]),
                    &string(&v["model"]),
                )?;
                let mut list = self.accounts.lock().unwrap();
                list.push(a.clone());
                ui(json!({"type":"profiles","data":*list,"select":a.id}));
                drop(list);
                self.refresh(a, true);
            }
            "login" | "refresh" => {
                ensure!(
                    op != "login" || !self.busy.load(Ordering::SeqCst),
                    "Wait for the workflow to finish before signing in"
                );
                let a = self
                    .accounts
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|a| a.id == id)
                    .cloned()
                    .context("Unknown profile")?;
                self.refresh(a, op == "login");
            }
            "open" => {
                ensure!(self.shells.len() < 12, "12 terminal limit");
                let mut cwd = self.root.clone();
                if let Some(key) = v["run"].as_str().filter(|s| !s.is_empty()) {
                    let dir = engine::previous(&self.runs, key)?;
                    let conf: V = serde_json::from_slice(&fs::read(dir.join("run.json"))?)?;
                    cwd = PathBuf::from(string(&conf["cwd"]));
                }
                self.shells
                    .insert(id.clone(), Shell::start(id, &cwd, &v, ui)?);
            }
            "write" => {
                if let Some(s) = self.shells.get_mut(&id) {
                    s.input.write_all(string(&v["text"]).as_bytes())?;
                }
            }
            "resize" => {
                if let Some(s) = self.shells.get(&id) {
                    s.master.resize(size(&v))?;
                }
            }
            "close" => {
                self.shells.remove(&id);
            }
            "new" => {
                let path = self.root.join(string(&v["path"]));
                ensure!(path.is_dir(), "Select an existing project folder");
                command(
                    env::current_exe()?
                        .to_str()
                        .context("Invalid executable path")?,
                )
                .current_dir(path)
                .spawn()?;
            }
            "load" => {
                let dir = engine::previous(&self.runs, &id)?;
                ui(
                    json!({"type":"load","run":serde_json::from_slice::<V>(&fs::read(dir.join("run.json"))?)?,"events":engine::events(&dir)}),
                );
            }
            "stop" => self.stop.store(true, Ordering::SeqCst),
            "run" => {
                let req: Request = serde_json::from_value(v)?;
                ensure!(
                    vetted(&req),
                    "Confirm subscription limits and trusted test execution"
                );
                ensure!(
                    !self.busy.load(Ordering::SeqCst),
                    "One orchestrator per window"
                );
                let mut accounts = self.accounts.lock().unwrap().clone();
                accounts.retain(|a| req.accounts.contains(&a.id));
                ensure!(
                    !accounts.is_empty() && accounts.iter().all(Account::ready),
                    "Select an available subscription"
                );
                ensure!(
                    accounts
                        .iter()
                        .all(|a| !self.loading.lock().unwrap().contains(&a.id)),
                    "Wait for connection checks"
                );
                let dir = self.runs.join(now().to_string());
                fs::create_dir(&dir)?;
                let journal = Journal::new(dir, ui.clone());
                let root = self.root.clone();
                let runs = self.runs.clone();
                let busy = self.busy.clone();
                let stop = self.stop.clone();
                busy.store(true, Ordering::SeqCst);
                stop.store(false, Ordering::SeqCst);
                ui(json!({"type":"running"}));
                thread::spawn(move || {
                    let mut run = || -> Result<()> {
                        for a in &mut accounts {
                            a.refresh(false)?;
                            ensure!(a.ready(), "{} at limit", a.label);
                        }
                        engine::execute(&root, &req, &accounts, journal.clone(), &stop)
                    };
                    if let Err(e) = run() {
                        let _ = journal.event("host", "blocked", &e.to_string(), V::Null);
                    }
                    busy.store(false, Ordering::SeqCst);
                    ui(json!({"type":"idle","history":engine::history(&runs)}));
                });
            }
            _ => {}
        }
        Ok(())
    }
}
fn vetted(r: &Request) -> bool {
    r.confirmed && (r.repo.is_empty() || r.approve_push)
}
fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help") {
        println!(
            "kivuno [project-directory] [--windowed]\nF11 toggle fullscreen. Ctrl+Shift+T new terminal. Ctrl+Shift+N new workflow."
        );
        return Ok(());
    }
    if args.iter().any(|a| a == "--version") {
        println!("Kivuno_Code {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let smoke = args.iter().any(|s| s == "--smoke");
    if let Some(path) = args.iter().find(|a| !a.starts_with("--")) {
        env::set_current_dir(path)?;
    }
    let root = env::current_dir()?;
    let data = if smoke {
        env::temp_dir().join(format!("kivuno-smoke-{}", now()))
    } else {
        PathBuf::from(
            env::var_os("LOCALAPPDATA")
                .or_else(|| env::var_os("HOME"))
                .context("No local app directory")?,
        )
        .join("KivunoCode")
    };
    let profiles = data.join("profiles");
    let runs = data
        .join("projects")
        .join(project::hash(root.to_string_lossy().as_bytes()));
    fs::create_dir_all(&runs)?;
    let event_loop = EventLoopBuilder::<Msg>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("Kivuno_Code")
        .with_inner_size(tao::dpi::LogicalSize::new(1320., 840.))
        .with_min_inner_size(tao::dpi::LogicalSize::new(760., 520.))
        .with_visible(!smoke)
        .with_fullscreen(
            (!smoke && !args.iter().any(|s| s == "--windowed"))
                .then_some(Fullscreen::Borderless(None)),
        )
        .build(&event_loop)?;
    let proxy = event_loop.create_proxy();
    let out = proxy.clone();
    let ui: SendUi = Arc::new(move |v| {
        let _ = out.send_event(Msg::Output(v));
    });
    let mut host = Host {
        root,
        accounts: Arc::new(Mutex::new(provider::profiles(&profiles))),
        profiles,
        runs,
        shells: Default::default(),
        ui: ui.clone(),
        loading: Default::default(),
        busy: Default::default(),
        stop: Default::default(),
        smoke,
    };
    let mut ctx = wry::WebContext::new(Some(data.join("webview")));
    let initial = std::cell::Cell::new(true);
    let view = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_background_color((17, 19, 21, 255))
        .with_html(page())
        .with_navigation_handler(move |url| {
            initial.replace(false)
                && (url == "about:blank" || url.starts_with("data:text/html;charset=utf-8;base64,"))
        })
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_ipc_handler(move |request| {
            if let Ok(msg) = serde_json::from_str(request.body()) {
                let _ = proxy.send_event(Msg::Input(msg));
            }
        })
        .build(&window)?;
    if smoke {
        let tx = event_loop.create_proxy();
        thread::spawn(move || {
            thread::sleep(std::time::Duration::from_secs(18));
            let _ = tx.send_event(Msg::Input(json!({"op":"timeout"})));
        });
    }
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if host.busy.load(Ordering::SeqCst) {
                    ui(json!({"type":"error","text":"Stop the current workflow before closing."}));
                } else {
                    *flow = ControlFlow::Exit
                }
            }
            Event::UserEvent(Msg::Input(v)) => match v["op"].as_str().unwrap_or_default() {
                "fullscreen" => window.set_fullscreen(if window.fullscreen().is_some() {
                    None
                } else {
                    Some(Fullscreen::Borderless(None))
                }),
                "quit" if !host.busy.load(Ordering::SeqCst) => *flow = ControlFlow::Exit,
                "smoke-ok" if smoke => {
                    println!("PASS WebView, IPC and PTY");
                    *flow = ControlFlow::Exit;
                }
                "timeout" if smoke => {
                    eprintln!("Smoke failed");
                    *flow = ControlFlow::ExitWithCode(1);
                }
                _ => {
                    if let Err(e) = host.handle(v) {
                        ui(json!({"type":"error","text":e.to_string()}));
                    }
                }
            },
            Event::UserEvent(Msg::Output(v)) => {
                let _ = view.evaluate_script(&format!("window.receive({v})"));
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod fixture;
#[cfg(test)]
mod gate;
