//! Human-readable entry types for the "Type" column and type sorting.
//!
//! Labels come from the entry kind, then well-known file names, then the
//! extension. Known types borrow a static label; only unknown extensions
//! (`"FOO file"`) allocate, and only when rendered.

use crate::EntryKind;
use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;

/// An entry's type label, cheap to compute and to compare.
///
/// Ordering matches the rendered labels compared case-insensitively, so sorting by
/// this key groups equal labels and reads alphabetically in the Type column.
#[derive(Debug, Clone, Copy)]
pub enum TypeLabel<'a> {
    Known(&'static str),
    /// An unrecognized extension as written in the name; renders as `"EXT file"`.
    Unknown(&'a str),
}

impl TypeLabel<'_> {
    pub fn to_cow(self) -> Cow<'static, str> {
        match self {
            Self::Known(label) => Cow::Borrowed(label),
            Self::Unknown(extension) => Cow::Owned(format!("{} file", extension.to_uppercase())),
        }
    }

    /// The rendered label's chars, without building the string.
    fn chars(self) -> impl Iterator<Item = char> {
        let (known, unknown) = match self {
            Self::Known(label) => (label, ""),
            Self::Unknown(extension) => ("", extension),
        };
        let suffix = if unknown.is_empty() { "" } else { " file" };
        known
            .chars()
            .chain(unknown.chars().flat_map(char::to_uppercase))
            .chain(suffix.chars())
    }
}

impl Ord for TypeLabel<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        // Most comparisons are between the same few static ASCII labels.
        if let (Self::Known(a), Self::Known(b)) = (*self, *other) {
            if a == b {
                return Ordering::Equal;
            }
            if a.is_ascii() && b.is_ascii() {
                let lower = |byte: u8| byte.to_ascii_lowercase();
                return a
                    .bytes()
                    .map(lower)
                    .cmp(b.bytes().map(lower))
                    .then_with(|| a.cmp(b));
            }
        }
        let folded = |label: Self| label.chars().flat_map(char::to_lowercase);
        folded(*self)
            .cmp(folded(*other))
            .then_with(|| self.chars().cmp(other.chars()))
    }
}

/// Equal when the rendered labels are identical, consistent with `Ord`.
impl PartialEq for TypeLabel<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for TypeLabel<'_> {}

impl PartialOrd for TypeLabel<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for TypeLabel<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.chars().try_for_each(|c| fmt::Write::write_char(f, c))
    }
}

/// The descriptive type of an entry, such as `"Folder"`, `"Rust source"`, or
/// `"PNG image"`. Allocates only for unknown extensions.
pub fn describe_entry_type(kind: EntryKind, name: &str) -> Cow<'static, str> {
    type_label(kind, name).to_cow()
}

/// The comparable form of [`describe_entry_type`]. Never allocates.
pub fn type_label(kind: EntryKind, name: &str) -> TypeLabel<'_> {
    match kind {
        EntryKind::Directory => TypeLabel::Known("Folder"),
        EntryKind::SymlinkToDirectory => TypeLabel::Known("Folder link"),
        EntryKind::Symlink => TypeLabel::Known("Symbolic link"),
        EntryKind::Other => TypeLabel::Known("Special file"),
        EntryKind::File => file_label(name),
    }
}

fn file_label(name: &str) -> TypeLabel<'_> {
    if let Some(label) = special_name(name) {
        return TypeLabel::Known(label);
    }
    if let Some(label) = compound_suffix(name) {
        return TypeLabel::Known(label);
    }
    let Some(extension) = extension(name) else {
        return TypeLabel::Known("File");
    };
    if is_versioned_shared_library(name) {
        return TypeLabel::Known("Shared library");
    }
    match lookup_extension(extension) {
        Some(label) => TypeLabel::Known(label),
        None => TypeLabel::Unknown(extension),
    }
}

/// The text after the last dot, when both it and the text before it are non-empty.
/// Matches `Entry::extension`, so dotfiles like `.bashrc` have no extension.
fn extension(name: &str) -> Option<&str> {
    let (stem, extension) = name.rsplit_once('.')?;
    (!stem.is_empty() && !extension.is_empty()).then_some(extension)
}

