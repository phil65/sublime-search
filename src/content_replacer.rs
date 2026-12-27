//! Sophisticated content replacement with multiple fallback strategies.
//!
//! This module implements a robust text replacement system that uses multiple
//! fallback strategies for finding and replacing text, similar to OpenCode's edit tool.
//!
//! Strategies are tried in order until one succeeds:
//! 1. Simple - Direct string matching
//! 2. Line-trimmed - Line-by-line matching with trimmed whitespace
//! 3. Block-anchor - Multi-line matching using first/last line anchors
//! 4. Whitespace-normalized - Normalized whitespace matching
//! 5. Indentation-flexible - Matching with flexible indentation
//! 6. Escape-normalized - Handle escape sequence differences
//! 7. Trimmed-boundary - Match with trimmed boundaries
//! 8. Context-aware - Use anchor lines for context matching

use std::collections::{BTreeSet, HashSet};
use std::iter::repeat;
use std::ops::Range;

use crate::diff_parser::{DiffHunk, file_headers};

/// Result of a successful replacement operation.
#[derive(Debug, Clone)]
pub struct ReplaceResult {
    /// The new content after replacement
    pub content: String,
    /// The text that was matched and replaced
    pub matched_text: String,
    /// Starting line number (1-based)
    pub start_line: usize,
    /// Ending line number (1-based)
    pub end_line: usize,
    /// Which strategy succeeded
    pub strategy: String,
}

/// Error types for replacement operations.
#[derive(Debug, Clone)]
pub enum ReplaceError {
    /// The search text was not found
    NotFound {
        message: String,
        closest_match: Option<FuzzyMatchInfo>,
    },
    /// Multiple matches found, need more context
    MultipleMatches {
        message: String,
        locations: Vec<usize>,
    },
    /// old_string equals new_string
    NoChange,
}

/// Information about a fuzzy match candidate.
#[derive(Debug, Clone)]
pub struct FuzzyMatchInfo {
    pub similarity: f64,
    pub start_line: usize,
    pub end_line: usize,
    pub text: String,
    pub diff: String,
}

/// Threshold for fuzzy string equality (0.0 to 1.0).
const FUZZY_THRESHOLD: f64 = 0.8;

/// Similarity threshold for a block between two matching anchor lines.
/// Set to 0.6 to require meaningful similarity between search and content blocks.
/// A threshold of 0.0 would accept any block where first/last lines match,
/// regardless of middle content similarity, which can replace wrong code silently.
const BLOCK_THRESHOLD: f64 = 0.6;

/// How many times as much as the best block all others must differ from the search text for the
/// match to be unambiguous.
const CLEAR_WINNER_FACTOR: f64 = 3.0;

/// Similarity threshold for each single line of a block. A line below it is not the one that the
/// search text means: replacing the block would delete a line that the caller doesn't know of.
const LINE_THRESHOLD: f64 = 0.5;

/// What a caller has to escape inside of a string literal, apart from line breaks.
const ESCAPED_CHARS: [char; 7] = ['\\', '\'', '"', '`', '$', '\t', '\r'];

/// How many characters may differ in the first line of text if the search text starts with a blank
/// line. That line tells a block from a similar one (another function with nearly the same body), so
/// it has to be the same apart from a typo; without the blank line, it has to be equal.
const MAX_TYPOS_IN_FIRST_LINE: usize = 2;

/// Largest part of an edit distance matrix to compute (a fraction of a second): the longer two
/// texts are, such as lines of a minified file, the fewer differences are looked for.
const MAX_DISTANCE_CELLS: usize = 20_000_000;

/// Minimum lines required for block anchor matching.
const MIN_LINES_FOR_BLOCK: usize = 3;

/// Minimum similarity ratio for context-aware matching.
const MIN_SIMILARITY_RATIO: f64 = 0.5;

/// Returns the texts in the content that match the search text.
type Replacer = fn(&str, &str) -> Vec<String>;

/// The strategies in the order they are tried: name, function, and whether it returns whole lines.
const STRATEGIES: [(&str, Replacer, bool); 8] = [
    ("simple", simple_replacer, false),
    ("line_trimmed", line_trimmed_replacer, true),
    ("block_anchor", block_anchor_replacer, true),
    (
        "whitespace_normalized",
        whitespace_normalized_replacer,
        true,
    ),
    ("indentation_flexible", indentation_flexible_replacer, true),
    ("escape_normalized", escape_normalized_replacer, false),
    ("trimmed_boundary", trimmed_boundary_replacer, false),
    ("context_aware", context_aware_replacer, true),
];

/// What the text to replace stands for.
#[derive(Clone, Copy)]
enum Unit {
    /// Any text
    Text,
    /// The lines of a diff hunk, joined with `\n`
    Lines {
        /// Whether the last line is a removed one: its line break goes as well, and the new lines
        /// have their own
        removes_last: bool,
        /// Whether all lines are removed ones, so that nothing is left of the first line either
        only_removes: bool,
    },
}

/// The ranges of the text with LF line endings that were replaced, and by what.
struct Replacement {
    ranges: Vec<Range<usize>>,
    text: String,
}

/// The parts of the content that the hunks of a diff have changed so far, as ranges of the text with
/// LF line endings. An empty range is a place where lines were removed.
#[derive(Default)]
pub(crate) struct ChangedParts(Vec<Range<usize>>);

impl ChangedParts {
    fn overlap(&self, range: &Range<usize>) -> bool {
        self.0
            .iter()
            .any(|part| part.start < range.end && range.start < part.end)
    }

    /// `parts` are the changed ones in the text of `replacement`.
    fn add(&mut self, replacement: &Replacement, parts: &[Range<usize>]) {
        let Replacement { ranges, text } = replacement;
        let mut added = Vec::new();
        let position = |range: &Range<usize>| {
            let (mut start, mut end) = (range.start, range.end);
            for replaced in ranges {
                if replaced.end <= range.start {
                    start = start + text.len() - replaced.len();
                    end = end + text.len() - replaced.len();
                }
            }
            start..end
        };
        for range in ranges {
            let start = position(range).start;
            added.extend(
                parts
                    .iter()
                    .map(|part| start + part.start..start + part.end),
            );
        }
        let overlaps = |part: &Range<usize>| {
            ranges
                .iter()
                .any(|range| part.start < range.end && range.start < part.end)
        };
        self.0.retain(|part| !overlaps(part));
        self.0.iter_mut().for_each(|part| *part = position(part));
        self.0.extend(added);
    }
}

/// The changed parts of the new text of a hunk (see `ChangedParts`).
fn changed_parts(hunk: &DiffHunk) -> Vec<Range<usize>> {
    let mut parts = Vec::new();
    let mut position = 0;
    for line in hunk.raw.split('\n') {
        if line.starts_with('-') {
            parts.push(position..position);
            continue;
        }
        let end = position + line.len().saturating_sub(1);
        if line.starts_with('+') {
            parts.push(position..end);
        }
        position = end + 1;
    }
    parts
}

// ============================================================================
// Main API
// ============================================================================

/// Replace content using multiple fallback strategies.
///
/// Tries various matching strategies in order until one succeeds.
/// Returns detailed information about the replacement or an error with
/// helpful debugging information.
pub fn replace_content(
    content: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
    line_hint: Option<u32>,
) -> Result<ReplaceResult, ReplaceError> {
    replace(
        content,
        old_string,
        new_string,
        replace_all,
        line_hint,
        Unit::Text,
        &ChangedParts::default(),
    )
    .map(|(result, _)| result)
}

/// Apply a diff hunk with the strategies of `replace_content`.
///
/// It only matches whole lines, apart from indentation. The old lines of a hunk are those of the
/// original file, so they are only looked for in the `changed` parts if they are nowhere else.
pub(crate) fn replace_hunk(
    content: &str,
    hunk: &DiffHunk,
    replace_all: bool,
    line_hint: Option<u32>,
    changed: &mut ChangedParts,
) -> Result<ReplaceResult, ReplaceError> {
    if hunk.old_text == hunk.new_text {
        return Err(ReplaceError::NoChange);
    }

    let is_removed = |line: &str| line.starts_with('-');
    let removes_last = hunk.raw.lines().last().is_some_and(is_removed);
    let only_removes = hunk.raw.lines().all(is_removed);
    let mut new_text = hunk.new_text.clone();
    if removes_last && !only_removes {
        new_text.push('\n');
    }
    let (result, replacement) = replace(
        content,
        &hunk.old_text,
        &new_text,
        replace_all,
        line_hint,
        Unit::Lines {
            removes_last,
            only_removes,
        },
        changed,
    )?;
    let is_as_in_hunk = replacement.text == new_text
        && !replacement
            .ranges
            .iter()
            .any(|range| changed.overlap(range));
    #[allow(clippy::single_range_in_vec_init)] // one range, not its numbers
    let parts = if is_as_in_hunk {
        changed_parts(hunk)
    } else {
        vec![0..replacement.text.len()]
    };
    changed.add(&replacement, &parts);
    Ok(result)
}

fn replace(
    content: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
    line_hint: Option<u32>,
    unit: Unit,
    changed: &ChangedParts,
) -> Result<(ReplaceResult, Replacement), ReplaceError> {
    // Matching runs on LF-normalized text. The replacement is made in the original one, so that the
    // other lines keep their line endings.
    let (mut result, replacement) = replace_lf(
        content,
        old_string,
        new_string,
        replace_all,
        line_hint,
        unit,
        changed,
    )?;
    if content.contains("\r\n") {
        let original = OriginalText::new(content);
        let ranges: Vec<_> = replacement
            .ranges
            .iter()
            .map(|range| original.range(range))
            .collect();
        let texts: Vec<_> = ranges
            .iter()
            .map(|range| original.with_line_endings(&replacement.text, range))
            .collect();
        result.matched_text = content[ranges[0].clone()].to_string();
        result.content = replace_ranges(content, ranges.into_iter().zip(texts));
    }
    Ok((result, replacement))
}

