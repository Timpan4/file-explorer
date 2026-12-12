//! Session bus endpoints. Only the explicitly started desktop service requests
//! ownership of FileManager1. Normal application launches share a private name.
use file_explorer_core::clipboard_formats::{decode_uri, file_uri};
use file_explorer_fs::launch::{Intent, Targets, resolve};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use zbus::{
    Connection,
    connection::Builder,
    fdo::{self, RequestNameFlags as Flags},
};

const APP: &str = "dev.file_explorer.Application";
const PATH: &str = "/dev/file_explorer/Application";
const FM: &str = "org.freedesktop.FileManager1";
const LIMIT: usize = 1024;

pub struct Request {
    intent: Intent,
    paths: Vec<PathBuf>,
}

impl Request {
    pub fn parse(args: Vec<OsString>) -> Result<Self, String> {
        let mut args = args.into_iter().peekable();
        let intent = match args.peek().and_then(|s| s.to_str()) {
            Some("--select") => {
                args.next();
                Intent::Reveal
            }
            Some("--properties") => {
                args.next();
                Intent::Properties
            }
            _ => Intent::Open,
        };
        if args.peek().is_some_and(|s| s == "--") {
            args.next();
        }
        if args.len() > LIMIT {
            return Err("Too many paths in one request".into());
        }
        let paths = args
            .map(|arg| {
                if let Some(uri) = arg
                    .to_str()
                    .filter(|s| s.contains("://") && !s.starts_with('/'))
                {
                    return decode_uri(uri.as_bytes())
                        .ok_or_else(|| "Expected a local file URI".to_owned());
                }
                std::path::absolute(arg).map_err(|error| error.to_string())
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { intent, paths })
    }

    pub fn resolve(self) -> Targets {
        resolve(self.intent, self.paths)
    }

    fn from_uris(intent: Intent, uris: &[String]) -> fdo::Result<Self> {
        if uris.len() > LIMIT || uris.iter().map(String::len).sum::<usize>() > 1024 * 1024 {
            return Err(fdo::Error::LimitsExceeded("Too many paths".into()));
        }
        let paths = uris
            .iter()
            .map(|uri| {
                decode_uri(uri.as_bytes())
                    .ok_or_else(|| fdo::Error::InvalidArgs("Expected a local file URI".into()))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { intent, paths })
    }
}

struct Application(async_channel::Sender<Request>);
#[zbus::interface(name = "dev.file_explorer.Application")]
impl Application {
    fn open(&self, mode: &str, uris: Vec<String>) -> fdo::Result<()> {
        let intent = match mode {
            "open" => Intent::Open,
            "select" => Intent::Reveal,
            "properties" => Intent::Properties,
            _ => return Err(fdo::Error::InvalidArgs("Unknown file action".into())),
        };
        self.0
            .try_send(Request::from_uris(intent, &uris)?)
            .map_err(|_| fdo::Error::Failed("Explorer cannot accept more requests".into()))
    }
}

pub struct Instance {
    _connection: Option<Connection>,
    pub requests: async_channel::Receiver<Request>,
}

impl Instance {
    pub fn acquire(request: &Request) -> zbus::Result<Option<Self>> {
        let (sender, requests) = async_channel::bounded(32);
        zbus::block_on(async {
            let builder = Builder::session();
            let connection = match builder
                .serve_at(PATH, Application(sender))
                .method_timeout(std::time::Duration::from_secs(8))
                .build()
                .await
            {
                Ok(connection) => connection,
                Err(error) => {
                    eprintln!("File Explorer running without a session bus. {error}");
                    return Ok(Some(Self {
                        _connection: None,
                        requests,
                    }));
                }
            };
            match connection
                .request_name_with_flags(APP, Flags::DO_NOT_QUEUE)
                .await
            {
                Ok(_) => Ok(Some(Self {
                    _connection: Some(connection),
                    requests,
                })),
                Err(zbus::Error::NameTaken) => {
                    let uris: Vec<_> = request.paths.iter().map(|path| file_uri(path)).collect();
                    let mode = match request.intent {
                        Intent::Open => "open",
                        Intent::Reveal => "select",
                        Intent::Properties => "properties",
                    };
                    connection
                        .call_method(Some(APP), PATH, Some(APP), "Open", &(mode, uris))
                        .await?;
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        })
    }
}

struct FileManager {
    executable: PathBuf,
}

impl FileManager {
    fn open(&self, intent: Intent, uris: Vec<String>) -> fdo::Result<()> {
        Request::from_uris(intent, &uris)?;
        let failed = |e: std::io::Error| fdo::Error::Failed(e.to_string());
        let mut command = Command::new(&self.executable);
        match intent {
            Intent::Open => {}
            Intent::Reveal => {
                command.arg("--select");
            }
            Intent::Properties => {
                command.arg("--properties");
            }
        }
        let mut child = command.arg("--").args(uris).spawn().map_err(failed)?;
        std::thread::Builder::new()
            .name("desktop-launch".into())
            .spawn(move || {
                let _ = child.wait();
            })
            .map_err(failed)?;
        Ok(())
    }
}

#[zbus::interface(name = "org.freedesktop.FileManager1")]
impl FileManager {
    fn show_folders(&self, uris: Vec<String>, _startup_id: &str) -> fdo::Result<()> {
        self.open(Intent::Open, uris)
    }

    fn show_items(&self, uris: Vec<String>, _startup_id: &str) -> fdo::Result<()> {
        self.open(Intent::Reveal, uris)
    }

    fn show_item_properties(&self, uris: Vec<String>, _startup_id: &str) -> fdo::Result<()> {
        self.open(Intent::Properties, uris)
    }
}

pub fn serve() -> ExitCode {
    // Resolve once. After an atomic upgrade Linux reports the running
    // executable's old path with a " (deleted)" suffix.
    let executable = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("Cannot locate File Explorer. {error}");
            return ExitCode::FAILURE;
        }
    };
    let result: zbus::Result<()> = zbus::block_on(async {
        let connection = Builder::session()
            .serve_at("/org/freedesktop/FileManager1", FileManager { executable })
            .build()
            .await?;
        connection
            .request_name_with_flags(FM, Flags::REPLACE_EXISTING | Flags::DO_NOT_QUEUE)
            .await?;
        std::future::pending().await
    });
    if let Err(error) = result {
        eprintln!("Cannot start the FileManager1 service. {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
