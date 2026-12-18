//! Deletes stale cargo build units from target directories. Per profile directory
//! (`<t>/debug`, `<t>/release`, `<t>/<triple>/{debug,release}`) it removes each
//! `.fingerprint/<unit>` that is not live, then that unit's `build/<unit>` and `deps/`
//! files. Live units are those within the window, the newest unit of each (name, kind,
//! profile), units whose fingerprint files cannot be read, and every unit one of
//! these depends on, transitively, by the `deps` of its fingerprint json. It never
//! touches the uplifted files in the profile directory, `incremental/`, `examples/`,
//! or a profile whose `.cargo-lock` a running cargo holds.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const DEFAULT_KEEP_DAYS: u64 = 2;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub keep: Duration,
    pub dry_run: bool,
}

impl Options {
    pub fn days(days: u64, dry_run: bool) -> Self {
        Self {
            keep: DAY * u32::try_from(days).unwrap_or(u32::MAX),
            dry_run,
        }
    }
}

impl Default for Options {
    fn default() -> Self {
        Self::days(DEFAULT_KEEP_DAYS, false)
    }
}

#[derive(Debug)]
pub enum Outcome {
    Locked,
    Swept(Swept),
}

#[derive(Debug, Default)]
pub struct Swept {
    pub dry_run: bool,
    pub units: usize,
    pub kept: usize,
    pub kept_as_deps: usize,
    pub unreadable: usize,
    pub bytes: u64,
    pub errors: Vec<String>,
}

#[derive(Debug)]
pub struct Report {
    pub profile: PathBuf,
    pub outcome: Outcome,
}

impl Report {
    pub fn errors(&self) -> &[String] {
        match &self.outcome {
            Outcome::Locked => &[],
            Outcome::Swept(swept) => &swept.errors,
        }
    }
}

/// Renders a path for the report with `/` separators only. On Windows `Path::join`
/// keeps the separators of its parts, so a given `G:/x/target` joined with `debug`
/// prints as `G:/x/target\\debug`. Display only: the swept paths are not changed.
pub fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let profile = slashed(&self.profile);
        match &self.outcome {
            Outcome::Locked => write!(f, "{profile}: skipped, .cargo-lock is held by a running cargo"),
            Outcome::Swept(swept) => {
                let (verb, freed) = if swept.dry_run {
                    ("would delete", "would free")
                } else {
                    ("deleted", "freed")
                };
                write!(
                    f,
                    "{profile}: {verb} {} stale units, {freed} {} (kept {}, {} as dependencies, {} unreadable)",
                    swept.units,
                    human(swept.bytes),
                    swept.kept,
                    swept.kept_as_deps,
                    swept.unreadable
                )?;
                if !swept.errors.is_empty() {
                    write!(f, ", {} errors", swept.errors.len())?;
                }
                Ok(())
            }
        }
    }
}

pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Every `<root>/slot-*/target` directory.
pub fn slot_targets(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut targets = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().starts_with("slot-") {
            continue;
        }
        let target = entry.path().join("target");
        if target.is_dir() {
            targets.push(target);
        }
    }
    targets.sort();
    Ok(targets)
}

/// The profile directories of a target directory that hold a `.fingerprint`.
pub fn profile_dirs(target: &Path) -> io::Result<Vec<PathBuf>> {
    if !target.is_dir() {
        return Ok(Vec::new());
    }
    let mut candidates = vec![target.join("debug"), target.join("release")];
    for entry in fs::read_dir(target)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "debug" || name == "release" || !entry.file_type()?.is_dir() {
            continue;
        }
        candidates.push(entry.path().join("debug"));
        candidates.push(entry.path().join("release"));
    }
    candidates.retain(|profile| profile.join(".fingerprint").is_dir());
    candidates.sort();
    Ok(candidates)
}

pub fn sweep_target(target: &Path, options: &Options, now: SystemTime) -> io::Result<Vec<Report>> {
    profile_dirs(target)?
        .into_iter()
        .map(|profile| sweep_profile(&profile, options, now))
        .collect()
}

pub fn sweep_profile(profile: &Path, options: &Options, now: SystemTime) -> io::Result<Report> {
    sweep_profile_with(profile, options, now, &mut remove_path)
}

