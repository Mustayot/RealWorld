fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(error) = realworld::product_demo::run_cli(&args) {
        eprintln!("ERROR {}", error.code());
        std::process::exit(1);
    }
}
