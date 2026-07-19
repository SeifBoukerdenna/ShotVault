//! What the vault adds up to: counts by app, by day, and where the space went.
//!
//! A pure function over the entries, so the shape of the report is testable and
//! the same summary can be rendered to a terminal or to a page.

use std::collections::BTreeMap;

use crate::index::IndexEntry;

/// Bars in the by-app chart. Beyond this the tail is summarised as "others",
/// which keeps the report readable on a vault with fifty apps in it.
const TOP_APPS: usize = 8;

/// Width of the longest bar, in characters.
const BAR_WIDTH: usize = 28;

/// Everything the report needs, counted once.
pub struct Summary {
    pub total: usize,
    pub pinned: usize,
    pub without_text: usize,
    pub bytes: u64,
    pub missing_files: usize,
    /// App name to count, most first.
    pub by_app: Vec<(String, usize)>,
    /// Day (`YYYY-MM-DD`, local) to count, oldest first.
    pub by_day: BTreeMap<String, usize>,
    pub tags: Vec<(String, usize)>,
    pub first: Option<chrono::DateTime<chrono::Local>>,
    pub last: Option<chrono::DateTime<chrono::Local>>,
}

/// Counts everything in one pass over the entries.
pub fn summarise(entries: &[IndexEntry]) -> String {
    render(&collect(entries))
}

/// The counting, separated from the rendering so both can be tested.
pub fn collect(entries: &[IndexEntry]) -> Summary {
    let mut by_app: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_day: BTreeMap<String, usize> = BTreeMap::new();
    let mut tags: BTreeMap<String, usize> = BTreeMap::new();

    let mut bytes = 0u64;
    let mut missing_files = 0usize;
    let mut pinned = 0usize;
    let mut without_text = 0usize;

    for entry in entries {
        let app = entry
            .app_name
            .clone()
            .unwrap_or_else(|| String::from("Unknown"));
        *by_app.entry(app).or_default() += 1;

        let day = entry
            .timestamp
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d")
            .to_string();
        *by_day.entry(day).or_default() += 1;

        for tag in &entry.tags {
            *tags.entry(tag.clone()).or_default() += 1;
        }

        if entry.pinned {
            pinned += 1;
        }

        if entry.text.is_empty() {
            without_text += 1;
        }

        // A missing file is worth counting rather than skipping: it is the
        // symptom of a vault someone has been moving things around in, and the
        // number is the prompt to run `rebuild`.
        match std::fs::metadata(&entry.current_path) {
            Ok(metadata) => bytes += metadata.len(),
            Err(_) => missing_files += 1,
        }
    }

    let mut by_app: Vec<(String, usize)> = by_app.into_iter().collect();
    by_app.sort_by(|(left_app, left), (right_app, right)| {
        right.cmp(left).then(left_app.cmp(right_app))
    });

    let mut tags: Vec<(String, usize)> = tags.into_iter().collect();
    tags.sort_by(|(left_tag, left), (right_tag, right)| {
        right.cmp(left).then(left_tag.cmp(right_tag))
    });

    let timestamps: Vec<chrono::DateTime<chrono::Local>> = entries
        .iter()
        .map(|entry| entry.timestamp.with_timezone(&chrono::Local))
        .collect();

    Summary {
        total: entries.len(),
        pinned,
        without_text,
        bytes,
        missing_files,
        by_app,
        by_day,
        tags,
        first: timestamps.iter().min().copied(),
        last: timestamps.iter().max().copied(),
    }
}

/// Every day from the first capture to the last, including the empty ones.
///
/// [`Summary::by_day`] only holds days that have something in them, so charting
/// it directly draws a quiet week as no gap at all — five bars side by side,
/// whether they were five consecutive days or spread over two months. The shape
/// of *when* you take screenshots is the interesting part of the chart, and that
/// shape only exists if the empty days take up room.
///
/// Capped at [`CHART_DAYS`], keeping the most recent, so a two-year-old vault
/// produces a readable chart rather than seven hundred hairlines.
pub fn daily_series(summary: &Summary) -> Vec<(chrono::NaiveDate, usize)> {
    let parse = |day: &String| chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok();

    let Some(first) = summary.by_day.keys().filter_map(parse).min() else {
        return Vec::new();
    };
    let Some(last) = summary.by_day.keys().filter_map(parse).max() else {
        return Vec::new();
    };

    let mut series = Vec::new();
    let mut day = first;

    while day <= last {
        let count = summary
            .by_day
            .get(&day.format("%Y-%m-%d").to_string())
            .copied()
            .unwrap_or(0);

        series.push((day, count));

        let Some(next) = day.succ_opt() else { break };
        day = next;
    }

    // Trimmed from the front: the recent end is the one worth seeing.
    if series.len() > CHART_DAYS {
        series.drain(..series.len() - CHART_DAYS);
    }

    series
}

