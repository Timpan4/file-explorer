use file_explorer_core::clipboard_formats::file_uri;
use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt as _;
use std::path::{Path, PathBuf};
use zbus::{OwnedVariant, Variant};

pub(super) type Dict = HashMap<String, OwnedVariant>;
pub(super) type Filter = (String, Vec<(u32, String)>);
type RawChoice = (String, String, Vec<(String, String)>, String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Open,
    Save,
    SaveMany,
}

pub(super) struct Choice {
    id: String,
    pub label: String,
    values: Vec<(String, String)>,
    selected: usize,
}

impl Choice {
    fn new((id, label, mut values, initial): RawChoice) -> Self {
        if values.is_empty() {
            values = vec![("false".into(), "No".into()), ("true".into(), "Yes".into())];
        }
        let selected = values
            .iter()
            .position(|(key, _)| key == &initial)
            .unwrap_or_default();
        Self {
            id,
            label,
            values,
            selected,
        }
    }
    pub fn next(&mut self) {
        self.selected = (self.selected + 1) % self.values.len();
    }
    pub fn value(&self) -> &str {
        &self.values[self.selected].1
    }
}

pub(super) struct Options {
    pub mode: Mode,
    pub parent: Option<String>,
    pub app_id: String,
    pub title: String,
    pub accept: String,
    pub directory: bool,
    pub multiple: bool,
    pub folder: Option<PathBuf>,
    pub name: OsString,
    pub files: Vec<OsString>,
    pub filters: Vec<Filter>,
    pub selected_filter: usize,
    pub choices: Vec<Choice>,
    pub writable: bool,
}

fn take<T: TryFrom<OwnedVariant>>(options: &mut Dict, key: &str) -> Result<Option<T>, ()> {
    options
        .remove(key)
        .map(|v| T::try_from(v).map_err(|_| ()))
        .transpose()
}

fn native(mut bytes: Vec<u8>) -> Result<OsString, ()> {
    if bytes.last() == Some(&0) {
        bytes.pop();
    }
    if bytes.contains(&0) {
        return Err(());
    }
    Ok(OsString::from_vec(bytes))
}

impl Options {
    pub fn parse(
        mode: Mode,
        app_id: String,
        parent_window: String,
        title: String,
        mut options: Dict,
    ) -> Result<Self, ()> {
        let file = take::<Vec<u8>>(&mut options, "current_file")?
            .map(native)
            .transpose()?
            .map(PathBuf::from);
        let folder = file
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned)
            .or(take::<Vec<u8>>(&mut options, "current_folder")?
                .map(native)
                .transpose()?
                .map(PathBuf::from));
        let name = take::<String>(&mut options, "current_name")?
            .map(OsString::from)
            .or_else(|| Some(file.as_ref()?.file_name()?.to_owned()))
            .unwrap_or_default();
        let files = take::<Vec<Vec<u8>>>(&mut options, "files")?
            .unwrap_or_default()
            .into_iter()
            .map(native)
            .collect::<Result<Vec<_>, _>>()?;
        if mode == Mode::SaveMany
            && (files.is_empty()
                || files.len() > 4096
                || files
                    .iter()
                    .any(|name| Path::new(name).file_name() != Some(name.as_os_str())))
        {
            return Err(());
        }
        let mut filters = take::<Vec<Filter>>(&mut options, "filters")?.unwrap_or_default();
        let current = take::<Filter>(&mut options, "current_filter")?;
        if filters.is_empty() {
            filters.extend(current.clone());
        }
        let selected_filter = filters
            .iter()
            .position(|f| Some(f) == current.as_ref())
            .unwrap_or_default();
        let choices = take::<Vec<RawChoice>>(&mut options, "choices")?.unwrap_or_default();
        if choices.len() > 64
            || filters.len() > 128
            || filters
                .iter()
                .any(|(_, p)| p.len() > 256 || p.iter().any(|(_, s)| s.len() > 2048))
        {
            return Err(());
        }
        let directory = mode == Mode::SaveMany
            || (mode == Mode::Open && take(&mut options, "directory")?.unwrap_or(false));
        let multiple = mode == Mode::Open && take(&mut options, "multiple")?.unwrap_or(false);
        let default = match mode {
            Mode::Open if directory => "Select folder",
            Mode::Open => "Open",
            Mode::Save => "Save",
            Mode::SaveMany => "Save files",
        };
        let accept = take::<String>(&mut options, "accept_label")?
            .map(|label| label.replace('_', ""))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default.into());
        let title = if title.is_empty() {
            default.to_owned()
        } else {
            title
        };
        let parent = take(&mut options, "modal")?
            .unwrap_or(true)
            .then_some(parent_window)
            .filter(|s| !s.is_empty());
        Ok(Self {
            mode,
            parent,
            title,
            app_id,
            accept,
            directory,
            multiple,
            folder,
            name,
            files,
            filters,
            selected_filter,
            choices: choices.into_iter().map(Choice::new).collect(),
            writable: mode != Mode::Open,
        })
    }

    pub fn finish(&self, paths: &[PathBuf]) -> Result<Dict, zbus::Error> {
        let mut result = Dict::new();
        let uris = paths
            .iter()
            .map(|p| file_uri(p))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| zbus::Error::Failure(e.into()))?;
        result.insert("uris".into(), OwnedVariant::try_from(Variant::from(uris))?);
        if self.mode == Mode::Open {
            result.insert("writable".into(), self.writable.into());
        }
        if let Some(filter) = self.filters.get(self.selected_filter) {
            result.insert(
                "current_filter".into(),
                OwnedVariant::try_from(Variant::from(filter.clone()))?,
            );
        }
        if !self.choices.is_empty() {
            let choices = self
                .choices
                .iter()
                .map(|c| (c.id.clone(), c.values[c.selected].0.clone()))
                .collect::<Vec<_>>();
            result.insert(
                "choices".into(),
                OwnedVariant::try_from(Variant::from(choices))?,
            );
        }
        Ok(result)
    }
}

/// Compile each filter once per listing on the background executor.
pub(super) struct Matcher {
    globs: Vec<globset::GlobMatcher>,
    types: Vec<String>,
}

impl Matcher {
    pub fn new((_, rules): Filter) -> Self {
        let mut globs = Vec::new();
        let mut types = Vec::new();
        for (kind, pattern) in rules {
            match kind {
                0 => {
                    if let Ok(glob) = globset::Glob::new(&pattern) {
                        globs.push(glob.compile_matcher());
                    }
                }
                1 => types.push(pattern),
                _ => {}
            }
        }
        Self { globs, types }
    }

    pub fn matches(&self, name: &OsString) -> bool {
        if self.globs.iter().any(|g| g.is_match(name)) {
            return true;
        }
        if self.types.is_empty() {
            return false;
        }
        let (mime, _) = gio::content_type_guess(Some(name), None);
        self.types.iter().any(|ty| {
            ty.strip_suffix('*').is_some_and(|p| mime.starts_with(p))
                || gio::content_type_is_a(&mime, ty)
        })
    }
}
