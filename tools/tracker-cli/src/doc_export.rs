//! `tracker doc export <slug> --out <file>`: writes the document's composed body (what `getDocument` answers) to a file in one
//! atomic write, so `doc check` and `doc sync` read it as they read any plan file.

use std::io::Write;
use std::path::Path;

use serde_json::json;

use crate::args::{self, Args};
use crate::http::Session;
use crate::items::text_of;
use crate::output;
use crate::routes::route;
use crate::{emit, projects, Ctx, Fail};

/// Writes `text` to `path` through a temp file in its directory (`.<name>.<suffix>`) and a rename; the temp file never
/// outlives a failure.
pub fn write_atomic(path: &Path, suffix: &str, text: &str) -> Result<(), String> {
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("plan");
    let temp = path.with_file_name(format!(".{name}.{suffix}"));
    let done = std::fs::write(&temp, text)
        .map_err(|err| format!("{}: {err}", temp.display()))
        .and_then(|()| std::fs::rename(&temp, path).map_err(|err| format!("{}: {err}", path.display())));
    if done.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    done
}

#[cfg(test)]
#[path = "doc_export_tests.rs"]
mod doc_export_tests;

pub fn export(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project", "out"])?;
    let slug = args::one_word(rest, "a document slug")?;
    let file = args.require("out")?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let answer = projects::call(
        &session,
        &project,
        route("tracker.getDocument"),
        &json!({ "slug": slug }),
    )?;
    let document = &answer["document"];
    let body = document["body"]
        .as_str()
        .ok_or_else(|| Fail::failed(format!("document {slug} in {project} has no body")))?;
    write_atomic(Path::new(file), "export", body).map_err(Fail::failed)?;
    let version = document["version"].as_i64().unwrap_or_default();
    let text = format!(
        "{file}: exported {} from {project} (version {version})",
        output::line(&text_of(document, "slug"))
    );
    emit(
        ctx,
        out,
        &text,
        &json!({ "file": file, "slug": slug, "version": version }),
    )
}