fn remove_path(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

struct Unit {
    dir: String,
    name: String,
    hash: String,
    kind: BTreeSet<String>,
    profiles: BTreeSet<u64>,
    fingerprints: Vec<u64>,
    deps: Vec<u64>,
    readable: bool,
    time: SystemTime,
}

struct Selection<'a> {
    stale: Vec<&'a Unit>,
    kept_as_deps: usize,
    unreadable: usize,
}

fn sweep_profile_with(
    profile: &Path,
    options: &Options,
    now: SystemTime,
    remove: &mut dyn FnMut(&Path) -> io::Result<()>,
) -> io::Result<Report> {
    let Some(_lock) = try_lock(profile)? else {
        return Ok(Report {
            profile: profile.to_path_buf(),
            outcome: Outcome::Locked,
        });
    };
    let units = read_units(&profile.join(".fingerprint"))?;
    let selection = stale_units(&units, options.keep, now);
    let deps = deps_by_hash(&profile.join("deps"), &units)?;
    let mut swept = Swept {
        dry_run: options.dry_run,
        kept: units.len() - selection.stale.len(),
        kept_as_deps: selection.kept_as_deps,
        unreadable: selection.unreadable,
        ..Swept::default()
    };
    for unit in selection.stale {
        let mut paths = vec![profile.join(".fingerprint").join(&unit.dir)];
        let build = profile.join("build").join(&unit.dir);
        if build.exists() {
            paths.push(build);
        }
        paths.extend(deps.get(&unit.hash).into_iter().flatten().cloned());
        swept.units += 1;
        for (index, path) in paths.iter().enumerate() {
            let size = size_of(path);
            if options.dry_run {
                swept.bytes += size;
                continue;
            }
            match remove(path) {
                Ok(()) => swept.bytes += size,
                Err(error) => {
                    swept.errors.push(format!("remove {}: {error}", slashed(path)));
                    if index == 0 {
                        break;
                    }
                }
            }
        }
    }
    Ok(Report {
        profile: profile.to_path_buf(),
        outcome: Outcome::Swept(swept),
    })
}

/// Cargo takes `<profile>/.cargo-lock` for the whole compile (shared since it
/// moved the exclusive lock to `.cargo-build-lock`, exclusive before), so an
/// exclusive `try_lock` fails while any build of this profile runs, and a build
/// started meanwhile waits for this lock.
fn try_lock(profile: &Path) -> io::Result<Option<File>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(profile.join(".cargo-lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

fn split_hash(stem: &str) -> Option<(&str, &str)> {
    let (name, hash) = stem.rsplit_once('-')?;
    let is_hash = hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    (is_hash && !name.is_empty()).then_some((name, hash))
}

fn read_units(fingerprint: &Path) -> io::Result<Vec<Unit>> {
    let mut units = Vec::new();
    for entry in fs::read_dir(fingerprint)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let dir = entry.file_name().to_string_lossy().into_owned();
        let Some((name, hash)) = split_hash(&dir) else {
            continue;
        };
        let mut kind = BTreeSet::new();
        let mut jsons = BTreeSet::new();
        let mut unit = Unit {
            name: name.to_string(),
            hash: hash.to_string(),
            dir: dir.clone(),
            kind: BTreeSet::new(),
            profiles: BTreeSet::new(),
            fingerprints: Vec::new(),
            deps: Vec::new(),
            readable: true,
            time: entry.metadata()?.modified()?,
        };
        let mut newest = None;
        for file in fs::read_dir(entry.path())? {
            let file = file?;
            let modified = file.metadata()?.modified()?;
            newest = newest.max(Some(modified));
            let file_name = file.file_name().to_string_lossy().into_owned();
            if file_name == "invoked.timestamp" {
                continue;
            }
            if let Some(base) = file_name
                .strip_prefix("dep-")
                .or_else(|| file_name.strip_prefix("output-"))
            {
                kind.insert(base.to_string());
            } else if let Some(base) = file_name.strip_suffix(".json") {
                kind.insert(base.to_string());
                jsons.insert(base.to_string());
                unit.readable &= read_fingerprint_json(&file.path(), &mut unit.profiles, &mut unit.deps);
            } else {
                kind.insert(file_name.clone());
                match fs::read_to_string(file.path()).map(|text| text.trim().to_string()) {
                    // Cargo empties the hash file of a unit it is about to rebuild
                    // (fingerprint/mod.rs prepare_target), so no unit matches it.
                    Ok(text) if text.is_empty() => {}
                    Ok(text) => match parse_hash(&text) {
                        Some(fingerprint) => unit.fingerprints.push(fingerprint),
                        None => unit.readable = false,
                    },
                    Err(_) => unit.readable = false,
                }
            }
        }
        unit.readable &= !jsons.is_empty() && kind == jsons;
        if let Some(newest) = newest {
            unit.time = newest;
        }
        unit.kind = kind;
        units.push(unit);
    }
    Ok(units)
}

/// Cargo writes a fingerprint as the hex of its little-endian bytes.
fn parse_hash(text: &str) -> Option<u64> {
    if text.len() != 16 {
        return None;
    }
    let mut bytes = [0u8; 8];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(index * 2..index * 2 + 2)?, 16).ok()?;
    }
    Some(u64::from_le_bytes(bytes))
}

