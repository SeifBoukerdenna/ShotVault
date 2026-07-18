//! Getting the index back out in a format something else can read.
//!
//! The index is a plain JSONL file on disk, so this is not about access — it is
//! about leaving. A vault you cannot take with you is a vault you are locked
//! into, and the honest way to say "your screenshots are yours" is to ship the
//! command that hands them over.
//!
//! Every format here is derived purely from the entries, with no I/O, so the
//! shapes are testable without a vault behind them.

use crate::display;
use crate::index::IndexEntry;

/// The formats `export` can write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// A JSON array — the index, re-shaped for something that expects a document
    /// rather than a stream of lines.
    Json,

    /// One row per screenshot, for a spreadsheet.
    Csv,

    /// A table, for pasting into notes or an issue.
    Markdown,
}

impl Format {
    /// The extension a file of this format should have.
    pub fn extension(self) -> &'static str {
        match self {
            Format::Json => "json",
            Format::Csv => "csv",
            Format::Markdown => "md",
        }
    }

    /// The format a flag names, or `None` if the flag is not one.
    pub fn from_flag(flag: &str) -> Option<Self> {
        match flag {
            "--json" => Some(Format::Json),
            "--csv" => Some(Format::Csv),
            "--markdown" | "--md" => Some(Format::Markdown),
            _ => None,
        }
    }
}

/// Renders `entries` in `format`, newest first.
///
/// Newest first because that is the order every other view uses, and an export
/// that disagreed with the listing it was made from would be read as a bug.
pub fn render(entries: &[IndexEntry], format: Format) -> String {
    let mut newest_first: Vec<&IndexEntry> = entries.iter().collect();
    newest_first.sort_by_key(|entry| std::cmp::Reverse(entry.timestamp));

    match format {
        Format::Json => json(&newest_first),
        Format::Csv => csv(&newest_first),
        Format::Markdown => markdown(&newest_first),
    }
}

/// The entries as a pretty-printed JSON array.
///
/// Serialised from the same struct the index uses, so an export round-trips: the
/// array's elements are exactly the lines of `index.jsonl`.
fn json(entries: &[&IndexEntry]) -> String {
    // The entries came out of `serde_json` in the first place, so re-serialising
    // them cannot fail on any value that reached here. An empty array is still a
    // better outcome than a panic if that ever stops being true.
    serde_json::to_string_pretty(entries).unwrap_or_else(|_| String::from("[]"))
}

/// One header row, then one row per screenshot.
fn csv(entries: &[&IndexEntry]) -> String {
    let mut out = String::from("timestamp,app,bundle_id,original_name,path,pinned,tags,text\n");

    for entry in entries {
        let row = [
            entry.timestamp.to_rfc3339(),
            entry.app_name.clone().unwrap_or_default(),
            entry.bundle_id.clone().unwrap_or_default(),
            entry.original_name.clone(),
            entry.current_path.display().to_string(),
            entry.pinned.to_string(),
            entry.tags.join(" "),
            display::joined_text(entry),
        ];

        out.push_str(&row.map(|field| quote(&field)).join(","));
        out.push('\n');
    }

    out
}

/// One CSV field, quoted the way RFC 4180 asks for.
///
/// Everything is quoted rather than only the fields that need it. OCR text is
/// arbitrary content off a stranger's screen — it contains commas, quotes and
/// newlines as a matter of course — and a rule that only quotes sometimes is a
/// rule with a case nobody tested. Doubling an inner quote is how a quote is
/// escaped in CSV; a backslash is not.
fn quote(field: &str) -> String {
    format!("\"{}\"", field.replace('"', "\"\""))
}

/// A Markdown table, with the text previewed rather than dumped.
///
/// The full text of one screenshot can be thousands of characters, and a table
/// cell holding it is unreadable in every renderer. Markdown is the format for
/// looking at; JSON and CSV are the formats for keeping.
fn markdown(entries: &[&IndexEntry]) -> String {
    let mut out = String::from("# ShotVault export\n\n");

    out.push_str(&format!(
        "{} screenshot{}, newest first.\n\n",
        entries.len(),
        if entries.len() == 1 { "" } else { "s" }
    ));

    out.push_str("| When | App | Tags | Text |\n|---|---|---|---|\n");

    for entry in entries {
        out.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            entry
                .timestamp
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M"),
            escape(entry.app_name.as_deref().unwrap_or("—")),
            escape(&entry.tags.join(", ")),
            escape(&display::preview(
                &display::joined_text(entry),
                PREVIEW_CHARS
            )),
        ));
    }

    out
}