/// A text with CRLF line endings, or both kinds, to transfer edits of its LF version to.
struct OriginalText<'a> {
    content: &'a str,
    /// Where the line breaks that were CRLF are in the LF version
    crlf: Vec<usize>,
}

impl<'a> OriginalText<'a> {
    fn new(content: &'a str) -> Self {
        let crlf = content
            .match_indices("\r\n")
            .enumerate()
            .map(|(before, (index, _))| index - before)
            .collect();
        Self { content, crlf }
    }

    fn range(&self, lf_range: &Range<usize>) -> Range<usize> {
        let index = |lf: usize| lf + self.crlf.partition_point(|&line_break| line_break < lf);
        index(lf_range.start)..index(lf_range.end)
    }

    /// `text`, which has LF, with the line endings of the lines in `range` that it replaces.
    ///
    /// Lines at the start and at the end that are the same in both keep theirs. The others get the
    /// first one of the lines in between or, if there is none, the next one in the text.
    fn with_line_endings(&self, text: &str, range: &Range<usize>) -> String {
        let old: Vec<&str> = self.content[range.clone()].split_inclusive('\n').collect();
        let new: Vec<&str> = text.split_inclusive('\n').collect();
        let same = |(old, new): &(&&str, &&str)| {
            old.trim_end_matches(['\r', '\n']) == new.trim_end_matches('\n')
        };
        let at_start = old.iter().zip(&new).take_while(same).count();
        let rest = old.len().min(new.len()) - at_start;
        let at_end = old
            .iter()
            .rev()
            .zip(new.iter().rev())
            .take(rest)
            .take_while(same)
            .count();

        let is_crlf = |line: &str| line.ends_with("\r\n");
        let ending = |lines: &[&str]| {
            lines
                .iter()
                .find(|line| line.ends_with('\n'))
                .map(|line| is_crlf(line))
        };
        let default = ending(&old[at_start..old.len() - at_end])
            .or_else(|| {
                let after = &self.content[range.end..];
                after
                    .find('\n')
                    .map(|end| is_crlf(&self.content[..range.end + end + 1]))
            })
            .unwrap_or_else(|| {
                self.content
                    .rfind('\n')
                    .is_some_and(|end| is_crlf(&self.content[..=end]))
            });

        let mut result = String::with_capacity(text.len());
        for (i, line) in new.iter().enumerate() {
            let old_line = if i < at_start {
                old.get(i)
            } else if i >= new.len() - at_end {
                old.get(i + old.len() - new.len())
            } else {
                None
            };
            let crlf = old_line
                .filter(|line| line.ends_with('\n'))
                .map_or(default, |line| is_crlf(line));
            match line.strip_suffix('\n') {
                Some(line) if crlf => {
                    result.push_str(line);
                    result.push_str("\r\n");
                }
                _ => result.push_str(line),
            }
        }
        result
    }
}

/// Both parts of the result are for the content with LF line endings.
fn replace_lf(
    content: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
    line_hint: Option<u32>,
    unit: Unit,
    changed: &ChangedParts,
) -> Result<(ReplaceResult, Replacement), ReplaceError> {
    // Validate inputs
    if old_string.is_empty() {
        return Err(ReplaceError::NotFound {
            message: "Search text cannot be empty".to_string(),
            closest_match: None,
        });
    }

    // Normalize CRLF line endings to LF for consistent matching
    // This handles the case where content has Windows line endings (\r\n)
    // but search text has Unix line endings (\n) or vice versa
    let old_string = old_string.replace("\r\n", "\n");
    let new_string = new_string.replace("\r\n", "\n");

    if old_string == new_string {
        return Err(ReplaceError::NoChange);
    }

    let content = content.replace("\r\n", "\n");

    // Blank text gives the fuzzy strategies nothing to go by: trimmed, it is found everywhere
    let strategies = if old_string.trim().is_empty() {
        &STRATEGIES[..1]
    } else {
        &STRATEGIES[..]
    };

    // The strategies ignore blank lines at the end, but those of a hunk have to be there
    let (search_text, blank_lines) = match unit {
        Unit::Text => (old_string.as_str(), 0),
        Unit::Lines { .. } => split_blank_lines(&old_string),
    };

    let mut found = None;
    for &(strategy, replacer, whole_lines) in strategies {
        // The first strategy that finds something decides, also if it is ambiguous: a later one
        // may see only one of the places
        let texts = replacer(&content, search_text);
        let ranges = find_ranges(&content, &texts, whole_lines, |range| {
            // If the file has escapes that the search text lacks, the new text lacks them, too
            if strategy == "escape_normalized"
                && new_string.contains(ESCAPED_CHARS)
                && content[range.clone()] != unescape(search_text)
            {
                return None;
            }
            match unit {
                Unit::Text => fit_text(&content, range, &old_string, &new_string, strategy),
                Unit::Lines {
                    removes_last,
                    only_removes,
                } => fit_lines(&content, range, blank_lines, removes_last, only_removes),
            }
        });
        if ranges.is_empty() {
            continue;
        }

        let (in_changed, in_original): (Vec<_>, Vec<_>) =
            ranges.into_iter().partition(|range| changed.overlap(range));
        if !in_original.is_empty() {
            found = Some((strategy, in_original));
            break;
        }
        found.get_or_insert((strategy, in_changed));
    }

    if let Some((strategy, ranges)) = found {
        let mut ranges = one_per_place(&content, ranges);
        let new_string = if strategy == "escape_normalized" {
            unescape_like(&new_string, &old_string, &content)
        } else {
            new_string
        };
        let lines = start_lines(&content, &ranges);
        // Blocks that are only similar to old_string may differ from each other: replacing all of
        // them by the same text would lose the differences
        let same_text = !matches!(strategy, "block_anchor" | "context_aware")
            || have_same_lines(&content, &ranges);
        let mut first = 0;
        if ranges.len() > 1 && !(replace_all && same_text) {
            let closest = line_hint.filter(|_| !replace_all).and_then(|hint| {
                (0..ranges.len()).min_by_key(|&i| lines[i].abs_diff(hint as usize))
            });
            let Some(closest) = closest else {
                let message =
                    build_multiple_matches_error(&content, &old_string, &lines, replace_all);
                return Err(ReplaceError::MultipleMatches {
                    message,
                    locations: lines,
                });
            };
            first = closest;
            ranges = vec![ranges[closest].clone()];
        }
        let mut done = 0;
        ranges.retain(|range| {
            let is_free = range.start >= done;
            if is_free {
                done = range.end;
            }
            is_free
        });

        let matched_text = content[ranges[0].clone()].to_string();
        let mut end_line = lines[first] + matched_text.matches('\n').count();
        let ends_with_blank_line = matches!(
            unit,
            Unit::Lines {
                removes_last: false,
                ..
            }
        );
        if matched_text.ends_with('\n') && !ends_with_blank_line {
            end_line -= 1;
        }
        let result = ReplaceResult {
            content: replace_ranges(&content, ranges.iter().cloned().zip(repeat(&new_string))),
            start_line: lines[first],
            end_line,
            matched_text,
            strategy: strategy.to_string(),
        };
        return Ok((
            result,
            Replacement {
                ranges,
                text: new_string,
            },
        ));
    }

    // Build helpful error with fuzzy match context
    let closest = find_best_fuzzy_match(&content, &old_string, FUZZY_THRESHOLD);
    let message = build_not_found_error(&content, &old_string, closest.as_ref());

    Err(ReplaceError::NotFound {
        message,
        closest_match: closest,
    })
}

/// All places in `content` where one of `texts` occurs, in order.
///
/// With `whole_lines`, only those that start and end with a line count. `fit` returns the range to
/// replace, or None if the place doesn't fit.
fn find_ranges(
    content: &str,
    texts: &[String],
    whole_lines: bool,
    fit: impl Fn(Range<usize>) -> Option<Range<usize>>,
) -> Vec<Range<usize>> {
    let texts: BTreeSet<&str> = texts.iter().map(String::as_str).collect();
    let mut ranges: Vec<Range<usize>> = texts
        .into_iter()
        .flat_map(|text| {
            find_match_positions(content, text)
                .into_iter()
                .map(|(_, start)| start..start + text.len())
        })
        .filter(|range| {
            let (before, after) = (&content[..range.start], &content[range.end..]);
            !whole_lines
                || (before.is_empty() || before.ends_with('\n'))
                    && (after.is_empty() || after.starts_with('\n'))
        })
        .filter_map(fit)
        .collect();
    ranges.sort_by_key(|range| (range.start, range.end));
    ranges.dedup();
    ranges
}

/// The range to replace for `old_string`, given the part of it that `strategy` has matched.
fn fit_text(
    content: &str,
    mut range: Range<usize>,
    old_string: &str,
    new_string: &str,
    strategy: &str,
) -> Option<Range<usize>> {
    if strategy == "trimmed_boundary" {
        // The whitespace that was cut off says that a line starts or ends there
        if old_string.starts_with(char::is_whitespace) {
            let start = line_start(content, range.start);
            if !is_blank(&content[start..range.start]) {
                return None;
            }
            let has_line_break = |text: &str| text.starts_with('\n');
            let line_break = has_line_break(old_string) && has_line_break(new_string) && start > 0;
            range.start = start - usize::from(line_break);
        }
        if old_string.ends_with(char::is_whitespace) {
            let end = line_end(content, range.end);
            if !is_blank(&content[range.end..end]) {
                return None;
            }
            range.end = end;
        }
    }

    // The strategies ignore line breaks at the end: if new_string has its own, or nothing is
    // left of the line, those of old_string are replaced as well
    if new_string.is_empty() || new_string.ends_with('\n') {
        let line_breaks = |text: &str| text.len() - text.trim_end_matches('\n').len();
        let missing = line_breaks(old_string).saturating_sub(line_breaks(&content[range.clone()]));
        let following = &content[range.end..];
        let present = following.len() - following.trim_start_matches('\n').len();
        range.end += present.min(missing);
    }
    Some(range)
}