/// The most days the chart will draw.
const CHART_DAYS: usize = 60;

/// A human-readable size, to one decimal where it helps.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [(&str, u64); 4] = [
        ("GB", 1024 * 1024 * 1024),
        ("MB", 1024 * 1024),
        ("KB", 1024),
        ("B", 1),
    ];

    for (label, size) in UNITS {
        if bytes >= size {
            let value = bytes as f64 / size as f64;
            return if value >= 10.0 || size == 1 {
                format!("{value:.0} {label}")
            } else {
                format!("{value:.1} {label}")
            };
        }
    }

    String::from("0 B")
}

fn render(summary: &Summary) -> String {
    let mut out = String::new();

    let span = match (summary.first, summary.last) {
        (Some(first), Some(last)) if first.date_naive() != last.date_naive() => {
            format!(
                "  ·  {} to {}",
                first.format("%b %-d"),
                last.format("%b %-d, %Y")
            )
        }
        (Some(first), _) => format!("  ·  {}", first.format("%b %-d, %Y")),
        _ => String::new(),
    };

    out.push_str(&format!(
        "\n  {} screenshots  ·  {}{span}\n\n",
        summary.total,
        human_bytes(summary.bytes)
    ));

    let most = summary
        .by_app
        .first()
        .map(|(_, count)| *count)
        .unwrap_or(1)
        .max(1);

    for (app, count) in summary.by_app.iter().take(TOP_APPS) {
        let filled = (count * BAR_WIDTH).div_ceil(most).max(1);
        out.push_str(&format!("  {app:<20} {count:>4}  {}\n", "█".repeat(filled)));
    }

    if summary.by_app.len() > TOP_APPS {
        let rest: usize = summary.by_app.iter().skip(TOP_APPS).map(|(_, n)| n).sum();
        out.push_str(&format!(
            "  {:<20} {rest:>4}\n",
            format!("{} others", summary.by_app.len() - TOP_APPS)
        ));
    }

    out.push('\n');

    if let Some((day, count)) = summary.by_day.iter().max_by_key(|(_, count)| **count) {
        out.push_str(&format!("  busiest day          {day}  ({count})\n"));
    }

    out.push_str(&format!(
        "  days with captures   {}\n",
        summary.by_day.len()
    ));
    out.push_str(&format!("  pinned               {}\n", summary.pinned));
    out.push_str(&format!(
        "  with no text         {}\n",
        summary.without_text
    ));

    if summary.missing_files > 0 {
        out.push_str(&format!(
            "  missing files        {}  (run `shotvault rebuild`)\n",
            summary.missing_files
        ));
    }

    if !summary.tags.is_empty() {
        out.push('\n');
        let labels: Vec<String> = summary
            .tags
            .iter()
            .map(|(tag, count)| format!("{tag} ({count})"))
            .collect();
        out.push_str(&format!("  tags                 {}\n", labels.join(", ")));
    }

    out
}

/// The same summary as a standalone HTML page.
///
/// Self-contained on purpose — no stylesheet, no script, no network — so it can
/// be opened from anywhere, mailed to yourself, or kept as a snapshot of what the
/// vault looked like on a given day.
pub fn to_html(entries: &[IndexEntry]) -> String {
    let summary = collect(entries);

    let mut page = String::with_capacity(8 * 1024);
    page.push_str(HEAD);

    page.push_str("<main>");
    page.push_str(&header(&summary));
    page.push_str(&figures(&summary));
    page.push_str(&by_app(&summary));
    page.push_str(&by_day(&summary));
    page.push_str(&tag_section(&summary));
    page.push_str(&footer(&summary));
    page.push_str("</main>");

    page
}

