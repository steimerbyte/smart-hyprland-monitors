fn main() {
    match shm::cli::run(Some("daemon")) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("shmd: {e}");
            std::process::exit(2);
        }
    }
}
