use std::io::Write;
use std::path::PathBuf;

use super::state::Saved;

/// How much of a command's output is returned to the model. A result is paid
/// for again on every later request, so results are kept small and say how
/// to get the rest.
pub(crate) const OUTPUT_BYTES: usize = 12_000;

/// Returns `output` whole when it is small. Otherwise it returns the
/// beginning and the end, which is where a command says what it is doing and
/// how it ended, and saves the full output to a file the model can search.
pub(crate) fn clip(output: &str, saved: &Saved) -> String {
    if output.len() <= OUTPUT_BYTES {
        return output.to_string();
    }

    let mut head = &output[..floor(output, OUTPUT_BYTES / 4)];
    let mut tail = &output[ceil(output, output.len() - OUTPUT_BYTES * 3 / 4)..];

    // Cut at line boundaries when there are any.
    if let Some(index) = head.rfind('\n') {
        head = &head[..index];
    }

    if let Some(index) = tail.find('\n') {
        tail = &tail[index + 1..];
    }

    let total = lines(output) + 1;
    let omitted = total - lines(head) - lines(tail) - 2;

    let place = match save(output, saved) {
        Ok(path) => format!(
            "the full output, {total} lines, is in {}; search it with grep or read it in windows",
            path.display()
        ),
        Err(_) => "the full output could not be saved".to_string(),
    };

    format!("{head}\n[... {omitted} lines omitted; {place} ...]\n{tail}")
}

/// Writes `output` to a file outside the project.
fn save(output: &str, saved: &Saved) -> std::io::Result<PathBuf> {
    let (mut file, path) = saved.create("rumbo-output-", ".txt")?;

    file.write_all(output.as_bytes())?;

    Ok(path)
}

fn lines(text: &str) -> usize {
    text.matches('\n').count()
}

/// The last place at or before `index` where `text` can be cut without
/// splitting a character.
fn floor(text: &str, mut index: usize) -> usize {
    while !text.is_char_boundary(index) {
        index -= 1;
    }

    index
}

/// The first place at or after `index` where `text` can be cut.
fn ceil(text: &str, mut index: usize) -> usize {
    while !text.is_char_boundary(index) {
        index += 1;
    }

    index
}
