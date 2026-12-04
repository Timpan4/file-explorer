//! Linux desktop icon names and paths. Load the catalog and resolve paths on a
//! background executor. Name matching uses the in-memory MIME database only.

use crate::places::{PlaceKind, config_home, home_dir, user_directories};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct IconNames(Arc<[String]>);

type IconCache = HashMap<(IconNames, u16, u16), Option<Arc<Path>>>;

pub struct IconCatalog {
    mime: MimeGlobs,
    folders: HashMap<PathBuf, IconNames>,
    folder: IconNames,
    unknown: IconNames,
    themes: Vec<IconTheme>,
    unthemed: Vec<IconDirectory>,
    cache: Mutex<IconCache>,
}

impl IconCatalog {
    pub fn load() -> Self {
        let home = home_dir();
        let config = config_home(&home);
        let cosmic = env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| {
            desktop
                .split(':')
                .any(|name| name.eq_ignore_ascii_case("COSMIC"))
        });
        let data = data_directories(&home);
        let roots = std::iter::once(home.join(".icons"))
            .chain(data.iter().map(|dir| dir.join("icons")))
            .chain([PathBuf::from("/usr/share/pixmaps")])
            .filter(|root| root.is_dir())
            .collect::<Vec<_>>();
        let theme = desktop_theme(&config, cosmic);
        let mime = MimeGlobs::load(data.iter().map(|dir| dir.join("mime")));
        let folders = user_directories(&home, &config)
            .into_iter()
            .chain([(PlaceKind::Home, home)])
            .map(|(kind, path)| {
                let name = match kind {
                    PlaceKind::Home => "user-home",
                    PlaceKind::Desktop => "user-desktop",
                    PlaceKind::Documents => "folder-documents",
                    PlaceKind::Downloads => "folder-download",
                    PlaceKind::Music => "folder-music",
                    PlaceKind::Pictures => "folder-pictures",
                    PlaceKind::Videos => "folder-videos",
                    PlaceKind::Root | PlaceKind::Mount => "folder",
                };
                (path, icon_names([name, "folder"]))
            })
            .collect();
        Self {
            mime,
            folders,
            folder: icon_names(["folder"]),
            unknown: icon_names(["application-octet-stream", "unknown", "text-x-generic"]),
            themes: theme_chain(theme.as_deref(), cosmic, &roots),
            unthemed: roots.into_iter().filter_map(IconDirectory::read).collect(),
            cache: Mutex::default(),
        }
    }

    /// Classify a file by name or a navigable row by its full path.
    pub fn names(&self, name: &str, directory: Option<&Path>) -> IconNames {
        match directory {
            Some(path) => self.folders.get(path).unwrap_or(&self.folder),
            None => self.mime.names(name).unwrap_or(&self.unknown),
        }
        .clone()
    }

    /// Cache both hits and misses by icon names, logical size, and output scale.
    pub fn resolve(&self, names: &IconNames, size: u16, scale: u16) -> Option<Arc<Path>> {
        let key = (names.clone(), size, scale);
        if let Some(path) = self.cache.lock().ok()?.get(&key) {
            return path.clone();
        }
        let path = self
            .themes
            .iter()
            .find_map(|theme| {
                names
                    .0
                    .iter()
                    .find_map(|name| theme.lookup(name, size, scale))
            })
            .or_else(|| {
                names
                    .0
                    .iter()
                    .find_map(|name| find_icon(name, &self.unthemed))
            })
            .map(Arc::from);
        self.cache.lock().ok()?.insert(key, path.clone());
        path
    }
}

fn data_directories(home: &Path) -> Vec<PathBuf> {
    let data_home = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));
    let data_dirs = env::var_os("XDG_DATA_DIRS")
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut dirs = vec![data_home];
    for path in env::split_paths(&data_dirs).filter(|path| path.is_absolute()) {
        if !dirs.contains(&path) {
            dirs.push(path);
        }
    }
    dirs
}

fn desktop_theme(config: &Path, cosmic: bool) -> Option<String> {
    if cosmic
        && let Ok(contents) =
            fs::read_to_string(config.join("cosmic/com.system76.CosmicTk/v1/icon_theme"))
        && let Ok(name) = ron::from_str::<String>(&contents)
        && is_component(&name)
    {
        return Some(name);
    }
    if let Ok(contents) = fs::read_to_string(config.join("gtk-3.0/settings.ini"))
        && let Some(name) = sections(&contents)
            .get("Settings")
            .and_then(|settings| settings.get("gtk-icon-theme-name"))
            .filter(|name| is_component(name))
    {
        return Some((*name).to_owned());
    }
    None
}