/// File names whose type does not follow from their extension, or that have none.
const SPECIAL_NAMES: &[(&str, &str)] = &[
    (".bash_logout", "Shell config"),
    (".bash_profile", "Shell config"),
    (".bashrc", "Shell config"),
    (".dockerignore", "Docker ignore"),
    (".editorconfig", "EditorConfig"),
    (".env", "Dotenv file"),
    (".gitattributes", "Git attributes"),
    (".gitignore", "Git ignore"),
    (".gitmodules", "Git submodules"),
    (".profile", "Shell config"),
    (".zprofile", "Shell config"),
    (".zshenv", "Shell config"),
    (".zshrc", "Shell config"),
    ("AUTHORS", "Text document"),
    ("CHANGELOG", "Text document"),
    ("CMakeLists.txt", "CMake script"),
    ("COPYING", "License"),
    ("Cargo.lock", "Lock file"),
    ("Containerfile", "Dockerfile"),
    ("Dockerfile", "Dockerfile"),
    ("GNUmakefile", "Makefile"),
    ("Gemfile", "Ruby script"),
    ("Justfile", "Justfile"),
    ("LICENCE", "License"),
    ("LICENSE", "License"),
    ("Makefile", "Makefile"),
    ("PKGBUILD", "PKGBUILD"),
    ("README", "Text document"),
    ("Rakefile", "Ruby script"),
    ("Vagrantfile", "Ruby script"),
    ("justfile", "Justfile"),
    ("makefile", "Makefile"),
    ("package-lock.json", "Lock file"),
    ("pnpm-lock.yaml", "Lock file"),
];

fn special_name(name: &str) -> Option<&'static str> {
    if let Ok(index) = SPECIAL_NAMES.binary_search_by(|(known, _)| known.cmp(&name)) {
        return Some(SPECIAL_NAMES[index].1);
    }
    if name.starts_with(".env.") {
        return Some("Dotenv file");
    }
    if ["LICENSE-", "LICENCE-", "COPYING."]
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        return Some("License");
    }
    None
}

/// Multi-part suffixes checked before the last extension, longest first.
const COMPOUND_SUFFIXES: &[(&str, &str)] = &[
    (".pkg.tar.zst", "Arch package"),
    (".pkg.tar.xz", "Arch package"),
    (".tar.bz2", "Tar.bz2 archive"),
    (".tar.zst", "Tar.zst archive"),
    (".tar.gz", "Tar.gz archive"),
    (".tar.xz", "Tar.xz archive"),
];

fn compound_suffix(name: &str) -> Option<&'static str> {
    COMPOUND_SUFFIXES.iter().find_map(|&(suffix, label)| {
        let split = name.len().checked_sub(suffix.len())?;
        let (stem, tail) = (name.get(..split)?, name.get(split..)?);
        (!stem.is_empty() && tail.eq_ignore_ascii_case(suffix)).then_some(label)
    })
}

