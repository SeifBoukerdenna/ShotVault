//! The command line: turning arguments into a [`Command`], and printing rows.
//!
//! Parsing only decides *what was asked for*. Nothing here opens a file or reads
//! the index, which is why every function below is testable on its own.

use std::path::PathBuf;

use crate::display;
use crate::export;
use crate::query::{Filter, NumberedEntry};

/// How many entries `list` shows when no count is given.
const DEFAULT_LIST_COUNT: usize = 10;

/// What to print when the arguments don't parse, and for `help`.
pub const USAGE: &str = "\
usage: shotvault <command>

  watch                 file screenshots as they land (the default)
  list [-n N]           the N most recent screenshots (default 10)
  search <term>         screenshots whose text, app or filename matches
  open <n>              open the screenshot numbered n in a listing
  reveal <n>            show it in the Finder instead
  rebuild               rebuild the index by re-scanning the vault
  doctor                report what ShotVault can see from here
  stats [--html]        counts by app and by day, or a page in your browser
  export [--csv|--md]   write the whole index out; -o <file> to choose where
  prune [--dry-run]     delete anything past the retention age
  pin <n> / unpin <n>   keep a screenshot regardless of retention
  tag <n> <label>       add a label search will match
  untag <n> <label>     remove one
  delete <n>            delete the screenshot and its entry
  version               which build this is
  help                  this message

filters, on list and search:

  --app <name>          only screenshots from apps matching <name>
  --since <days>        only screenshots taken in the last <days> days";

/// One invocation of the program, already validated.
///
/// Each variant carries exactly what running it needs, so the dispatch in `main`
/// cannot reach for an argument that was never supplied.
#[derive(Debug, PartialEq)]
pub enum Command {
    Watch,
    List {
        count: usize,
        filter: Filter,
    },
    /// Re-scan the vault and rebuild the index from the images in it.
    ///
    /// The index is disposable by design; this is what makes that true in
    /// practice rather than in principle.
    Rebuild,
    /// Print [`USAGE`].
    Help,
    /// Report what ShotVault can see from where it is running.
    Doctor,
    /// Keep a screenshot regardless of the retention rule, or stop keeping it.
    Pin {
        entry: usize,
        pinned: bool,
    },
    /// Add or remove a label that search will match.
    Tag {
        entry: usize,
        tag: String,
        adding: bool,
    },
    /// Delete a screenshot and its entry.
    Delete {
        entry: usize,
    },
    /// Counts by app and by day, and where the space is going.
    ///
    /// `as_page` writes a self-contained HTML report and opens it instead of
    /// printing to the terminal.
    Stats {
        as_page: bool,
    },
    Search {
        term: String,
        filter: Filter,
    },
    /// Write the whole index out in a format something else can read.
    ///
    /// `path` is `None` when the user did not say where, which means stdout — so
    /// `shotvault export --csv | pbcopy` works without a temporary file.
    Export {
        format: export::Format,
        path: Option<PathBuf>,
    },
    /// Delete everything past the configured retention age.
    ///
    /// `dry_run` reports what would go without touching anything. It exists
    /// because this is the only command that destroys files the user did not name
    /// individually, and a rule someone set weeks ago deserves to be checked
    /// before it runs.
    Prune {
        dry_run: bool,
    },
    /// Print the version and quit.
    Version,
    /// A position in the listing, not an id: `open 1` is the newest screenshot.
    Open {
        entry: usize,
    },

    /// The same number, shown in the Finder rather than opened.
    Reveal {
        entry: usize,
    },
}

/// Reads a command out of the arguments, with the binary's own path already
/// stripped by the caller.
pub fn parse(args: &[String]) -> Result<Command, String> {
    // No arguments at all is the documented default: start watching. `first`
    // rather than `args[0]`, which would panic on exactly that case.
    let Some(command_name) = args.first() else {
        return Ok(Command::Watch);
    };

    let arguments = &args[1..];

    match command_name.as_str() {
        "watch" => Ok(Command::Watch),
        "rebuild" => Ok(Command::Rebuild),
        "doctor" => Ok(Command::Doctor),
        "stats" => Ok(Command::Stats {
            as_page: arguments
                .iter()
                .any(|argument| argument == "--html" || argument == "--open"),
        }),

        "pin" => Ok(Command::Pin {
            entry: parse_entry_number(arguments, "pin")?,
            pinned: true,
        }),
        "unpin" => Ok(Command::Pin {
            entry: parse_entry_number(arguments, "unpin")?,
            pinned: false,
        }),

        "tag" => parse_tag(arguments, "tag", true),
        "untag" => parse_tag(arguments, "untag", false),

        "delete" => Ok(Command::Delete {
            entry: parse_entry_number(arguments, "delete")?,
        }),
        "help" | "--help" | "-h" => Ok(Command::Help),
        "version" | "--version" | "-V" => Ok(Command::Version),
        "export" => parse_export(arguments),
        "prune" => Ok(Command::Prune {
            dry_run: arguments
                .iter()
                .any(|argument| argument == "--dry-run" || argument == "-n"),
        }),
        "list" => parse_list(arguments),
        "search" => parse_search(arguments),

        "open" => Ok(Command::Open {
            entry: parse_entry_number(arguments, "open")?,
        }),

        "reveal" => Ok(Command::Reveal {
            entry: parse_entry_number(arguments, "reveal")?,
        }),

        // A typo must not silently start a daemon.
        other => Err(format!("unknown command: {other}")),
    }
}

