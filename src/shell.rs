//! One PowerShell pane. The page confirms what it has drawn, and the shell waits when the
//! page falls behind. Without that, a long listing piles up in memory and Ctrl C acts late.
use crate::engine::SendUi;
use anyhow::{Result, ensure};
use base64::{Engine, prelude::BASE64_STANDARD};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize};
use serde_json::{Value as V, json};
use std::{
    io::{Read, Write},
    path::Path,
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{Sender, channel},
    },
    thread,
    time::Duration,
};

/// Bytes to hold before the shell has to wait.
const HOLD: usize = 1 << 18;
/// Messages that the page can have open at once.
const OPEN: usize = 4;

#[derive(Default)]
struct Backlog {
    bytes: Vec<u8>,
    open: usize,
    ended: bool,
    closed: bool,
}
#[derive(Default)]
struct Flow {
    backlog: Mutex<Backlog>,
    change: Condvar,
}
impl Flow {
    fn update(&self, f: impl FnOnce(&mut Backlog)) {
        f(&mut self.backlog.lock().unwrap());
        self.change.notify_all();
    }
    fn read(&self, mut output: impl Read) {
        let mut buf = [0u8; 8192];
        while let Ok(n) = output.read(&mut buf) {
            if n == 0 {
                break;
            }
            let backlog = self.backlog.lock().unwrap();
            let mut backlog = self
                .change
                .wait_while(backlog, |b| b.bytes.len() >= HOLD && !b.closed)
                .unwrap();
            // Windows closes a console only after its output was read, so keep reading.
            if !backlog.closed {
                backlog.bytes.extend_from_slice(&buf[..n]);
            }
            self.change.notify_all();
        }
        self.update(|b| b.ended = true);
    }
    fn send(&self, id: &str, ui: &SendUi) {
        loop {
            let backlog = self.backlog.lock().unwrap();
            let mut backlog = self
                .change
                .wait_while(backlog, |b| {
                    let idle = b.bytes.is_empty() && !b.ended;
                    let full = !b.bytes.is_empty() && b.open >= OPEN;
                    !b.closed && (idle || full)
                })
                .unwrap();
            if backlog.closed {
                return;
            }
            if backlog.bytes.is_empty() {
                return ui(json!({"type":"exit","id":id}));
            }
            let bytes = std::mem::take(&mut backlog.bytes);
            backlog.open += 1;
            drop(backlog);
            self.change.notify_all();
            ui(json!({"type":"pty","id":id,"bytes":BASE64_STANDARD.encode(bytes)}));
        }
    }
}