/// The range to replace for the lines of a hunk, of which `range` is the text without the last
/// `blank_lines`. None if there is other text in the first or last line, or no blank lines follow.
fn fit_lines(
    content: &str,
    mut range: Range<usize>,
    blank_lines: usize,
    removes_last: bool,
    only_removes: bool,
) -> Option<Range<usize>> {
    let start = line_start(content, range.start);
    let mut end = line_end(content, range.end);
    if !is_blank(&content[start..range.start]) || !is_blank(&content[range.end..end]) {
        return None;
    }

    for _ in 0..blank_lines {
        let next = end + 1;
        // the end of the text after a line break counts as a blank line
        if next > content.len() {
            return None;
        }
        end = line_end(content, next);
        if !is_blank(&content[next..end]) {
            return None;
        }
        range.end = end;
    }

    if removes_last {
        range.end = (end + 1).min(content.len());
    }
    if only_removes {
        range.start = start;
    }
    Some(range)
}

/// Split off the blank lines at the end: the text before them and their number.
fn split_blank_lines(text: &str) -> (&str, usize) {
    let mut end = text.len();
    let mut count = 0;
    while let Some(line_break) = text[..end].rfind('\n') {
        if !is_blank(&text[line_break..end]) {
            break;
        }
        end = line_break;
        count += 1;
    }
    (&text[..end], count)
}

fn is_blank(text: &str) -> bool {
    text.trim().is_empty()
}

fn line_start(content: &str, index: usize) -> usize {
    content[..index].rfind('\n').map_or(0, |i| i + 1)
}

/// The end of the line, before its line break.
fn line_end(content: &str, index: usize) -> usize {
    content[index..]
        .find('\n')
        .map_or(content.len(), |i| index + i)
}

/// The (1-based) line in which each of the sorted `ranges` starts.
fn start_lines(content: &str, ranges: &[Range<usize>]) -> Vec<usize> {
    let mut line = 1;
    let mut counted_to = 0;
    ranges
        .iter()
        .map(|range| {
            line += content[counted_to..range.start].matches('\n').count();
            counted_to = range.start;
            line
        })
        .collect()
}

/// Of the sorted `ranges` that differ only in the blank lines around the same text, the widest one.
///
/// The strategies include as many of the blank lines as the search text has, so that is the right
/// one: the others were found because the same text is somewhere else with fewer blank lines.
fn one_per_place(content: &str, mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    let place = |range: &Range<usize>| {
        let text = &content[range.clone()];
        let start = range.end - text.trim_start().len();
        start..start + text.trim().len()
    };
    ranges.dedup_by(|range, before| {
        let same_place = place(range) == place(before);
        if same_place {
            before.end = before.end.max(range.end);
        }
        same_place
    });
    ranges
}

/// Whether the text in all `ranges` is the same apart from indentation and blank lines.
fn have_same_lines(content: &str, ranges: &[Range<usize>]) -> bool {
    ranges.windows(2).all(|pair| {
        let (a, b) = (&content[pair[0].clone()], &content[pair[1].clone()]);
        text_lines(a).eq(text_lines(b))
    })
}

/// The lines that aren't blank, trimmed.
fn text_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|line| !line.is_empty())
}

/// The numbers of blank lines at the start and at the end.
fn count_outer_blank_lines(lines: &[&str]) -> (usize, usize) {
    let before = count_blank_lines(lines.iter());
    (before, count_blank_lines(lines[before..].iter().rev()))
}

/// The range `text` of `lines` with the blank lines around it, but not more than the given numbers.
fn with_blank_lines(
    lines: &[&str],
    text: Range<usize>,
    (max_before, max_after): (usize, usize),
) -> Range<usize> {
    let before = count_blank_lines(lines[..text.start].iter().rev().take(max_before));
    let after = count_blank_lines(lines[text.end..].iter().take(max_after));
    text.start - before..text.end + after
}

/// The number of blank lines before the first other one.
fn count_blank_lines<'a>(lines: impl Iterator<Item = &'a &'a str>) -> usize {
    lines.take_while(|line| line.trim().is_empty()).count()
}

/// Put each text in place of its range. The ranges are sorted and don't overlap.
fn replace_ranges(
    content: &str,
    replacements: impl Iterator<Item = (Range<usize>, impl AsRef<str>)>,
) -> String {
    let mut result = String::with_capacity(content.len());
    let mut done = 0;
    for (range, new_text) in replacements {
        result.push_str(&content[done..range.start]);
        result.push_str(new_text.as_ref());
        done = range.end;
    }
    result.push_str(&content[done..]);
    result
}

// ============================================================================
// Replacer Strategies
// ============================================================================

/// Direct string matching replacer.
fn simple_replacer(content: &str, find: &str) -> Vec<String> {
    if content.contains(find) {
        vec![find.to_string()]
    } else {
        vec![]
    }
}

/// Line-by-line matching with trimmed whitespace.
fn line_trimmed_replacer(content: &str, find: &str) -> Vec<String> {
    let original_lines: Vec<&str> = content.lines().collect();
    let mut search_lines: Vec<&str> = find.lines().collect();

    // Remove trailing empty line if present
    if search_lines.last().is_some_and(|l| l.is_empty()) {
        search_lines.pop();
    }

    // Early exit if content is too short or search is empty
    if search_lines.is_empty() || original_lines.len() < search_lines.len() {
        return vec![];
    }

    let mut results = Vec::new();

    for i in 0..=original_lines.len() - search_lines.len() {
        let mut matches = true;

        for j in 0..search_lines.len() {
            if i + j >= original_lines.len() {
                matches = false;
                break;
            }

            if original_lines[i + j].trim() != search_lines[j].trim() {
                matches = false;
                break;
            }
        }

        if matches {
            // Build the actual matched text from original lines
            let matched: Vec<&str> = original_lines[i..i + search_lines.len()].to_vec();
            results.push(matched.join("\n"));
        }
    }

    results
}

/// Multi-line block matching using first/last line anchors with similarity scoring.
///
/// Blank lines don't count. A block may lack one line of the search text, but not have more:
/// replacing it would delete lines that the search text doesn't mention. A much shorter one is
/// only a part of the old code, as the first inner `}` looks like the last line.
///
/// If the search text starts with blank lines, so must the block: it gets as many of them as the
/// search text has, or all if there are fewer. They are the anchor then, and the first line of text
/// is compared like those in the middle, but may only have a typo.
///
/// Returns more than one block if there is no clear winner.
fn block_anchor_replacer(content: &str, find: &str) -> Vec<String> {
    let mut search_lines: Vec<&str> = find.lines().collect();

    // Remove trailing empty line if present
    if search_lines.last().is_some_and(|l| l.is_empty()) {
        search_lines.pop();
    }

    if search_lines.len() < MIN_LINES_FOR_BLOCK {
        return vec![];
    }

    let original_lines: Vec<&str> = content.lines().collect();
    let search_text: Vec<&str> = text_lines(find).collect();
    let last_line_search = search_lines[search_lines.len() - 1].trim();
    let (blank_lines, _) = count_outer_blank_lines(&search_lines);

    let mut candidates: Vec<(f64, Range<usize>)> = Vec::new();

    for start in 0..original_lines.len() {
        let first_line = original_lines[start].trim();
        let block_start = with_blank_lines(&original_lines, start..start, (blank_lines, 0)).start;
        let is_start = if blank_lines == 0 {
            search_text.first() == Some(&first_line)
        } else {
            block_start < start && is_same_first_line(first_line, search_text[0])
        };
        if !is_start {
            continue;
        }

        let block: Vec<(usize, &str)> = (start..original_lines.len())
            .map(|i| (i, original_lines[i].trim()))
            .filter(|(_, line)| !line.is_empty())
            .take(search_text.len())
            .collect();
        let best = [block.len(), block.len().saturating_sub(1)]
            .into_iter()
            .filter(|&len| len >= 2 && block[len - 1].1 == last_line_search)
            .map(|len| {
                let lines: Vec<&str> = block[..len].iter().map(|(_, line)| *line).collect();
                let similarity = calculate_block_similarity(&lines, &search_text, blank_lines > 0);
                (similarity, block_start..block[len - 1].0 + 1)
            })
            .reduce(|a, b| if b.0 > a.0 { b } else { a });
        candidates.extend(best.filter(|(similarity, _)| *similarity >= BLOCK_THRESHOLD));
    }

    let best = candidates.iter().map(|c| c.0).fold(0.0, f64::max);
    candidates
        .into_iter()
        .filter(|(similarity, _)| 1.0 - similarity <= (1.0 - best) * CLEAR_WINNER_FACTOR)
        .map(|(_, lines)| original_lines[lines].join("\n"))
        .collect()
}

/// Mean similarity of the lines before the last one, without the first one unless `compare_first`.
///
/// `search_text` may have one line more than `block`, which counts as not similar at all. If one of
/// the others is a different line, so is the whole block.
fn calculate_block_similarity(block: &[&str], search_text: &[&str], compare_first: bool) -> f64 {
    let first = usize::from(!compare_first);
    let last = search_text.len() - 1;
    if last == first {
        return 1.0;
    }

    let mut search_text = search_text.to_vec();
    if block.len() == last {
        if search_text[last - 1] == search_text[last] {
            return 0.0; // the block may end one line (`}`) too early
        }
        let extra = (first..last).find(|&i| block[i] != search_text[i]);
        search_text.remove(extra.unwrap_or(last - 1));
    }

    let similarity: Option<f64> = (first..block.len() - 1)
        .map(|i| line_similarity(block[i], search_text[i]))
        .sum();
    similarity.unwrap_or(0.0) / (last - first) as f64
}

/// Whether the first line of text after blank lines is the one of the search text (both trimmed).
fn is_same_first_line(line: &str, search_line: &str) -> bool {
    let line_chars: Vec<char> = line.chars().collect();
    let search_chars: Vec<char> = search_line.chars().collect();
    let max_len = line_chars.len().max(search_chars.len());
    bounded_levenshtein(&line_chars, &search_chars, MAX_TYPOS_IN_FIRST_LINE)
        .is_some_and(|distance| similarity_from_distance(distance, max_len) >= LINE_THRESHOLD)
}

