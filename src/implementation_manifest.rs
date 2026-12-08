//! Candidate implementation fingerprint used by the local test-permit gate.

use sha2::{Digest, Sha256};

const INPUTS: &[(&str, &[u8])] = &[
    (
        "Cargo.toml",
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")),
    ),
    (
        "src/lib.rs",
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs")),
    ),
    (
        "src/implementation_manifest.rs",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/implementation_manifest.rs"
        )),
    ),
    (
        "src/research_domain.rs",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/research_domain.rs"
        )),
    ),
    (
        "src/research_host.rs",
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/research_host.rs")),
    ),
    (
        "src/research_store.rs",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/research_store.rs"
        )),
    ),
    (
        "src/research_context.rs",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/research_context.rs"
        )),
    ),
    (
        "src/research_scheduler.rs",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/research_scheduler.rs"
        )),
    ),
    (
        "src/open_runtime.rs",
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/open_runtime.rs")),
    ),
    (
        "src/open_storage.rs",
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/open_storage.rs")),
    ),
    (
        "src/open_reducer.rs",
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/open_reducer.rs")),
    ),
    (
        "src/open_wire.rs",
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/open_wire.rs")),
    ),
    (
        "src/provider_http.rs",
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/provider_http.rs")),
    ),
    (
        "src/study_runner.rs",
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/study_runner.rs")),
    ),
    (
        "src/study_runner/plan.rs",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/study_runner/plan.rs"
        )),
    ),
    (
        "src/study_materials.rs",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/study_materials.rs"
        )),
    ),
    (
        "src/study_analysis.rs",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/study_analysis.rs"
        )),
    ),
    (
        "src/evidence_verifier.rs",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/evidence_verifier.rs"
        )),
    ),
    (
        "src/bin/research_experiment_cli.rs",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/bin/research_experiment_cli.rs"
        )),
    ),
];

pub fn digest() -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"realworld-wp4ab-implementation-manifest/2");
    for (path, bytes) in INPUTS {
        hasher.update(path.as_bytes());
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    }
    format!("sha256:{:x}", base16ct::HexDisplay(&hasher.finalize()))
}

include!(concat!(env!("OUT_DIR"), "/source_lineage.rs"));

/// Digest of the compiled source tree.
///
/// The value is produced by `build.rs` from the exact bytes that were
/// compiled, so it always tracks the source that is running.  The former
/// implementation hashed a `SOURCE_LINEAGE.md` file next to `Cargo.toml`;
/// that document was never part of the released package, so every caller
/// failed closed with `STORAGE_ERROR`.  The fingerprint now lives in the
/// build artifact itself instead of in a document that can be missing.
pub fn source_lineage_digest() -> String {
    SOURCE_LINEAGE_SHA256.to_string()
}

/// Number of `src/**/*.rs` files covered by [`source_lineage_digest`].
pub fn source_lineage_file_count() -> usize {
    SOURCE_LINEAGE_FILE_COUNT
}

#[cfg(test)]
mod tests {
    use super::{source_lineage_digest, source_lineage_file_count};
    use sha2::{Digest, Sha256};
    use std::path::{Path, PathBuf};

    /// Recompute the lineage digest at runtime from the source tree and compare
    /// it with the value baked in at compile time.  This proves the embedded
    /// constant is a real digest of `src/**/*.rs` (not a placeholder) and that a
    /// build of edited sources cannot keep reporting a stale fingerprint.
    #[test]
    fn embedded_source_lineage_matches_a_runtime_recomputation() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        collect(&manifest_dir, &manifest_dir.join("src"), &mut files);
        files.sort();
        assert!(
            !files.is_empty(),
            "source lineage must cover at least one src/**/*.rs file"
        );
        let mut hasher = Sha256::new();
        hasher.update(b"realworld-source-lineage/1");
        for relative in &files {
            let bytes = std::fs::read(manifest_dir.join(relative)).expect("source bytes");
            hasher.update(relative.as_bytes());
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        }
        let expected = format!("sha256:{:x}", base16ct::HexDisplay(&hasher.finalize()));
        assert_eq!(source_lineage_digest(), expected);
        assert_eq!(source_lineage_file_count(), files.len());
    }

    fn collect(manifest_dir: &Path, directory: &Path, out: &mut Vec<String>) {
        let entries = match std::fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect(manifest_dir, &path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let relative = path
                    .strip_prefix(manifest_dir)
                    .unwrap_or(&path)
                    .components()
                    .map(|component| component.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push(relative);
            }
        }
    }
}
