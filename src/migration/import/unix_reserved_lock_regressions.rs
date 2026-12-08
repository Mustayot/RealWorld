use super::*;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[path = "../../../tests/support/managed_child.rs"]
mod managed_child;

const OBSERVER_STORE: &str = "REALWORLD_RESERVED_FAMILY_OBSERVER_STORE";
const OBSERVER_EXPECTED_LOCK: &str = "REALWORLD_RESERVED_FAMILY_OBSERVER_LOCK";

struct Fixture {
    root: PathBuf,
    source: crate::AuthorityRegistry,
    destination: crate::AuthorityRegistry,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let root = std::env::temp_dir().join(format!(
            "realworld-reserved-family-{label}-{}-{}",
            std::process::id(),
            timestamp.as_nanos()
        ));
        fs::create_dir(&root).expect("fixture directory");
        let key = |device| crate::AuthorityKey::new(device, "world-family", "branch-main").unwrap();
        let source = crate::AuthorityRegistry::initialize_new_world(
            &root,
            key("device-source"),
            crate::AuthorityBootstrap::default(),
        )
        .expect("source registry");
        let destination = crate::AuthorityRegistry::initialize_destination(
            &root,
            key("device-destination"),
            crate::DestinationBootstrap {
                writer_generation: 1,
            },
        )
        .expect("destination registry");
        Self {
            root,
            source,
            destination,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

fn check_store_from_other_process(path: &Path, expected_lock: &str) {
    let mut command = Command::new(std::env::current_exe().expect("test executable"));
    command
        .args([
            "--exact",
            "bundle_import::unix_reserved_lock_regressions::competing_writer",
            "--nocapture",
        ])
        .env(OBSERVER_STORE, path)
        .env(OBSERVER_EXPECTED_LOCK, expected_lock);
    let output =
        managed_child::ManagedChild::spawn_with_budget(&mut command, Duration::from_secs(30))
            .expect("spawn lock observer")
            .wait_with_output()
            .expect("wait for lock observer");
    assert!(
        output.status.success()
            && String::from_utf8_lossy(&output.stdout).contains("observed expected lock"),
        "observer failed for {expected_lock}: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

#[test]
fn competing_writer() {
    let Some(store) = std::env::var_os(OBSERVER_STORE) else {
        return;
    };
    let connection = Connection::open_with_flags(store, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .expect("observer store");
    connection
        .busy_timeout(Duration::ZERO)
        .expect("observer busy timeout");
    let result = connection.execute_batch("BEGIN IMMEDIATE");
    match std::env::var(OBSERVER_EXPECTED_LOCK).unwrap().as_str() {
        "held" => assert!(
            matches!(&result, Err(rusqlite::Error::SqliteFailure(error, _))
                if error.code == rusqlite::ErrorCode::DatabaseBusy),
            "second process got {result:?}"
        ),
        "released" => {
            result.expect("second process reserved unlocked store");
            connection
                .execute_batch("ROLLBACK")
                .expect("observer rollback");
        }
        _ => panic!("unknown lock expectation"),
    }
    println!("observed expected lock");
}

#[test]
fn reserved_digest_matches_path_digest_and_preserves_the_os_lock() {
    let fixture = Fixture::new("digest");
    let source_path = fixture.source.path();
    let destination_path = fixture.destination.path();
    let source_digest = registry_family::fresh_sha256(source_path).expect("original source digest");
    let destination_digest =
        registry_family::fresh_sha256(destination_path).expect("original destination digest");
    let locks = ActivationAdmissionLocks::acquire(&fixture.source, &fixture.destination)
        .expect("reserve registry pair");
    let reserved = ReservedStageReads::new(&fixture.source, &fixture.destination, &locks)
        .expect("bind reserved verification");
    let reads = StagedVerificationReads::Reserved(&reserved);
    check_store_from_other_process(source_path, "held");

    assert_eq!(
        reads.family_sha256(Source).expect("reserved source digest"),
        source_digest
    );
    assert_eq!(
        reads
            .family_sha256(Destination)
            .expect("reserved destination digest"),
        destination_digest
    );
    check_store_from_other_process(source_path, "held");
    check_store_from_other_process(destination_path, "held");

    // The deliberately reopened descriptor is the negative control for the observer.
    assert_eq!(
        registry_family::fresh_sha256(source_path).unwrap(),
        source_digest
    );
    check_store_from_other_process(source_path, "released");
}

#[test]
fn reserved_digest_rejects_a_same_size_replacement() {
    let fixture = Fixture::new("replacement");
    let path = fixture.source.path();
    let original = fs::read(path).expect("original store bytes");
    let locks = ActivationAdmissionLocks::acquire(&fixture.source, &fixture.destination)
        .expect("reserve registry pair");
    let reserved = ReservedStageReads::new(&fixture.source, &fixture.destination, &locks)
        .expect("bind reserved verification");
    let reads = StagedVerificationReads::Reserved(&reserved);
    assert!(reads.family_sha256(Source).is_ok());

    let moved = fixture.root.join("moved.sqlite");
    fs::rename(path, &moved).expect("rename open store");
    fs::write(path, original).expect("same-size replacement");
    assert_eq!(
        fs::metadata(path).unwrap().len(),
        fs::metadata(moved).unwrap().len()
    );
    let error = reads
        .family_sha256(Source)
        .expect_err("the same bytes at a new inode must fail");
    assert_eq!(error.code(), "MANAGED_PREPARE_INVALID");
}

#[test]
fn reserved_reads_reject_reversed_and_other_root_pairs() {
    let fixture = Fixture::new("pair");
    let other = Fixture::new("other-root");
    assert_eq!(fixture.source.key(), other.source.key());
    assert_eq!(fixture.destination.key(), other.destination.key());
    let locks = ActivationAdmissionLocks::acquire(&fixture.source, &fixture.destination)
        .expect("reserve registry pair");

    for (source, destination) in [
        (&fixture.destination, &fixture.source),
        (&other.source, &fixture.destination),
        (&fixture.source, &other.destination),
    ] {
        let error = ReservedStageReads::new(source, destination, &locks)
            .err()
            .expect("reject the mismatched registry pair");
        assert_eq!(error.code(), "TRANSFER_MISMATCH");
    }
}

#[test]
fn reserved_digest_rejects_unavailable_sidecars_without_releasing_the_lock() {
    let fixture = Fixture::new("sidecars");
    let path = fixture.source.path();
    let locks = ActivationAdmissionLocks::acquire(&fixture.source, &fixture.destination)
        .expect("reserve registry pair");
    let reserved = ReservedStageReads::new(&fixture.source, &fixture.destination, &locks)
        .expect("bind reserved verification");
    let reads = StagedVerificationReads::Reserved(&reserved);

    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = PathBuf::from(format!("{}{suffix}", path.display()));
        fs::write(&sidecar, b"not held by SQLite").expect("create unexpected sidecar");
        let error = reads
            .family_sha256(Source)
            .expect_err("reject unexpected sidecar");
        assert_eq!(error.code(), "MANAGED_PREPARE_INVALID");
        fs::remove_file(sidecar).expect("remove unexpected sidecar");
        check_store_from_other_process(path, "held");
    }
}