/// Similarity of two trimmed lines, or None if they are different lines.
fn line_similarity(line: &str, search_line: &str) -> Option<f64> {
    if line.is_empty() != search_line.is_empty() {
        return None;
    }
    let max_len = line.chars().count().max(search_line.chars().count());
    let distance = levenshtein_distance(line, search_line);
    let similarity = similarity_from_distance(distance, max_len);
    // One typo is a large part of a short line
    (distance <= 1 || similarity >= LINE_THRESHOLD).then_some(similarity)
}

/// Whitespace-normalized matching replacer.
fn whitespace_normalized_replacer(content: &str, find: &str) -> Vec<String> {
    fn normalize_whitespace(text: &str) -> String {
        // Collapse multiple whitespace to single space
        let mut result = String::with_capacity(text.len());
        let mut last_was_space = true; // Start true to trim leading

        for c in text.chars() {
            if c.is_whitespace() {
                if !last_was_space {
                    result.push(' ');
                    last_was_space = true;
                }
            } else {
                result.push(c);
                last_was_space = false;
            }
        }

        // Trim trailing space
        if result.ends_with(' ') {
            result.pop();
        }

        // Normalize spacing around punctuation
        let punctuation_patterns = [
            (':', ":"),
            (';', ";"),
            (',', ","),
            ('(', "("),
            (')', ")"),
            ('[', "["),
            (']', "]"),
            ('{', "{"),
            ('}', "}"),
        ];

        for (punct, replacement) in punctuation_patterns {
            let with_space_before = format!(" {}", punct);
            let with_space_after = format!("{} ", punct);
            result = result.replace(&with_space_before, replacement);
            result = result.replace(&with_space_after, replacement);
        }

        result
    }

    let normalized_find = normalize_whitespace(find);
    let mut found_matches: HashSet<String> = HashSet::new();
    let mut results = Vec::new();

    // Try to match the entire content first (like the lines below without the final line break)
    if normalize_whitespace(content) == normalized_find {
        results.push(content.trim_matches('\n').to_string());
        return results;
    }

    let lines: Vec<&str> = content.lines().collect();
    let find_lines: Vec<&str> = find.lines().collect();

    // Multi-line matches
    if find_lines.len() > 1 && lines.len() >= find_lines.len() {
        let blank_lines = count_outer_blank_lines(&find_lines);
        for i in 0..=lines.len() - find_lines.len() {
            let end = i + find_lines.len();

            if normalize_whitespace(&lines[i..end].join("\n")) == normalized_find {
                // Other blank lines around the text than those of the search text stay
                let (before, after) = count_outer_blank_lines(&lines[i..end]);
                let block = with_blank_lines(&lines, i + before..end - after, blank_lines);
                let block_content = lines[block].join("\n");
                if found_matches.insert(block_content.clone()) {
                    results.push(block_content);
                }
            }
        }
    } else {
        // Single line matches
        for line in &lines {
            if normalize_whitespace(line) == normalized_find
                && found_matches.insert(line.to_string())
            {
                results.push(line.to_string());
            }
        }
    }

    results
}

/// Indentation-flexible matching replacer.
fn indentation_flexible_replacer(content: &str, find: &str) -> Vec<String> {
    fn remove_common_indentation(text: &str) -> String {
        let lines: Vec<&str> = text.lines().collect();
        let non_empty_lines: Vec<&str> = lines
            .iter()
            .filter(|l| !l.trim().is_empty())
            .copied()
            .collect();

        if non_empty_lines.is_empty() {
            return text.to_string();
        }

        let min_indent = non_empty_lines
            .iter()
            .map(|line| ascii_indent(line))
            .min()
            .unwrap_or(0);

        lines
            .iter()
            .map(|line| {
                if line.trim().is_empty() {
                    *line
                } else if line.len() >= min_indent {
                    &line[min_indent..]
                } else {
                    *line
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    let normalized_find = remove_common_indentation(find);
    let content_lines: Vec<&str> = content.lines().collect();
    let find_lines: Vec<&str> = find.lines().collect();

    // Early exit if content is too short
    if content_lines.len() < find_lines.len() || find_lines.is_empty() {
        return vec![];
    }

    let mut results = Vec::new();

    for i in 0..=content_lines.len() - find_lines.len() {
        let block = content_lines[i..i + find_lines.len()].join("\n");
        if remove_common_indentation(&block) == normalized_find {
            results.push(block);
        }
    }

    results
}

/// Escape sequence normalized matching replacer.
fn escape_normalized_replacer(content: &str, find: &str) -> Vec<String> {
    let unescaped_find = unescape(find);
    let mut results = Vec::new();

    // Try direct match with unescaped find
    if content.contains(&unescaped_find) {
        results.push(unescaped_find.clone());
    }

    // Try finding escaped versions line by line
    let lines: Vec<&str> = content.lines().collect();
    let find_lines: Vec<&str> = unescaped_find.lines().collect();

    // Only try line-by-line if we have enough lines
    if !find_lines.is_empty() && lines.len() >= find_lines.len() {
        for i in 0..=lines.len() - find_lines.len() {
            let block = lines[i..i + find_lines.len()].join("\n");
            if unescape(&block) == unescaped_find && !results.contains(&block) {
                results.push(block);
            }
        }
    }

    results
}

/// Undo the escapes of one level: `\\n` becomes `\n`, not a backslash and a line break.
fn unescape(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            result.push(c);
            continue;
        }
        let escaped = match chars.clone().next() {
            Some('n') => '\n',
            Some('t') => '\t',
            Some('r') => '\r',
            Some(c @ ('\'' | '"' | '`' | '$' | '\\')) => c,
            _ => {
                result.push(c);
                continue;
            }
        };
        result.push(escaped);
        chars.next();
    }
    result
}

/// Undo the escapes of `new_string` like those of `old_string`, which was found in `content` that way.
fn unescape_like(new_string: &str, old_string: &str, content: &str) -> String {
    // If only the quotes were escaped, next to real line breaks, a `\n` is one of the code
    let has_line_breaks = old_string.contains('\n') || new_string.contains('\n');
    if has_line_breaks && content.contains(&unescape_quotes(old_string)) {
        unescape_quotes(new_string)
    } else {
        unescape(new_string)
    }
}

fn unescape_quotes(text: &str) -> String {
    text.replace("\\'", "'")
        .replace("\\\"", "\"")
        .replace("\\`", "`")
        .replace("\\$", "$")
}

/// Trimmed boundary matching replacer.
fn trimmed_boundary_replacer(content: &str, find: &str) -> Vec<String> {
    let trimmed_find = find.trim();

    if trimmed_find == find {
        return vec![]; // Already trimmed
    }

    simple_replacer(content, trimmed_find)
}

/// Context-aware matching using anchor lines.
fn context_aware_replacer(content: &str, find: &str) -> Vec<String> {
    const MIN_CONTEXT_LINES: usize = 3;

    let mut find_lines: Vec<&str> = find.lines().collect();

    if find_lines.len() < MIN_CONTEXT_LINES {
        return vec![];
    }

    // Remove trailing empty line if present
    if find_lines.last().is_some_and(|l| l.is_empty()) {
        find_lines.pop();
    }

    let content_lines: Vec<&str> = content.lines().collect();
    let first_line = find_lines[0].trim();
    let last_line = find_lines[find_lines.len() - 1].trim();
    let (blank_lines, _) = count_outer_blank_lines(&find_lines);

    let mut results = Vec::new();

    for i in 0..content_lines.len() {
        if content_lines[i].trim() != first_line {
            continue;
        }

        for j in (i + 2)..content_lines.len() {
            if content_lines[j].trim() != last_line {
                continue;
            }

            let block_lines: Vec<&str> = content_lines[i..=j].to_vec();

            // Check similarity of middle content
            if block_lines.len() == find_lines.len() {
                let mut matching_lines = 0;
                let mut total_non_empty = 0;
                let mut has_different_line = false;

                for k in 1..block_lines.len() - 1 {
                    let block_line = block_lines[k].trim();
                    let find_line = find_lines[k].trim();

                    if !block_line.is_empty() || !find_line.is_empty() {
                        total_non_empty += 1;
                        if block_line == find_line {
                            matching_lines += 1;
                        } else if line_similarity(block_line, find_line).is_none()
                            || k == blank_lines && !is_same_first_line(block_line, find_line)
                        {
                            has_different_line = true;
                        }
                    }
                }

                // Require at least 50% similarity
                if !has_different_line
                    && (total_non_empty == 0
                        || (matching_lines as f64 / total_non_empty as f64) >= MIN_SIMILARITY_RATIO)
                {
                    results.push(block_lines.join("\n"));
                }
            }
            break;
        }
    }

    results
}

// ============================================================================
// Helper Functions
// ============================================================================

/// Calculate Levenshtein distance between two strings.
///
/// If that is too large to compute for long strings, this is the largest possible one.
pub(crate) fn levenshtein_distance(s1: &str, s2: &str) -> usize {
    let s1_chars: Vec<char> = s1.chars().collect();
    let s2_chars: Vec<char> = s2.chars().collect();
    let (s1_chars, s2_chars) = strip_common_ends(&s1_chars, &s2_chars);

    let len1 = s1_chars.len();
    let len2 = s2_chars.len();

    if len1.saturating_mul(len2) > MAX_DISTANCE_CELLS {
        return bounded_levenshtein(s1_chars, s2_chars, len1.max(len2))
            .unwrap_or_else(|| s1.chars().count().max(s2.chars().count()));
    }

    if len1 == 0 {
        return len2;
    }
    if len2 == 0 {
        return len1;
    }

    // Use two rows for space efficiency
    let mut prev_row: Vec<usize> = (0..=len2).collect();
    let mut curr_row: Vec<usize> = vec![0; len2 + 1];

    for (i, c1) in s1_chars.iter().enumerate() {
        curr_row[0] = i + 1;

        for (j, c2) in s2_chars.iter().enumerate() {
            let cost = if c1 == c2 { 0 } else { 1 };
            curr_row[j + 1] = (prev_row[j + 1] + 1)
                .min(curr_row[j] + 1)
                .min(prev_row[j] + cost);
        }

        std::mem::swap(&mut prev_row, &mut curr_row);
    }

    prev_row[len2]
}

/// All (overlapping) occurrences of `search_text` as (1-based line, byte index).
///
/// The search resumes one *character* after each hit: one byte later is not a char
/// boundary when the match starts with a multi-byte character. Lines are counted
/// incrementally instead of from the start for every hit.
fn find_match_positions(content: &str, search_text: &str) -> Vec<(usize, usize)> {
    let mut matches = Vec::new();
    let step = search_text.chars().next().map_or(1, char::len_utf8);
    let mut start = 0;
    let mut line = 1;
    let mut counted_to = 0;

    while start <= content.len() {
        let Some(index) = content[start..].find(search_text) else {
            break;
        };
        let abs_index = start + index;
        line += content[counted_to..abs_index].matches('\n').count();
        counted_to = abs_index;
        matches.push((line, abs_index));
        start = abs_index + step;
    }

    matches
}

/// Find the best fuzzy match for search text in content.
fn find_best_fuzzy_match(
    content: &str,
    search_text: &str,
    threshold: f64,
) -> Option<FuzzyMatchInfo> {
    let content_lines: Vec<&str> = content.lines().collect();
    let search_lines: Vec<&str> = search_text.lines().collect();
    let window_size = search_lines.len();

    if window_size == 0 || content_lines.len() < window_size {
        return None;
    }

    // Find non-empty lines as anchors
    let non_empty_search: Vec<&str> = search_lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .copied()
        .collect();

    if non_empty_search.is_empty() {
        return None;
    }

    let first_anchor = non_empty_search[0];

    // Find candidate starting positions
    // Sorted: ties resolve to the earliest window, the same on every call.
    let mut candidate_starts: BTreeSet<usize> = BTreeSet::new();
    let spread = 5;

    for (i, line) in content_lines.iter().enumerate() {
        if line.contains(first_anchor) {
            let start_min = i.saturating_sub(spread);
            let start_max =
                (i + spread + 1).min(content_lines.len().saturating_sub(window_size) + 1);
            for s in start_min..start_max {
                candidate_starts.insert(s);
            }
        }
    }

    if candidate_starts.is_empty() {
        // Sample first 100 positions
        let max_positions = (content_lines.len().saturating_sub(window_size) + 1).min(100);
        for i in 0..max_positions {
            candidate_starts.insert(i);
        }
    }

    let search_chars: Vec<char> = search_text.chars().collect();
    let mut best: Option<(f64, usize, String)> = None;

    for start in candidate_starts {
        let end = start + window_size;
        if end > content_lines.len() {
            continue;
        }

        let window_text = content_lines[start..end].join("\n");
        let window_chars: Vec<char> = window_text.chars().collect();
        let max_len = search_chars.len().max(window_chars.len());
        // Only a window better than the best so far (and above the threshold) matters:
        // the distance may stop being computed once it can't get there.
        let floor = best
            .as_ref()
            .map_or(threshold, |(sim, _, _)| sim.max(threshold));
        // Use ceil() so IEEE 754 under-approximation (e.g. (1.0 - 0.8) * 5.0 < 1.0)
        // does not drop matches at the threshold; the exact threshold is enforced below.
        let max_distance = ((1.0 - floor) * max_len as f64).ceil() as usize;
        let Some(distance) = bounded_levenshtein(&search_chars, &window_chars, max_distance) else {
            continue;
        };
        let similarity = similarity_from_distance(distance, max_len);

        let is_better = best.as_ref().is_none_or(|(sim, _, _)| similarity > *sim);
        if similarity >= threshold && is_better {
            best = Some((similarity, start, window_text));
        }
    }

    best.map(|(similarity, start, text)| FuzzyMatchInfo {
        similarity,
        start_line: start + 1, // 1-based
        end_line: start + window_size,
        diff: create_unified_diff(search_text, &text),
        text,
    })
}

/// Levenshtein distance of two char slices, or None if it exceeds `max_distance` (or, for long
/// ones, what `MAX_DISTANCE_CELLS` allows).
///
/// Only the diagonal band of width `2 * max_distance + 1` is computed, and the
/// computation stops as soon as a whole row exceeds `max_distance`.
fn bounded_levenshtein(a: &[char], b: &[char], max_distance: usize) -> Option<usize> {
    let (a, b) = strip_common_ends(a, b);
    let (len_a, len_b) = (a.len(), b.len());
    let max_distance = max_distance.min(MAX_DISTANCE_CELLS / len_a.max(1));
    if len_a.abs_diff(len_b) > max_distance {
        return None;
    }
    if len_a == 0 || len_b == 0 {
        return Some(len_a.max(len_b));
    }
    const INF: usize = usize::MAX / 2;
    let mut prev: Vec<usize> = (0..=len_b)
        .map(|j| if j <= max_distance { j } else { INF })
        .collect();
    let mut curr: Vec<usize> = vec![INF; len_b + 1];

    for i in 1..=len_a {
        let lo = i.saturating_sub(max_distance).max(1);
        let hi = (i + max_distance).min(len_b);
        curr[0] = if i <= max_distance { i } else { INF };
        if lo > 1 {
            curr[lo - 1] = INF;
        }
        let mut row_min = curr[0];
        for j in lo..=hi {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let value = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + cost);
            curr[j] = value;
            row_min = row_min.min(value);
        }
        if hi < len_b {
            curr[hi + 1] = INF;
        }
        if row_min > max_distance {
            return None;
        }
        std::mem::swap(&mut prev, &mut curr);
    }

    let distance = prev[len_b];
    (distance <= max_distance).then_some(distance)
}

/// The parts of two texts without what both start and end with; the edit distance is the same.
fn strip_common_ends<'a>(mut a: &'a [char], mut b: &'a [char]) -> (&'a [char], &'a [char]) {
    let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    (a, b) = (&a[start..], &b[start..]);
    let end = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    (&a[..a.len() - end], &b[..b.len() - end])
}

