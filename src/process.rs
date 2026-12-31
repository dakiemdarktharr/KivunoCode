//! Child processes that end together with everything they started. Ending only the direct
//! child leaves compilers, test servers and provider tools running in the worktree.
use anyhow::{Result, bail};
use std::{
    io::{Read, Seek},
    process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

/// The descendants of one child. Dropping this ends them and waits until they are gone.
pub struct Group {
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
}
#[cfg(windows)]
impl Group {
    /// Windows can refuse a job, for example when the child has already ended. The caller
    /// still ends the child itself.
    pub fn of(child: &Child) -> Self {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::*;
        // SAFETY: the job handle is checked before use and owned from then on. The child
        // handle outlives the call.
        let job = unsafe {
            let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            (!raw.is_null()).then(|| OwnedHandle::from_raw_handle(raw))
        };
        let job = job.filter(|j| {
            limit(j, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
                && unsafe { AssignProcessToJobObject(j.as_raw_handle(), child.as_raw_handle()) }
                    != 0
        });
        Self { job }
    }
    /// Leave out what the child starts from now on, such as a browser.
    pub fn keep_children(&self) {
        if let Some(job) = &self.job {
            use windows_sys::Win32::System::JobObjects::*;
            limit(
                job,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
            );
        }
    }
    /// Let helpers that outlive a finished command continue.
    pub fn release(mut self) {
        if let Some(job) = self.job.take() {
            limit(&job, 0);
        }
    }
}
#[cfg(windows)]
fn limit(job: &std::os::windows::io::OwnedHandle, flags: u32) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::*;
    // SAFETY: the structure is plain data, and its size is passed with it.
    unsafe {
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = flags;
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            size_of_val(&info) as u32,
        ) != 0
    }
}
#[cfg(windows)]
impl Drop for Group {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        let Some(job) = &self.job else { return };
        let end = Instant::now() + Duration::from_secs(5);
        // SAFETY: the job handle is owned by `self`. The structure is plain data, and its
        // size is passed with it.
        unsafe {
            TerminateJobObject(job.as_raw_handle(), 1);
            let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
            while QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size_of_val(&info) as u32,
                std::ptr::null_mut(),
            ) != 0
                && info.ActiveProcesses > 0
                && Instant::now() < end
            {
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}
#[cfg(not(windows))]
impl Group {
    pub fn of(_: &Child) -> Self {
        Self {}
    }
    pub fn keep_children(&self) {}
    pub fn release(self) {}
}

#[test]
fn a_kept_child_outlives_the_group() {
    use std::io::Write;
    let tmp = tempfile::tempdir().unwrap();
    let late = "import time; time.sleep(4); open('late', 'w').close()";
    let script = format!(
        "import subprocess, sys, time\ninput()\nsubprocess.Popen([sys.executable, '-c', {late:?}])\nopen('ready', 'w').close()\ntime.sleep(300)"
    );
    let mut child = crate::command("python")
        .args(["-c", &script])
        .current_dir(tmp.path())
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let group = Group::of(&child);
    group.keep_children();
    child.stdin.take().unwrap().write_all(b"\n").unwrap();
    let end = Instant::now() + Duration::from_secs(60);
    let wait = |name: &str| {
        while !tmp.path().join(name).exists() {
            assert!(Instant::now() < end, "no {name}");
            thread::sleep(Duration::from_millis(50));
        }
    };
    wait("ready");
    drop(group);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the child still runs");
        thread::sleep(Duration::from_millis(50));
    }
    wait("late");
}

/// Run a command that waits for a network. It ends on the stop request and at the limit.
pub fn bounded(cmd: &mut Command, stop: &AtomicBool, limit: Duration) -> Result<Output> {
    // Files instead of pipes, since a helper can keep a pipe open after the command ends.
    let mut files = [tempfile::tempfile()?, tempfile::tempfile()?];
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(files[0].try_clone()?)
        .stderr(files[1].try_clone()?)
        .spawn()?;
    let group = Group::of(&child);
    let end = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let stopped = stop.load(Ordering::Relaxed);
        if stopped || Instant::now() > end {
            drop(group);
            let _ = child.kill();
            let _ = child.wait();
            bail!(if stopped { "Stopped" } else { "Timed out" });
        }
        thread::sleep(Duration::from_millis(50));
    };
    group.release();
    let [stdout, stderr] = files.each_mut().map(|f| {
        let mut data = vec![];
        f.rewind()
            .and_then(|_| f.read_to_end(&mut data))
            .map(|_| data)
    });
    Ok(Output {
        status,
        stdout: stdout?,
        stderr: stderr?,
    })
}
