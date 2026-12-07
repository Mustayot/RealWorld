use realworld::controlled_intervention_fixture::run_controlled_intervention_fixture;

fn main() {
    let output = std::env::args()
        .nth(1)
        .expect("usage: controlled-intervention <evidence-output-directory>");
    match run_controlled_intervention_fixture(output) {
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
