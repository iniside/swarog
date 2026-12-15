//! lore-import: copies git master's first-parent history into a Lore repository, one commit per
//! revision, through the lore CLI. Run it in the git clone:
//!
//! `lore-import --instance <dir> [--upto <rev>] [--chunk 50] [--dry-run]`

mod git;
#[cfg(test)]
mod git_tests;
mod import;
#[cfg(test)]
mod import_tests;
mod lore;

use anyhow::{bail, Context, Result};

fn parse_args(args: &[String]) -> Result<(String, import::Options)> {
    let (mut instance, mut upto, mut chunk, mut dry_run) = (None, "master".to_string(), 50usize, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().cloned().with_context(|| format!("{name} needs a value"));
        match a.as_str() {
            "--instance" => instance = Some(value("--instance")?),
            "--upto" => upto = value("--upto")?,
            "--chunk" => chunk = value("--chunk")?.parse().context("--chunk")?,
            "--dry-run" => dry_run = true,
            other => bail!("unknown argument {other:?}"),
        }
    }
    if chunk == 0 {
        bail!("--chunk must be at least 1");
    }
    let instance = instance.context("--instance <dir> is required")?;
    Ok((instance, import::Options { upto, chunk, dry_run }))
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (instance, opts) = parse_args(&args)?;
    let instance = std::path::PathBuf::from(instance);
    let git = git::Git::new(".");
    let mut target = lore::LoreCli::new(&instance);
    import::run(&git, &mut target, &instance, &opts, &mut std::io::stdout())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("lore-import: {e:#}");
        std::process::exit(1);
    }
}