/// The title block: what this is, and the span it covers.
fn header(summary: &Summary) -> String {
    let span = match (summary.first, summary.last) {
        (Some(first), Some(last)) if first.date_naive() == last.date_naive() => {
            first.format("%-d %B %Y").to_string()
        }
        (Some(first), Some(last)) => format!(
            "{} – {}",
            first.format("%-d %b %Y"),
            last.format("%-d %b %Y")
        ),
        _ => String::from("Nothing captured yet"),
    };

    format!(
        "<header><h1>ShotVault</h1><p class=span>{}</p></header>",
        escape(&span)
    )
}

/// The row of headline numbers, as cards.
fn figures(summary: &Summary) -> String {
    // Reads as an average over the days the vault actually spans, not over the
    // days something happened — "3 a day on the days I took any" is a number
    // that flatters itself.
    let span_days = daily_series(summary).len().max(1);
    let per_day = summary.total as f64 / span_days as f64;

    let cards = [
        (summary.total.to_string(), "Screenshots"),
        (human_bytes(summary.bytes), "On disk"),
        (summary.by_day.len().to_string(), "Active days"),
        (format!("{per_day:.1}"), "Per day"),
        (summary.pinned.to_string(), "Pinned"),
        (summary.without_text.to_string(), "No text found"),
    ];

    let tiles: String = cards
        .iter()
        .map(|(value, label)| {
            format!(
                "<div class=tile><div class=value>{}</div><div class=label>{}</div></div>",
                escape(value),
                escape(label)
            )
        })
        .collect();

    format!("<section class=tiles>{tiles}</section>")
}

/// The per-app breakdown, as a grouped list with a bar behind each row.
fn by_app(summary: &Summary) -> String {
    if summary.by_app.is_empty() {
        return String::new();
    }

    // The tail is folded into one row rather than dropped: a vault with fifty
    // apps in it should still add up to the total on the card above.
    let (shown, rest) = summary.by_app.split_at(TOP_APPS.min(summary.by_app.len()));
    let others: usize = rest.iter().map(|(_, count)| count).sum();

    // The folded row can be larger than any single app it stands for — eight
    // apps with one each fold into a row of eight — so the scale has to know
    // about it. Without this that row's bar overflows and is clipped to the same
    // length as a row a quarter its size.
    let most = shown
        .first()
        .map(|(_, count)| *count)
        .unwrap_or(1)
        .max(others)
        .max(1);

    let total = summary.total.max(1);
    let mut rows = String::new();

    for (app, count) in shown {
        rows.push_str(&app_row(app, *count, most, total));
    }

    if others > 0 {
        rows.push_str(&app_row(
            &format!(
                "{} more app{}",
                rest.len(),
                if rest.len() == 1 { "" } else { "s" }
            ),
            others,
            most,
            total,
        ));
    }

    format!("<h2>By app</h2><section class=group>{rows}</section>")
}

/// One app's row: name, proportional bar, count and share.
fn app_row(app: &str, count: usize, most: usize, total: usize) -> String {
    // Against the busiest app rather than the total, so the longest bar always
    // fills the row — a chart where every bar is short because one app has 60%
    // wastes the width it has.
    let width = (count as f64 / most as f64 * 100.0).max(2.0);
    let share = count as f64 / total as f64 * 100.0;

    format!(
        "<div class=row>\
           <div class=name title=\"{name}\">{name}</div>\
           <div class=track><div class=fill style=\"width:{width:.1}%\"></div></div>\
           <div class=count>{count}</div>\
           <div class=share>{share:.0}%</div>\
         </div>",
        name = escape(app),
    )
}