/// Characters of recognised text a Markdown row shows.
const PREVIEW_CHARS: usize = 80;

/// Makes `text` safe inside a table cell.
///
/// A `|` in the OCR text would open a column that is not there and shift every
/// cell after it; the backslash form is what Markdown renderers accept inside a
/// table.
fn escape(text: &str) -> String {
    text.replace('|', "\\|")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn entry(app: &str, days_ago: i64, text: &[&str]) -> IndexEntry {
        IndexEntry {
            id: uuid::Uuid::new_v4(),
            timestamp: chrono::Utc::now() - chrono::Duration::days(days_ago),
            original_name: String::from("Screenshot.png"),
            current_path: PathBuf::from("/Pictures/Screenshots/2026-08/shot.png"),
            app_name: Some(String::from(app)),
            bundle_id: Some(String::from("com.example.app")),
            pinned: false,
            tags: vec![String::from("receipt")],
            text: text.iter().map(|line| line.to_string()).collect(),
        }
    }

    #[test]
    fn flags_name_the_formats() {
        assert_eq!(Format::from_flag("--json"), Some(Format::Json));
        assert_eq!(Format::from_flag("--csv"), Some(Format::Csv));
        assert_eq!(Format::from_flag("--md"), Some(Format::Markdown));
        assert_eq!(Format::from_flag("--markdown"), Some(Format::Markdown));
        assert_eq!(Format::from_flag("-o"), None);
    }

    #[test]
    fn every_format_has_its_own_extension() {
        assert_eq!(Format::Json.extension(), "json");
        assert_eq!(Format::Csv.extension(), "csv");
        assert_eq!(Format::Markdown.extension(), "md");
    }

    /// The export must agree with every other view about what "first" means.
    #[test]
    fn rows_come_out_newest_first() {
        let entries = [entry("Older", 10, &[]), entry("Newer", 1, &[])];
        let csv = render(&entries, Format::Csv);

        let newer = csv.find("Newer").expect("the newer entry is present");
        let older = csv.find("Older").expect("the older entry is present");

        assert!(newer < older);
    }

    #[test]
    fn json_round_trips_back_into_entries() {
        let entries = [entry("Chrome", 1, &["hello"])];
        let json = render(&entries, Format::Json);

        let parsed: Vec<IndexEntry> = serde_json::from_str(&json).unwrap();

        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, entries[0].id);
        assert_eq!(parsed[0].text, ["hello"]);
    }

    #[test]
    fn csv_starts_with_a_header() {
        let csv = render(&[], Format::Csv);
        assert!(csv.starts_with("timestamp,app,"));
    }

    #[test]
    fn an_empty_vault_still_produces_a_valid_file() {
        assert_eq!(render(&[], Format::Json).trim(), "[]");
        assert_eq!(render(&[], Format::Csv).lines().count(), 1);
        assert!(render(&[], Format::Markdown).contains("0 screenshots"));
    }

    /// OCR text is arbitrary content off someone's screen; a comma in it must not
    /// silently become a column boundary.
    #[test]
    fn csv_quotes_a_field_containing_a_comma() {
        let csv = render(&[entry("Chrome", 1, &["a, b"])], Format::Csv);
        assert!(csv.contains("\"a, b\""), "got: {csv}");
    }

    #[test]
    fn csv_doubles_an_inner_quote() {
        let csv = render(&[entry("Chrome", 1, &["say \"hi\""])], Format::Csv);
        assert!(csv.contains("\"say \"\"hi\"\"\""), "got: {csv}");
    }

    /// Vision hands back text with the image's own line breaks in it. A raw
    /// newline inside an unquoted field would end the record early.
    #[test]
    fn csv_keeps_a_newline_inside_its_quotes() {
        let csv = render(&[entry("Chrome", 1, &["line one\nline two"])], Format::Csv);
        assert!(csv.contains("\"line one\nline two\""), "got: {csv}");
    }

    #[test]
    fn markdown_escapes_a_pipe_so_the_table_survives() {
        let markdown = render(&[entry("Chrome", 1, &["a | b"])], Format::Markdown);
        assert!(markdown.contains("a \\| b"), "got: {markdown}");
    }

    #[test]
    fn markdown_counts_one_screenshot_in_the_singular() {
        let markdown = render(&[entry("Chrome", 1, &[])], Format::Markdown);
        assert!(markdown.contains("1 screenshot,"), "got: {markdown}");
    }
}
