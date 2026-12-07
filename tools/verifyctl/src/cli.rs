use anyhow::{bail, Result};

use crate::model::StageId;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Level {
    Fast,
    All,
    Slow,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Verify,
    BlessPublicApi,
    BlessContractGolden,
    BlessInputGolden,
    Help,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Options {
    pub action: Action,
    pub level: Level,
    pub strict: bool,
    pub install: bool,
    pub stages: Vec<StageId>,
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Options> {
    let mut options = Options {
        action: Action::Verify,
        level: Level::Fast,
        strict: false,
        install: true,
        stages: Vec::new(),
    };
    let mut level_seen = false;
    let mut action_seen = false;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if let Some(name) = arg.strip_prefix("--stage=") {
            options.stages.push(parse_stage(name)?);
            continue;
        }
        match arg.as_str() {
            "--fast" | "--all" | "--slow" => {
                if level_seen {
                    bail!("--fast, --all, and --slow are mutually exclusive");
                }
                level_seen = true;
                options.level = match arg.as_str() {
                    "--fast" => Level::Fast,
                    "--all" => Level::All,
                    _ => Level::Slow,
                };
            }
            "--stage" => {
                let Some(name) = args.next() else {
                    bail!("--stage requires a stage name");
                };
                options.stages.push(parse_stage(&name)?);
            }
            "--strict" => options.strict = true,
            "--no-install" => options.install = false,
            "--bless-public-api" | "--bless-contract-golden" | "--bless-input-golden" => {
                if action_seen {
                    bail!("bless actions are mutually exclusive");
                }
                action_seen = true;
                options.action = match arg.as_str() {
                    "--bless-public-api" => Action::BlessPublicApi,
                    "--bless-contract-golden" => Action::BlessContractGolden,
                    _ => Action::BlessInputGolden,
                };
            }
            "-h" | "--help" if !action_seen => options.action = Action::Help,
            other => bail!("unknown argument {other:?}"),
        }
    }
    if level_seen && !options.stages.is_empty() {
        bail!("--stage cannot be combined with --fast, --all, or --slow");
    }
    if options.action != Action::Verify
        && options.action != Action::Help
        && (level_seen || options.strict || !options.install || !options.stages.is_empty())
    {
        bail!("bless actions cannot be combined with verification options");
    }
    Ok(options)
}

fn parse_stage(name: &str) -> Result<StageId> {
    if let Some(stage) = StageId::from_name(name) {
        return Ok(stage);
    }
    let valid = StageId::ALL
        .iter()
        .map(|s| s.name())
        .collect::<Vec<_>>()
        .join(", ");
    bail!("unknown stage {name:?}; valid stages: {valid}")
}

pub const USAGE: &str = "\
verifyctl - typed game-backend verification runner

USAGE:
  verifyctl [--fast|--all|--slow] [--strict] [--no-install]
  verifyctl --stage <name>... [--strict] [--no-install]
  verifyctl --bless-public-api
  verifyctl --bless-contract-golden
  verifyctl --bless-input-golden

--fast is the default. --stage runs only the named stage(s) in manifest order.
Bless actions are explicit, recoverable baseline updates.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_and_actions_are_closed_and_exclusive() {
        assert_eq!(parse(Vec::new()).unwrap().level, Level::Fast);
        assert_eq!(
            parse(["--all".into(), "--strict".into()]).unwrap().level,
            Level::All
        );
        assert!(parse(["--fast".into(), "--slow".into()]).is_err());
        assert!(parse([
            "--bless-public-api".into(),
            "--bless-contract-golden".into()
        ])
        .is_err());
        assert!(parse(["--bless-public-api".into(), "--strict".into()]).is_err());
        assert_eq!(
            parse(["--bless-input-golden".into()]).unwrap().action,
            Action::BlessInputGolden
        );
        assert!(parse([
            "--bless-input-golden".into(),
            "--bless-contract-golden".into()
        ])
        .is_err());
        assert!(parse(["--bless-input-golden".into(), "--all".into()]).is_err());
        assert!(USAGE.contains("--bless-input-golden"));
        assert!(USAGE.contains("--stage"));
    }

    #[test]
    fn stage_flag_parses_repeats_and_rejects_conflicts() {
        let single = parse(["--stage".into(), "split-proof".into()]).unwrap();
        assert_eq!(single.stages, vec![StageId::SplitProof]);

        let repeated = parse([
            "--stage=fortress".into(),
            "--stage".into(),
            "public-api".into(),
            "--strict".into(),
            "--no-install".into(),
        ])
        .unwrap();
        assert_eq!(repeated.stages, vec![StageId::Fortress, StageId::PublicApi]);
        assert!(repeated.strict);
        assert!(!repeated.install);

        assert!(parse(["--stage".into()]).is_err());
        let err = parse(["--stage".into(), "nope".into()]).unwrap_err();
        assert!(err.to_string().contains("split-proof"));
        assert!(parse(["--fast".into(), "--stage".into(), "build".into()]).is_err());
        assert!(parse(["--all".into(), "--stage=build".into()]).is_err());
        assert!(parse(["--slow".into(), "--stage=mutants".into()]).is_err());
        assert!(parse(["--bless-public-api".into(), "--stage=build".into()]).is_err());
    }
}
