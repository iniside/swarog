//! The text a review comment suggests for the line it is on.

use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
use reviewapi::{REFUSED_NO_SUGGESTION, REFUSED_SEVERAL_SUGGESTIONS};

/// What a code block's info string says when the block suggests other text.
const SUGGESTION: &str = "suggestion";

/// The lines of the one `suggestion` block of `body`, none for an empty block, or the reason there is no such one.
pub(crate) fn suggested(body: &str) -> Result<Vec<String>, &'static str> {
    let body = body.replace("\r\n", "\n").replace('\r', "\n");
    let mut blocks: Vec<String> = Vec::new();
    let mut inside = false;
    for event in Parser::new(&body) {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) if info.trim() == SUGGESTION => {
                blocks.push(String::new());
                inside = true;
            }
            Event::End(TagEnd::CodeBlock) => inside = false,
            Event::Text(text) if inside => {
                if let Some(block) = blocks.last_mut() {
                    block.push_str(&text);
                }
            }
            _ => {}
        }
    }
    match blocks.as_slice() {
        [] => Err(REFUSED_NO_SUGGESTION),
        [block] if block.is_empty() => Ok(Vec::new()),
        [block] => {
            let block = block.strip_suffix('\n').unwrap_or(block);
            Ok(block.split('\n').map(str::to_owned).collect())
        }
        _ => Err(REFUSED_SEVERAL_SUGGESTIONS),
    }
}

#[cfg(test)]
#[path = "suggestion_block_tests.rs"]
mod tests;
