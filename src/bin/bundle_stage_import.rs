use realworld::bundle_import::{import, parse_cli};

fn main() {
    let raw = std::env::args_os()
        .skip(1)
        .map(|value| value.into_string().map_err(|_| ()))
        .collect::<Result<Vec<_>, _>>();
    let Ok(raw) = raw else {
        emit_error("ARGUMENT_ERROR");
        std::process::exit(2);
    };

    let parsed = match parse_cli(&raw) {
        Ok(parsed) => parsed,
        Err(error) => {
            emit_error(error.code());
            std::process::exit(exit_code(error.code()));
        }
    };
    let Some(options) = parsed else {
        println!(
            "bundle-stage-import --bundle-dir <EXISTING_BUNDLE_DIRECTORY> --target-dir <NEW_DIRECTORY>"
        );
        return;
    };

    match import(options) {
        Ok(report) => println!(
            "{}",
            serde_json::json!({
                "code": "BUNDLE_STAGE_IMPORT_OK",
                "root_digest": report.root_digest,
                "stage_db_file": report.stage_db_file,
                "registry_db_file": report.registry_db_file,
                "receipt_file": report.receipt_file,
                "stage_status": "STAGED",
                "run_state": "PAUSED",
                "writer_state": "REVOKED",
                "writer_ownership": "NOT_GRANTED",
                "process_resumability": "NOT_CLAIMED",
                "activation": "NOT_ATTEMPTED",
            })
        ),
        Err(error) => {
            emit_error(error.code());
            std::process::exit(exit_code(error.code()));
        }
    }
}

fn emit_error(code: &str) {
    eprintln!("{{\"code\":\"{code}\"}}");
}

fn exit_code(code: &str) -> i32 {
    if code == "ARGUMENT_ERROR" { 2 } else { 1 }
}