fn similarity_from_distance(distance: usize, max_len: usize) -> f64 {
    if max_len == 0 {
        1.0
    } else {
        1.0 - (distance as f64 / max_len as f64)
    }
}

/// Length in bytes of the leading ASCII spaces and tabs.
///
/// Indentation is counted in ASCII whitespace only: slicing other lines at a byte count
/// taken over Unicode whitespace (`trim_start`) lands inside multi-byte characters.
fn ascii_indent(line: &str) -> usize {
    line.bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .count()
}

/// Trim common indentation from diff output.
///
/// This removes the minimum common indentation from all content lines
/// in a unified diff, making it more readable when the diff is from
/// deeply indented code.
pub fn trim_diff(diff_text: &str) -> String {
    let lines: Vec<&str> = diff_text.lines().collect();

    // Content lines start with +, -, or space, and are not a `---` / `+++` file header
    let headers = file_headers(&lines);
    let is_content = |i: usize| lines[i].starts_with(['+', '-', ' ']) && !headers[i];
    let content_lines: Vec<&str> = (0..lines.len())
        .filter(|&i| is_content(i))
        .map(|i| lines[i])
        .collect();

    if content_lines.is_empty() {
        return diff_text.to_string();
    }

    // Find minimum indentation
    let mut min_indent = usize::MAX;
    for line in &content_lines {
        let content = &line[1..]; // Remove +/- prefix
        if !content.trim().is_empty() {
            min_indent = min_indent.min(ascii_indent(content));
        }
    }

    if min_indent == usize::MAX || min_indent == 0 {
        return diff_text.to_string();
    }

    // Trim indentation from each line
    let trimmed_lines: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            if is_content(i) {
                let prefix = &line[..1];
                let content = &line[1..];
                // A blank line may have less indentation than the others
                let indent = min_indent.min(ascii_indent(content));
                format!("{}{}", prefix, &content[indent..])
            } else {
                line.to_string()
            }
        })
        .collect();

    trimmed_lines.join("\n")
}

/// Calculate similarity ratio between two strings (0.0 to 1.0).
#[cfg(test)]
fn calculate_similarity(s1: &str, s2: &str) -> f64 {
    if s1.is_empty() && s2.is_empty() {
        return 1.0;
    }
    if s1.is_empty() || s2.is_empty() {
        return 0.0;
    }

    // Levenshtein counts chars: divide by char lengths, not byte lengths.
    let distance = levenshtein_distance(s1, s2);
    let max_len = s1.chars().count().max(s2.chars().count());

    similarity_from_distance(distance, max_len)
}

/// Create a simple unified diff between two texts.
fn create_unified_diff(text1: &str, text2: &str) -> String {
    let lines1: Vec<&str> = text1.lines().collect();
    let lines2: Vec<&str> = text2.lines().collect();

    let mut diff = String::new();
    diff.push_str("--- SEARCH\n");
    diff.push_str("+++ CLOSEST MATCH\n");

    let max_lines = lines1.len().max(lines2.len());

    for i in 0..max_lines {
        let l1 = lines1.get(i).copied().unwrap_or("");
        let l2 = lines2.get(i).copied().unwrap_or("");

        if l1 == l2 {
            diff.push_str(&format!(" {}\n", l1));
        } else {
            if i < lines1.len() {
                diff.push_str(&format!("-{}\n", l1));
            }
            if i < lines2.len() {
                diff.push_str(&format!("+{}\n", l2));
            }
        }
    }

    // Truncate if too long
    const MAX_CHARS: usize = 2000;
    if let Some((index, _)) = diff.char_indices().nth(MAX_CHARS) {
        diff.truncate(index);
        diff.push_str("\n...(diff truncated)");
    }

    diff
}

