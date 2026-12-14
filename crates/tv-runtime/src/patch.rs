//! Safe file mutation primitives shared by the editing tools.
//!
//! Every write is atomic (write a sibling temporary file, flush, rename) and
//! verified by a read-after-write hash. Edits support content anchors
//! (`expected_sha256`), line anchors (hashes emitted by `read_file`) and
//! unified patches. A stale anchor is rejected instead of overwriting a file
//! that changed since the model read it.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use tv_core::{TvError, TvResult};

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Stable per-line anchor: the first eight hex characters of the line hash.
pub fn line_hash(line: &str) -> String {
    sha256_hex(line.trim_end_matches('\r').as_bytes())[..8].to_string()
}

/// Render a file with `LINE:HASH | content` prefixes for anchored edits.
pub fn hashline_text(text: &str, start: usize, end: Option<usize>) -> String {
    text.lines()
        .enumerate()
        .filter(|(index, _)| *index + 1 >= start && end.is_none_or(|end| *index < end))
        .map(|(index, line)| format!("{:>6}:{} | {}", index + 1, line_hash(line), line))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn atomic_write(path: &Path, content: &str, expected_sha256: Option<&str>) -> TvResult<()> {
    atomic_write_bytes(path, content.as_bytes(), expected_sha256)
}

pub fn atomic_write_bytes(
    path: &Path,
    bytes: &[u8],
    expected_sha256: Option<&str>,
) -> TvResult<()> {
    if let Some(expected) = expected_sha256 {
        let current = std::fs::read(path)
            .map(|bytes| sha256_hex(&bytes))
            .map_err(|error| {
                TvError::Tool(format!(
                    "cannot hash {} before writing: {error}",
                    path.display()
                ))
            })?;
        if !current.eq_ignore_ascii_case(expected) {
            return Err(TvError::Tool(format!(
                "stale write rejected: {} changed since it was read (expected {}, current {})",
                path.display(),
                expected,
                current
            )));
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let mut temp = path.as_os_str().to_owned();
    temp.push(format!(".tv-tmp-{}-{stamp}", std::process::id()));
    let temp = PathBuf::from(temp);
    {
        use std::io::Write;
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    if let Err(error) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(error.into());
    }
    let written = std::fs::read(path)?;
    let actual = sha256_hex(&written);
    let expected = sha256_hex(bytes);
    if actual != expected {
        return Err(TvError::Tool(format!(
            "read-after-write verification failed for {}",
            path.display()
        )));
    }
    Ok(())
}

pub fn detect_newline(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn with_newline(text: &str, newline: &str) -> String {
    let normalized = text.replace("\r\n", "\n");
    if newline == "\r\n" {
        normalized.replace('\n', "\r\n")
    } else {
        normalized
    }
}

/// Replace `old_text` with `new_text` in `text`.
///
/// Exact matches win. If none exist, a line-trimmed comparison is used so
/// indentation-only drift from a model does not corrupt the file. Multiple
/// tolerant matches are ambiguous and rejected.
pub fn replace_anchored(
    text: &str,
    old_text: &str,
    new_text: &str,
    replace_all: bool,
) -> TvResult<String> {
    if old_text.is_empty() {
        return Err(TvError::Tool("old_text must not be empty".into()));
    }
    let count = text.matches(old_text).count();
    if count == 1 || (count > 1 && replace_all) {
        return Ok(text.replace(old_text, new_text));
    }
    if count > 1 {
        return Err(TvError::Tool(format!(
            "old_text matches {count} locations; pass replace_all=true or include more context"
        )));
    }
    let newline = detect_newline(text);
    let old_normalized = with_newline(old_text, "\n");
    let new_normalized = with_newline(new_text, "\n");
    let old_lines: Vec<&str> = old_normalized.trim_end_matches('\n').lines().collect();
    if old_lines.is_empty() {
        return Err(TvError::Tool("old_text has no lines".into()));
    }
    let source_lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut matches: Vec<(usize, usize)> = Vec::new();
    let mut index = 0;
    while index + old_lines.len() <= source_lines.len() {
        let window = &source_lines[index..index + old_lines.len()];
        let equal = window
            .iter()
            .zip(old_lines.iter())
            .all(|(left, right)| left.trim() == right.trim());
        if equal {
            matches.push((index, index + old_lines.len()));
            if !replace_all {
                break;
            }
            index += old_lines.len();
        } else {
            index += 1;
        }
    }
    if matches.is_empty() {
        return Err(TvError::Tool(
            "old_text was not found; re-read the file and use fresh content or line anchors".into(),
        ));
    }
    if matches.len() > 1 && !replace_all {
        return Err(TvError::Tool(format!(
            "old_text matches {} locations after whitespace normalization; include more context or pass replace_all",
            matches.len()
        )));
    }
    let mut output = String::with_capacity(text.len() + new_text.len());
    let mut cursor = 0usize;
    for (start, end) in matches {
        for line in &source_lines[cursor..start] {
            output.push_str(line);
        }
        // Preserve the file newline style on inserted lines.
        let replacement = with_newline(new_normalized.trim_end_matches('\n'), newline);
        output.push_str(&replacement);
        if source_lines[end - 1].ends_with('\n') && !replacement.ends_with('\n') {
            output.push_str(newline);
        }
        cursor = end;
    }
    for line in &source_lines[cursor..] {
        output.push_str(line);
    }
    Ok(output)
}

pub struct LineEdit {
    pub start_line: usize,
    pub end_line: usize,
    pub new_text: String,
    pub expected_hashes: Vec<String>,
}

/// Replace a 1-indexed inclusive line range after validating per-line anchors.
pub fn apply_line_edits(text: &str, edits: &[LineEdit]) -> TvResult<String> {
    let newline = detect_newline(text);
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut ordered = edits.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|edit| std::cmp::Reverse(edit.start_line));
    for edit in ordered {
        if edit.start_line == 0 || edit.end_line < edit.start_line || edit.end_line > lines.len() {
            return Err(TvError::Tool(format!(
                "line range {}-{} is outside the file (1-{})",
                edit.start_line,
                edit.end_line,
                lines.len()
            )));
        }
        if !edit.expected_hashes.is_empty() {
            let range_len = edit.end_line - edit.start_line + 1;
            if edit.expected_hashes.len() != range_len {
                return Err(TvError::Tool(format!(
                    "expected_hashes has {} entries but the range has {range_len} lines",
                    edit.expected_hashes.len()
                )));
            }
            for (offset, expected) in edit.expected_hashes.iter().enumerate() {
                let line = &lines[edit.start_line - 1 + offset];
                let actual = line_hash(line);
                if !actual.eq_ignore_ascii_case(expected) {
                    return Err(TvError::Tool(format!(
                        "stale line anchor at {}: expected hash {}, current {actual}; re-read the file",
                        edit.start_line + offset,
                        expected
                    )));
                }
            }
        }
        let replacement: Vec<String> = edit
            .new_text
            .replace("\r\n", "\n")
            .split('\n')
            .map(str::to_string)
            .collect();
        lines.splice(edit.start_line - 1..edit.end_line, replacement);
    }
    let mut output = lines.join(newline);
    if text.ends_with('\n') {
        output.push_str(newline);
    }
    Ok(output)
}

#[derive(Debug, Clone)]
pub struct FilePatch {
    pub path: String,
    pub hunks: Vec<Hunk>,
    pub create: bool,
    pub delete: bool,
}

#[derive(Debug, Clone)]
pub struct Hunk {
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
    pub lines: Vec<(char, String)>,
}

/// Parse a unified diff into per-file patches. Supports `git diff` output,
/// multiple files, timestamps and `/dev/null` creation/deletion.
pub fn parse_unified_diff(diff: &str) -> TvResult<Vec<FilePatch>> {
    let mut files = Vec::new();
    let mut current: Option<FilePatch> = None;
    let mut current_hunk: Option<Hunk> = None;
    let mut old_remaining = 0usize;
    let mut new_remaining = 0usize;

    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("--- ") {
            if let Some(mut file) = current.take() {
                if let Some(hunk) = current_hunk.take() {
                    file.hunks.push(hunk);
                }
                files.push(file);
            }
            let path = rest.split('\t').next().unwrap_or(rest).trim();
            current = Some(FilePatch {
                path: normalize_diff_path(path),
                hunks: Vec::new(),
                create: path == "/dev/null",
                delete: false,
            });
            continue;
        }
        if let Some(rest) = line.strip_prefix("+++ ") {
            let path = rest.split('\t').next().unwrap_or(rest).trim();
            if let Some(file) = current.as_mut() {
                if path == "/dev/null" {
                    file.delete = true;
                } else {
                    file.path = normalize_diff_path(path);
                }
            }
            continue;
        }
        if line.starts_with("@@") {
            if let Some(file) = current.as_mut() {
                if let Some(hunk) = current_hunk.take() {
                    file.hunks.push(hunk);
                }
                let hunk = parse_hunk_header(line)?;
                old_remaining = hunk.old_count;
                new_remaining = hunk.new_count;
                current_hunk = Some(hunk);
            }
            continue;
        }
        let Some(hunk) = current_hunk.as_mut() else {
            continue;
        };
        if line.is_empty() || line.starts_with('\\') {
            continue;
        }
        let marker = line.chars().next().unwrap_or(' ');
        if !matches!(marker, ' ' | '-' | '+') {
            continue;
        }
        let content = line[1..].to_string();
        match marker {
            ' ' => {
                old_remaining = old_remaining.saturating_sub(1);
                new_remaining = new_remaining.saturating_sub(1);
            }
            '-' => old_remaining = old_remaining.saturating_sub(1),
            '+' => new_remaining = new_remaining.saturating_sub(1),
            _ => {}
        }
        hunk.lines.push((marker, content));
        if old_remaining == 0 && new_remaining == 0 {
            if let Some(file) = current.as_mut() {
                if let Some(hunk) = current_hunk.take() {
                    file.hunks.push(hunk);
                }
            }
        }
    }
    if let Some(mut file) = current.take() {
        if let Some(hunk) = current_hunk.take() {
            file.hunks.push(hunk);
        }
        files.push(file);
    }
    files.retain(|file| !file.hunks.is_empty() || file.create || file.delete);
    if files.is_empty() {
        return Err(TvError::Tool(
            "no file changes found; expected unified diff headers `---`/`+++` and `@@` hunks"
                .into(),
        ));
    }
    Ok(files)
}

fn normalize_diff_path(path: &str) -> String {
    let path = path.trim().trim_matches('"');
    let path = path
        .strip_prefix("a/")
        .or_else(|| path.strip_prefix("b/"))
        .unwrap_or(path);
    if path == "/dev/null" {
        String::new()
    } else {
        path.to_string()
    }
}

fn parse_hunk_header(line: &str) -> TvResult<Hunk> {
    let header = line
        .trim_start_matches("@@")
        .split("@@")
        .next()
        .unwrap_or("")
        .trim();
    let mut parts = header.split_whitespace();
    let old = parts
        .next()
        .ok_or_else(|| TvError::Tool(format!("invalid hunk header: {line}")))?;
    let new = parts
        .next()
        .ok_or_else(|| TvError::Tool(format!("invalid hunk header: {line}")))?;
    let parse_range = |value: &str| -> (usize, usize) {
        let value = value.trim_start_matches(['-', '+']);
        let mut parts = value.split(',');
        let start = parts.next().and_then(|part| part.parse().ok()).unwrap_or(1);
        let count = parts.next().and_then(|part| part.parse().ok()).unwrap_or(1);
        (start, count)
    };
    let (old_start, old_count) = parse_range(old);
    let (new_start, new_count) = parse_range(new);
    Ok(Hunk {
        old_start,
        old_count,
        new_start,
        new_count,
        lines: Vec::new(),
    })
}

/// Apply one parsed patch to text. Context and removal lines must match the
/// current file exactly; otherwise the whole patch is rejected.
pub fn apply_file_patch(original: Option<&str>, patch: &FilePatch) -> TvResult<String> {
    if patch.create {
        let mut out = String::new();
        for hunk in &patch.hunks {
            for (marker, line) in &hunk.lines {
                if *marker == '+' {
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
        return Ok(out);
    }
    let original = original.ok_or_else(|| {
        TvError::Tool(format!(
            "patch targets {} but the file does not exist",
            patch.path
        ))
    })?;
    if patch.delete {
        return Ok(String::new());
    }
    let newline = detect_newline(original);
    let had_trailing = original.ends_with('\n');
    let mut lines: Vec<String> = original.lines().map(str::to_string).collect();
    let mut offset: isize = 0;
    for hunk in &patch.hunks {
        if hunk.old_count == 0 {
            // Pure insertion after `old_start`.
            let position = ((hunk.old_start as isize + offset).max(0) as usize).min(lines.len());
            let mut insert_at = position;
            for (marker, line) in &hunk.lines {
                if *marker == '+' {
                    lines.insert(insert_at, line.clone());
                    insert_at += 1;
                }
            }
            offset += (insert_at - position) as isize;
            continue;
        }
        let start = hunk.old_start.saturating_sub(1);
        let start = (start as isize + offset).max(0) as usize;
        let old_lines: Vec<&(char, String)> = hunk
            .lines
            .iter()
            .filter(|(marker, _)| *marker == ' ' || *marker == '-')
            .collect();
        if start + old_lines.len() > lines.len() {
            return Err(TvError::Tool(format!(
                "hunk at line {} exceeds {} ({} lines)",
                hunk.old_start,
                patch.path,
                lines.len()
            )));
        }
        for (index, (_, expected)) in old_lines.iter().enumerate() {
            if lines[start + index] != *expected {
                return Err(TvError::Tool(format!(
                    "patch context mismatch at {}:{}: expected {:?}, found {:?}; re-read the file",
                    patch.path,
                    start + index + 1,
                    expected,
                    lines[start + index]
                )));
            }
        }
        let mut output: Vec<String> = Vec::new();
        let mut consumed = 0usize;
        for (marker, line) in &hunk.lines {
            match marker {
                ' ' => {
                    output.push(lines[start + consumed].clone());
                    consumed += 1;
                }
                '-' => consumed += 1,
                '+' => output.push(line.clone()),
                _ => {}
            }
        }
        let end = start + consumed;
        offset += output.len() as isize - consumed as isize;
        lines.splice(start..end, output);
    }
    let mut out = lines.join(newline);
    if had_trailing {
        out.push_str(newline);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_and_tolerant_replacement() {
        let text = "alpha\n  beta\n";
        assert_eq!(
            replace_anchored(text, "  beta", "gamma", false).unwrap(),
            "alpha\ngamma\n"
        );
        assert_eq!(
            replace_anchored(text, "beta", "gamma", false).unwrap(),
            "alpha\n  gamma\n"
        );
        assert!(replace_anchored(text, "zzz", "q", false).is_err());
    }

    #[test]
    fn ambiguous_replacement_is_rejected() {
        let text = "x\nx\n";
        let error = replace_anchored(text, "x", "y", false).unwrap_err();
        assert!(error.to_string().contains("matches 2"));
    }

    #[test]
    fn line_hashes_guard_stale_ranges() {
        let text = "one\ntwo\nthree\n";
        let edits = [LineEdit {
            start_line: 2,
            end_line: 2,
            new_text: "TWO".into(),
            expected_hashes: vec![line_hash("two")],
        }];
        assert_eq!(apply_line_edits(text, &edits).unwrap(), "one\nTWO\nthree\n");
        let stale = [LineEdit {
            start_line: 2,
            end_line: 2,
            new_text: "TWO".into(),
            expected_hashes: vec![line_hash("changed")],
        }];
        assert!(apply_line_edits(text, &stale).is_err());
    }

    #[test]
    fn applies_multi_hunk_unified_diff() {
        let diff = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,3 +1,3 @@\n fn a() {}\n-fn b() {}\n+fn beta() {}\n fn c() {}\n@@ -10,2 +10,3 @@\n line\n+added\n end\n";
        let patches = parse_unified_diff(diff).unwrap();
        assert_eq!(patches.len(), 1);
        let original = (1..=12)
            .map(|index| match index {
                1 => "fn a() {}".to_string(),
                2 => "fn b() {}".to_string(),
                3 => "fn c() {}".to_string(),
                10 => "line".to_string(),
                11 => "end".to_string(),
                _ => format!("filler-{index}"),
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let applied = apply_file_patch(Some(&original), &patches[0]).unwrap();
        assert!(applied.contains("fn beta() {}"));
        assert!(applied.contains("line\nadded\nend"));
    }

    #[test]
    fn rejects_patch_with_wrong_context() {
        let diff = "--- a/x\n+++ b/x\n@@ -1,1 +1,1 @@\n-left\n+right\n";
        let patches = parse_unified_diff(diff).unwrap();
        assert!(apply_file_patch(Some("different\n"), &patches[0]).is_err());
    }

    #[test]
    fn creates_a_new_file_from_dev_null() {
        let diff = "--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,2 @@\n+hello\n+world\n";
        let patches = parse_unified_diff(diff).unwrap();
        assert_eq!(
            apply_file_patch(None, &patches[0]).unwrap(),
            "hello\nworld\n"
        );
    }

    #[test]
    fn atomic_write_detects_stale_hash() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("a.txt");
        std::fs::write(&path, "old").unwrap();
        let good = sha256_hex(b"old");
        atomic_write(&path, "new", Some(&good)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert!(atomic_write(&path, "again", Some(&good)).is_err());
    }
}
