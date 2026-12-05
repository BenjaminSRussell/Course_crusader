fn main() {
    std::process::exit(coursecrusader::cli::run(std::env::args_os().collect()));
}
