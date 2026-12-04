//! Pure batch rename preview and dependency ordering.

use crate::Entry;
pub use crate::entry::EntryIdentity;
use regex::{Regex, RegexBuilder};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::Path;

const NAME_MAX: usize = 255;
const NAME_TOO_LONG: &str = "Name exceeds 255 bytes";
// Find and replace can shorten a name, so the intermediate text may exceed
// NAME_MAX. This bounds it, so pasted templates or replacements that expand at
// every match cannot grow without limit.
const WORK_MAX: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Case {
    #[default]
    Keep,
    Lower,
    Upper,
    Title,
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub template: String,
    pub include_extension: bool,
    pub find: String,
    pub replace: String,
    pub regex: bool,
    pub match_case: bool,
    pub case: Case,
    pub start: usize,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            template: "{name}".into(),
            include_extension: false,
            find: String::new(),
            replace: String::new(),
            regex: false,
            match_case: false,
            case: Case::Keep,
            start: 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Unchanged,
    Renamed,
    Invalid(String),
    Conflict(&'static str),
}

#[derive(Clone, Debug)]
pub struct Row {
    pub old: OsString,
    pub new: Option<OsString>,
    pub status: Status,
}

pub fn preview(sources: &[Entry], siblings: &HashSet<OsString>, rule: &Rule) -> Vec<Row> {
    let rule = CompiledRule::new(rule);
    let mut rows: Vec<_> = sources
        .iter()
        .enumerate()
        .map(|(index, source)| {
            let result = rule
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|rule| rule.name(source, index));
            let (new, status) = match result {
                Ok(new) if new == source.raw_name => (Some(new), Status::Unchanged),
                Ok(new) if let Some(reason) = invalid_name(&new) => {
                    (Some(new), Status::Invalid(reason.into()))
                }
                Ok(new) => (Some(new), Status::Renamed),
                Err(reason) => (None, Status::Invalid(reason)),
            };
            Row {
                old: source.raw_name.clone(),
                new,
                status,
            }
        })
        .collect();
    let selected: HashSet<_> = sources
        .iter()
        .map(|entry| entry.raw_name.as_os_str())
        .collect();
    let mut targets = HashMap::new();
    for row in &rows {
        if matches!(row.status, Status::Renamed | Status::Unchanged)
            && let Some(new) = &row.new
        {
            *targets.entry(new.clone()).or_insert(0usize) += 1;
        }
    }
    for row in &mut rows {
        if matches!(row.status, Status::Invalid(_)) {
            continue;
        }
        if let Some(new) = &row.new {
            if targets[new] > 1 {
                row.status = Status::Conflict("Multiple entries target this name");
            } else if siblings.contains(new) && !selected.contains(new.as_os_str()) {
                row.status = Status::Conflict("Name taken by an unselected entry");
            }
        }
    }
    rows
}

fn invalid_name(name: &OsStr) -> Option<&'static str> {
    if name.as_encoded_bytes().len() > NAME_MAX {
        return Some(NAME_TOO_LONG);
    }
    let name = name.to_str()?;
    if name.trim().is_empty() {
        Some("Name cannot be empty")
    } else if name == "." || name == ".." {
        Some("Name cannot be . or ..")
    } else if name.contains(['/', '\0']) || cfg!(windows) && name.contains(['\\', ':']) {
        Some("Name must be a single path component")
    } else {
        None
    }
}

struct CompiledRule<'a> {
    rule: &'a Rule,
    template: Vec<Token<'a>>,
    find: Option<Regex>,
}

impl<'a> CompiledRule<'a> {
    fn new(rule: &'a Rule) -> Result<Self, String> {
        let template = tokens(&rule.template)?;
        let find = if rule.find.is_empty() {
            None
        } else {
            let pattern = if rule.regex {
                rule.find.clone()
            } else {
                regex::escape(&rule.find)
            };
            Some(
                RegexBuilder::new(&pattern)
                    .case_insensitive(!rule.match_case)
                    .build()
                    .map_err(|error| {
                        let reason = error.to_string();
                        reason.lines().last().unwrap_or(&reason).to_owned()
                    })?,
            )
        };
        Ok(Self {
            rule,
            template,
            find,
        })
    }