type Section<'a> = HashMap<&'a str, &'a str>;

fn sections(contents: &str) -> HashMap<&str, Section<'_>> {
    let mut sections: HashMap<_, Section<'_>> = HashMap::new();
    let mut section = "";
    for line in contents.lines().map(str::trim) {
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            section = name;
        } else if !line.starts_with(['#', ';'])
            && let Some((key, value)) = line.split_once('=')
        {
            sections
                .entry(section)
                .or_default()
                .insert(key.trim(), value.trim());
        }
    }
    sections
}

fn is_component(name: &str) -> bool {
    matches!(
        Path::new(name).components().next(),
        Some(Component::Normal(component)) if component == name
    ) && !name.contains('\0')
}

fn comma_list(value: &str) -> impl DoubleEndedIterator<Item = &str> {
    value
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

fn theme_chain(active: Option<&str>, cosmic: bool, roots: &[PathBuf]) -> Vec<IconTheme> {
    let mut pending: Vec<_> = ["hicolor", "Adwaita"]
        .into_iter()
        .chain(cosmic.then_some("Cosmic"))
        .chain(active)
        .map(str::to_owned)
        .collect();
    let mut seen = HashSet::new();
    let mut themes = Vec::new();
    while let Some(name) = pending.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        let theme_roots: Vec<_> = roots.iter().map(|root| root.join(&name)).collect();
        let Some(contents) = theme_roots
            .iter()
            .find_map(|root| fs::read_to_string(root.join("index.theme")).ok())
        else {
            continue;
        };
        let sections = sections(&contents);
        let Some(index) = sections.get("Icon Theme") else {
            continue;
        };
        if let Some(parents) = index.get("Inherits") {
            pending.extend(
                comma_list(parents)
                    .rev()
                    // Apply the freedesktop fallback after the desktop themes.
                    .filter(|name| *name != "hicolor" && is_component(name))
                    .map(str::to_owned),
            );
        }
        let mut seen_dirs = HashSet::new();
        let directories = ["Directories", "ScaledDirectories"]
            .into_iter()
            .filter_map(|key| index.get(key))
            .flat_map(|list| comma_list(list))
            .filter(|dir| seen_dirs.insert(*dir))
            .filter_map(|dir| ThemeDirectory::parse(dir, sections.get(dir)?, &theme_roots))
            .collect();
        themes.push(IconTheme { directories });
    }
    themes
}

struct IconTheme {
    directories: Vec<ThemeDirectory>,
}

impl IconTheme {
    fn lookup(&self, name: &str, size: u16, scale: u16) -> Option<PathBuf> {
        let mut best = None;
        for dir in &self.directories {
            let rank = dir.rank(size, scale);
            if best.as_ref().is_some_and(|(previous, _)| *previous <= rank) {
                continue;
            }
            if let Some(path) = find_icon(name, &dir.locations) {
                if !rank.0 {
                    return Some(path);
                }
                best = Some((rank, path));
            }
        }
        best.map(|(_, path)| path)
    }
}

struct ThemeDirectory {
    locations: Vec<IconDirectory>,
    min: u16,
    max: u16,
    scale: u16,
}

impl ThemeDirectory {
    fn parse(name: &str, section: &Section<'_>, roots: &[PathBuf]) -> Option<Self> {
        if !Path::new(name)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
        {
            return None;
        }
        let number = |key| section.get(key).and_then(|value| value.parse::<u16>().ok());
        let size = number("Size")?;
        let scale = number("Scale").unwrap_or(1);
        let (min, max) = match section.get("Type").copied() {
            Some("Fixed") => (size, size),
            Some("Scalable") => (
                number("MinSize").unwrap_or(size),
                number("MaxSize").unwrap_or(size),
            ),
            _ => {
                let threshold = number("Threshold").unwrap_or(2);
                (
                    size.saturating_sub(threshold),
                    size.saturating_add(threshold),
                )
            }
        };
        let locations: Vec<_> = roots
            .iter()
            .map(|root| root.join(name))
            .filter_map(IconDirectory::read)
            .collect();
        (size > 0 && scale > 0 && min <= max && !locations.is_empty()).then_some(Self {
            locations,
            min,
            max,
            scale,
        })
    }

