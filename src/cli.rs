//! The command line: turning arguments into a [`Command`], and printing rows.
//!
//! Parsing only decides *what was asked for*. Nothing here opens a file or reads
//! the index, which is why every function below is testable on its own.

use crate::display;
use crate::query::{Filter, NumberedEntry};

/// How many entries `list` shows when no count is given.
const DEFAULT_LIST_COUNT: usize = 10;

/// What to print when the arguments don't parse, and for `help`.
pub const USAGE: &str = "\
usage: shotvault <command>

  watch                 file screenshots as they land (the default)
  list [-n N]           the N most recent screenshots (default 10)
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
    /// Print [`USAGE`].
    Help,
    /// Print the version and quit.
    Version,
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
        "help" | "--help" | "-h" => Ok(Command::Help),
        "version" | "--version" | "-V" => Ok(Command::Version),
        "list" => parse_list(arguments),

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
    fn list_rejects_a_count_that_is_not_a_number() {
        assert!(parse(&args(&["list", "abc"])).is_err());
    }

    #[test]
    fn version_is_a_command_in_every_spelling() {
        assert_eq!(parse(&args(&["version"])), Ok(Command::Version));
        assert_eq!(parse(&args(&["--version"])), Ok(Command::Version));
        assert_eq!(parse(&args(&["-V"])), Ok(Command::Version));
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
