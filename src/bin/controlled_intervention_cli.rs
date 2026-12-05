use realworld::controlled_intervention_fixture::run_g3_c0_offline;

fn main() {
    let output = std::env::args()
        .nth(1)
        .expect("usage: controlled-intervention <evidence-output-directory>");
    match run_g3_c0_offline(output) {
        Ok(manifest) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&manifest).expect("manifest JSON")
            );
        }
        Err(error) => {
            eprintln!("controlled-intervention failed: {}", error.code());
            std::process::exit(1);
        }
    }
}
