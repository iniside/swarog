use std::io;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::SystemTime;

use targetsweep::{human, slashed, slot_targets, sweep_target, Options, Outcome, DEFAULT_KEEP_DAYS};

const USAGE: &str = "usage: targetsweep [--keep-days N] [--dry-run] [--slots <root>] <target-dir>...";

struct Args {
    keep_days: u64,
    dry_run: bool,
    slots: Vec<PathBuf>,
    targets: Vec<PathBuf>,
}

fn parse(args: impl IntoIterator<Item = String>) -> Result<Option<Args>, String> {
    let mut parsed = Args {
        keep_days: DEFAULT_KEEP_DAYS,
        dry_run: false,
        slots: Vec::new(),
        targets: Vec::new(),
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag.to_string(), Some(value.to_string())),
            _ => (arg.clone(), None),
        };
        match flag.as_str() {
            "-h" | "--help" => return Ok(None),
            "--dry-run" => parsed.dry_run = true,
            "--keep-days" | "--slots" => {
                let value = inline
                    .or_else(|| args.next())
                    .ok_or_else(|| format!("{flag} needs a value"))?;
                if flag == "--slots" {
                    parsed.slots.push(PathBuf::from(value));
                } else {
                    parsed.keep_days = value
                        .parse()
                        .map_err(|_| format!("--keep-days takes a whole number of days, not {value:?}"))?;
                }
            }
            other if other.starts_with('-') => return Err(format!("unknown option {other}")),
            _ => parsed.targets.push(PathBuf::from(arg)),
        }
    }
    if parsed.targets.is_empty() && parsed.slots.is_empty() {
        return Err("no target directory given".to_string());
    }
    Ok(Some(parsed))
}

fn main() -> ExitCode {
    let args = match parse(std::env::args().skip(1)) {
        Ok(Some(args)) => args,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("targetsweep: {message}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let mut failed = false;
    let mut targets = args.targets;
    for root in &args.slots {
        match slot_targets(root) {
            Ok(found) => targets.extend(found),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                eprintln!("targetsweep: list slots in {}: {error}", slashed(root));
                failed = true;
            }
        }
    }
    let options = Options::days(args.keep_days, args.dry_run);
    let now = SystemTime::now();
    let mut total = 0;
    for target in &targets {
        match sweep_target(target, &options, now) {
            Ok(reports) if reports.is_empty() => println!("{}: no profile directory", slashed(target)),
            Ok(reports) => {
                for report in reports {
                    println!("{report}");
                    for error in report.errors() {
                        eprintln!("  {error}");
                        failed = true;
                    }
                    if let Outcome::Swept(swept) = &report.outcome {
                        total += swept.bytes;
                    }
                }
            }
            Err(error) => {
                eprintln!("targetsweep: {}: {error}", slashed(target));
                failed = true;
            }
        }
    }
    let verb = if args.dry_run { "would free" } else { "freed" };
    println!("total: {verb} {}", human(total));
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::{parse, PathBuf};

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_flags_targets_and_slots() {
        let parsed = parse(args(&["--keep-days", "7", "--dry-run", "t1", "--slots=G:/w", "t2"]))
            .unwrap()
            .unwrap();
        assert_eq!(parsed.keep_days, 7);
        assert!(parsed.dry_run);
        assert_eq!(parsed.targets, vec![PathBuf::from("t1"), PathBuf::from("t2")]);
        assert_eq!(parsed.slots, vec![PathBuf::from("G:/w")]);
        assert_eq!(parse(args(&["t"])).unwrap().unwrap().keep_days, 2);
        assert!(parse(args(&["--help"])).unwrap().is_none());
        assert!(parse(args(&[])).is_err());
        assert!(parse(args(&["--keep-days", "x", "t"])).is_err());
        assert!(parse(args(&["--bogus", "t"])).is_err());
    }
}
