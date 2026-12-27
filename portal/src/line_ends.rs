//! A text file taken through a browser's text area and back. A text area shows every line end as LF and sends CRLF, so
//! the typed text is laid line by line against the original: a line that is still there keeps the end it had.

use std::collections::HashMap;

/// The most lines a person may have added, removed or moved among lines that occur on both sides, in a file with mixed
/// line ends. Finding the lines that stayed costs this squared, in time and in memory.
const MOST_MOVED: usize = 2000;

const BYTE_ORDER_MARK: char = '\u{feff}';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Lf,
    CrLf,
}

impl End {
    fn text(self) -> &'static str {
        match self {
            End::Lf => "\n",
            End::CrLf => "\r\n",
        }
    }
}

/// A line without its end; the last line of a text may have none.
type Line<'a> = (&'a str, Option<End>);

/// The text holds a carriage return with no line feed after it, which every browser turns into a line feed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LoneCarriageReturn;

/// Too much of a file with mixed line ends moved to tell which lines stayed ([`MOST_MOVED`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TooMuchMoved;

/// A text as it is stored, taken apart.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Original<'a> {
    marked: bool,
    lines: Vec<Line<'a>>,
}

fn split(text: &str) -> Vec<Line<'_>> {
    text.split_inclusive('\n')
        .map(|line| match line.strip_suffix('\n') {
            None => (line, None),
            Some(line) => match line.strip_suffix('\r') {
                Some(line) => (line, Some(End::CrLf)),
                None => (line, Some(End::Lf)),
            },
        })
        .collect()
}

impl<'a> Original<'a> {
    pub(crate) fn of(text: &'a str) -> Result<Original<'a>, LoneCarriageReturn> {
        let unmarked = text.strip_prefix(BYTE_ORDER_MARK);
        let lines = split(unmarked.unwrap_or(text));
        if lines.iter().any(|(line, _)| line.contains('\r')) {
            return Err(LoneCarriageReturn);
        }
        Ok(Original {
            marked: unmarked.is_some(),
            lines,
        })
    }

    /// What the text area shows: no byte order mark, every line end LF.
    pub(crate) fn shown(&self) -> String {
        let mut shown = String::new();
        for (line, end) in &self.lines {
            shown.push_str(line);
            if end.is_some() {
                shown.push('\n');
            }
        }
        shown
    }

    fn first_end(&self) -> Option<End> {
        self.lines.iter().find_map(|(_, end)| *end)
    }

    pub(crate) fn mixed(&self) -> bool {
        let first = self.first_end();
        self.lines.iter().any(|(_, end)| end.is_some() && *end != first)
    }

    /// The line ends in words, for the head of the text area.
    pub(crate) fn ends(&self) -> &'static str {
        match self.first_end() {
            _ if self.mixed() => "mixed line ends",
            Some(End::Lf) => "LF line ends",
            Some(End::CrLf) => "CRLF line ends",
            None => "no line ends",
        }
    }

    /// The text to store for `typed`, what the text area sent: with the original's byte order mark, each line that
    /// stayed with its own end, and each changed or new line with the end of the line before it, or of the next line
    /// that stayed when there is none before. Whether the last line has an end is as typed.
    pub(crate) fn with(&self, typed: &str) -> Result<String, TooMuchMoved> {
        let typed = typed.replace("\r\n", "\n").replace('\r', "\n");
        let lines = split(&typed);
        let mut ends: Vec<Option<End>> = vec![None; lines.len()];
        let mut last = self.first_end().unwrap_or(End::Lf);
        if self.mixed() {
            for (old, new) in stayed(&self.lines, &lines)? {
                ends[new] = self.lines[old].1;
            }
            last = ends.iter().find_map(|end| *end).unwrap_or(last);
        }
        let mut text = String::with_capacity(typed.len() + lines.len());
        if self.marked {
            text.push(BYTE_ORDER_MARK);
        }
        for ((line, ended), end) in lines.iter().zip(ends) {
            text.push_str(line);
            last = end.unwrap_or(last);
            if ended.is_some() {
                text.push_str(last.text());
            }
        }
        Ok(text)
    }
}