/// Build a helpful error message when old_string is not found.
fn build_not_found_error(
    content: &str,
    old_string: &str,
    closest: Option<&FuzzyMatchInfo>,
) -> String {
    let lines: Vec<&str> = content.lines().collect();
    let search_lines: Vec<&str> = old_string.lines().collect();

    let mut error_parts = vec!["Search text not found in file.".to_string()];

    // Add first line context
    if let Some(first_search_line) = search_lines.first() {
        let trimmed = first_search_line.trim();
        if !trimmed.is_empty() {
            let matches: Vec<usize> = lines
                .iter()
                .enumerate()
                .filter(|(_, line)| line.contains(trimmed))
                .map(|(i, _)| i + 1)
                .take(3)
                .collect();

            if !matches.is_empty() {
                let match_str: Vec<String> = matches.iter().map(|m| m.to_string()).collect();
                error_parts.push(format!(
                    "\nFirst search line '{}' appears at line(s): {}",
                    trimmed,
                    match_str.join(", ")
                ));
            } else {
                error_parts.push(format!(
                    "\nFirst search line '{}' not found anywhere in file",
                    trimmed
                ));
            }
        }
    }

    // Add fuzzy match info
    if let Some(fuzzy) = closest {
        error_parts.push(format!(
            "\nClosest fuzzy match ({:.1}% similar) at lines {}-{}:",
            fuzzy.similarity * 100.0,
            fuzzy.start_line,
            fuzzy.end_line
        ));
        error_parts.push(format!("\n{}", fuzzy.diff));
    }

    // Add debugging tips
    error_parts.push(
        "\n\nDebugging tips:\n\
         1. Check for exact whitespace/indentation match\n\
         2. Verify line endings match the file (\\r\\n vs \\n)\n\
         3. Ensure the search text hasn't been modified\n\
         4. Try reading the file section first to get exact text"
            .to_string(),
    );

    error_parts.join("")
}

