#[path = "support/managed_child.rs"]
mod managed_child;

use managed_child::{BoundedCommand, ManagedChild};
use std::io;
use std::process::Command;
use std::time::Duration;

#[test]
fn child_guard_harness() {
    match std::env::var("RW_CHILD_GUARD_TEST").as_deref() {
        Ok("stall") => std::thread::sleep(Duration::from_secs(60)),
        Ok("output") => {
            println!("guard-stdout");
            eprintln!("guard-stderr");
        }
        #[cfg(windows)]
        Ok("descendants-stall") => descendants::child_spawn_descendant(),
        #[cfg(windows)]
        Ok("descendants-exit") => descendants::child_spawn_descendant_and_exit(),
        _ => {}
    }
}

fn child_command(mode: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().expect("test executable"));
    command
        .args(["--exact", "child_guard_harness", "--nocapture"])
        .env("RW_CHILD_GUARD_TEST", mode);
    command
}

#[test]
fn child_guard_timeout_is_not_an_exit_status() {
    let child =
        ManagedChild::spawn_with_budget(&mut child_command("stall"), Duration::from_secs(1))
            .expect("spawn");
    let error = child.wait_with_output().expect_err("timeout must fail");
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
}

#[test]
fn child_guard_preserves_output_and_exit_status() {
    let output = ManagedChild::spawn(&mut child_command("output"))
        .expect("spawn")
        .wait_with_output()
        .expect("output");
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("guard-stdout"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("guard-stderr"));
}

#[test]
fn file_backed_input_and_output_preserve_exact_bytes() {
    let output = Command::new(std::env::current_exe().expect("test executable"))
        .args(["--exact", "bounded_input_child", "--nocapture"])
        .env("REALWORLD_BOUNDED_INPUT_CHILD", "1")
        .output_with_input(b"bounded input\n")
        .expect("child output");
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("received bounded input"));
}

#[test]
fn bounded_input_child() {
    use std::io::Read;
    if std::env::var_os("REALWORLD_BOUNDED_INPUT_CHILD").is_none() {
        return;
    }
    let mut bytes = Vec::new();
    std::io::stdin()
        .read_to_end(&mut bytes)
        .expect("child stdin");
    assert_eq!(bytes, b"bounded input\n");
    println!("received bounded input");
}

/// Observable process-tree cleanup regressions.
///
/// Both cases start a long-running grandchild from the direct child, open a
/// process handle to that grandchild *before* cleanup runs, and then assert that
/// the handle is signalled once cleanup has finished. Holding the handle keeps
/// the observed process object alive, so a reused process id cannot make the
/// assertions pass.
#[cfg(windows)]
mod descendants {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use super::managed_child::ProcessWaiter;
    use super::{ManagedChild, child_command};

    /// Environment variable holding the path the direct child publishes its
    /// grandchild's process id to.
    const DESCENDANT_PID_ENV: &str = "RW_CHILD_GUARD_DESCENDANT_PID";

    /// Budget of the direct child that is expected to time out.
    const TIMEOUT_BUDGET: Duration = Duration::from_secs(10);

    /// Budget for the grandchild to publish its process id.
    const REPORT_BUDGET: Duration = Duration::from_secs(20);

    /// Budget for termination to become observable on the opened handle.
    const OBSERVATION_BUDGET: Duration = Duration::from_secs(5);

    #[test]
    fn child_guard_terminates_running_descendant_after_timeout() {
        let capture = DescendantCapture::new("timeout");
        let pid_file = capture.pid_file();
        let child = ManagedChild::spawn_with_budget(
            &mut tree_command("descendants-stall", &pid_file),
            TIMEOUT_BUDGET,
        )
        .expect("spawn direct child");
        // The handle must exist before cleanup terminates the grandchild.
        let waiter = waiter_for(&pid_file);
        let error = child.wait_with_output().expect_err("timeout must fail");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_terminated(waiter, "timeout cleanup left the grandchild running");
    }

    #[test]
    fn descendant_does_not_escape_after_direct_child_exits() {
        let capture = DescendantCapture::new("exited");
        let pid_file = capture.pid_file();
        let child = ManagedChild::spawn(&mut tree_command("descendants-exit", &pid_file))
            .expect("spawn direct child");
        let waiter = waiter_for(&pid_file);
        let output = child.wait_with_output().expect("direct child output");
        assert!(
            output.status.success(),
            "direct child must exit successfully: {:?}",
            output.status
        );
        assert_terminated(waiter, "grandchild escaped after the direct child exited");
    }

    /// Child side: start a grandchild, publish its process id, then stall so the
    /// owning test reaches its deadline.
    pub(super) fn child_spawn_descendant() {
        spawn_descendant();
        thread::sleep(Duration::from_secs(60));
    }

    /// Child side: start a grandchild, publish its process id and exit at once,
    /// so the grandchild outlives the direct child.
    pub(super) fn child_spawn_descendant_and_exit() {
        spawn_descendant();
    }

    fn spawn_descendant() {
        // `std::process::Child` neither waits nor kills on drop, so letting the
        // handle go out of scope leaves the grandchild running: the owning test
        // holds a separate handle to it and the guard's cleanup terminates it.
        #[allow(clippy::zombie_processes)]
        let descendant = Command::new(std::env::current_exe().expect("test executable"))
            .args(["--exact", "child_guard_harness", "--nocapture"])
            .env("RW_CHILD_GUARD_TEST", "stall")
            .spawn()
            .expect("spawn grandchild");
        let path = PathBuf::from(
            std::env::var_os(DESCENDANT_PID_ENV).expect("grandchild process id path"),
        );
        // Publish through a rename so a reader never parses a partial number.
        let staged = path.with_extension("staged");
        std::fs::write(&staged, format!("{}\n", descendant.id())).expect("stage grandchild pid");
        std::fs::rename(&staged, &path).expect("publish grandchild pid");
    }

    fn tree_command(mode: &str, pid_file: &Path) -> Command {
        let mut command = child_command(mode);
        command.env(DESCENDANT_PID_ENV, pid_file);
        command
    }

    /// Open a handle to the published grandchild while it is certainly running.
    fn waiter_for(pid_file: &Path) -> ProcessWaiter {
        let deadline = Instant::now() + REPORT_BUDGET;
        while Instant::now() < deadline {
            let published = std::fs::read_to_string(pid_file).ok().and_then(|text| {
                text.strip_suffix('\n')
                    .and_then(|pid| pid.parse::<u32>().ok())
            });
            if let Some(pid) = published {
                return ProcessWaiter::open(pid).expect("open grandchild handle");
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("grandchild process id was not published within {REPORT_BUDGET:?}");
    }

    fn assert_terminated(waiter: ProcessWaiter, message: &str) {
        let exited = waiter
            .exited_within(OBSERVATION_BUDGET)
            .expect("observe grandchild");
        if !exited {
            // Do not leak the process this assertion exists to observe.
            waiter.terminate();
            panic!("{message}");
        }
    }

    /// Temporary directory that carries the published grandchild process id and
    /// removes itself, including on assertion failure.
    struct DescendantCapture {
        root: PathBuf,
    }

    impl DescendantCapture {
        fn new(label: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos();
            let root = std::env::temp_dir().join(format!(
                "realworld-descendant-{label}-{}-{stamp}",
                std::process::id()
            ));
            std::fs::create_dir_all(&root).expect("descendant capture root");
            Self { root }
        }

        fn pid_file(&self) -> PathBuf {
            self.root.join("descendant.pid")
        }
    }

    impl Drop for DescendantCapture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}