/// `list`, `list N`, or `list -n N`, with any filter flags already removed.
///
/// `info.md` documents the `-n` form; the bare number is accepted too because it
/// is what people type, and rejecting it would be pedantry rather than help.
fn parse_list(arguments: &[String]) -> Result<Command, String> {
    let (filter, rest) = take_filter(arguments)?;

    let count = match rest.as_slice() {
        [] => {
            return Ok(Command::List {
                count: DEFAULT_LIST_COUNT,
                filter,
            });
        }
        [flag, count] if flag == "-n" || flag == "--number" => count.clone(),
        [flag] if flag == "-n" || flag == "--number" => {
            return Err(String::from("'list -n' needs a number after it"));
        }
        [count] => count.clone(),
        _ => return Err(String::from("'list' takes at most one count")),
    };

    count
        .parse::<usize>()
        .map(|count| Command::List { count, filter })
        .map_err(|_| format!("not a number: {count}"))
}

/// `search term`, where everything left after the filter flags is one term.
///
/// Joining rather than taking `arguments[0]` means `search cargo test` works
/// without the user having to quote it.
fn parse_search(arguments: &[String]) -> Result<Command, String> {
    let (filter, rest) = take_filter(arguments)?;

    if rest.is_empty() {
        return Err(String::from("The 'search' command requires a search term."));
    }

    Ok(Command::Search {
        term: rest.join(" "),
        filter,
    })
}

/// `export`, optionally with a format flag and `-o <file>`.
///
/// JSON is the default because it is the only one of the three that round-trips:
/// an export nobody chose a format for should be the one that can be read back.
fn parse_export(arguments: &[String]) -> Result<Command, String> {
    let mut format = export::Format::Json;
    let mut path = None;

    let mut remaining = arguments.iter();
    while let Some(argument) = remaining.next() {
        if let Some(named) = export::Format::from_flag(argument) {
            format = named;
            continue;
        }

        match argument.as_str() {
            "-o" | "--output" => {
                let destination = remaining
                    .next()
                    .ok_or_else(|| String::from("'export -o' needs a file after it"))?;

                path = Some(PathBuf::from(destination));
            }
            other => return Err(format!("unknown option for 'export': {other}")),
        }
    }

    Ok(Command::Export { format, path })
}

/// Pulls `--app` and `--since` out of `arguments`, returning them and the rest.
///
/// Taken out here rather than matched positionally so a filter can appear on
/// either side of the term: `search --app Xcode error` and `search error --app
/// Xcode` are the same request, and only one of them is what someone types after
/// re-reading a listing.
fn take_filter(arguments: &[String]) -> Result<(Filter, Vec<String>), String> {
    let mut filter = Filter::default();
    let mut rest = Vec::new();

    let mut remaining = arguments.iter();
    while let Some(argument) = remaining.next() {
        match argument.as_str() {
            "--app" => {
                filter.app = Some(value_after(&mut remaining, "--app")?);
            }
            "--since" => {
                let days = value_after(&mut remaining, "--since")?;

                filter.within_days = Some(
                    days.parse::<u64>()
                        .map_err(|_| format!("'--since' wants a number of days, not {days:?}"))?,
                );
            }
            _ => rest.push(argument.clone()),
        }
    }

    Ok((filter, rest))
}

/// The argument after a flag, or an error naming the flag that wanted one.
///
/// A flag left dangling at the end of the line is a typo, not an empty value:
/// treating `search --app` as "no app in particular" would quietly return the
/// unfiltered listing the user was trying to narrow.
fn value_after<'a>(
    arguments: &mut impl Iterator<Item = &'a String>,
    flag: &str,
) -> Result<String, String> {
    arguments
        .next()
        .cloned()
        .ok_or_else(|| format!("'{flag}' needs a value after it"))
}