/// The pairs of lines of `old` and `new` that a shortest way from one to the other leaves alone.
fn stayed(old: &[Line<'_>], new: &[Line<'_>]) -> Result<Vec<(usize, usize)>, TooMuchMoved> {
    let head = old.iter().zip(new).take_while(|(a, b)| a.0 == b.0).count();
    let (old_rest, new_rest) = (&old[head..], &new[head..]);
    let tail = old_rest
        .iter()
        .rev()
        .zip(new_rest.iter().rev())
        .take_while(|(a, b)| a.0 == b.0)
        .count();
    let (old_rest, new_rest) = (&old_rest[..old_rest.len() - tail], &new_rest[..new_rest.len() - tail]);

    // A line only one side has can stay on no way, so leaving it out changes no result and costs no step.
    let mut sides: HashMap<&str, (bool, bool)> = HashMap::new();
    for (line, _) in old_rest {
        sides.entry(line).or_default().0 = true;
    }
    for (line, _) in new_rest {
        sides.entry(line).or_default().1 = true;
    }
    let shared = |lines: &[Line<'_>]| -> Vec<usize> {
        let both = |line: &str| sides.get(line) == Some(&(true, true));
        (0..lines.len()).filter(|&at| both(lines[at].0)).collect()
    };
    let (old_at, new_at) = (shared(old_rest), shared(new_rest));
    let same = |a: usize, b: usize| old_rest[old_at[a]].0 == new_rest[new_at[b]].0;
    let middle = shortest(old_at.len(), new_at.len(), same).ok_or(TooMuchMoved)?;

    let mut pairs: Vec<(usize, usize)> = (0..head).map(|at| (at, at)).collect();
    pairs.extend(middle.into_iter().map(|(a, b)| (head + old_at[a], head + new_at[b])));
    pairs.extend((0..tail).map(|at| (old.len() - tail + at, new.len() - tail + at)));
    Ok(pairs)
}

/// Myers' greedy search over two sequences of `n` and `m` items: the pairs a shortest edit script keeps, `None` when it
/// is longer than [`MOST_MOVED`].
fn shortest(n: usize, m: usize, same: impl Fn(usize, usize) -> bool) -> Option<Vec<(usize, usize)>> {
    let most = (n + m).min(MOST_MOVED);
    let zero = most as isize + 1;
    let at = |k: isize| (zero + k) as usize;
    let mut reached = vec![0usize; 2 * most + 3];
    // Diagonal `k` is reached from the one above it (an added item) or below it (a removed one).
    let from = |reached: &[usize], center: isize, d: isize, k: isize| {
        let of = |k: isize| reached[(center + k) as usize];
        if k == -d || (k != d && of(k - 1) < of(k + 1)) {
            k + 1
        } else {
            k - 1
        }
    };
    let mut trace: Vec<Vec<usize>> = Vec::new();
    let found = (0..=most as isize).find(|&d| {
        trace.push(reached[at(-d - 1)..=at(d + 1)].to_vec());
        for k in (-d..=d).step_by(2) {
            let before = from(&reached, zero, d, k);
            let mut x = reached[at(before)] + usize::from(before < k);
            let mut y = (x as isize - k) as usize;
            while x < n && y < m && same(x, y) {
                (x, y) = (x + 1, y + 1);
            }
            reached[at(k)] = x;
            if x >= n && y >= m {
                return true;
            }
        }
        false
    })?;
    let mut pairs = Vec::new();
    let (mut x, mut y) = (n as isize, m as isize);
    for d in (0..=found).rev() {
        let reached = &trace[d as usize];
        let before = from(reached, d + 1, d, x - y);
        let before_x = reached[(d + 1 + before) as usize] as isize;
        let before_y = before_x - before;
        while x > before_x && y > before_y {
            (x, y) = (x - 1, y - 1);
            pairs.push((x as usize, y as usize));
        }
        (x, y) = (before_x, before_y);
    }
    pairs.reverse();
    Some(pairs)
}

#[cfg(test)]
#[path = "line_ends_tests.rs"]
mod tests;