/// The activity chart: one column per day across the whole span.
fn by_day(summary: &Summary) -> String {
    let series = daily_series(summary);

    if series.is_empty() {
        return String::new();
    }

    let busiest = series
        .iter()
        .map(|(_, count)| *count)
        .max()
        .unwrap_or(1)
        .max(1);

    // A label on every column is unreadable past a fortnight, so they thin out
    // to roughly eight across whatever the span turns out to be.
    let label_every = (series.len() / 8).max(1);

    let mut columns = String::new();

    for (position, (day, count)) in series.iter().enumerate() {
        let height =
            (*count as f64 / busiest as f64 * 100.0).max(if *count > 0 { 4.0 } else { 0.0 });

        // The last column is worth labelling — it is the one a reader looks for
        // — but only when the run of columns since the previous label is long
        // enough to fit one. Otherwise the two print on top of each other at the
        // right edge, which is how "26 Aug27 Aug" happens.
        let last = position + 1 == series.len();
        let since_previous_label = (series.len() - 1) % label_every;
        let room_for_one_more = label_every == 1 || since_previous_label >= 2;

        let label = if position % label_every == 0 || (last && room_for_one_more) {
            format!("<div class=tick>{}</div>", day.format("%-d %b"))
        } else {
            String::from("<div class=tick></div>")
        };

        let plural = if *count == 1 { "" } else { "s" };

        columns.push_str(&format!(
            "<div class=\"col{empty}\" title=\"{date}: {count} screenshot{plural}\">\
               <div class=colbar><div class=colfill style=\"height:{height:.1}%\"></div></div>\
               {label}\
             </div>",
            empty = if *count == 0 { " quiet" } else { "" },
            date = day.format("%A %-d %B"),
        ));
    }

    // Gridlines behind the columns, so a bar's height can be read rather than
    // only compared. Three is enough to place a value without becoming a table.
    let peak = format!(
        "<div class=gridline style=\"bottom:100%\"><span>{busiest}</span></div>\
         <div class=gridline style=\"bottom:50%\"><span>{}</span></div>\
         <div class=gridline style=\"bottom:0\"><span>0</span></div>",
        busiest.div_ceil(2)
    );

    format!(
        "<h2>Activity</h2>\
         <section class=\"group chart\">\
           <div class=plot>{peak}<div class=cols>{columns}</div></div>\
         </section>"
    )
}

/// The tags, as chips.
fn tag_section(summary: &Summary) -> String {
    if summary.tags.is_empty() {
        return String::from(
            "<h2>Tags</h2><section class=group><p class=empty>\
             No tags yet. Add one with <code>shotvault tag 1 receipt</code>, \
             or press ⌘P in the gallery to pin instead.</p></section>",
        );
    }

    let chips: String = summary
        .tags
        .iter()
        .map(|(tag, count)| {
            format!(
                "<li>{}<span class=chipcount>{count}</span></li>",
                escape(tag)
            )
        })
        .collect();

    format!("<h2>Tags</h2><section class=group><ul class=chips>{chips}</ul></section>")
}

/// The footer, plus the one warning worth surfacing.
fn footer(summary: &Summary) -> String {
    // Missing files are the symptom of a vault someone has moved things around
    // in, and the report is where a person would notice. Silence about it would
    // make the totals above quietly wrong.
    let warning = if summary.missing_files > 0 {
        format!(
            "<div class=notice><strong>{} file{} missing.</strong> \
             Entries point at images that are no longer there. \
             Run <code>shotvault rebuild</code> to re-scan the vault.</div>",
            summary.missing_files,
            if summary.missing_files == 1 {
                " is"
            } else {
                "s are"
            }
        )
    } else {
        String::new()
    };

    format!(
        "{warning}<footer>Generated by ShotVault on {}. \
         Everything stayed on this Mac.</footer>",
        chrono::Local::now().format("%-d %B %Y at %H:%M")
    )
}