    fn rank(&self, size: u16, scale: u16) -> (bool, u32) {
        let exact = self.scale == scale && (self.min..=self.max).contains(&size);
        let physical = u32::from(size) * u32::from(scale);
        let min = u32::from(self.min) * u32::from(self.scale);
        let max = u32::from(self.max) * u32::from(self.scale);
        (!exact, physical.abs_diff(physical.clamp(min, max)))
    }
}

struct IconDirectory {
    path: PathBuf,
    filenames: HashSet<String>,
}

impl IconDirectory {
    fn read(path: PathBuf) -> Option<Self> {
        let filenames = fs::read_dir(&path)
            .ok()?
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| name.ends_with(".png") || name.ends_with(".svg"))
            .collect::<HashSet<_>>();
        (!filenames.is_empty()).then_some(Self { path, filenames })
    }
}

fn find_icon(name: &str, locations: &[IconDirectory]) -> Option<PathBuf> {
    // These icons are painted as images, without the desktop's symbolic recoloring.
    if name.ends_with("-symbolic") {
        return None;
    }
    let png = format!("{name}.png");
    let svg = format!("{name}.svg");
    locations
        .iter()
        .flat_map(|dir| {
            [&png, &svg]
                .into_iter()
                .filter(|filename| dir.filenames.contains(filename.as_str()))
                .map(|filename| dir.path.join(filename))
        })
        .find(|path| path.is_file())
}

type GlobRank = (bool, u8, usize, bool);

struct MimeGlobs {
    globs: GlobSet,
    rules: Vec<(GlobRank, IconNames)>,
}

impl MimeGlobs {
    fn load(roots: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut builder = GlobSetBuilder::new();
        let mut rules = Vec::new();
        let mut excluded = HashSet::new();
        let mut exact = HashMap::new();
        let mut generic = HashMap::new();
        let roots: Vec<_> = roots.into_iter().collect();
        for dir in &roots {
            read_icon_names(&dir.join("icons"), &mut exact);
            read_icon_names(&dir.join("generic-icons"), &mut generic);
        }
        let mut names_by_type = HashMap::new();
        for dir in roots {
            let Ok(contents) = fs::read_to_string(dir.join("globs2")) else {
                continue;
            };
            let mut exclude_lower = HashSet::new();
            for line in contents.lines().filter(|line| !line.starts_with('#')) {
                let mut fields = line.splitn(4, ':');
                let (Some(weight), Some(mime), Some(pattern)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    continue;
                };
                if excluded.contains(mime) {
                    continue;
                }
                if pattern == "__NOGLOBS__" {
                    exclude_lower.insert(mime.to_owned());
                    continue;
                }
                let Ok(weight) = weight.parse::<u8>() else {
                    continue;
                };
                let Some((family, subtype)) = mime.split_once('/') else {
                    continue;
                };
                if !is_component(family) || !is_component(subtype) {
                    continue;
                }
                let sensitive = fields
                    .next()
                    .is_some_and(|flags| flags.split(',').any(|f| f == "cs"));
                let Ok(glob) = GlobBuilder::new(pattern)
                    .case_insensitive(!sensitive)
                    .literal_separator(true)
                    .build()
                else {
                    continue;
                };
                let names = names_by_type
                    .entry(mime.to_owned())
                    .or_insert_with(|| mime_icons(mime, family, subtype, &exact, &generic));
                let literal = !pattern.contains(['*', '?', '[']);
                builder.add(glob);
                rules.push(((literal, weight, pattern.len(), sensitive), names.clone()));
            }
            excluded.extend(exclude_lower);
        }
        match builder.build() {
            Ok(globs) => Self { globs, rules },
            Err(_) => Self {
                globs: GlobSet::empty(),
                rules: Vec::new(),
            },
        }
    }

    fn names(&self, filename: &str) -> Option<&IconNames> {
        let index = self
            .globs
            .matches(filename)
            .into_iter()
            .max_by_key(|&index| (self.rules[index].0, Reverse(index)))?;
        Some(&self.rules[index].1)
    }
}

fn read_icon_names(path: &Path, names: &mut HashMap<String, String>) {
    if let Ok(contents) = fs::read_to_string(path) {
        for (mime, name) in contents.lines().filter_map(|line| line.split_once(':')) {
            if is_component(name) {
                names
                    .entry(mime.to_owned())
                    .or_insert_with(|| name.to_owned());
            }
        }
    }
}

