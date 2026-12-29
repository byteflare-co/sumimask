fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(sumimask::cli::run(std::env::args_os()))
}
