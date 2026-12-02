use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("drive") => drive(&args[1..]),
        _ => {
            eprintln!("usage: {}", loadgen::drive::USAGE);
            ExitCode::from(2)
        }
    }
}

fn drive(args: &[String]) -> ExitCode {
    let parsed = match loadgen::drive::parse(args, &|name| std::env::var(name).ok()) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(2);
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("loadgen: start the runtime: {err}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(loadgen::drive::run(parsed)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            eprintln!("loadgen: the smoke run saw a non-success");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}