/// `libfoo.so.1.2.3`: a `.so` segment followed only by numeric version segments.
fn is_versioned_shared_library(name: &str) -> bool {
    let Some(position) = name.find(".so.") else {
        return false;
    };
    position > 0
        && name[position + ".so.".len()..]
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Lower-case extensions, sorted for binary search.
const EXTENSIONS: &[(&str, &str)] = &[
    ("7z", "7-Zip archive"),
    ("a", "Static library"),
    ("aac", "AAC audio"),
    ("appimage", "AppImage"),
    ("avi", "AVI video"),
    ("avif", "AVIF image"),
    ("bash", "Bash script"),
    ("bat", "Batch file"),
    ("bmp", "Bitmap image"),
    ("bz2", "Bzip2 archive"),
    ("c", "C source"),
    ("c++", "C++ source"),
    ("cc", "C++ source"),
    ("cfg", "Config file"),
    ("cjs", "JavaScript"),
    ("cmd", "Batch file"),
    ("conf", "Config file"),
    ("cpp", "C++ source"),
    ("crt", "Certificate"),
    ("cs", "C# source"),
    ("css", "CSS stylesheet"),
    ("csv", "CSV"),
    ("cts", "TypeScript"),
    ("cxx", "C++ source"),
    ("dart", "Dart source"),
    ("db", "Database"),
    ("deb", "Debian package"),
    ("desktop", "Desktop entry"),
    ("diff", "Patch"),
    ("dll", "Windows library"),
    ("dmg", "Disk image"),
    ("doc", "Word document"),
    ("docx", "Word document"),
    ("dylib", "macOS library"),
    ("epub", "EPUB book"),
    ("exe", "Windows program"),
    ("fish", "Fish script"),
    ("flac", "FLAC audio"),
    ("gif", "GIF image"),
    ("go", "Go source"),
    ("gz", "Gzip archive"),
    ("h", "C header"),
    ("heic", "HEIC image"),
    ("hh", "C++ header"),
    ("hpp", "C++ header"),
    ("hs", "Haskell source"),
    ("htm", "HTML document"),
    ("html", "HTML document"),
    ("hxx", "C++ header"),
    ("ico", "Icon"),
    ("ini", "INI config"),
    ("ipynb", "Jupyter notebook"),
    ("iso", "Disc image"),
    ("jar", "Java archive"),
    ("java", "Java source"),
    ("jpeg", "JPEG image"),
    ("jpg", "JPEG image"),
    ("js", "JavaScript"),
    ("json", "JSON"),
    ("json5", "JSON5"),
    ("jsonc", "JSON"),
    ("jsx", "JSX source"),
    ("key", "Key file"),
    ("kt", "Kotlin source"),
    ("less", "Less stylesheet"),
    ("lock", "Lock file"),
    ("log", "Log file"),
    ("lua", "Lua script"),
    ("m4a", "M4A audio"),
    ("m4v", "MP4 video"),
    ("markdown", "Markdown"),
    ("md", "Markdown"),
    ("mjs", "JavaScript"),
    ("mkv", "Matroska video"),
    ("mov", "QuickTime video"),
    ("mp3", "MP3 audio"),
    ("mp4", "MP4 video"),
    ("msi", "MSI installer"),
    ("mts", "TypeScript"),
    ("nix", "Nix expression"),
    ("o", "Object file"),
    ("odp", "ODF presentation"),
    ("ods", "ODF spreadsheet"),
    ("odt", "ODF document"),
    ("oga", "Ogg audio"),
    ("ogg", "Ogg audio"),
    ("opus", "Opus audio"),
    ("otf", "OpenType font"),
    ("patch", "Patch"),
    ("pdf", "PDF document"),
    ("pem", "Certificate"),
    ("php", "PHP script"),
    ("png", "PNG image"),
    ("ppt", "PowerPoint"),
    ("pptx", "PowerPoint"),
    ("proto", "Protobuf schema"),
    ("ps1", "PowerShell"),
    ("psd", "Photoshop image"),
    ("py", "Python script"),
    ("pyi", "Python stub"),
    ("rar", "RAR archive"),
    ("rb", "Ruby script"),
    ("rpm", "RPM package"),
    ("rs", "Rust source"),
    ("rst", "RST document"),
    ("rtf", "Rich text"),
    ("sass", "Sass stylesheet"),
    ("scss", "Sass stylesheet"),
    ("service", "systemd unit"),
    ("sh", "Shell script"),
    ("so", "Shared library"),
    ("sql", "SQL script"),
    ("sqlite", "Database"),
    ("svelte", "Svelte source"),
    ("svg", "SVG image"),
    ("swift", "Swift source"),
    ("tar", "Tar archive"),
    ("tex", "LaTeX document"),
    ("tgz", "Tar.gz archive"),
    ("tif", "TIFF image"),
    ("tiff", "TIFF image"),
    ("toml", "TOML"),
    ("ts", "TypeScript"),
    ("tsv", "TSV"),
    ("tsx", "TSX source"),
    ("ttf", "TrueType font"),
    ("txt", "Plain text"),
    ("txz", "Tar.xz archive"),
    ("vue", "Vue source"),
    ("wasm", "WASM module"),
    ("wav", "WAV audio"),
    ("webm", "WebM video"),
    ("webp", "WebP image"),
    ("woff", "Web font"),
    ("woff2", "Web font"),
    ("xcf", "GIMP image"),
    ("xls", "Excel workbook"),
    ("xlsx", "Excel workbook"),
    ("xml", "XML document"),
    ("xz", "XZ archive"),
    ("yaml", "YAML"),
    ("yml", "YAML"),
    ("zig", "Zig source"),
    ("zip", "ZIP archive"),
    ("zsh", "Zsh script"),
    ("zst", "Zstd archive"),
];

/// Case-insensitive lookup that lower-cases into a stack buffer. Extensions longer
/// than the buffer cannot be in the table; a test keeps every key within it.
fn lookup_extension(extension: &str) -> Option<&'static str> {
    let mut buffer = [0_u8; LOOKUP_BUFFER_LEN];
    let lowered = buffer.get_mut(..extension.len())?;
    lowered.copy_from_slice(extension.as_bytes());
    lowered.make_ascii_lowercase();
    let index = EXTENSIONS
        .binary_search_by(|(known, _)| known.as_bytes().cmp(lowered))
        .ok()?;
    Some(EXTENSIONS[index].1)
}

