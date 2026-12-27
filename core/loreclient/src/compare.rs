//! Merging three texts within bounds. A comparison is plain computation that nothing can stop, on a
//! thread its caller's timeout does not reach, so its cost is known before it starts and a permit
//! counts it until it really ends.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use lore_revision::merge;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::merge::BuildError;
use crate::Error;

/// Merges and changes built at once in this process. The open repository of each holds what it read and made: about
/// 140 MiB for a merge of 200 small files.
pub(crate) const BUILDS: usize = 2;
/// Comparisons running at once in this process, those of dropped builds included.
pub(crate) const COMPARISONS: usize = 2;
/// How long a build waits for either before it answers that the process is busy.
const BUSY_AFTER: Duration = Duration::from_secs(1);

pub(crate) static BUILDING: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(BUILDS)));
pub(crate) static COMPARING: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(COMPARISONS)));

/// The most lines of one side.
const LINES_MAX: usize = 20_000;
/// The steps all comparisons of one build may take together: 1.2 s at worst in a release build
/// (`measures_merges_of_texts`), about 6600 lines rewritten on both sides.
pub(crate) const STEPS_MAX: u64 = 100_000_000;
/// The edits between two texts that are counted; texts further apart are taken to share no line.
const EDITS_COUNTED: usize = 1000;

pub(crate) enum Compared {
    Merged(String),
    Conflict,
    /// More lines, or lines further apart, than the steps left allow.
    TooLarge,
}

/// A permit of `permits`, or [`BuildError::Busy`] when none is free in time.
pub(crate) async fn permit(permits: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit, BuildError> {
    match tokio::time::timeout(BUSY_AFTER, permits.clone().acquire_owned()).await {
        Ok(Ok(permit)) => Ok(permit),
        _ => Err(BuildError::Busy),
    }
}

/// Runs `work` on a blocking thread under a permit it gives back when it ends, not when its caller
/// stops waiting.
pub(crate) async fn blocking<T: Send + 'static>(
    permits: &Arc<Semaphore>,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, BuildError> {
    let permit = permit(permits).await?;
    let running = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    });
    Ok(running.await.map_err(|e| Error::Unavailable(e.to_string()))?)
}

/// Merges `ours` and `theirs`, both made from `base`, taking what it costs from `steps`.
pub(crate) fn compare(base: &str, ours: &str, theirs: &str, steps: &mut u64) -> Compared {
    let [from, left, right] = [base, ours, theirs].map(|text| text.split_inclusive('\n').collect::<Vec<_>>());
    if [&from, &left, &right].iter().any(|lines| lines.len() > LINES_MAX) {
        return Compared::TooLarge;
    }
    let left = cost(&from, &left, *steps);
    let right = cost(&from, &right, steps.saturating_sub(left.counting));
    let counting = left.counting + right.counting;
    let whole = counting + left.comparing + right.comparing;
    if whole > *steps {
        *steps = steps.saturating_sub(counting);
        return Compared::TooLarge;
    }
    *steps -= whole;
    match merge::merge3_text(base, ours, theirs, None, None, None) {
        Ok(text) => Compared::Merged(text),
        Err(_) => Compared::Conflict,
    }
}

struct Cost {
    counting: u64,
    comparing: u64,
}

/// The most steps Lore's comparison (Myers' over lines) takes, and those of finding that out: with
/// `d` edits between texts of `n` lines together it takes `d * n`, and never more than `(n / 2)²`.
/// Finding out stops at `steps`, beyond which the comparison would not be made either.
fn cost(from: &[&str], to: &[&str], steps: u64) -> Cost {
    let same = from.iter().zip(to).take_while(|(a, b)| a == b).count();
    let (from, to) = (&from[same..], &to[same..]);
    let same = from
        .iter()
        .rev()
        .zip(to.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (from, to) = (&from[..from.len() - same], &to[..to.len() - same]);
    let lines = (from.len() + to.len()) as u64;
    let apart = (lines / 2 + 1).pow(2);
    let most = (steps / lines.max(1)).saturating_sub(1).min(EDITS_COUNTED as u64) as usize;
    let edits = edits(from, to, most);
    let counting = apart.min((edits.unwrap_or(most) as u64 + 1) * lines);
    Cost {
        counting,
        comparing: edits.map_or(apart, |_| counting),
    }
}

/// The fewest lines to delete and insert to get from one text to the other, if not above `most`.
fn edits(from: &[&str], to: &[&str], most: usize) -> Option<usize> {
    let most = most.min(from.len() + to.len()) as isize;
    // The furthest line of `from` reached on each diagonal, those from `-most - 1` on.
    let mut reached = vec![0_usize; 2 * most as usize + 3];
    let at = |diagonal: isize| (diagonal + most + 1) as usize;
    for edits in 0..=most {
        for diagonal in (-edits..=edits).step_by(2) {
            let (below, above) = (reached[at(diagonal - 1)], reached[at(diagonal + 1)]);
            let down = diagonal == -edits || (diagonal != edits && below < above);
            let mut x = if down { above } else { below + 1 };
            let mut y = (x as isize - diagonal) as usize;
            while x < from.len() && y < to.len() && from[x] == to[y] {
                (x, y) = (x + 1, y + 1);
            }
            reached[at(diagonal)] = x;
            if x >= from.len() && y >= to.len() {
                return Some(edits as usize);
            }
        }
    }
    None
}

#[cfg(test)]
#[path = "compare_tests.rs"]
mod tests;