/// Build error message for multiple matches with content previews.
///
/// `replace_all` says that it was given, but doesn't apply as the matches differ.
fn build_multiple_matches_error(
    content: &str,
    old_string: &str,
    locations: &[usize],
    replace_all: bool,
) -> String {
    let search_preview: String = old_string
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(60)
        .collect();
    let ellipsis = if old_string.lines().next().is_some_and(|l| l.len() > 60) {
        "..."
    } else {
        ""
    };

    let location_str: String = if locations.len() > 5 {
        let first_five: Vec<String> = locations.iter().take(5).map(|l| l.to_string()).collect();
        format!("{}, ... ({} total)", first_five.join(", "), locations.len())
    } else {
        locations
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };

    // Build preview of each location to help user distinguish matches
    let lines: Vec<&str> = content.lines().collect();
    let mut previews = String::new();
    for &loc in locations.iter().take(5) {
        let line_idx = loc.saturating_sub(1);
        if line_idx < lines.len() {
            let preview: String = lines[line_idx].chars().take(60).collect();
            let line_ellipsis = if lines[line_idx].len() > 60 {
                "..."
            } else {
                ""
            };
            previews.push_str(&format!("\n  Line {}: {}{}", loc, preview, line_ellipsis));
        }
    }
    if locations.len() > 5 {
        previews.push_str(&format!("\n  ... and {} more", locations.len() - 5));
    }

    let advice = if replace_all {
        "The matches are similar to old_string, but differ from each other, so they can't all be \
         replaced by the same text. To fix, copy the exact text of the target location into \
         old_string."
    } else {
        "To fix, include more surrounding context in old_string to uniquely identify \
         the target location, or use replace_all=True to replace all occurrences, \
         or provide a line_hint to select the closest match."
    };

    format!(
        "Pattern found at multiple locations (lines: {}).\n\
         Search text starts with: \"{}{}\"\n\
         \nMatch previews:{}\
         \n\n{}",
        location_str, search_preview, ellipsis, previews, advice
    )
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // Individual Replacer Strategy Tests
    // ========================================================================

    #[test]
    fn test_simple_replacer_finds_match() {
        let content = "Hello world, this is a test";
        let matches = simple_replacer(content, "world");
        assert_eq!(matches, vec!["world"]);
    }

    #[test]
    fn test_simple_replacer_no_match() {
        let content = "Hello world, this is a test";
        let matches = simple_replacer(content, "missing");
        assert!(matches.is_empty());
    }

    #[test]
    fn test_line_trimmed_replacer_finds_match() {
        let content = "  line 1\n    line 2\nline 3";
        let find = "line 1\n  line 2\nline 3";
        let matches = line_trimmed_replacer(content, find);
        assert_eq!(matches.len(), 1);
        assert!(matches[0].contains("line 1"));
    }

    #[test]
    fn test_whitespace_normalized_replacer_multiple_spaces() {
        let content = "This   has    multiple     spaces";
        let find = "This has multiple spaces";
        let matches = whitespace_normalized_replacer(content, find);
        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn test_indentation_flexible_replacer_different_indent() {
        let content = "    def function():\n        print(\"hello\")\n        return True";
        let find = "def function():\n    print(\"hello\")\n    return True";
        let matches = indentation_flexible_replacer(content, find);
        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn test_escape_normalized_replacer() {
        // Content has escaped \n, find has actual newline
        let content = r#"print("Hello\nWorld")"#;
        let find = "print(\"Hello\nWorld\")"; // This has an actual newline
        let matches = escape_normalized_replacer(content, find);
        // The unescaped find contains a newline, so it won't match the single-line content
        // But direct match with unescaped version should work if content had actual newline
        // This test verifies the escape handling logic runs without panicking
        assert!(matches.len() <= 1);
    }

    #[test]
    fn test_escape_normalized_replacer_actual_escape() {
        // Content has escaped \n that gets unescaped to actual newline
        // The replacer should find it when searching for the unescaped version
        let content = "line1\nline2"; // actual newline
        let find = "line1\\nline2"; // escaped \n (backslash-n as two chars)
        let matches = escape_normalized_replacer(content, find);
        // After unescaping find, it becomes "line1\nline2" which matches content
        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn test_block_anchor_simple_match() {
        let content =
            "def function():\n    print(\"hello\")\n    return True\n\ndef other():\n    pass";
        let find = "def function():\n    print(\"hello\")\n    return True";
        let matches = block_anchor_replacer(content, find);
        assert_eq!(matches.len(), 1);
        assert!(matches[0].contains("def function():"));
    }

    #[test]
    fn test_block_anchor_insufficient_lines() {
        let content = "line1\nline2";
        let find = "line1\nline2"; // Only 2 lines, needs at least 3
        let matches = block_anchor_replacer(content, find);
        assert!(matches.is_empty());
    }

    #[test]
    fn test_block_anchor_similarity_scoring() {
        let content = "def function():\n    print(\"hello world\")\n    return True";
        let find = "def function():\n    print(\"hello python\")\n    return True"; // Different middle
        let matches = block_anchor_replacer(content, find);
        // Should match due to anchor lines and reasonable similarity
        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn test_block_anchor_block_length() {
        let content = "def f():\n    a = 1\n\n    b = 2\n    c = 3\n    return a\n";
        let block = content.trim_end();

        // Blank lines don't count, and one line of the search text may be missing in the block
        let find = "def f():\n    a = 11\n    b = 2\n    c = 3\n    return a";
        assert_eq!(block_anchor_replacer(content, find), vec![block]);
        let find = "def f():\n    a = 1\n    x()\n    b = 2\n    c = 3\n    return a";
        assert_eq!(block_anchor_replacer(content, find), vec![block]);

        // A line that the search text doesn't mention would be deleted
        let find = "def f():\n    a = 1\n    b = 2\n    return a";
        assert!(block_anchor_replacer(content, find).is_empty());

        // Only a part of the block, up to the inner brace
        let content = "f {\n  a(1);\n  b;\n  c;\n  if d {\n    e;\n  }\n} // f\n";
        let find = "f {\n  a(1);\n  b;\n  c;\n  if d {\n    e;\n  }\n}";
        assert!(block_anchor_replacer(content, find).is_empty());
    }

    #[test]
    fn test_block_anchor_returns_all_blocks_without_a_clear_winner() {
        let content = "f(\n  a = 11\n)\nf(\n  a = 12\n)\nf(\n  b = 345\n)\n";
        assert_eq!(
            block_anchor_replacer(content, "f(\n  a = 19\n)"),
            vec!["f(\n  a = 11\n)", "f(\n  a = 12\n)"]
        );
        // One typo: the other blocks differ much more
        assert_eq!(
            block_anchor_replacer(content, "f(\n  b = 3456\n)"),
            vec!["f(\n  b = 345\n)"]
        );
    }

    #[test]
    fn test_context_aware_match() {
        let content = "# Start marker\nsome code here\nmore code\n# End marker\n\nother content";
        let find = "# Start marker\nsome code here\nmore code\n# End marker";
        let matches = context_aware_replacer(content, find);
        assert_eq!(matches.len(), 1);
        assert!(matches[0].contains("Start marker"));
        assert!(matches[0].contains("End marker"));
    }

    #[test]
    fn test_context_aware_insufficient_lines() {
        let content = "line1\nline2";
        let find = "line1\nline2";
        let matches = context_aware_replacer(content, find);
        assert!(matches.is_empty()); // Need at least 3 lines
    }

    // ========================================================================
    // Levenshtein Distance Tests
    // ========================================================================

    #[test]
    fn test_levenshtein_empty_strings() {
        assert_eq!(levenshtein_distance("", ""), 0);
        assert_eq!(levenshtein_distance("abc", ""), 3);
        assert_eq!(levenshtein_distance("", "abc"), 3);
    }

    #[test]
    fn test_levenshtein_identical() {
        assert_eq!(levenshtein_distance("hello", "hello"), 0);
    }

    #[test]
    fn test_levenshtein_single_operations() {
        assert_eq!(levenshtein_distance("cat", "bat"), 1); // substitution
        assert_eq!(levenshtein_distance("cat", "cats"), 1); // insertion
        assert_eq!(levenshtein_distance("cats", "cat"), 1); // deletion
    }

    #[test]
    fn test_levenshtein_complex() {
        assert_eq!(levenshtein_distance("kitten", "sitting"), 3);
    }

    // ========================================================================
    // Replace Content Tests
    // ========================================================================

    #[test]
    fn test_simple_replacement() {
        let content = "hello world\nfoo bar\nbaz qux";
        let result = replace_content(content, "foo bar", "replaced", false, None).unwrap();

        assert_eq!(result.content, "hello world\nreplaced\nbaz qux");
        assert_eq!(result.matched_text, "foo bar");
        assert_eq!(result.strategy, "simple");
    }

    #[test]
    fn test_line_trimmed_replacement() {
        // When searching for "foo bar", simple replacer finds it as a substring
        // of "    foo bar    ", so it just replaces the exact substring
        let content = "  hello world  \n    foo bar    \nbaz";
        let result = replace_content(content, "foo bar", "replaced", false, None).unwrap();

        assert_eq!(result.content, "  hello world  \n    replaced    \nbaz");
        assert_eq!(result.matched_text, "foo bar");
        assert_eq!(result.strategy, "simple");
    }

    #[test]
    fn test_line_trimmed_replacement_multiline() {
        // Line-trimmed matching is useful for multi-line blocks where
        // indentation differs but content matches when trimmed
        let content = "    def foo():\n        return 42\n";
        let result = replace_content(
            content,
            "def foo():\n    return 42", // Different indentation
            "def bar():\n    return 0",
            false,
            None,
        )
        .unwrap();

        assert!(result.content.contains("def bar()"));
        assert_eq!(result.strategy, "line_trimmed");
    }

    #[test]
    fn test_multiline_replacement() {
        let content = "def foo():\n    return 42\n\ndef bar():\n    return 0";
        let result = replace_content(
            content,
            "def foo():\n    return 42",
            "def foo():\n    return 100",
            false,
            None,
        )
        .unwrap();

        assert!(result.content.contains("return 100"));
        assert_eq!(result.start_line, 1);
    }

    #[test]
    fn test_replace_all() {
        let content = "foo bar\nfoo bar\nfoo bar";
        let result = replace_content(content, "foo bar", "replaced", true, None).unwrap();

        assert_eq!(result.content, "replaced\nreplaced\nreplaced");
    }

    #[test]
    fn test_multiple_matches_error() {
        let content = "foo bar\nother\nfoo bar";
        let result = replace_content(content, "foo bar", "replaced", false, None);

        match result {
            Err(ReplaceError::MultipleMatches { locations, .. }) => {
                assert_eq!(locations, vec![1, 3]);
            }
            _ => panic!("Expected MultipleMatches error"),
        }
    }

    #[test]
    fn test_line_hint_disambiguates() {
        let content = "foo bar\nother\nfoo bar";
        let result = replace_content(content, "foo bar", "replaced", false, Some(3)).unwrap();

        assert_eq!(result.content, "foo bar\nother\nreplaced");
        assert_eq!(result.start_line, 3);
    }

    #[test]
    fn test_not_found_error() {
        let content = "hello world";
        let result = replace_content(content, "not found", "replaced", false, None);

        match result {
            Err(ReplaceError::NotFound { message, .. }) => {
                assert!(message.contains("not found"));
            }
            _ => panic!("Expected NotFound error"),
        }
    }

    #[test]
    fn test_no_change_error() {
        let content = "hello world";
        let result = replace_content(content, "hello", "hello", false, None);

        match result {
            Err(ReplaceError::NoChange) => {}
            _ => panic!("Expected NoChange error"),
        }
    }

    #[test]
    fn test_block_anchor_replacement() {
        // Block anchor matching uses first/last line as anchors
        // The middle lines can have some differences
        let content = "def foo():\n    x = 1\n    y = 2\n    return x + y\n\ndef bar():\n    pass";
        let result = replace_content(
            content,
            "def foo():\n    x = 1\n    z = 2\n    return x + y", // 'z' instead of 'y' in middle
            "def foo():\n    return 3",
            false,
            None,
        )
        .unwrap();

        assert!(result.content.contains("return 3"));
        assert_eq!(result.strategy, "block_anchor");
    }

    #[test]
    fn test_whitespace_normalized() {
        let content = "if (  x   ==   y  ) {";
        let result =
            replace_content(content, "if (x == y) {", "if (x != y) {", false, None).unwrap();

        assert!(result.content.contains("if (x != y) {"));
    }

    #[test]
    fn test_indentation_flexible() {
        let content = "        deeply indented\n        code here";
        let result = replace_content(
            content,
            "deeply indented\ncode here",
            "replaced\nlines",
            false,
            None,
        )
        .unwrap();

        assert!(result.content.contains("replaced"));
    }

    #[test]
    fn test_levenshtein() {
        assert_eq!(levenshtein_distance("", ""), 0);
        assert_eq!(levenshtein_distance("abc", ""), 3);
        assert_eq!(levenshtein_distance("", "abc"), 3);
        assert_eq!(levenshtein_distance("abc", "abc"), 0);
        assert_eq!(levenshtein_distance("abc", "abd"), 1);
        assert_eq!(levenshtein_distance("kitten", "sitting"), 3);
    }

    #[test]
    fn test_calculate_similarity() {
        assert!((calculate_similarity("hello", "hello") - 1.0).abs() < 0.001);
        assert!((calculate_similarity("hello", "hallo") - 0.8).abs() < 0.001);
        assert!(calculate_similarity("abc", "xyz") < 0.5);
    }

    #[test]
    fn test_context_aware_matching() {
        // Test context-aware matching with similar middle content
        // The middle line "# comment" vs "# coment" has high similarity (~0.9)
        let content = "def test():\n    # comment\n    return True\n\ndef other():\n    pass";
        let result = replace_content(
            content,
            "def test():\n    # coment\n    return True", // Minor typo in "comment"
            "def test():\n    return False",
            false,
            None,
        );

        // Should match because middle line similarity is above threshold (0.6)
        assert!(result.is_ok(), "Expected match with similar middle content");
    }

    #[test]
    fn test_context_aware_rejects_dissimilar() {
        // Test that context-aware matching rejects very different middle content
        let content = "def test():\n    # comment\n    return True\n\ndef other():\n    pass";
        let result = replace_content(
            content,
            "def test():\n    # completely different comment text here\n    return True",
            "def test():\n    return False",
            false,
            None,
        );

        // Should fail because middle line similarity is below threshold
        assert!(
            result.is_err()
                || result
                    .as_ref()
                    .map(|r| r.strategy != "block_anchor" && r.strategy != "context_aware")
                    .unwrap_or(false),
            "Should not match via anchor-based strategy with dissimilar middle content"
        );
    }

    // ========================================================================
    // Additional Integration Tests (from Python test suite)
    // ========================================================================

    #[test]
    fn test_multiline_function_replacement() {
        let content = r#"def old_function():
    print("old")
    return False

def other_function():
    pass"#;

        let old_string = "def old_function():\n    print(\"old\")\n    return False";
        let new_string = "def new_function():\n    print(\"new\")\n    return True";

        let result = replace_content(content, old_string, new_string, false, None).unwrap();
        assert!(result.content.contains("def new_function():"));
        assert!(result.content.contains("def other_function():"));
    }

    #[test]
    fn test_whitespace_flexibility_multiline() {
        let content = "if   condition   :\n    do_something()";
        let old_string = "if condition:\n    do_something()";
        let new_string = "if new_condition:\n    do_something_else()";

        let result = replace_content(content, old_string, new_string, false, None).unwrap();
        assert!(result.content.contains("new_condition"));
    }

    #[test]
    fn test_unicode_content() {
        let content = "# Test with émojis 🐍 and ñoño";
        let result = replace_content(content, "émojis 🐍", "Unicode 🎉", false, None).unwrap();
        assert!(result.content.contains("Unicode 🎉"));
    }

    #[test]
    fn test_fuzzy_match_info_in_error() {
        let content = "def hello_world():\n    return True";
        let result = replace_content(
            content,
            "def hello_word():\n    return True",
            "new",
            false,
            None,
        );

        match result {
            Err(ReplaceError::NotFound { closest_match, .. }) => {
                // Should find a close fuzzy match
                assert!(closest_match.is_some());
                let info = closest_match.unwrap();
                assert!(info.similarity > 0.8);
            }
            _ => panic!("Expected NotFound error with fuzzy match info"),
        }
    }

    #[test]
    fn test_line_numbers_correct() {
        let content = "line 1\nline 2\nline 3\nline 4\nline 5";
        let result = replace_content(content, "line 3", "replaced", false, None).unwrap();

        assert_eq!(result.start_line, 3);
        assert_eq!(result.end_line, 3);
    }

    #[test]
    fn test_multiline_line_numbers() {
        let content = "line 1\nstart\nmiddle\nend\nline 5";
        let result =
            replace_content(content, "start\nmiddle\nend", "replaced", false, None).unwrap();

        assert_eq!(result.start_line, 2);
        assert_eq!(result.end_line, 4);
    }

    #[test]
    fn test_replace_all_counts_correctly() {
        let content = "test here\ntest there\ntest everywhere";
        let result = replace_content(content, "test", "pass", true, None).unwrap();

        assert_eq!(result.content, "pass here\npass there\npass everywhere");
    }

    #[test]
    fn test_empty_content() {
        let result = replace_content("", "anything", "new", false, None);
        assert!(matches!(result, Err(ReplaceError::NotFound { .. })));
    }

    #[test]
    fn test_special_regex_characters() {
        // Ensure special regex chars are handled as literals
        let content = "value = $100.00 (approx)";
        let result = replace_content(content, "$100.00", "$200.00", false, None).unwrap();
        assert_eq!(result.content, "value = $200.00 (approx)");
    }

    #[test]
    fn test_newline_at_end_handling() {
        let content = "line 1\nline 2\n";
        let result = replace_content(content, "line 2\n", "replaced\n", false, None).unwrap();
        assert_eq!(result.content, "line 1\nreplaced\n");
    }

    #[test]
    fn test_windows_line_endings() {
        let content = "line 1\r\nline 2\r\nline 3";
        let result = replace_content(content, "line 2", "replaced", false, None).unwrap();
        assert!(result.content.contains("replaced"));
    }

    // ========================================================================
    // Trim Diff Tests
    // ========================================================================

    #[test]
    fn test_trim_diff_removes_common_indent() {
        let diff = "--- a/file.py\n+++ b/file.py\n@@ -1,3 +1,3 @@\n     def foo():\n-        return 1\n+        return 2\n     pass";
        let trimmed = trim_diff(diff);

        // Should remove 4 spaces of common indent from content lines
        assert!(trimmed.contains("-    return 1") || trimmed.contains("- return 1"));
        assert!(trimmed.contains("+    return 2") || trimmed.contains("+ return 2"));
    }

    #[test]
    fn test_trim_diff_preserves_headers() {
        let diff = "--- a/file.py\n+++ b/file.py\n-old\n+new";
        let trimmed = trim_diff(diff);

        assert!(trimmed.contains("--- a/file.py"));
        assert!(trimmed.contains("+++ b/file.py"));
    }

    #[test]
    fn test_trim_diff_counts_changed_lines_that_look_like_headers() {
        // `-- x` is not indented, so nothing can be cut from the other lines
        let diff = "     a\n--- x\n+    b";
        assert_eq!(trim_diff(diff), diff);
    }

    #[test]
    fn test_trim_diff_no_indent() {
        let diff = "-old line\n+new line";
        let trimmed = trim_diff(diff);

        // No common indent, should be unchanged
        assert_eq!(trimmed, diff);
    }

    #[test]
    fn test_trim_diff_empty() {
        let diff = "";
        let trimmed = trim_diff(diff);
        assert_eq!(trimmed, "");
    }

    // ========================================================================
    // Improvement Tests (from IMPROVEMENTS.md)
    // ========================================================================

    #[test]
    fn test_empty_string_validation() {
        // Empty old_string should give a clear error message
        let content = "some content";
        let result = replace_content(content, "", "new", false, None);

        match result {
            Err(ReplaceError::NotFound { message, .. }) => {
                assert!(
                    message.contains("cannot be empty"),
                    "Expected clear error for empty search text, got: {}",
                    message
                );
            }
            _ => panic!("Expected NotFound error for empty search text"),
        }
    }

    #[test]
    fn test_crlf_content_with_lf_search() {
        // Content has CRLF (Windows), search has LF (Unix)
        let content = "line 1\r\nline 2\r\nline 3";
        let result = replace_content(content, "line 2", "replaced", false, None).unwrap();

        // Should work due to CRLF normalization
        assert!(result.content.contains("replaced"));
        assert_eq!(result.start_line, 2);
    }

    #[test]
    fn test_lf_content_with_crlf_search() {
        // Content has LF, search has CRLF
        let content = "line 1\nline 2\nline 3";
        let result = replace_content(content, "line 1\r\nline 2", "replaced", false, None).unwrap();

        // Should work due to CRLF normalization
        assert!(result.content.contains("replaced"));
    }

    #[test]
    fn test_multiline_crlf_normalization() {
        // Both content and search have CRLF
        let content = "def foo():\r\n    return 1\r\n";
        let result = replace_content(
            content,
            "def foo():\r\n    return 1",
            "def foo():\n    return 2",
            false,
            None,
        )
        .unwrap();

        assert!(result.content.contains("return 2"));
    }

    #[test]
    fn test_multiple_matches_error_includes_previews() {
        let content = "def foo():  # Helper\n    pass\n\ndef foo():  # Main\n    pass";
        let result = replace_content(content, "def foo():", "def bar():", false, None);

        match result {
            Err(ReplaceError::MultipleMatches { message, locations }) => {
                // Should include line numbers
                assert!(message.contains("lines:"));
                // Should include preview text
                assert!(message.contains("Match previews"));
                // Should include at least one preview line
                assert!(message.contains("Line "));
                // Locations should be correct
                assert_eq!(locations, vec![1, 4]);
            }
            _ => panic!("Expected MultipleMatches error"),
        }
    }

    #[test]
    fn test_block_anchor_requires_similarity() {
        // Test that block anchor matching now requires meaningful similarity
        // The middle content differs significantly
        let content = "def function():\n    yield item * 2\n    return True";
        let find = "def function():\n    yield item * 3\n    return True"; // Different middle

        // With the new threshold of 0.6, this should still match if similarity is reasonable
        // The similarity should be high enough since only one character differs
        let matches = block_anchor_replacer(content, find);

        // Should match because similarity is still high (only "2" vs "3" differs)
        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn test_block_anchor_rejects_low_similarity() {
        // Block anchor should reject when middle content is very different
        let content = "def function():\n    completely different code here\n    return True";
        let find = "def function():\n    something entirely else\n    return True";

        let matches = block_anchor_replacer(content, find);

        // Should NOT match because middle line similarity is too low
        // This tests the BLOCK_THRESHOLD = 0.6 improvement
        assert!(
            matches.is_empty(),
            "Block anchor should reject low similarity matches"
        );
    }

    #[test]
    fn test_bounded_levenshtein_matches_full_distance() {
        let words = [
            "",
            "a",
            "kitten",
            "sitting",
            "äöü straße",
            "strasse",
            "fn main() { println!(\"hi\"); }",
            "fn main() { print!(\"ho\") }",
            "漢字かな",
        ];
        for a in words {
            for b in words {
                let full = levenshtein_distance(a, b);
                let ac: Vec<char> = a.chars().collect();
                let bc: Vec<char> = b.chars().collect();
                for k in 0..=12 {
                    let expected = (full <= k).then_some(full);
                    assert_eq!(
                        bounded_levenshtein(&ac, &bc, k),
                        expected,
                        "{a:?} {b:?} {k}"
                    );
                }
            }
        }
    }

    #[test]
    fn test_distance_of_long_texts() {
        // 100 KB: a few differences are found, but no attempt is made to count thousands
        let text: String = (0..20_000)
            .map(|i| format!("{:05}", i * 7919 % 99_991))
            .collect();
        let similar = text.replacen("07919", "o7919", 1) + "!";
        let changed: String = text.chars().rev().collect();
        assert_eq!(levenshtein_distance(&text, &text), 0);
        assert_eq!(levenshtein_distance(&text, &text[..60_000]), 40_000);
        assert_eq!(levenshtein_distance(&text, &similar), 2);
        assert_eq!(levenshtein_distance(&text, &changed), 100_000);
    }

    #[test]
    fn test_match_positions_with_multibyte_start() {
        assert_eq!(find_match_positions("äx\näx\n", "äx"), vec![(1, 0), (2, 4)]);
        assert_eq!(
            find_match_positions("ääää", "ää"),
            vec![(1, 0), (1, 2), (1, 4)]
        );
        let result = replace_content("→a\n→a\n→a\n", "→a", "b", false, Some(3)).unwrap();
        assert_eq!(result.content, "→a\n→a\nb\n");
    }

    #[test]
    fn test_trim_diff_unicode_whitespace_indent() {
        assert_eq!(trim_diff("+  a\n+\u{3000}b"), "+  a\n+\u{3000}b");
        assert_eq!(trim_diff("+\t\ta\n+\t\u{a0}b"), "+\ta\n+\u{a0}b");
        assert_eq!(trim_diff("+\ta\n+\u{a0}"), "+a\n+\u{a0}");
    }

    #[test]
    fn test_crlf_is_kept() {
        let result = replace_content("a\r\nb\r\nc\r\n", "b", "B", false, None).unwrap();
        assert_eq!(result.content, "a\r\nB\r\nc\r\n");
        let mixed = replace_content("a\r\nb\nc", "b", "B", false, None).unwrap();
        assert_eq!(mixed.content, "a\r\nB\nc");
    }

    #[test]
    fn test_similarity_uses_char_lengths() {
        assert!((calculate_similarity("ää", "äb") - 0.5).abs() < 0.001);
    }

    #[test]
    fn test_fuzzy_match_exact_threshold_multiples_of_five() {
        for (content, old) in [
            ("hello", "hallo"),                     // len 5, dist 1 -> 0.8
            ("hello12345", "hallo12346"),           // len 10, dist 2 -> 0.8
            ("hello1234567890", "hallo1234667891"), // len 15, dist 3 -> 0.8
        ] {
            match replace_content(content, old, "replacement", false, None) {
                Err(ReplaceError::NotFound {
                    closest_match: Some(info),
                    ..
                }) => {
                    assert!(
                        (info.similarity - FUZZY_THRESHOLD).abs() < 1e-12,
                        "{content:?} vs {old:?}: expected {FUZZY_THRESHOLD}, got {}",
                        info.similarity
                    );
                }
                other => panic!(
                    "Expected NotFound with closest_match for {content:?} vs {old:?}, got {other:?}"
                ),
            }
        }

        // Below threshold must still be rejected despite ceil() on the search bound
        for (content, old) in [
            ("hello", "haxxo"),           // len 5, dist 2 -> 0.6
            ("hellox", "haxxox"),         // len 6, dist 2 -> 0.667
            ("hello12345", "haxxo12346"), // len 10, dist 3 -> 0.7
        ] {
            match replace_content(content, old, "replacement", false, None) {
                Err(ReplaceError::NotFound { closest_match, .. }) => {
                    assert!(
                        closest_match.is_none(),
                        "Expected no closest_match for {content:?} vs {old:?}, got {closest_match:?}"
                    );
                }
                other => panic!(
                    "Expected NotFound without closest_match for {content:?} vs {old:?}, got {other:?}"
                ),
            }
        }
    }

    #[test]
    fn test_no_change_when_only_line_endings_differ() {
        for (content, old, new) in [
            ("a\r\nb\r\nc", "a\r\nb", "a\nb"),
            ("a\nb\nc", "a\r\nb", "a\nb"),
            ("a\nb\nc", "a\nb", "a\r\nb"),
            ("a\nb\nc", "x\r\ny", "x\ny"),
        ] {
            let result = replace_content(content, old, new, false, None);
            assert!(
                matches!(result, Err(ReplaceError::NoChange)),
                "Expected NoChange for content={content:?}, old={old:?}, new={new:?}, got {result:?}"
            );
        }
    }
}
