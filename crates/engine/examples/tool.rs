//! The engine's command line tools without the app, see `nitid_engine::run_tool`.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match nitid_engine::run_tool(&args) {
        Some(code) => std::process::exit(code),
        None => {
            eprintln!("no such tool");
            std::process::exit(2);
        }
    }
}
