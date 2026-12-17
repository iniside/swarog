//! The value of the one line of a shell script that assigns a variable.

/// The value of the one line of `script` that assigns `name` (`=`, `export`ed or not), trimmed. A missing
/// assignment, an append (`+=`) or a second assignment is an error, since the caller would read only part of the value.
pub fn assignment<'a>(script: &'a str, name: &str) -> Result<&'a str, String> {
    let plain = format!("{name}=");
    let append = format!("{name}+=");
    let assigned = |line: &&str| {
        let line = line.trim_start();
        let line = line.strip_prefix("export ").unwrap_or(line);
        line.starts_with(&plain) || line.starts_with(&append)
    };
    let lines: Vec<&str> = script.lines().filter(assigned).collect();
    let [line] = lines.as_slice() else {
        return Err(format!("the script assigns {name} on exactly one line: {lines:?}"));
    };
    let line = line.trim();
    let at = line
        .find(&plain)
        .ok_or_else(|| format!("{name} is assigned with =, not appended: {line}"))?;
    Ok(line[at + plain.len()..].trim())
}

/// The comma-separated items of the double-quoted value of `name`, as an API key policy is written.
pub fn quoted_list<'a>(script: &'a str, name: &str) -> Result<Vec<&'a str>, String> {
    Ok(assignment(script, name)?.trim_matches('"').split(',').collect())
}

#[cfg(test)]
mod tests;
