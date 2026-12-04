use realworld::bundle::{export, parse_cli};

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
            "wp5b2a_export --source-db <EXISTING_DB> --output-dir <NEW_DIRECTORY> --profile WORLD_DATA --producer-revision <40_HEX_GIT_SHA>"
        );
        return;
    };

    match export(options) {
        Ok(report) => {
            println!(
                "{}",
                serde_json::json!({
                    "code": "BUNDLE_EXPORT_OK",
                    "snapshot_id": report.snapshot_id,
                    "root_digest": report.root_digest,
                    "data_portability": report.data_portability,
                    "resource_closure_status": report.resource_closure_status,
                    "section_count": report.section_count,
                    "object_count": report.object_count,
                    "publication_durability": report.publication_durability,
                    "process_resumability": "NOT_CLAIMED",
                    "writer_ownership": "NOT_GRANTED",
                })
            );
        }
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
