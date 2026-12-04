//! Process-tree ownership for the managed child guard.
//!
//! `std::process::Command` cannot express "start this child inside a tree that
//! I can still terminate afterwards". Two gaps matter here:
//!
//! - terminating the direct child leaves its descendants running, so a fixture
//!   that times out can keep a lock, a port or a journal holder alive for the
//!   rest of the test session;
//! - once the direct child has exited there is nothing left to kill, so a
//!   descendant started moments earlier escapes any later cleanup.
//!
//! The guard therefore owns a Windows Job Object with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. Membership must exist before the child
//! executes its first instruction, otherwise a fast child can create a
//! descendant that never joins the job. Stable Rust 1.99.1 offers no assignment
//! hook (`CommandExt::spawn_with_attributes` is nightly,
//! `ChildExt::main_thread_handle` arrives in 1.100), so the child is created
//! suspended and resumed after assignment:
//!
//! 1. `CreateJobObjectW` with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, so closing
//!    the last job handle terminates every remaining member;
//! 2. `Command::spawn` with `CREATE_SUSPENDED`, so the child runs no code yet;
//! 3. `AssignProcessToJobObject` for the suspended child;
//! 4. `ResumeThread` for the child's only thread, located by owner process id
//!    through a ToolHelp thread snapshot. A suspended process cannot create
//!    another thread, so the observed thread is the primary one; anything other
//!    than exactly one match is treated as an error instead of guessing.
//!
//! Every step is fallible, and no failure path may leak a process: a child that
//! cannot be assigned or resumed is terminated and reaped before the spawn
//! returns, and dropping the guard terminates and then *observes* the tree
//! within explicit budgets. Descendants inherit the job, so this also covers a
//! direct child that already exited.

// This shared module is compiled independently in each integration binary, and
// each target uses only the operations it needs.
#![allow(dead_code)]

