fn main() {
    match shm::cli::run(None) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("shm: {e}");
            std::process::exit(2);
        }
    }
}
