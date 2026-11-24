//! Stage 0 stub: it only prints the version. Stage 3 replaces it with the real command line.

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let bin = env!("CARGO_BIN_NAME");
    if let [arg] = args.as_slice()
        && matches!(arg.as_str(), "version" | "-V" | "--version")
    {
        println!("{bin} {}", banto_cli::VERSION);
        return ExitCode::SUCCESS;
    }
    eprintln!("usage: {bin} version");
    ExitCode::from(2)
}