    fn name(&self, entry: &Entry, index: usize) -> Result<OsString, String> {
        let source = entry.raw_name.to_str().ok_or("Name is not valid UTF-8")?;
        let extension = Path::new(source)
            .extension()
            .and_then(OsStr::to_str)
            .filter(|ext| !entry.kind.is_navigable() && !ext.is_empty())
            .unwrap_or_default();
        let suffix_len = extension.len() + usize::from(!extension.is_empty());
        let (stem, suffix) = source.split_at(source.len() - suffix_len);
        let mut name = String::new();
        for token in &self.template {
            match token {
                Token::Text(text) => push_within(&mut name, text)?,
                Token::Name => push_within(&mut name, stem)?,
                Token::Extension => push_within(&mut name, extension)?,
                Token::Counter(width) => {
                    use std::fmt::Write as _;
                    let n = self
                        .rule
                        .start
                        .checked_add(index)
                        .ok_or("Counter is too large")?;
                    // A counter adds at most 255 bytes of padding and 20 digits,
                    // so checking after the write keeps the bound.
                    let _ = write!(name, "{n:0width$}");
                    within_work(name.len(), 0)?;
                }
            }
        }
        if self.rule.include_extension && self.rule.template == "{name}" {
            name.push_str(suffix);
        }
        if let Some(find) = &self.find {
            name = self.replace(find, &name)?;
        }
        name = change_case(name, self.rule.case);
        let original = if self.rule.include_extension {
            source
        } else {
            stem
        };
        let trimmed = if name == original { &name } else { name.trim() };
        let suffix = if self.rule.include_extension {
            ""
        } else {
            suffix
        };
        if trimmed.len() + suffix.len() > NAME_MAX {
            return Err(NAME_TOO_LONG.into());
        }
        if trimmed.len() != name.len() {
            name = trimmed.into();
        }
        name.push_str(suffix);
        Ok(name.into())
    }
}

impl CompiledRule<'_> {
    /// `Regex::replace_all`, refusing any append that would pass the work bound.
    fn replace(&self, find: &Regex, name: &str) -> Result<String, String> {
        let replace = &self.rule.replace;
        let references = if self.rule.regex {
            replace.matches('$').count()
        } else {
            0
        };
        let mut result = String::new();
        let mut last = 0;
        for captures in find.captures_iter(name) {
            let Some(found) = captures.get(0) else {
                continue;
            };
            push_within(&mut result, &name[last..found.start()])?;
            if self.rule.regex {
                // Every group lies inside the match, so each `$` reference adds
                // at most the match's length. Refuse before expanding, even when
                // the actual expansion would have been shorter.
                let longest = replace
                    .len()
                    .saturating_add(references.saturating_mul(found.len()));
                within_work(result.len(), longest)?;
                captures.expand(replace, &mut result);
            } else {
                push_within(&mut result, replace)?;
            }
            last = found.end();
        }
        push_within(&mut result, &name[last..])?;
        Ok(result)
    }
}

fn within_work(len: usize, extra: usize) -> Result<(), String> {
    if len.saturating_add(extra) > WORK_MAX {
        Err(NAME_TOO_LONG.into())
    } else {
        Ok(())
    }
}

fn push_within(text: &mut String, piece: &str) -> Result<(), String> {
    within_work(text.len(), piece.len())?;
    text.push_str(piece);
    Ok(())
}

#[derive(Debug)]
enum Token<'a> {
    Text(&'a str),
    Name,
    Extension,
    Counter(usize),
}

fn tokens(mut text: &str) -> Result<Vec<Token<'_>>, &'static str> {
    let mut result = Vec::new();
    while let Some(index) = text.find(['{', '}']) {
        let (literal, rest) = text.split_at(index);
        result.push(Token::Text(literal));
        if let Some(after) = rest.strip_prefix("{{").or_else(|| rest.strip_prefix("}}")) {
            result.push(Token::Text(&rest[..1]));
            text = after;
            continue;
        }
        let (token, after) = rest
            .strip_prefix('{')
            .and_then(|rest| rest.split_once('}'))
            .ok_or("Unclosed or unmatched template brace")?;
        result.push(match token {
            "name" => Token::Name,
            "ext" => Token::Extension,
            "n" => Token::Counter(0),
            token if let Some(width) = token.strip_prefix("n:") => {
                let width = width
                    .parse()
                    .ok()
                    .filter(|width| *width <= 255)
                    .ok_or("Counter padding must be between 0 and 255")?;
                Token::Counter(width)
            }
            _ => return Err("Unknown template token"),
        });
        text = after;
    }
    result.push(Token::Text(text));
    Ok(result)
}