pub struct Shell {
    master: Box<dyn MasterPty + Send>,
    input: Sender<Vec<u8>>,
    child: Box<dyn ChildKiller + Send + Sync>,
    flow: Arc<Flow>,
}
impl Drop for Shell {
    fn drop(&mut self) {
        self.flow.update(|b| b.closed = true);
        let _ = self.child.kill();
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
    pub fn start(id: String, cwd: &Path, v: &V, ui: SendUi) -> Result<Self> {
        // The terminal would open in the home folder instead.
        ensure!(cwd.is_dir(), "Folder {} no longer exists", cwd.display());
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
        let mut child = p.slave.spawn_command(cmd)?;
        drop(p.slave);
        let read = p.master.try_clone_reader()?;
        let mut writer = p.master.take_writer()?;
        // A shell that waits for the page takes no input. The window must not wait with it,
        // since it also passes on what the page has drawn.
        let (input, packets) = channel::<Vec<u8>>();
        thread::spawn(move || {
            for bytes in packets {
                if writer.write_all(&bytes).is_err() {
                    break;
                }
            }
        });
        let killer = child.clone_killer();
        let flow = Arc::new(Flow::default());
        let f = flow.clone();
        thread::spawn(move || f.read(read));
        let f = flow.clone();
        thread::spawn(move || f.send(&id, &ui));
        let f = flow.clone();
        thread::spawn(move || {
            let _ = child.wait();
            // The console stays open without its shell, so the output has no end of its own.
            // Leave time for the last lines.
            thread::sleep(Duration::from_millis(300));
            f.update(|b| b.ended = true);
        });
        Ok(Self {
            master: p.master,
            input,
            child: killer,
            flow,
        })
    }
    pub fn write(&self, text: String) {
        self.write_bytes(text.into_bytes());
    }
    pub fn write_bytes(&self, bytes: Vec<u8>) {
        // The shell can have ended, which the pane shows.
        let _ = self.input.send(bytes);
    }
    pub fn resize(&self, v: &V) -> Result<()> {
        self.master.resize(size(v))
    }
    /// The page has drawn one message.
    pub fn drawn(&self) {
        self.flow.update(|b| b.open = b.open.saturating_sub(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, sync::mpsc::Receiver, time::Instant};
    fn shell(cwd: &Path) -> (Shell, Receiver<V>) {
        let (tx, rx) = channel();
        let ui: SendUi = Arc::new(move |v| {
            let _ = tx.send(v);
        });
        let shell = Shell::start("s".into(), cwd, &json!({}), ui).unwrap();
        // The terminal answers this question from Windows at start.
        shell.write("\x1b[1;1R".into());
        (shell, rx)
    }
    /// Draw messages until `done`, and return the output.
    fn draw(shell: &Shell, rx: &Receiver<V>, done: impl Fn(&V, &str) -> bool) -> String {
        let end = Instant::now() + Duration::from_secs(120);
        let mut text = String::new();
        loop {
            let v = rx
                .recv_timeout(end.saturating_duration_since(Instant::now()))
                .expect("no more messages");
            if let Some(bytes) = v["bytes"].as_str() {
                text += &String::from_utf8_lossy(&BASE64_STANDARD.decode(bytes).unwrap());
                shell.drawn();
            }
            if done(&v, &text) {
                return text;
            }
        }
    }
    #[test]
    fn a_removed_worktree_is_named() {
        let gone = std::env::temp_dir().join("kivuno-removed-worktree");
        let ui: SendUi = Arc::new(|_| {});
        let error = Shell::start("s".into(), &gone, &json!({}), ui).err();
        assert!(error.is_some_and(|e| e.to_string().contains("kivuno-removed-worktree")));
    }
    #[test]
    fn exit_is_reported_after_the_last_output() {
        let (shell, rx) = shell(&std::env::temp_dir());
        shell.write("'last ' + 'line'; exit\r".into());
        let text = draw(&shell, &rx, |v, _| v["type"] == "exit");
        assert!(text.contains("last line"), "{text}");
    }
    #[test]
    fn output_waits_for_the_page() {
        let (shell, rx) = shell(&std::env::temp_dir());
        draw(&shell, &rx, |_, text| text.contains("PS "));
        shell.write(
            "$x = 'abcdefghij' * 800; 1..400 | % { [Console]::WriteLine($x) }; 'EN' + 'DED'\r"
                .into(),
        );
        // The page draws nothing. More than three megabytes are on their way.
        thread::sleep(Duration::from_secs(10));
        let waiting = shell.flow.backlog.lock().unwrap().bytes.len();
        assert!(waiting <= HOLD + 8192, "{waiting} bytes held");
        let mut messages = 0;
        while rx.try_recv().is_ok() {
            messages += 1;
            assert!(messages <= OPEN, "messages pile up");
        }
        for _ in 0..messages {
            shell.drawn();
        }
        draw(&shell, &rx, |_, text| text.contains("ENDED"));
    }
    #[test]
    fn a_large_paste_does_not_block_the_window() {
        let (shell, rx) = shell(&std::env::temp_dir());
        draw(&shell, &rx, |_, text| text.contains("PS "));
        shell.write("$x = 'abcdefghij' * 800; while (1) { [Console]::WriteLine($x) }\r".into());
        // The page draws nothing, so the shell waits. The window handles `drawn` on the
        // thread that writes, and a write that waits for the shell would never end.
        thread::sleep(Duration::from_secs(5));
        let (tx, done) = channel();
        thread::spawn(move || {
            for _ in 0..64 {
                shell.write("pasted text ".repeat(1000));
                shell.resize(&json!({"cols": 100})).unwrap();
            }
            tx.send(()).unwrap();
        });
        done.recv_timeout(Duration::from_secs(20))
            .expect("the window is blocked");
    }
    #[test]
    fn closing_ends_the_programs_in_the_shell() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(
            tmp.path().join("beat.py"),
            "import time\nwhile True:\n    open('beat', 'a').write('x')\n    time.sleep(0.05)\n",
        )
        .unwrap();
        let (shell, rx) = shell(tmp.path());
        draw(&shell, &rx, |_, text| text.contains("PS "));
        shell.write("python beat.py\r".into());
        let end = Instant::now() + Duration::from_secs(60);
        let beat = tmp.path().join("beat");
        while !beat.exists() {
            assert!(Instant::now() < end, "the program did not start");
            thread::sleep(Duration::from_millis(50));
        }
        drop(shell);
        thread::sleep(Duration::from_secs(3));
        let size = || fs::metadata(&beat).unwrap().len();
        let before = size();
        thread::sleep(Duration::from_secs(2));
        assert_eq!(size(), before, "a program survived its pane");
    }
}