fn icon_names<S: Into<String>>(names: impl IntoIterator<Item = S>) -> IconNames {
    let mut unique = Vec::new();
    for name in names {
        let name = name.into();
        if !unique.contains(&name) {
            unique.push(name);
        }
    }
    IconNames(unique.into())
}

fn mime_icons(
    mime: &str,
    family: &str,
    subtype: &str,
    exact: &HashMap<String, String>,
    generic: &HashMap<String, String>,
) -> IconNames {
    // shared-mime-info uses text/rust, while existing themes use text-x-rust.
    let legacy = match mime {
        "text/rust" => Some("text-x-rust"),
        "text/x-csrc" => Some("text-x-c"),
        "text/x-c++src" => Some("text-x-c++"),
        "text/x-chdr" => Some("text-x-cheader"),
        "text/javascript" | "application/javascript" => Some("text-x-javascript"),
        _ => None,
    };
    let source = match mime {
        "text/rust"
        | "text/x-csrc"
        | "text/x-c++src"
        | "text/x-chdr"
        | "text/x-python"
        | "text/x-python3"
        | "text/x-makefile"
        | "text/javascript"
        | "application/javascript" => Some("text-x-script"),
        _ => None,
    };
    icon_names(
        exact
            .get(mime)
            .cloned()
            .into_iter()
            .chain([format!("{family}-{subtype}")])
            .chain(legacy.map(str::to_owned))
            .chain(generic.get(mime).cloned())
            .chain(source.map(str::to_owned))
            .chain([format!("{family}-x-generic"), "text-x-generic".to_owned()]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, relative: &str, contents: &str) -> PathBuf {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn reads_cosmic_ron_then_gtk_settings() {
        let config = tempfile::tempdir().unwrap();
        let config = config.path();
        assert_eq!(desktop_theme(config, true), None);
        write(
            config,
            "gtk-3.0/settings.ini",
            "# comment\n[Settings]\ngtk-icon-theme-name = GTK theme\n[Other]\ngtk-icon-theme-name = ignored\n",
        );
        let cosmic_file = "cosmic/com.system76.CosmicTk/v1/icon_theme";
        write(config, cosmic_file, "\"COSMIC \\u{2603}\"");
        assert_eq!(desktop_theme(config, true).as_deref(), Some("COSMIC ☃"));
        assert_eq!(desktop_theme(config, false).as_deref(), Some("GTK theme"));
        write(config, cosmic_file, "\"../outside\"");
        assert_eq!(desktop_theme(config, true).as_deref(), Some("GTK theme"));
    }

    #[test]
    fn resolves_fallbacks_in_desktop_order_when_unconfigured() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        let config = root.join("config");
        let cosmic_root = root.join("cosmic");
        let system_root = root.join("system");
        for (root, theme) in [
            (&cosmic_root, "Cosmic"),
            (&system_root, "Adwaita"),
            (&system_root, "hicolor"),
        ] {
            write(
                root,
                &format!("{theme}/index.theme"),
                "[Icon Theme]\nInherits=hicolor\nDirectories=16/mimetypes\n[16/mimetypes]\nSize=16\nType=Fixed\n",
            );
        }
        let cosmic = write(&cosmic_root, "Cosmic/16/mimetypes/text-x-generic.svg", "");
        let adwaita = write(&system_root, "Adwaita/16/mimetypes/text-x-generic.svg", "");
        write(&system_root, "hicolor/16/mimetypes/text-x-generic.svg", "");
        let hicolor = write(&system_root, "hicolor/16/mimetypes/image-x-generic.svg", "");
        let generic = "text-x-generic";
        for (desktop_is_cosmic, roots, icon, expected) in [
            (
                true,
                vec![cosmic_root.clone(), system_root.clone()],
                generic,
                cosmic,
            ),
            (true, vec![system_root.clone()], generic, adwaita.clone()),
            (
                false,
                vec![cosmic_root.clone(), system_root.clone()],
                generic,
                adwaita,
            ),
            (
                true,
                vec![cosmic_root, system_root],
                "image-x-generic",
                hicolor,
            ),
        ] {
            let configured = desktop_theme(&config, desktop_is_cosmic);
            let themes = theme_chain(configured.as_deref(), desktop_is_cosmic, &roots);
            assert_eq!(
                themes.iter().find_map(|theme| theme.lookup(icon, 16, 1)),
                Some(expected)
            );
        }
    }

    #[test]
    fn resolves_size_overlay_inheritance_and_missing_icons() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        let overlay = root.join("overlay");
        let system = root.join("system");
        let roots = vec![overlay.clone(), system.clone()];
        let directories = "\
Directories=32/places,16/places\n\
ScaledDirectories=16@2/places\n\
[32/places]\nSize=32\nType=Fixed\n\
[16/places]\nSize=16\nType=Fixed\n\
[16@2/places]\nSize=16\nType=Fixed\nScale=2\n";
        for (theme, inherits) in [
            ("Active", "Parent"),
            ("Parent", "Active"),
            ("hicolor", ""),
            ("Adwaita", ""),
        ] {
            write(
                &system,
                &format!("{theme}/index.theme"),
                &format!("[Icon Theme]\nInherits={inherits}\n{directories}"),
            );
        }
        write(&system, "Active/16/places/folder.png", "");
        let active = write(&overlay, "Active/16/places/folder.svg", "");
        write(&system, "Active/32/places/folder.png", "");
        let double_scale = write(&system, "Active/16@2/places/folder.png", "");
        let inherited = write(&system, "Parent/32/places/user-home.svg", "");
        write(&system, "hicolor/16/places/user-home.png", "");
        let hicolor = write(&system, "hicolor/16/places/folder-videos.png", "");
        let adwaita = write(&system, "Adwaita/16/places/user-desktop.svg", "");
        let catalog = IconCatalog {
            mime: MimeGlobs::load([]),
            folders: HashMap::new(),
            folder: icon_names(["folder"]),
            unknown: icon_names(["text-x-generic"]),
            themes: theme_chain(Some("Active"), false, &roots),
            unthemed: Vec::new(),
            cache: Mutex::default(),
        };
        for (name, scale, expected) in [
            ("folder", 1, active),
            ("folder", 2, double_scale),
            ("user-home", 1, inherited),
            ("user-desktop", 1, adwaita),
            ("folder-videos", 1, hicolor),
        ] {
            let names = icon_names([name]);
            let first = catalog.resolve(&names, 16, scale).unwrap();
            assert_eq!(first.as_ref(), expected);
            assert!(Arc::ptr_eq(
                &first,
                &catalog.resolve(&names, 16, scale).unwrap()
            ));
        }
        assert_eq!(catalog.resolve(&icon_names(["missing"]), 16, 1), None);
    }

    #[test]
    fn matches_shared_mime_globs_by_literal_weight_length_and_case() {
        let fixture = tempfile::tempdir().unwrap();
        let user = fixture.path().join("user");
        let system = fixture.path().join("system");
        write(
            &system,
            "globs2",
            "# comment\n\
50:application/gzip:*.gz\n\
50:application/x-compressed-tar:*.tar.gz\n\
20:application/x-low:*.old.gz\n\
10:text/x-makefile:Makefile.gz\n\
50:text/x-csrc:*.c\n\
50:text/x-c++src:*.C:cs\n\
50:image/png:*.png\n\
50:application/x-generated:log-[0-9].txt\n\
50:application/x-developer:*.custom\n\
50:text/plain:*.custom\n\
50:application/x-replace:*.obsolete\n",
        );
        write(
            &system,
            "generic-icons",
            "application/gzip:package-x-generic\n",
        );
        write(
            &user,
            "globs2",
            "50:text/rust:*.custom\n0:application/x-replace:__NOGLOBS__\n50:application/x-replace:*.new\n",
        );
        let mime = MimeGlobs::load([user, system]);
        for (filename, name) in [
            ("backup.OLD.GZ", "application-gzip"),
            ("backup.TAR.GZ", "application-x-compressed-tar"),
            ("makefile.gz", "text-x-makefile"),
            ("main.c", "text-x-csrc"),
            ("main.C", "text-x-c++src"),
            ("photo.PNG", "image-png"),
            ("log-3.txt", "application-x-generated"),
            ("script.custom", "text-rust"),
            ("report.new", "application-x-replace"),
        ] {
            assert_eq!(mime.names(filename).unwrap().0[0], name, "{filename}");
        }
        assert_eq!(mime.names("archive.gz").unwrap().0[1], "package-x-generic");
        assert!(mime.names("report.obsolete").is_none());
    }
}