/// Reads `profile` and the fingerprint of each `deps` entry
/// (`[pkg_hash, name, public, fingerprint]`); false when the json is not that shape.
fn read_fingerprint_json(path: &Path, profiles: &mut BTreeSet<u64>, deps: &mut Vec<u64>) -> bool {
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    let (Some(profile), Some(entries)) = (value["profile"].as_u64(), value["deps"].as_array()) else {
        return false;
    };
    profiles.insert(profile);
    for entry in entries {
        let Some(fingerprint) = entry.as_array().and_then(|fields| fields.get(3)?.as_u64()) else {
            return false;
        };
        deps.push(fingerprint);
    }
    true
}

fn stale_units(units: &[Unit], keep: Duration, now: SystemTime) -> Selection<'_> {
    let key = |unit: &Unit| (unit.name.clone(), unit.kind.clone(), unit.profiles.clone());
    let mut newest: HashMap<_, SystemTime> = HashMap::new();
    for unit in units {
        let slot = newest.entry(key(unit)).or_insert(unit.time);
        *slot = (*slot).max(unit.time);
    }
    let mut by_fingerprint: HashMap<u64, Vec<usize>> = HashMap::new();
    for (index, unit) in units.iter().enumerate() {
        for fingerprint in &unit.fingerprints {
            by_fingerprint.entry(*fingerprint).or_default().push(index);
        }
    }
    let mut live: Vec<bool> = units
        .iter()
        .map(|unit| {
            let recent = now.duration_since(unit.time).map_or(true, |age| age <= keep);
            !unit.readable || recent || unit.time >= newest[&key(unit)]
        })
        .collect();
    let mut pending: Vec<usize> = (0..units.len()).filter(|index| live[*index]).collect();
    let mut kept_as_deps = 0;
    while let Some(index) = pending.pop() {
        for fingerprint in &units[index].deps {
            for &dep in by_fingerprint.get(fingerprint).into_iter().flatten() {
                if !live[dep] {
                    live[dep] = true;
                    kept_as_deps += 1;
                    pending.push(dep);
                }
            }
        }
    }
    let mut stale: Vec<&Unit> = units
        .iter()
        .zip(&live)
        .filter(|(_, live)| !**live)
        .map(|(unit, _)| unit)
        .collect();
    stale.sort_by(|a, b| a.dir.cmp(&b.dir));
    Selection {
        stale,
        kept_as_deps,
        unreadable: units.iter().filter(|unit| !unit.readable).count(),
    }
}

/// `deps/` files whose stem (up to the first `.`) ends in `-<hash>` of exactly one
/// unit, keyed by that hash: `<name>-<hash>`, `lib<name>-<hash>`, the
/// underscore-named form, and binaries named unlike their package.
fn deps_by_hash(deps: &Path, units: &[Unit]) -> io::Result<HashMap<String, Vec<PathBuf>>> {
    let mut owners: HashMap<&str, usize> = HashMap::new();
    for unit in units {
        *owners.entry(unit.hash.as_str()).or_default() += 1;
    }
    let mut files: HashMap<String, Vec<PathBuf>> = HashMap::new();
    let entries = match fs::read_dir(deps) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(files),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let stem = file_name.split('.').next().unwrap_or_default();
        let Some((_, hash)) = split_hash(stem) else {
            continue;
        };
        if owners.get(hash) == Some(&1) {
            files.entry(hash.to_string()).or_default().push(entry.path());
        }
    }
    for paths in files.values_mut() {
        paths.sort();
    }
    Ok(files)
}

fn size_of(path: &Path) -> u64 {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return 0;
    };
    if !metadata.is_dir() {
        return metadata.len();
    }
    fs::read_dir(path)
        .map(|entries| entries.flatten().map(|entry| size_of(&entry.path())).sum())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
