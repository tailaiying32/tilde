//! Starting an agent's process so that what it starts can be ended with it.
//!
//! On Windows, killing a process leaves the ones it started running: an
//! agent's background commands, dev servers and shells. So each process
//! started here goes into a job object of its own. Windows ends every process
//! in a job when the job is ended, or when its last handle closes, which also
//! covers the app crashing. One job per process: stopping a chat never touches
//! another chat's processes, nor the terminal's tabs, which the app starts.
//! A sign-in is not started here: it opens the browser, which has to stay.
//!
//! A stop ends the job at once (`Job::kill`). A process that ends by itself
//! leaves what it started running until the app quits (`Job::keep`).
//!
//! On Mac and Linux these are plain spawns: a stopped agent is asked to
//! terminate and ends its own background commands (see `RunningAgent::stop`).

pub use platform::{Job, spawn, spawn_async};

#[cfg(windows)]
mod platform {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::sync::Mutex;

    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
        QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    /// No console flash, and not running until it is in its job, so nothing
    /// it starts is missed.
    const FLAGS: u32 = CREATE_NO_WINDOW | CREATE_SUSPENDED;

    /// The job a started process is in. Dropping it ends every process still
    /// in it. Empty when Windows wouldn't make one: the process then runs on
    /// its own, as it would without this.
    pub struct Job(Option<OwnedHandle>);

    /// The jobs of processes that ended by themselves and left something
    /// running. Held here, they close when the app ends.
    static KEPT: Mutex<Vec<OwnedHandle>> = Mutex::new(Vec::new());

    impl Job {
        /// Ends every process in the job now.
        pub fn kill(&self) {
            if let Some(job) = &self.0 {
                // SAFETY: an open job handle.
                unsafe { TerminateJobObject(job.as_raw_handle(), 1) };
            }
        }

        /// For a process that ended by itself, not stopped: what it left
        /// running stays, as it does on Mac, but only until the app quits.
        /// Without this an idle chat's close would end, say, a dev server
        /// its agent started and the user still has open.
        pub fn keep(self) {
            let mut kept = KEPT.lock().unwrap();
            kept.retain(in_use);
            kept.extend(self.0.filter(in_use));
        }
    }

    /// Whether any process in the job still runs. Yes if it can't be asked.
    fn in_use(job: &OwnedHandle) -> bool {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let size = std::mem::size_of_val(&info) as u32;
        // SAFETY: an open job handle, and a struct of the size given.
        let asked = unsafe {
            QueryInformationJobObject(job.as_raw_handle(), JobObjectBasicAccountingInformation, (&raw mut info).cast(), size, std::ptr::null_mut())
        };
        asked == 0 || info.ActiveProcesses > 0
    }