/// The document head, styles included.
///
/// Held apart from the body so the CSS is readable as CSS, rather than as a
/// format string with every brace doubled.
const HEAD: &str = r#"<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>ShotVault — Statistics</title>
<style>
:root {
  color-scheme: light dark;
  --bg: #f5f5f7;
  --card: #ffffff;
  --ink: #1d1d1f;
  --dim: #86868b;
  --line: rgba(0,0,0,.08);
  --accent: #007aff;
  --track: rgba(0,0,0,.06);
  --quiet: rgba(0,0,0,.05);
  --shadow: 0 1px 3px rgba(0,0,0,.06), 0 0 0 .5px rgba(0,0,0,.04);
  --notice: #fff4e5;
  --notice-ink: #8a5200;
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #1c1c1e;
    --card: #2c2c2e;
    --ink: #f5f5f7;
    --dim: #98989d;
    --line: rgba(255,255,255,.1);
    --accent: #0a84ff;
    --track: rgba(255,255,255,.09);
    --quiet: rgba(255,255,255,.06);
    --shadow: none;
    --notice: #3a2a12;
    --notice-ink: #ffd08a;
  }
}
* { box-sizing: border-box; }
body {
  margin: 0;
  padding: 56px 24px 72px;
  background: var(--bg);
  color: var(--ink);
  font: 14px/1.45 -apple-system, BlinkMacSystemFont, "SF Pro Text", "Helvetica Neue", system-ui, sans-serif;
  -webkit-font-smoothing: antialiased;
}
main { max-width: 720px; margin: 0 auto; }
header { margin-bottom: 28px; }
h1 {
  margin: 0;
  font-size: 34px;
  font-weight: 700;
  letter-spacing: -.022em;
  font-family: -apple-system, BlinkMacSystemFont, "SF Pro Display", system-ui, sans-serif;
}
.span { margin: 4px 0 0; color: var(--dim); font-size: 15px; }
h2 {
  margin: 34px 0 10px 14px;
  font-size: 13px;
  font-weight: 600;
  color: var(--dim);
  letter-spacing: -.005em;
}
.group {
  background: var(--card);
  border-radius: 12px;
  box-shadow: var(--shadow);
  overflow: hidden;
}
/* Headline numbers */
.tiles {
  display: grid;
  /* Three across, two down. `auto-fit` left the sixth tile alone on a second
     row, which reads as something having gone wrong rather than as a layout. */
  grid-template-columns: repeat(3, 1fr);
  gap: 10px;
}
.tile {
  background: var(--card);
  border-radius: 12px;
  box-shadow: var(--shadow);
  padding: 14px 16px 13px;
}
.value {
  font-size: 26px;
  font-weight: 600;
  letter-spacing: -.02em;
  font-variant-numeric: tabular-nums;
  font-family: -apple-system, BlinkMacSystemFont, "SF Pro Display", system-ui, sans-serif;
  /* "582 KB" breaking after the number strands the unit on its own line and
     pushes every other tile out of alignment. */
  white-space: nowrap;
}
.label { margin-top: 1px; color: var(--dim); font-size: 12px; }
/* Per-app rows */
.row {
  display: grid;
  grid-template-columns: minmax(84px, 148px) 1fr auto auto;
  align-items: center;
  gap: 12px;
  padding: 10px 16px;
  border-top: .5px solid var(--line);
}
.row:first-child { border-top: 0; }
.name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.track { height: 7px; background: var(--track); border-radius: 4px; overflow: hidden; }
.fill { height: 100%; background: var(--accent); border-radius: 4px; }
.count { font-variant-numeric: tabular-nums; min-width: 2ch; text-align: right; }
.share {
  color: var(--dim);
  font-variant-numeric: tabular-nums;
  min-width: 4ch;
  text-align: right;
  font-size: 13px;
}
/* Activity chart */
.chart { padding: 18px 16px 12px; }
.plot { position: relative; padding-left: 30px; }
.gridline {
  position: absolute;
  left: 0; right: 0;
  border-top: .5px solid var(--line);
  height: 0;
}
.gridline span {
  position: absolute;
  left: 0;
  top: -.65em;
  font-size: 11px;
  color: var(--dim);
  font-variant-numeric: tabular-nums;
}
/* Capped, so a vault four days old draws four slim bars rather than four slabs
   a quarter of the width each — and left-aligned, because bars floating in the
   middle of the plot have visibly come away from the axis they are measured
   against. */
.cols { display: flex; align-items: flex-end; gap: 3px; height: 116px; }
.col { flex: 1 1 0; min-width: 0; max-width: 44px; display: flex; flex-direction: column; height: 100%; }
.colbar { flex: 1; display: flex; align-items: flex-end; }
.colfill {
  width: 100%;
  background: var(--accent);
  border-radius: 3px 3px 0 0;
  min-height: 0;
}
/* A day with nothing on it still takes up its share of the width — that is
   what makes a quiet week read as a gap instead of vanishing. */
.col.quiet .colbar::after {
  content: "";
  width: 100%;
  height: 2px;
  background: var(--quiet);
  border-radius: 2px;
}
.tick {
  height: 16px;
  padding-top: 5px;
  font-size: 10px;
  color: var(--dim);
  text-align: center;
  white-space: nowrap;
  overflow: visible;
}
/* Tags */
.chips { list-style: none; margin: 0; padding: 14px 16px; display: flex; flex-wrap: wrap; gap: 7px; }
.chips li {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  background: var(--track);
  border-radius: 999px;
  padding: 4px 11px;
  font-size: 13px;
}
.chipcount { color: var(--dim); font-variant-numeric: tabular-nums; }
.empty { margin: 0; padding: 14px 16px; color: var(--dim); }
code {
  font-family: ui-monospace, "SF Mono", Menlo, monospace;
  font-size: .92em;
  background: var(--track);
  padding: 1px 5px;
  border-radius: 4px;
}
.notice {
  margin-top: 22px;
  padding: 12px 16px;
  border-radius: 10px;
  background: var(--notice);
  color: var(--notice-ink);
  font-size: 13px;
}
.notice code { background: rgba(0,0,0,.06); }
footer { margin-top: 26px; color: var(--dim); font-size: 12px; text-align: center; }
@media (max-width: 520px) {
  .tiles { grid-template-columns: repeat(2, 1fr); }
  .row { grid-template-columns: minmax(70px, 1fr) 2fr auto auto; gap: 8px; }
}
</style>
"#;

