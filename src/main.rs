use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let env = banto_cli::env::Env::from_process();
    ExitCode::from(banto_cli::cli::main(&args, &env))
}
