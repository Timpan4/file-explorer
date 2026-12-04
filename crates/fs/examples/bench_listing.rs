//! Times the folder listing and projection hot path on one large directory.
//!
//! cargo run --release -p file-explorer-fs --example bench_listing -- [--files N] [--dir PATH] [--runs R]
//!
//! Without `--dir`, creates a fixture folder under the system temp dir with N empty files
//! and FIXTURE_FOLDERS subfolders, and removes it when the run ends. With `--dir`, the
//! folder is only read.
//!
//! Each operation runs R times. The first run is shown alone because it is the run right
//! after the fixture was created. Min and median cover the other R - 1 runs.

use file_explorer_core::{SortDirection, SortField, SortSpec, project};
use file_explorer_fs::{CancelFlag, list_directory, read_metadata};
use std::convert::Infallible;
use std::error::Error;
use std::fs::{self, File};
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime};

const DEFAULT_FILES: usize = 100_000;
const DEFAULT_RUNS: usize = 10;
const FIXTURE_FOLDERS: usize = 300;
const SECONDS_PER_YEAR: u64 = 365 * 24 * 60 * 60;
const FILTER: &str = "report";
const SEED: u64 = 0x9E37_79B9_7F4A_7C15;
const STEMS: [&str; 16] = [
    "report",
    "invoice",
    "photo",
    "notes",
    "draft",
    "budget",
    "screenshot",
    "design",
    "song",
    "archive",
    "log",
    "scan",
    "export",
    "backup",
    "meeting",
    "Holiday",
];
const EXTENSIONS: [&str; 13] = [
    "txt", "pdf", "jpg", "PNG", "md", "rs", "log", "mp3", "zip", "json", "docx", "tar.gz", "",
];

struct Options {
    files: Option<usize>,
    dir: Option<PathBuf>,
    runs: usize,
}

fn main() -> Result<(), Box<dyn Error>> {
    let options = parse_args(std::env::args().skip(1))?;
    match &options.dir {
        Some(dir) => benchmark(dir, &options),
        None => {
            let files = options.files.unwrap_or(DEFAULT_FILES);
            let fixture = Fixture::create(files)?;
            benchmark(&fixture.root, &options)
        }
    }
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Options, Box<dyn Error>> {
    let mut args = args;
    let mut options = Options {
        files: None,
        dir: None,
        runs: DEFAULT_RUNS,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--files" => options.files = Some(next_value(&mut args, &arg)?.parse()?),
            "--dir" => options.dir = Some(PathBuf::from(next_value(&mut args, &arg)?)),
            "--runs" => options.runs = next_value(&mut args, &arg)?.parse()?,
            _ => return Err(format!("unknown argument: {arg}").into()),
        }
    }
    if options.files.is_some() && options.dir.is_some() {
        return Err("--files builds a fixture and cannot be combined with --dir".into());
    }
    if options.runs < 2 {
        return Err("--runs must be at least 2, because the first run is reported alone".into());
    }
    Ok(options)
}

fn next_value(
    args: &mut impl Iterator<Item = String>,
    flag: &str,
) -> Result<String, Box<dyn Error>> {
    args.next()
        .ok_or_else(|| format!("{flag} needs a value").into())
}

/// A fixture folder this run created. `Drop` removes it, and `create_dir` refuses an
/// existing path, so only a folder this run made is ever deleted.
struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn create(files: usize) -> Result<Self, Box<dyn Error>> {
        let root = std::env::temp_dir().join(format!("file-explorer-bench-{}", std::process::id()));
        fs::create_dir(&root)?;
        let fixture = Self { root };

        let started = Instant::now();
        let mut rng = Rng(SEED);
        for index in 0..files {
            let file = File::create(fixture.root.join(file_name(index, &mut rng)))?;
            file.set_modified(modified_time(&mut rng))?;
        }
        for index in 0..FIXTURE_FOLDERS {
            fs::create_dir(fixture.root.join(format!("Folder {index:03}")))?;
        }
        println!(
            "created fixture {} with {files} files and {FIXTURE_FOLDERS} folders in {:.2} s",
            fixture.root.display(),
            started.elapsed().as_secs_f64()
        );
        Ok(fixture)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.root) {
            eprintln!("could not remove fixture {}: {error}", self.root.display());
        }
    }
}