/// The four characters that would otherwise let an app name or a tag break out
/// of the markup. Screenshots come from apps we did not write, and a tag is
/// whatever the user typed.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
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
            current_path: PathBuf::from("/nowhere/Screenshot.png"),
            app_name: Some(String::from(app)),
            bundle_id: None,
            pinned: false,
            tags: Vec::new(),
            text: text.iter().map(|line| line.to_string()).collect(),
        }
    }

    #[test]
    fn counts_by_app_most_first() {
        let entries = vec![
            entry("Code", 0, &["a"]),
            entry("Code", 1, &["b"]),
            entry("Safari", 0, &["c"]),
        ];

        let summary = collect(&entries);
        assert_eq!(summary.by_app[0], (String::from("Code"), 2));
        assert_eq!(summary.by_app[1], (String::from("Safari"), 1));
    }

    #[test]
    fn counts_entries_with_no_text() {
        let entries = vec![entry("Code", 0, &[]), entry("Code", 0, &["something"])];
        assert_eq!(collect(&entries).without_text, 1);
    }

    /// A path that does not exist is the common case in tests, and the count is
    /// what tells a real user to rebuild.
    #[test]
    fn counts_missing_files() {
        let entries = vec![entry("Code", 0, &["a"])];
        assert_eq!(collect(&entries).missing_files, 1);
    }

    #[test]
    fn groups_by_local_day() {
        let entries = vec![entry("Code", 0, &["a"]), entry("Code", 5, &["b"])];
        assert_eq!(collect(&entries).by_day.len(), 2);
    }

    #[test]
    fn sizes_read_the_way_people_write_them() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1024), "1.0 KB");
        assert_eq!(human_bytes(1024 * 1024 * 3 / 2), "1.5 MB");
        assert_eq!(human_bytes(1024 * 1024 * 1024 * 12), "12 GB");
    }

    #[test]
    fn the_daily_series_fills_the_empty_days() {
        // Two captures a week apart: the chart has to show the six quiet days
        // between them, or the gap disappears.
        let summary = collect(&[entry("Chrome", 7, &[]), entry("Chrome", 0, &[])]);
        let series = daily_series(&summary);

        assert_eq!(series.len(), 8, "both ends plus the six days between");
        assert_eq!(series.first().map(|(_, count)| *count), Some(1));
        assert_eq!(series.last().map(|(_, count)| *count), Some(1));
        assert!(
            series[1..7].iter().all(|(_, count)| *count == 0),
            "the days between are present and empty"
        );
    }

    #[test]
    fn the_daily_series_of_one_day_is_one_bar() {
        let summary = collect(&[entry("Chrome", 0, &[]), entry("Safari", 0, &[])]);
        let series = daily_series(&summary);

        assert_eq!(series.len(), 1);
        assert_eq!(series[0].1, 2);
    }

    #[test]
    fn an_empty_vault_charts_nothing() {
        assert!(daily_series(&collect(&[])).is_empty());
    }

    /// A long-lived vault must not draw one bar per day since the beginning.
    #[test]
    fn the_daily_series_keeps_only_the_recent_end() {
        let summary = collect(&[entry("Chrome", 400, &[]), entry("Chrome", 0, &[])]);
        let series = daily_series(&summary);

        assert_eq!(series.len(), CHART_DAYS);
        assert_eq!(
            series.last().map(|(_, count)| *count),
            Some(1),
            "the newest day survives the trim"
        );
    }

    #[test]
    fn an_empty_vault_does_not_divide_by_zero() {
        let summary = collect(&[]);
        assert_eq!(summary.total, 0);
        let _ = render(&summary);
    }
}