    /// A new job that ends its processes when its last handle closes. They
    /// can't leave it: Git Bash, for one, takes what it starts out of a job
    /// that allows that.
    fn new_job() -> io::Result<OwnedHandle> {
        // SAFETY: no name and no security attributes; the handle is checked
        // and owned from here on.
        let job = unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(job)
        };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = std::mem::size_of_val(&limits) as u32;
        // SAFETY: an open job handle, and a struct of the size given.
        if unsafe { SetInformationJobObject(job.as_raw_handle(), JobObjectExtendedLimitInformation, (&raw const limits).cast(), size) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    /// Puts a process started with `FLAGS` into a job of its own and lets it
    /// run. An error means it could not be let run.
    fn start(process: RawHandle, pid: u32) -> io::Result<Job> {
        let job = new_job().and_then(|job| {
            // SAFETY: two open handles: the job's and the caller's process.
            match unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) } {
                0 => Err(io::Error::last_os_error()),
                _ => Ok(job),
            }
        });
        if let Err(e) = &job {
            crate::log_warn!("process", "a process got no job, so what it starts won't end with it: {e}");
        }
        if !resume(pid) {
            return Err(io::Error::other("it stayed suspended"));
        }
        Ok(Job(job.ok()))
    }

    /// Lets a process started suspended run: resumes its threads (it has
    /// one). Rust's `Child` doesn't hand out that thread, so it is looked up.
    fn resume(pid: u32) -> bool {
        let mut resumed = false;
        // SAFETY: the snapshot and thread handles are checked and closed; the
        // entry is sized as the calls require.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snap == INVALID_HANDLE_VALUE {
                return false;
            }
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            let mut ok = Thread32First(snap, &mut entry) != 0;
            while ok {
                if entry.th32OwnerProcessID == pid {
                    let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if !thread.is_null() {
                        resumed |= ResumeThread(thread) != u32::MAX;
                        CloseHandle(thread);
                    }
                }
                ok = Thread32Next(snap, &mut entry) != 0;
            }
            CloseHandle(snap);
        }
        resumed
    }

    /// Starts `cmd` in a job of its own, with no console window.
    pub fn spawn(cmd: &mut std::process::Command) -> io::Result<(std::process::Child, Job)> {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(FLAGS);
        let mut child = cmd.spawn()?;
        match start(child.as_raw_handle(), child.id()) {
            Ok(job) => Ok((child, job)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(e)
            }
        }
    }

    /// The same, for a process the async runtime waits on.
    pub fn spawn_async(cmd: &mut tokio::process::Command) -> io::Result<(tokio::process::Child, Job)> {
        cmd.creation_flags(FLAGS);
        let mut child = cmd.spawn()?;
        let started = match (child.raw_handle(), child.id()) {
            (Some(process), Some(pid)) => start(process, pid),
            _ => Err(io::Error::other("it ended at once")),
        };
        match started {
            Ok(job) => Ok((child, job)),
            Err(e) => {
                let _ = child.start_kill();
                Err(e)
            }
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use std::io;

    /// Nothing to hold here.
    pub struct Job;

    impl Job {
        pub fn keep(self) {}
    }

    pub fn spawn(cmd: &mut std::process::Command) -> io::Result<(std::process::Child, Job)> {
        Ok((cmd.spawn()?, Job))
    }

    pub fn spawn_async(cmd: &mut tokio::process::Command) -> io::Result<(tokio::process::Child, Job)> {
        Ok((cmd.spawn()?, Job))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::terminal::processes;

    /// A command line for `cmd /c` that starts a `ping` running for half a
    /// minute: `cmd` waits for it, or with `start /b` ends and leaves it.
    const WAITS: &str = "ping -n 30 127.0.0.1 >nul";
    const LEAVES: &str = "start /b ping -n 30 127.0.0.1 >nul";

    fn cmd(line: &str) -> std::process::Command {
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/c", line]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        cmd
    }

    fn pings_under(parent: u32) -> Vec<u32> {
        let is_ping = |exe: &str| exe.eq_ignore_ascii_case("ping.exe");
        processes().into_iter().filter(|p| p.parent == parent && is_ping(&p.exe)).map(|p| p.pid).collect()
    }

    /// The `ping` that process `parent` started, once it runs.
    fn ping_under(parent: u32) -> u32 {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(pid) = pings_under(parent).first() {
                return *pid;
            }
            assert!(Instant::now() < deadline, "the ping never started");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn running(pid: u32) -> bool {
        processes().iter().any(|p| p.pid == pid)
    }

    /// Whether the process is gone within a few seconds.
    fn ends(pid: u32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while running(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        !running(pid)
    }

    fn kill(pid: u32) {
        let _ = std::process::Command::new("taskkill").args(["/PID", &pid.to_string(), "/F"]).output();
    }

    // The short jobs (`Probe`, `SyncRpc`): the process is killed, then the job dropped.
    #[test]
    fn dropping_the_job_ends_what_a_killed_process_started() {
        let (mut child, job) = spawn(&mut cmd(WAITS)).unwrap();
        let ping = ping_under(child.id());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(running(ping), "killing the process alone leaves what it started");
        drop(job);
        assert!(ends(ping), "the ping outlived its job");
    }

    // A chat's stop: the job is killed, and the process ends with it.
    #[tokio::test]
    async fn killing_the_job_ends_the_process_and_what_it_started() {
        let mut cmd = tokio::process::Command::from(cmd(WAITS));
        cmd.kill_on_drop(true);
        let (mut child, job) = spawn_async(&mut cmd).unwrap();
        let ping = ping_under(child.id().unwrap());
        job.kill();
        let status = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
        assert!(status.is_ok(), "the process outlived its job");
        assert!(ends(ping), "the ping outlived its job");
    }

    // The app crashing or quitting closes every job handle, as a drop does.
    #[tokio::test]
    async fn dropping_a_running_process_and_its_job_ends_what_it_started() {
        let mut cmd = tokio::process::Command::from(cmd(WAITS));
        cmd.kill_on_drop(true);
        let (child, job) = spawn_async(&mut cmd).unwrap();
        let ping = ping_under(child.id().unwrap());
        drop((child, job));
        assert!(ends(ping), "the ping outlived its job");
    }

    #[test]
    fn what_a_process_left_running_when_it_ended_by_itself_is_kept() {
        let (mut child, job) = spawn(&mut cmd(LEAVES)).unwrap();
        assert!(child.wait().unwrap().success());
        let ping = ping_under(child.id());
        job.keep();
        std::thread::sleep(Duration::from_millis(500));
        let kept = running(ping);
        kill(ping);
        assert!(kept, "the ping was ended with a process that was not stopped");
    }

    #[test]
    fn stopping_one_process_leaves_another_alone() {
        let (mut one, job_one) = spawn(&mut cmd(WAITS)).unwrap();
        let (mut other, job_other) = spawn(&mut cmd(WAITS)).unwrap();
        let (ping_one, ping_other) = (ping_under(one.id()), ping_under(other.id()));
        job_one.kill();
        one.wait().unwrap();
        assert!(ends(ping_one));
        assert!(running(ping_other) && other.try_wait().unwrap().is_none(), "another process's job was touched");
        drop(job_other);
        other.wait().unwrap();
        assert!(ends(ping_other));
    }
}