/// Modified times spread over the last year at nanosecond resolution. Files created back
/// to back would otherwise share a timestamp and make the modified sort fall through to
/// name ties.
fn modified_time(rng: &mut Rng) -> SystemTime {
    let age = Duration::new(
        rng.next_u64() % SECONDS_PER_YEAR,
        (rng.next_u64() % 1_000_000_000) as u32,
    );
    SystemTime::now()
        .checked_sub(age)
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

/// Unique names with varied stems, extensions, and numbers, about 1 in 50 hidden.
/// The index keeps every name unique within the folder.
fn file_name(index: usize, rng: &mut Rng) -> String {
    let stem = STEMS[rng.below(STEMS.len())];
    let extension = EXTENSIONS[rng.below(EXTENSIONS.len())];
    let hidden = if rng.below(50) == 0 { "." } else { "" };
    let dot = if extension.is_empty() { "" } else { "." };
    format!("{hidden}{stem} {index}{dot}{extension}")
}

/// xorshift64, so the fixture is the same on every run without a dependency.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next_u64() % bound as u64) as usize
    }
}

fn benchmark(dir: &Path, options: &Options) -> Result<(), Box<dyn Error>> {
    let cancel: CancelFlag = AtomicBool::new(false);

    let list_times = sample(options.runs, || list_directory(dir, &cancel))?;
    let mut entries = list_directory(dir, &cancel)?;
    let metadata_times = sample(options.runs, || read_metadata(dir, &entries, &cancel))?;
    let stats = read_metadata(dir, &entries, &cancel)?;
    for (entry, stat) in entries.iter_mut().zip(stats) {
        entry.metadata = stat;
    }

    let name_sort = SortSpec::default();
    let size_sort = SortSpec {
        field: SortField::Size,
        direction: SortDirection::Ascending,
    };
    let modified_sort = SortSpec {
        field: SortField::Modified,
        direction: SortDirection::Ascending,
    };
    let type_sort = SortSpec {
        field: SortField::Type,
        direction: SortDirection::Ascending,
    };
    let mut rows: Vec<(String, Vec<Duration>)> = vec![
        ("list_directory".into(), list_times),
        ("read_metadata".into(), metadata_times),
    ];
    for (label, sort) in [
        ("project: name sort", name_sort),
        ("project: size sort", size_sort),
        ("project: modified sort", modified_sort),
        ("project: type sort", type_sort),
    ] {
        let times = sample(options.runs, || {
            Ok::<_, Infallible>(project(&entries, "", false, sort))
        })?;
        rows.push((label.into(), times));
    }
    let filter_times = sample(options.runs, || {
        Ok::<_, Infallible>(project(&entries, FILTER, false, name_sort))
    })?;
    let filter_matches = project(&entries, FILTER, false, name_sort).len();
    rows.push((format!("project: filter \"{FILTER}\""), filter_times));

    println!("folder: {}", dir.display());
    println!(
        "entries: {} (visible after filter \"{FILTER}\": {filter_matches})",
        entries.len()
    );
    println!(
        "runs: {} (first run alone; min and median over the other {})",
        options.runs,
        options.runs - 1
    );
    println!();
    println!(
        "{:<28} {:>10} {:>10} {:>10}",
        "operation", "first ms", "min ms", "median ms"
    );
    let mut medians = Vec::with_capacity(rows.len());
    for (label, times) in &rows {
        let summary = summarize(times);
        medians.push((label.as_str(), summary.median));
        println!(
            "{:<28} {:>10.2} {:>10.2} {:>10.2}",
            label,
            ms(summary.first),
            ms(summary.min),
            ms(summary.median)
        );
    }
    let median_of = |wanted: &str| {
        medians
            .iter()
            .find(|(label, _)| *label == wanted)
            .map(|(_, median)| *median)
            .unwrap_or_default()
    };
    let first_rows = median_of("list_directory") + median_of("project: name sort");
    println!();
    println!(
        "first rows, median list_directory + name-sort project: {:.2} ms",
        ms(first_rows)
    );
    Ok(())
}

/// Runs `op` `runs` times and returns each run's wall time. The result is passed through
/// `black_box`, and it is dropped after the clock stops, so the timing covers the work
/// and not the teardown.
fn sample<T, E: Error + 'static>(
    runs: usize,
    mut op: impl FnMut() -> Result<T, E>,
) -> Result<Vec<Duration>, Box<dyn Error>> {
    let mut times = Vec::with_capacity(runs);
    for _ in 0..runs {
        let started = Instant::now();
        let value = op()?;
        times.push(started.elapsed());
        black_box(value);
    }
    Ok(times)
}

struct Summary {
    first: Duration,
    min: Duration,
    median: Duration,
}

/// The first run is reported alone. Min and median use the rest.
fn summarize(times: &[Duration]) -> Summary {
    let first = times.first().copied().unwrap_or_default();
    let mut warm = times.get(1..).unwrap_or_default().to_vec();
    warm.sort();
    let min = warm.first().copied().unwrap_or(first);
    let median = match warm.len() {
        0 => first,
        n if n % 2 == 1 => warm[n / 2],
        n => (warm[n / 2 - 1] + warm[n / 2]) / 2,
    };
    Summary { first, min, median }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}
