//! The release build has no console of its own. Windows then gives it no output handles,
//! also when it was started from a terminal. A detached process is in the same position.
#![cfg(windows)]
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::{
    io::{Read, Write},
    sync::mpsc::channel,
    thread,
    time::{Duration, Instant},
};

/// What a terminal shows when `kivuno` runs in it with these arguments.
fn terminal(args: &[&str], expected: &str) {
    let pty = native_pty_system().openpty(PtySize::default()).unwrap();
    let mut cmd = CommandBuilder::new("python");
    // 8 is DETACHED_PROCESS.
    cmd.args([
        "-c",
        "import subprocess, sys, time\nsubprocess.run(sys.argv[1:], creationflags=8)\ntime.sleep(60)",
        env!("CARGO_BIN_EXE_kivuno"),
    ]);
    cmd.args(args);
    let mut child = pty.slave.spawn_command(cmd).unwrap();
    let mut output = pty.master.try_clone_reader().unwrap();
    // The terminal answers this question from Windows at start.
    let mut input = pty.master.take_writer().unwrap();
    input.write_all(b"\x1b[1;1R").unwrap();
    let (tx, rx) = channel();
    thread::spawn(move || {
        let mut buf = [0; 4096];
        while let Ok(n) = output.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let end = Instant::now() + Duration::from_secs(50);
    let mut text = String::new();
    while !text.contains(expected) && Instant::now() < end {
        if let Ok(part) = rx.recv_timeout(Duration::from_millis(200)) {
            text += &String::from_utf8_lossy(&part);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(text.contains(expected), "{args:?} printed {text:?}");
}
#[test]
fn version_reaches_the_terminal() {
    let version = concat!("Kivuno_Code ", env!("CARGO_PKG_VERSION"));
    terminal(&["--version"], version);
}
#[test]
fn help_reaches_the_terminal() {
    terminal(&["--help"], "kivuno [project-directory]");
}
#[test]
fn a_missing_folder_is_named() {
    terminal(&["missing-folder"], "missing-folder");
}
