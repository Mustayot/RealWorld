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
            if cfg!(windows) {
                "bundle_import::windows_reserved_lock_regressions::competing_writer"
            } else {
                "bundle_import::unix_reserved_lock_regressions::competing_writer"
            },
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
    let journals =
        registry_family::JournalPins::capture(fixture.source.path(), fixture.destination.path());
    let locks = ActivationAdmissionLocks::acquire(&fixture.source, &fixture.destination)
        .expect("reserve registry pair");
    let reserved =
        ReservedStageReads::new(&fixture.source, &fixture.destination, &locks, &journals)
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

    // Legitimate diagnostics may run on another local connection while this
    // reservation lives. Both must still be held after those readers close.
    let independent = crate::AuthorityRegistry::open_existing(
        fixture.source.root(),
        fixture.source.key().clone(),
    )
    .expect("concurrent observer");
    independent.read_control().expect("existing registry reads");
    assert_eq!(
        registry_family::fresh_sha256(source_path).unwrap(),
        source_digest
    );
    check_store_from_other_process(source_path, "held");
    check_store_from_other_process(destination_path, "held");
    drop(locks);
    check_store_from_other_process(source_path, "released");
    check_store_from_other_process(destination_path, "released");
}

#[cfg(unix)]
#[test]
fn reserved_digest_rejects_a_same_size_replacement() {
    let fixture = Fixture::new("replacement");
    let path = fixture.source.path();
    let original = fs::read(path).expect("original store bytes");
    let journals =
        registry_family::JournalPins::capture(fixture.source.path(), fixture.destination.path());
    let locks = ActivationAdmissionLocks::acquire(&fixture.source, &fixture.destination)
        .expect("reserve registry pair");
    let reserved =
        ReservedStageReads::new(&fixture.source, &fixture.destination, &locks, &journals)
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
    let journals =
        registry_family::JournalPins::capture(fixture.source.path(), fixture.destination.path());
    let locks = ActivationAdmissionLocks::acquire(&fixture.source, &fixture.destination)
        .expect("reserve registry pair");

    for (source, destination) in [
        (&fixture.destination, &fixture.source),
        (&other.source, &fixture.destination),
        (&fixture.source, &other.destination),
    ] {
        let error = ReservedStageReads::new(source, destination, &locks, &journals)
            .err()
            .expect("reject the mismatched registry pair");
        assert_eq!(error.code(), "TRANSFER_MISMATCH");
    }
}

