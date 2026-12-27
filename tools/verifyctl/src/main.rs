use std::process::ExitCode;

fn main() -> ExitCode {
    if let Some(code) = processctl::dispatch_guardian_from_current_exe() {
        return code;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(cargo_args) = verifyctl::locked_test::parse(&args) {
        let result = verifyctl::runner::workspace_root()
            .and_then(|root| verifyctl::locked_test::run(&root, &cargo_args, &verifyctl::runner::run_id()));
        return match result {
            Ok(code) => ExitCode::from(verifyctl::locked_test::exit_byte(code)),
            Err(error) => {
                eprintln!("verifyctl: orchestration error: {error:#}");
                ExitCode::from(verifyctl::Exit::Orchestration as u8)
            }
        };
    }
    let options = match verifyctl::cli::parse(args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("verifyctl: {error:#}");
            eprintln!("{}", verifyctl::cli::USAGE);
            return ExitCode::from(verifyctl::Exit::Orchestration as u8);
        }
    };
    match verifyctl::execute(options) {
        Ok(exit) => ExitCode::from(exit as u8),
        Err(error) => {
            eprintln!("verifyctl: orchestration error: {error:#}");
            ExitCode::from(verifyctl::Exit::Orchestration as u8)
        }
    }
}