fn change_case(name: String, case: Case) -> String {
    match case {
        Case::Keep => name,
        Case::Lower => name.to_lowercase(),
        Case::Upper => name.to_uppercase(),
        Case::Title => {
            let mut word_start = true;
            let mut result = String::new();
            for ch in name.chars() {
                if word_start {
                    result.extend(ch.to_uppercase());
                } else {
                    result.extend(ch.to_lowercase());
                }
                word_start = !ch.is_alphanumeric();
            }
            result
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rename {
    pub old: OsString,
    pub new: OsString,
}

#[derive(Clone, Debug)]
pub struct Plan(Vec<Rename>);

impl Plan {
    pub fn from_preview(rows: &[Row]) -> Option<Self> {
        let mut sources = HashSet::new();
        let mut targets = HashSet::new();
        let renames = rows
            .iter()
            .map(|row| {
                let target = row.new.as_ref()?;
                if !matches!(row.status, Status::Renamed | Status::Unchanged)
                    || !component(&row.old)
                    || !component(target)
                    || row.old != *target && invalid_name(target).is_some()
                    || !sources.insert(&row.old)
                    || !targets.insert(target)
                {
                    return None;
                }
                Some(Rename {
                    old: row.old.clone(),
                    new: target.clone(),
                })
            })
            .collect::<Option<_>>()?;
        Some(Self(renames))
    }

    pub fn renames(&self) -> &[Rename] {
        &self.0
    }

    pub fn changed_count(&self) -> usize {
        self.0
            .iter()
            .filter(|rename| rename.old != rename.new)
            .count()
    }

    /// Builds the undo plan from the entries that will move.
    pub fn inverse(&self) -> Self {
        Self(
            self.0
                .iter()
                .filter(|rename| rename.old != rename.new)
                .map(|rename| Rename {
                    old: rename.new.clone(),
                    new: rename.old.clone(),
                })
                .collect(),
        )
    }

    pub fn steps(&self) -> Vec<Step<'_>> {
        let changed: Vec<_> = self
            .0
            .iter()
            .enumerate()
            .filter(|(_, rename)| rename.old != rename.new)
            .collect();
        let sources: HashSet<_> = changed.iter().map(|(_, rename)| &rename.old).collect();
        let predecessors: HashMap<_, _> = changed
            .iter()
            .map(|&(i, rename)| (&rename.new, (i, rename)))
            .collect();
        let mut steps = Vec::with_capacity(changed.len());
        let mut done = HashSet::new();
        for &(i, rename) in &changed {
            if !sources.contains(&rename.new) {
                append_chain((i, rename), &predecessors, &mut done, &mut steps);
            }
        }
        // Unique destinations make every component a chain or a cycle. One temporary
        // sibling frees a name in each remaining cycle.
        for (i, rename) in changed {
            if done.insert(i) {
                steps.push(Step {
                    entry: i,
                    from: Name::Entry(&rename.old),
                    to: Name::Temporary(i),
                });
                if let Some(&next) = predecessors.get(&rename.old) {
                    append_chain(next, &predecessors, &mut done, &mut steps);
                }
                steps.push(Step {
                    entry: i,
                    from: Name::Temporary(i),
                    to: Name::Entry(&rename.new),
                });
            }
        }
        steps
    }
}

fn component(name: &OsStr) -> bool {
    Path::new(name).file_name() == Some(name) && !name.as_encoded_bytes().contains(&0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Name<'a> {
    Entry(&'a OsStr),
    Temporary(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step<'a> {
    pub entry: usize,
    pub from: Name<'a>,
    pub to: Name<'a>,
}

fn append_chain<'a>(
    (mut i, mut rename): (usize, &'a Rename),
    predecessors: &HashMap<&OsString, (usize, &'a Rename)>,
    done: &mut HashSet<usize>,
    steps: &mut Vec<Step<'a>>,
) {
    while done.insert(i) {
        steps.push(Step {
            entry: i,
            from: Name::Entry(&rename.old),
            to: Name::Entry(&rename.new),
        });
        let Some(&next) = predecessors.get(&rename.old) else {
            break;
        };
        (i, rename) = next;
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[test]
fn generated_name_limit_counts_utf8_bytes_and_the_preserved_extension() {
    let sources = [Entry::new("a.x", crate::EntryKind::File)];
    let siblings = HashSet::new();
    let rule = Rule {
        template: format!("{}x", "é".repeat(126)),
        ..Rule::default()
    };
    let rows = preview(&sources, &siblings, &rule);
    assert_eq!(
        rows[0].new.as_ref().unwrap().as_encoded_bytes().len(),
        NAME_MAX
    );
    assert!(Plan::from_preview(&rows).is_some());

    let rule = Rule {
        find: "x$".into(),
        replace: "é".into(),
        regex: true,
        ..rule
    };
    let rows = preview(&sources, &siblings, &rule);
    assert_eq!(rows[0].status, Status::Invalid(NAME_TOO_LONG.into()));
    assert_eq!(rows[0].new, None);
    assert!(Plan::from_preview(&rows).is_none());
}