const LOOKUP_BUFFER_LEN: usize = 16;

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> Cow<'static, str> {
        describe_entry_type(EntryKind::File, name)
    }

    #[test]
    fn kinds_other_than_files_ignore_the_name() {
        assert_eq!(
            describe_entry_type(EntryKind::Directory, "src.rs"),
            "Folder"
        );
        assert_eq!(
            describe_entry_type(EntryKind::SymlinkToDirectory, "docs"),
            "Folder link"
        );
        assert_eq!(
            describe_entry_type(EntryKind::Symlink, "notes.md"),
            "Symbolic link"
        );
        assert_eq!(
            describe_entry_type(EntryKind::Other, "fifo"),
            "Special file"
        );
    }

    #[test]
    fn extensions_match_case_insensitively() {
        assert_eq!(file("main.rs"), "Rust source");
        assert_eq!(file("README.MD"), "Markdown");
        assert_eq!(file("Photo.JPG"), "JPEG image");
        assert_eq!(file("photo.jpeg"), "JPEG image");
        assert_eq!(file("Cargo.toml"), "TOML");
        assert_eq!(file("run.sh"), "Shell script");
        assert_eq!(file("Tool.AppImage"), "AppImage");
        assert_eq!(file("bundle.zip"), "ZIP archive");
    }

    #[test]
    fn well_known_names_win_over_their_extension() {
        assert_eq!(file("Makefile"), "Makefile");
        assert_eq!(file("Dockerfile"), "Dockerfile");
        assert_eq!(file("Cargo.lock"), "Lock file");
        assert_eq!(file("package-lock.json"), "Lock file");
        assert_eq!(file("CMakeLists.txt"), "CMake script");
        assert_eq!(file("LICENSE"), "License");
        assert_eq!(file("LICENSE-MIT"), "License");
        assert_eq!(file(".gitignore"), "Git ignore");
        assert_eq!(file(".env"), "Dotenv file");
        assert_eq!(file(".env.local"), "Dotenv file");
    }

    #[test]
    fn dotfiles_have_no_extension() {
        assert_eq!(file(".bashrc"), "Shell config");
        assert_eq!(file(".npmrc"), "File");
        assert_eq!(file(".config.json"), "JSON");
    }

    #[test]
    fn multi_dot_names_use_known_compound_suffixes() {
        assert_eq!(file("archive.tar.gz"), "Tar.gz archive");
        assert_eq!(file("ARCHIVE.TAR.XZ"), "Tar.xz archive");
        assert_eq!(file("app-1.0-1-x86_64.pkg.tar.zst"), "Arch package");
        assert_eq!(file("notes.2024.md"), "Markdown");
        assert_eq!(file("data.gz"), "Gzip archive");
        assert_eq!(file(".tar.gz"), "Gzip archive");
        assert_eq!(file("libssl.so.3"), "Shared library");
        assert_eq!(file("libfoo.so.1.2.3"), "Shared library");
        assert_eq!(file("notes.so.draft"), "DRAFT file");
    }

    #[test]
    fn unknown_or_missing_extensions_fall_back() {
        assert_eq!(file("model.foo"), "FOO file");
        assert_eq!(file("model.Foo"), "FOO file");
        assert_eq!(
            file("a.verylongextensionname"),
            "VERYLONGEXTENSIONNAME file"
        );
        assert_eq!(file("räksmörgås.å"), "Å file");
        assert_eq!(file("notes"), "File");
        assert_eq!(file("trailing."), "File");
    }

    #[test]
    fn known_types_do_not_allocate() {
        for name in [
            "main.rs", "Makefile", "a.tar.gz", ".bashrc", "notes", "x.PNG",
        ] {
            assert!(matches!(file(name), Cow::Borrowed(_)), "{name}");
        }
        assert!(matches!(file("x.foo"), Cow::Owned(_)));
    }

    #[test]
    fn tables_are_sorted_lowercase_and_fit_the_lookup_buffer() {
        assert!(SPECIAL_NAMES.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(EXTENSIONS.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for (extension, _) in EXTENSIONS {
            assert_eq!(*extension, extension.to_ascii_lowercase());
            assert!(extension.len() <= LOOKUP_BUFFER_LEN, "{extension}");
        }
    }

    /// The app sizes its Type column to fit this many characters.
    const MAX_LABEL_CHARS: usize = 16;

    #[test]
    fn known_labels_fit_the_type_column() {
        let labels = SPECIAL_NAMES
            .iter()
            .chain(COMPOUND_SUFFIXES)
            .chain(EXTENSIONS)
            .map(|(_, label)| *label)
            .chain([
                "Folder",
                "Folder link",
                "Symbolic link",
                "Special file",
                "File",
            ]);
        for label in labels {
            assert!(label.chars().count() <= MAX_LABEL_CHARS, "{label}");
        }
    }

    #[test]
    fn key_order_matches_rendered_label_order() {
        let names = [
            "a.rs", "b.md", "c.png", "d.foo", "e.FOO", "f.zip", "Makefile", "g.c", "h.bar",
            "notes", "i.sh", "j.toml", "k.so.1", "l.Ä", "m.ä",
        ];
        let mut by_key: Vec<_> = names
            .iter()
            .map(|name| type_label(EntryKind::File, name))
            .collect();
        by_key.sort();
        let rendered: Vec<String> = by_key.iter().map(ToString::to_string).collect();
        let mut by_string = rendered.clone();
        by_string.sort_by(|left, right| {
            left.to_lowercase()
                .cmp(&right.to_lowercase())
                .then_with(|| left.cmp(right))
        });
        assert_eq!(rendered, by_string);
        for label in &by_key {
            assert_eq!(label.to_string(), label.to_cow());
        }
    }
}