/// The N of `open N` and `reveal N`: the number shown against a row by `list`
/// or `search`.
fn parse_entry_number(arguments: &[String], command_name: &str) -> Result<usize, String> {
    let number = required_argument(arguments, command_name, "an entry number")?;

    number
        .parse::<usize>()
        .map_err(|_| format!("Invalid entry number: {number}"))
}

/// `tag N label`, where everything after the number is one label.
fn parse_tag(arguments: &[String], command_name: &str, adding: bool) -> Result<Command, String> {
    let entry = parse_entry_number(arguments, command_name)?;

    let rest = &arguments[1.min(arguments.len())..];
    if rest.is_empty() {
        return Err(format!("'{command_name}' needs a label after the number"));
    }

    Ok(Command::Tag {
        entry,
        tag: rest.join(" "),
        adding,
    })
}

/// The first argument, or an error naming what was missing.
fn required_argument(
    arguments: &[String],
    command_name: &str,
    expected: &str,
) -> Result<String, String> {
    arguments
        .first()
        .cloned()
        .ok_or_else(|| format!("The '{command_name}' command requires {expected}."))
}

/// The one rendering both `list` and `search` use, so a row looks the same
/// whichever command produced it.
///
/// Numbers are right-aligned to the widest in the batch so the columns after them
/// stay lined up once the listing runs past nine rows.
pub fn print_entries(rows: &[NumberedEntry]) {
    let width = rows
        .iter()
        .map(|(number, _)| number.to_string().len())
        .max()
        .unwrap_or(1);

    for (number, entry) in rows {
        println!("{number:>width$}. {}", display::row(entry));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Arguments as `main` hands them over: the binary path already stripped.
    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    #[test]
    fn no_arguments_means_watch() {
        assert_eq!(parse(&args(&[])), Ok(Command::Watch));
    }

    #[test]
    fn watch_is_also_spelled_out() {
        assert_eq!(parse(&args(&["watch"])), Ok(Command::Watch));
    }

    #[test]
    fn list_defaults_its_count() {
        assert_eq!(
            parse(&args(&["list"])),
            Ok(Command::List {
                count: DEFAULT_LIST_COUNT,
                filter: Filter::default()
            })
        );
    }

    #[test]
    fn list_takes_a_count() {
        assert_eq!(
            parse(&args(&["list", "5"])),
            Ok(Command::List {
                count: 5,
                filter: Filter::default()
            })
        );
    }

    /// The form `info.md` documents.
    #[test]
    fn list_takes_a_dash_n_count() {
        assert_eq!(
            parse(&args(&["list", "-n", "5"])),
            Ok(Command::List {
                count: 5,
                filter: Filter::default()
            })
        );
    }

    #[test]
    fn list_rejects_a_dash_n_with_nothing_after_it() {
        assert!(parse(&args(&["list", "-n"])).is_err());
    }

    #[test]
    fn help_is_a_command() {
        assert_eq!(parse(&args(&["help"])), Ok(Command::Help));
        assert_eq!(parse(&args(&["--help"])), Ok(Command::Help));
    }

    #[test]
    fn rebuild_is_a_command() {
        assert_eq!(parse(&args(&["rebuild"])), Ok(Command::Rebuild));
    }

    #[test]
    fn list_rejects_a_count_that_is_not_a_number() {
        assert!(parse(&args(&["list", "abc"])).is_err());
    }

    #[test]
    fn search_joins_the_rest_of_the_line() {
        assert_eq!(
            parse(&args(&["search", "cargo", "test"])),
            Ok(Command::Search {
                term: String::from("cargo test"),
                filter: Filter::default()
            })
        );
    }

    #[test]
    fn search_needs_a_term() {
        assert!(parse(&args(&["search"])).is_err());
    }

    #[test]
    fn open_and_reveal_need_an_entry() {
        assert!(parse(&args(&["open"])).is_err());
        assert!(parse(&args(&["reveal"])).is_err());
    }

    #[test]
    fn open_and_reveal_take_a_listing_number() {
        assert_eq!(parse(&args(&["open", "3"])), Ok(Command::Open { entry: 3 }));
        assert_eq!(
            parse(&args(&["reveal", "3"])),
            Ok(Command::Reveal { entry: 3 })
        );
    }

    #[test]
    fn open_and_reveal_reject_something_that_is_not_a_number() {
        assert!(parse(&args(&["open", "abc"])).is_err());
        assert!(parse(&args(&["reveal", "abc"])).is_err());
    }

    /// The bug that made every command start the daemon: a typo fell through to
    /// a catch-all that returned `Watch`.
    #[test]
    fn stats_takes_an_html_flag() {
        assert_eq!(
            parse(&args(&["stats"])),
            Ok(Command::Stats { as_page: false })
        );
        assert_eq!(
            parse(&args(&["stats", "--html"])),
            Ok(Command::Stats { as_page: true })
        );
    }

    #[test]
    fn pin_and_unpin_are_the_same_command() {
        assert_eq!(
            parse(&args(&["pin", "2"])),
            Ok(Command::Pin {
                entry: 2,
                pinned: true
            })
        );
        assert_eq!(
            parse(&args(&["unpin", "2"])),
            Ok(Command::Pin {
                entry: 2,
                pinned: false
            })
        );
    }

    #[test]
    fn tag_joins_the_rest_of_the_line() {
        assert_eq!(
            parse(&args(&["tag", "3", "tax", "receipt"])),
            Ok(Command::Tag {
                entry: 3,
                tag: String::from("tax receipt"),
                adding: true
            })
        );
    }

    #[test]
    fn tag_needs_a_label() {
        assert!(parse(&args(&["tag", "3"])).is_err());
    }

    #[test]
    fn delete_takes_a_number() {
        assert_eq!(
            parse(&args(&["delete", "1"])),
            Ok(Command::Delete { entry: 1 })
        );
    }

    #[test]
    fn version_is_a_command_in_every_spelling() {
        assert_eq!(parse(&args(&["version"])), Ok(Command::Version));
        assert_eq!(parse(&args(&["--version"])), Ok(Command::Version));
        assert_eq!(parse(&args(&["-V"])), Ok(Command::Version));
    }

    #[test]
    fn export_defaults_to_json_on_stdout() {
        assert_eq!(
            parse(&args(&["export"])),
            Ok(Command::Export {
                format: export::Format::Json,
                path: None
            })
        );
    }

    #[test]
    fn export_takes_a_format_and_a_destination() {
        assert_eq!(
            parse(&args(&["export", "--csv", "-o", "/tmp/shots.csv"])),
            Ok(Command::Export {
                format: export::Format::Csv,
                path: Some(PathBuf::from("/tmp/shots.csv"))
            })
        );
    }

    /// `-o` with nothing after it would otherwise write to a file named by the
    /// next flag, or to none at all.
    #[test]
    fn export_rejects_a_dangling_output_flag() {
        assert!(parse(&args(&["export", "-o"])).is_err());
    }

    #[test]
    fn export_rejects_an_option_it_does_not_know() {
        assert!(parse(&args(&["export", "--xml"])).is_err());
    }

    #[test]
    fn prune_is_a_dry_run_only_when_asked() {
        assert_eq!(
            parse(&args(&["prune"])),
            Ok(Command::Prune { dry_run: false })
        );
        assert_eq!(
            parse(&args(&["prune", "--dry-run"])),
            Ok(Command::Prune { dry_run: true })
        );
    }

    #[test]
    fn list_takes_the_filter_flags() {
        assert_eq!(
            parse(&args(&[
                "list", "-n", "5", "--app", "Xcode", "--since", "7"
            ])),
            Ok(Command::List {
                count: 5,
                filter: Filter {
                    app: Some(String::from("Xcode")),
                    within_days: Some(7),
                }
            })
        );
    }

    /// A filter may sit on either side of the term, because both are what people
    /// type — one when composing the search, one when narrowing a listing.
    #[test]
    fn a_filter_can_precede_or_follow_the_search_term() {
        let expected = Ok(Command::Search {
            term: String::from("build error"),
            filter: Filter {
                app: Some(String::from("Xcode")),
                within_days: None,
            },
        });

        assert_eq!(
            parse(&args(&["search", "--app", "Xcode", "build", "error"])),
            expected
        );
        assert_eq!(
            parse(&args(&["search", "build", "error", "--app", "Xcode"])),
            expected
        );
    }

    /// The filter must not be swallowed into the term, leaving a search for a
    /// phrase nobody's screenshots contain.
    #[test]
    fn filter_flags_are_not_part_of_the_search_term() {
        let Ok(Command::Search { term, .. }) = parse(&args(&["search", "error", "--since", "3"]))
        else {
            panic!("search with a filter parses");
        };

        assert_eq!(term, "error");
    }

    #[test]
    fn a_search_that_is_only_filters_is_an_error() {
        assert!(parse(&args(&["search", "--app", "Xcode"])).is_err());
    }

    #[test]
    fn since_wants_a_number() {
        assert!(parse(&args(&["list", "--since", "lately"])).is_err());
    }

    #[test]
    fn a_filter_flag_with_nothing_after_it_is_an_error() {
        assert!(parse(&args(&["list", "--app"])).is_err());
        assert!(parse(&args(&["list", "--since"])).is_err());
    }

    #[test]
    fn an_unknown_command_is_an_error() {
        assert!(parse(&args(&["serach", "foo"])).is_err());
    }
}
