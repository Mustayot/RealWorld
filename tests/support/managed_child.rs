//! Shared guard for direct, self-harness child fixtures.
//!
//! The guard owns the child's process tree through a Windows Job Object, so a
//! timeout, an assertion failure or an exited direct child cannot leave
//! descendants running. See `managed_job.rs` for the assignment protocol and
//! its failure paths.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[path = "managed_job.rs"]
mod managed_job;

// Only the descendant regressions of `tests/bounded_child.rs` observe processes
// the guard did not spawn itself.
#[cfg(windows)]
#[allow(unused_imports)]
pub(crate) use managed_job::ProcessWaiter;

use managed_job::ProcessTree;

static NEXT_CAPTURE: AtomicU64 = AtomicU64::new(0);

/// How long cleanup may take to reap the direct child after terminating it.
const REAP_BUDGET: Duration = Duration::from_secs(5);

/// How long cleanup may take to observe the rest of the tree as gone.
const TREE_BUDGET: Duration = Duration::from_secs(5);

pub(crate) struct ManagedChild {
    child: Child,
    tree: ProcessTree,
    capture: PathBuf,
    deadline: Instant,
    reaped: bool,
}

impl ManagedChild {
    pub(crate) fn spawn(command: &mut Command) -> io::Result<Self> {
        Self::spawn_with_budget(command, Duration::from_secs(120))
    }

    pub(crate) fn spawn_with_budget(command: &mut Command, budget: Duration) -> io::Result<Self> {
        Self::spawn_inner(command, budget, None)
    }

    fn spawn_inner(
        command: &mut Command,
        budget: Duration,
        input: Option<&[u8]>,
    ) -> io::Result<Self> {
        let id = NEXT_CAPTURE.fetch_add(1, Ordering::Relaxed);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let capture = std::env::temp_dir().join(format!(
            "realworld-child-{}-{stamp}-{id}",
            std::process::id()
        ));
        fs::create_dir(&capture)?;
        match spawn_captured(command, &capture, input) {
            Ok((child, tree)) => Ok(Self {
                child,
                tree,
                capture,
                deadline: Instant::now() + budget,
                reaped: false,
            }),
            Err(error) => {
                let _ = fs::remove_dir_all(capture);
                Err(error)
            }
        }
    }

    #[allow(dead_code)] // Only interactive integration cases need a live input pipe.
    pub(crate) fn take_stdin(&mut self) -> Option<std::process::ChildStdin> {
        self.child.stdin.take()
    }

    pub(crate) fn id(&self) -> u32 {
        self.child.id()
    }

    pub(crate) fn kill(&mut self) -> io::Result<()> {
        self.child.kill()
    }

    pub(crate) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if let Some(status) = self.child.try_wait()? {
            self.reaped = true;
            return Ok(Some(status));
        }
        if Instant::now() >= self.deadline {
            let (stdout, stderr) = self.captured_output().unwrap_or_default();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "child {} deadline exceeded; stdout={:?}; stderr={:?}",
                    self.id(),
                    String::from_utf8_lossy(&stdout),
                    String::from_utf8_lossy(&stderr),
                ),
            ));
        }
        Ok(None)
    }

    pub(crate) fn wait(&mut self) -> io::Result<ExitStatus> {
        drop(self.child.stdin.take());
        loop {
            if let Some(status) = self.try_wait()? {
                return Ok(status);
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub(crate) fn captured_output(&self) -> io::Result<(Vec<u8>, Vec<u8>)> {
        Ok((
            fs::read(self.capture.join("stdout"))?,
            fs::read(self.capture.join("stderr"))?,
        ))
    }

    // This shared module is compiled independently in each integration binary.
    #[allow(dead_code)]
    pub(crate) fn wait_with_output(mut self) -> io::Result<Output> {
        let status = self.wait()?;
        let (stdout, stderr) = self.captured_output()?;
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        if !self.reaped {
            // These fixtures launch direct child harnesses. Do not turn a
            // timeout into a successful exit status, even if kill succeeds.
            let _ = self.kill();
            self.reaped = managed_job::await_reap(&mut self.child, REAP_BUDGET).is_ok();
            if !self.reaped {
                eprintln!("failed to reap child {}", self.id());
            }
        }
        // Descendants inherit the job, so this also covers a direct child that
        // already exited. The handle still closes below as a kill-on-close
        // backstop if this path could not terminate or observe the tree.
        let mut cleaned = true;
        if let Err(error) = self.tree.terminate() {
            eprintln!(
                "failed to terminate process tree of child {}: {error}",
                self.id()
            );
            cleaned = false;
        }
        match self.tree.await_empty(TREE_BUDGET) {
            Ok(0) => {}
            Ok(active) => {
                eprintln!(
                    "process tree of child {} still has {active} process(es) after {TREE_BUDGET:?}",
                    self.id()
                );
                cleaned = false;
            }
            Err(error) => {
                eprintln!(
                    "failed to observe process tree of child {}: {error}",
                    self.id()
                );
                cleaned = false;
            }
        }
        let _ = fs::remove_dir_all(&self.capture);
        if (!self.reaped || !cleaned) && !thread::panicking() {
            panic!("child cleanup failed");
        }
    }
}

fn spawn_captured(
    command: &mut Command,
    capture: &Path,
    input: Option<&[u8]>,
) -> io::Result<(Child, ProcessTree)> {
    if let Some(input) = input {
        let path = capture.join("stdin");
        fs::write(&path, input)?;
        command.stdin(Stdio::from(File::open(path)?));
    }
    let stdout = File::create(capture.join("stdout"))?;
    let stderr = File::create(capture.join("stderr"))?;
    command
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    managed_job::spawn_in_job(command)
}

// Each integration target uses only the operations it needs.
#[allow(dead_code)]
pub(crate) trait BoundedCommand {
    fn spawn_bounded(&mut self) -> io::Result<ManagedChild>;
    fn output_bounded(&mut self) -> io::Result<Output>;
    fn output_with_input(&mut self, input: &[u8]) -> io::Result<Output>;
}

impl BoundedCommand for Command {
    fn spawn_bounded(&mut self) -> io::Result<ManagedChild> {
        ManagedChild::spawn(self)
    }

    fn output_bounded(&mut self) -> io::Result<Output> {
        self.stdin(Stdio::null())
            .spawn_bounded()?
            .wait_with_output()
    }

    fn output_with_input(&mut self, input: &[u8]) -> io::Result<Output> {
        ManagedChild::spawn_inner(self, Duration::from_secs(120), Some(input))?.wait_with_output()
    }
}
