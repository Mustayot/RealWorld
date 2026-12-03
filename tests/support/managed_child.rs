//! Shared guard for direct, self-harness child fixtures.
//! The owning nextest test process supplies Windows process-tree isolation.

use std::fs::{self, File};
use std::io;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static NEXT_CAPTURE: AtomicU64 = AtomicU64::new(0);

pub(super) struct ManagedChild {
    child: Child,
    capture: PathBuf,
    deadline: Instant,
    reaped: bool,
}

impl ManagedChild {
    pub(super) fn spawn(command: &mut Command) -> io::Result<Self> {
        Self::spawn_with_budget(command, Duration::from_secs(120))
    }

    pub(super) fn spawn_with_budget(command: &mut Command, budget: Duration) -> io::Result<Self> {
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
        let result = (|| {
            if let Some(input) = input {
                let path = capture.join("stdin");
                fs::write(&path, input)?;
                command.stdin(Stdio::from(File::open(path)?));
            }
            let stdout = File::create(capture.join("stdout"))?;
            let stderr = File::create(capture.join("stderr"))?;
            command
                .stdout(Stdio::from(stdout))
                .stderr(Stdio::from(stderr))
                .spawn()
        })();
        match result {
            Ok(child) => Ok(Self {
                child,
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

    pub(super) fn id(&self) -> u32 {
        self.child.id()
    }

    pub(super) fn kill(&mut self) -> io::Result<()> {
        self.child.kill()
    }

    pub(super) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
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

    pub(super) fn wait(&mut self) -> io::Result<ExitStatus> {
        drop(self.child.stdin.take());
        loop {
            if let Some(status) = self.try_wait()? {
                return Ok(status);
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub(super) fn captured_output(&self) -> io::Result<(Vec<u8>, Vec<u8>)> {
        Ok((
            fs::read(self.capture.join("stdout"))?,
            fs::read(self.capture.join("stderr"))?,
        ))
    }

    // This shared module is compiled independently in each integration binary.
    #[allow(dead_code)]
    pub(super) fn wait_with_output(mut self) -> io::Result<Output> {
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
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                match self.child.try_wait() {
                    Ok(Some(_)) => {
                        self.reaped = true;
                        break;
                    }
                    Ok(None) => thread::sleep(Duration::from_millis(10)),
                    Err(_) => break,
                }
            }
            if !self.reaped {
                eprintln!("failed to reap child {}", self.id());
                if !thread::panicking() {
                    panic!("child cleanup failed");
                }
            }
        }
        let _ = fs::remove_dir_all(&self.capture);
    }
}

// Each integration target uses only the operations it needs.
#[allow(dead_code)]
pub(super) trait BoundedCommand {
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