#[cfg(windows)]
pub(crate) use platform::{ProcessTree, ProcessWaiter, await_reap, spawn_in_job};
#[cfg(not(windows))]
pub(crate) use platform::{ProcessTree, await_reap, spawn_in_job};

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::io;
    use std::mem::size_of;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};
    use std::thread;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
        QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_SUSPENDED, OpenProcess, OpenThread, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
        ResumeThread, THREAD_SUSPEND_RESUME, TerminateProcess, WaitForSingleObject,
    };

    /// Exit code of processes the guard terminates during cleanup. Cleanup is
    /// never reported as a successful child exit.
    const TREE_TERMINATION_EXIT_CODE: u32 = 1;

    /// Granularity of every bounded polling loop in this module and its caller.
    const POLL_INTERVAL: Duration = Duration::from_millis(10);

    /// The job that owns one managed child and its descendants.
    ///
    /// The job handle is stored as an address rather than a `HANDLE` so the
    /// guard stays `Send`: Windows handles are process-wide, and a test may move
    /// a managed child into a scoped worker thread.
    pub(crate) struct ProcessTree {
        job: usize,
    }

    impl ProcessTree {
        fn create() -> io::Result<Self> {
            // SAFETY: the two optional arguments are documented null pointers
            // (default security attributes, unnamed job), and the returned
            // handle is checked before use.
            let job: HANDLE = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if job.is_null() {
                return Err(win32_error("CreateJobObjectW"));
            }
            let tree = Self { job: job as usize };
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: `limits` is a fully initialized structure of exactly the
            // length passed, and the class selects that structure type.
            let applied = unsafe {
                SetInformationJobObject(
                    tree.handle(),
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast::<c_void>(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if applied == 0 {
                // `tree` is dropped here, which closes the handle.
                return Err(win32_error("SetInformationJobObject"));
            }
            Ok(tree)
        }

        fn handle(&self) -> HANDLE {
            self.job as HANDLE
        }

        fn assign(&self, process: HANDLE) -> io::Result<()> {
            // SAFETY: both handles are live; the process handle comes from a
            // child that has not been waited for and therefore is never null.
            if unsafe { AssignProcessToJobObject(self.handle(), process) } == 0 {
                return Err(win32_error("AssignProcessToJobObject"));
            }
            Ok(())
        }

        /// Terminate every process still in the tree. Terminating an empty job
        /// succeeds, so this is safe to call unconditionally.
        pub(crate) fn terminate(&self) -> io::Result<()> {
            // SAFETY: the job handle is live until `Drop`.
            if unsafe { TerminateJobObject(self.handle(), TREE_TERMINATION_EXIT_CODE) } == 0 {
                return Err(win32_error("TerminateJobObject"));
            }
            Ok(())
        }

        fn active_processes(&self) -> io::Result<u32> {
            let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            // SAFETY: `accounting` is a fully initialized structure of exactly
            // the length passed, and the class selects that structure type.
            let queried = unsafe {
                QueryInformationJobObject(
                    self.handle(),
                    JobObjectBasicAccountingInformation,
                    (&raw mut accounting).cast::<c_void>(),
                    size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    std::ptr::null_mut(),
                )
            };
            if queried == 0 {
                return Err(win32_error("QueryInformationJobObject"));
            }
            Ok(accounting.ActiveProcesses)
        }

        /// Wait, up to `budget`, for the tree to become empty. Returns the
        /// number of processes still running so the caller can report it.
        pub(crate) fn await_empty(&self, budget: Duration) -> io::Result<u32> {
            let deadline = Instant::now() + budget;
            loop {
                let active = self.active_processes()?;
                if active == 0 || Instant::now() >= deadline {
                    return Ok(active);
                }
                thread::sleep(POLL_INTERVAL);
            }
        }
    }

    impl Drop for ProcessTree {
        fn drop(&mut self) {
            // SAFETY: the handle is created once in `create`, owned here, and
            // closed exactly once. Kill-on-close terminates anything left.
            unsafe {
                CloseHandle(self.handle());
            }
        }
    }

    /// Start `command` as a suspended member of a new job, then resume it.
    ///
    /// The returned guard owns the tree; dropping it terminates every process
    /// that is still running in it.
    pub(crate) fn spawn_in_job(command: &mut Command) -> io::Result<(Child, ProcessTree)> {
        let tree = ProcessTree::create()?;
        command.creation_flags(CREATE_SUSPENDED);
        // The child runs no code yet, so it cannot create an escaping
        // descendant; if spawning fails the job is empty and simply closes.
        let mut child = command.spawn()?;
        if let Err(error) = start(&tree, &child) {
            return Err(reject(&tree, &mut child, error));
        }
        Ok((child, tree))
    }

    fn start(tree: &ProcessTree, child: &Child) -> io::Result<()> {
        // `Child` exposes its process handle through `AsRawHandle`; the stable
        // surface has no thread handle (`ChildExt::main_thread_handle` is only
        // stable from Rust 1.100), which is why the primary thread is located by
        // process id below.
        let process = child.as_raw_handle();
        if process.is_null() {
            return Err(io::Error::other(
                "suspended child did not expose a process handle",
            ));
        }
        tree.assign(process as HANDLE)?;
        resume_primary_thread(child.id())?;
        Ok(())
    }

    /// Cleanup path for a child that never reached a running state: terminate
    /// and reap it before reporting the original failure, so the caller never
    /// observes a partially started process.
    fn reject(tree: &ProcessTree, child: &mut Child, error: io::Error) -> io::Error {
        let _ = tree.terminate();
        let _ = child.kill();
        match await_reap(child, Duration::from_secs(5)) {
            Ok(()) => error,
            Err(cleanup) => io::Error::new(
                error.kind(),
                format!("{error}; terminating the unstarted child also failed: {cleanup}"),
            ),
        }
    }

    /// Bounded wait for the direct child to be reaped after termination.
    pub(crate) fn await_reap(child: &mut Child, budget: Duration) -> io::Result<()> {
        let deadline = Instant::now() + budget;
        loop {
            if child.try_wait()?.is_some() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("child {} was still running after {budget:?}", child.id()),
                ));
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    /// Resume the only thread a freshly created suspended process can have.
    fn resume_primary_thread(process_id: u32) -> io::Result<()> {
        let thread_id = primary_thread_id(process_id)?;
        // SAFETY: the thread id comes from a live snapshot entry, and the
        // returned handle is checked before use.
        let thread: HANDLE = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, thread_id) };
        if thread.is_null() {
            return Err(win32_error("OpenThread"));
        }
        // SAFETY: the handle is live and closed below exactly once.
        let previous_count = unsafe { ResumeThread(thread) };
        let resumed = if previous_count == u32::MAX {
            Err(win32_error("ResumeThread"))
        } else {
            Ok(())
        };
        // SAFETY: `thread` is owned by this function.
        unsafe {
            CloseHandle(thread);
        }
        resumed?;
        if previous_count != 1 {
            // CREATE_SUSPENDED creates the primary thread with a suspend count
            // of exactly one. Anything else means we resumed a different thread
            // and the child may be running unsupervised: fail closed.
            return Err(io::Error::other(format!(
                "child {process_id} primary thread {thread_id} had suspend count {previous_count}"
            )));
        }
        Ok(())
    }

    /// Find the single thread of a suspended process.
    fn primary_thread_id(process_id: u32) -> io::Result<u32> {
        // SAFETY: the snapshot flags request the thread list only, and the
        // returned handle is checked and closed exactly once.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(win32_error("CreateToolhelp32Snapshot"));
        }
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..THREADENTRY32::default()
        };
        let mut matches = Vec::new();
        // SAFETY: `entry.dwSize` is initialized as required by the API, and
        // `snapshot` is a live snapshot handle.
        let mut more = unsafe { Thread32First(snapshot, &raw mut entry) } != 0;
        while more {
            if entry.th32OwnerProcessID == process_id {
                matches.push(entry.th32ThreadID);
            }
            // SAFETY: as above; the API re-uses the same initialized structure.
            more = unsafe { Thread32Next(snapshot, &raw mut entry) } != 0;
        }
        // SAFETY: `snapshot` is owned by this function.
        unsafe {
            CloseHandle(snapshot);
        }
        match matches.as_slice() {
            [thread_id] => Ok(*thread_id),
            [] => Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("suspended child {process_id} has no thread in the system snapshot"),
            )),
            many => Err(io::Error::other(format!(
                "suspended child {process_id} unexpectedly reported {} threads",
                many.len()
            ))),
        }
    }

    /// Handle to a process the guard did not spawn, held so that termination of
    /// that exact process object can be observed later. Holding the handle keeps
    /// the process object alive, so a reused process id cannot make the
    /// observation pass.
    pub(crate) struct ProcessWaiter {
        process: usize,
    }

    impl ProcessWaiter {
        pub(crate) fn open(process_id: u32) -> io::Result<Self> {
            // SAFETY: identifiers only; the returned handle is checked and
            // owned by the wrapper.
            let process =
                unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, process_id) };
            if process.is_null() {
                return Err(win32_error("OpenProcess"));
            }
            Ok(Self {
                process: process as usize,
            })
        }

        fn handle(&self) -> HANDLE {
            self.process as HANDLE
        }

        /// `Ok(true)` when the process has exited within `budget`.
        pub(crate) fn exited_within(&self, budget: Duration) -> io::Result<bool> {
            // SAFETY: the handle is live until `Drop`.
            let waited = unsafe { WaitForSingleObject(self.handle(), milliseconds(budget)) };
            match waited {
                WAIT_OBJECT_0 => Ok(true),
                WAIT_TIMEOUT => Ok(false),
                _ => Err(win32_error("WaitForSingleObject")),
            }
        }

        /// Backstop for a failed assertion, so a regression does not leak the
        /// process it was supposed to observe.
        pub(crate) fn terminate(&self) {
            // SAFETY: the handle is live until `Drop` and carries
            // PROCESS_TERMINATE; failures are irrelevant on this cleanup path.
            unsafe {
                TerminateProcess(self.handle(), TREE_TERMINATION_EXIT_CODE);
            }
        }
    }

    impl Drop for ProcessWaiter {
        fn drop(&mut self) {
            // SAFETY: owned handle, closed exactly once.
            unsafe {
                CloseHandle(self.handle());
            }
        }
    }

    fn milliseconds(budget: Duration) -> u32 {
        // Keep one millisecond below INFINITE so a large budget never blocks
        // forever.
        u32::try_from(budget.as_millis())
            .unwrap_or(u32::MAX - 1)
            .min(u32::MAX - 1)
    }

    /// Last-error diagnostic for a failed Win32 call. Must be called before any
    /// other fallible call, because it reads the thread's last error.
    fn win32_error(operation: &str) -> io::Error {
        // SAFETY: no preconditions; reads the calling thread's last error.
        let code = unsafe { GetLastError() };
        let error = io::Error::from_raw_os_error(code as i32);
        io::Error::new(
            error.kind(),
            format!("{operation} failed: {error} (win32 {code})"),
        )
    }
}

#[cfg(not(windows))]
mod platform {
    //! Placeholder for non-Windows hosts: `std` child handling is used as-is and
    //! there is no tree to terminate. The Windows regressions in
    //! `tests/bounded_child.rs` are gated on the platform.

    use std::io;
    use std::process::{Child, Command};
    use std::thread;
    use std::time::{Duration, Instant};

    pub(crate) struct ProcessTree;

    impl ProcessTree {
        pub(crate) fn terminate(&self) -> io::Result<()> {
            Ok(())
        }

        pub(crate) fn await_empty(&self, _budget: Duration) -> io::Result<u32> {
            Ok(0)
        }
    }

    pub(crate) fn spawn_in_job(command: &mut Command) -> io::Result<(Child, ProcessTree)> {
        Ok((command.spawn()?, ProcessTree))
    }

    pub(crate) fn await_reap(child: &mut Child, budget: Duration) -> io::Result<()> {
        let deadline = Instant::now() + budget;
        loop {
            if child.try_wait()?.is_some() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("child {} was still running after {budget:?}", child.id()),
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}