#[test]
fn reserved_digest_rejects_unavailable_sidecars_without_releasing_the_lock() {
    let fixture = Fixture::new("sidecars");
    let path = fixture.source.path();
    let journals =
        registry_family::JournalPins::capture(fixture.source.path(), fixture.destination.path());
    let locks = ActivationAdmissionLocks::acquire(&fixture.source, &fixture.destination)
        .expect("reserve registry pair");
    let reserved =
        ReservedStageReads::new(&fixture.source, &fixture.destination, &locks, &journals)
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

fn unsynced_journal_bytes(path: &Path, journal: &Path) -> Vec<u8> {
    // Use bytes produced by an actual uncommitted SQLite writer. The A15 and
    // P03 real-process cases separately exercise recovery without reconstruction.
    let setup = Connection::open(path).expect("open stage registry");
    setup
        .execute_batch("BEGIN IMMEDIATE; PRAGMA user_version = 117")
        .expect("journal an uncommitted page");
    let cold = fs::read(journal).expect("read unsynced journal");
    assert_eq!(&cold[..12], &[0; 12]);
    setup.execute_batch("ROLLBACK").expect("discard the change");
    drop(setup);
    cold
}

#[test]
fn retained_cold_journal_hashes_the_bound_bytes_without_releasing_either_lock() {
    let fixture = Fixture::new("cold-journal");
    let path = fixture.destination.path();
    let journal = PathBuf::from(format!("{}-journal", path.display()));

    let cold = unsynced_journal_bytes(path, &journal);
    fs::write(&journal, &cold).expect("restore cold sidecar bytes");
    let expected = registry_family::fresh_sha256(path).expect("ordinary file family");
    let pins =
        registry_family::JournalPins::capture(fixture.source.path(), fixture.destination.path());
    let locks = ActivationAdmissionLocks::acquire(&fixture.source, &fixture.destination)
        .expect("reserve both stores");
    let reserved = ReservedStageReads::new(&fixture.source, &fixture.destination, &locks, &pins)
        .expect("bind reservations");
    let reads = StagedVerificationReads::Reserved(&reserved);

    assert_eq!(
        reads.family_sha256(Destination).expect("reserved digest"),
        expected
    );
    check_store_from_other_process(fixture.source.path(), "held");
    check_store_from_other_process(path, "held");

    // A different inode of identical length and content is not the pinned file.
    fs::rename(&journal, fixture.root.join("original-journal")).expect("move pinned journal");
    fs::write(&journal, cold).expect("replace with identical bytes");
    assert_eq!(
        reads.family_sha256(Destination).unwrap_err().code(),
        "MANAGED_PREPARE_INVALID"
    );
    check_store_from_other_process(fixture.source.path(), "held");
    check_store_from_other_process(path, "held");
}

#[test]
fn preexisting_unrecognized_cold_header_is_not_a_recovery_witness() {
    let fixture = Fixture::new("unknown-cold");
    let path = fixture.destination.path();
    let journal = PathBuf::from(format!("{}-journal", path.display()));
    fs::write(&journal, [0u8; 512]).expect("write unrecognized zero-filled sidecar");
    let pins =
        registry_family::JournalPins::capture(fixture.source.path(), fixture.destination.path());
    let locks = ActivationAdmissionLocks::acquire(&fixture.source, &fixture.destination)
        .expect("reserve both stores");
    let reserved = ReservedStageReads::new(&fixture.source, &fixture.destination, &locks, &pins)
        .expect("bind reservations");
    let reads = StagedVerificationReads::Reserved(&reserved);
    assert_eq!(
        reads.family_sha256(Destination).unwrap_err().code(),
        "MANAGED_PREPARE_INVALID"
    );
    check_store_from_other_process(path, "held");
}

#[test]
fn damaged_cold_journal_record_does_not_qualify_for_recovery() {
    let fixture = Fixture::new("damaged-record");
    let path = fixture.destination.path();
    let journal = PathBuf::from(format!("{}-journal", path.display()));
    let cold = unsynced_journal_bytes(path, &journal);
    let sector = u32::from_be_bytes(cold[20..24].try_into().unwrap()) as usize;
    let page = u32::from_be_bytes(cold[24..28].try_into().unwrap()) as usize;
    for damage in ["page number", "sampled page byte"] {
        let mut damaged = cold.clone();
        match damage {
            "page number" => damaged[sector..sector + 4].fill(0),
            _ => damaged[sector + 4 + page - 200] ^= 1,
        }
        fs::write(&journal, damaged).expect("store damaged synthetic record");
        let pins = registry_family::JournalPins::capture(fixture.source.path(), path);
        let locks = ActivationAdmissionLocks::acquire(&fixture.source, &fixture.destination)
            .expect("reserve stores");
        let reserved =
            ReservedStageReads::new(&fixture.source, &fixture.destination, &locks, &pins)
                .expect("bind reservations");
        assert_eq!(
            StagedVerificationReads::Reserved(&reserved)
                .family_sha256(Destination)
                .unwrap_err()
                .code(),
            "MANAGED_PREPARE_INVALID",
            "{damage}"
        );
        check_store_from_other_process(path, "held");
    }
}

#[cfg(unix)]
#[test]
fn native_non_utf8_path_hashes_exact_family_bytes_and_requires_main() {
    use sha2::{Digest, Sha256};
    use std::os::unix::ffi::OsStringExt;
    let fixture = Fixture::new("native-path");
    let path = fixture.root.join(std::ffi::OsString::from_vec(
        b"registry-\xff.sqlite".to_vec(),
    ));
    fs::copy(fixture.source.path(), &path).expect("copy a regular authority database");
    let db = fs::read(&path).expect("reference bytes");
    // Independent oracle for the existing suffix / zero / bytes / zero framing.
    let mut reference = Sha256::new();
    reference.update([0]);
    reference.update(db);
    reference.update([0]);
    for name in ["-wal", "-shm", "-journal"] {
        reference.update(name);
        reference.update([0, 0]);
    }
    assert_eq!(
        registry_family::fresh_sha256(&path).expect("native path"),
        format!("sha256:{:x}", base16ct::HexDisplay(&reference.finalize()))
    );
    assert_eq!(
        registry_family::fresh_sha256(&fixture.root.join("missing.sqlite"))
            .unwrap_err()
            .code(),
        "MANAGED_PREPARE_INVALID"
    );
}
