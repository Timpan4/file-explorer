//! Independent client used only on the private compositor in test-clipboard.sh.
#[cfg(not(target_os = "linux"))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("the clipboard peer needs Linux and Wayland")
}

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    linux::run()
}

#[cfg(target_os = "linux")]
mod linux {
    use anyhow::{Result, bail, ensure};
    use std::io::{Read, Write};
    use wl_clipboard_rs::{copy, paste};

    const GNOME: &str = "x-special/gnome-copied-files";
    const KDE: &str = "application/x-kde-cutselection";
    const URI: &str = "text/uri-list";

    fn read(mime: &str) -> Result<String> {
        let (mut pipe, received) = paste::get_contents(
            paste::ClipboardType::Regular,
            paste::Seat::Unspecified,
            paste::MimeType::Specific(mime),
        )?;
        ensure!(received == mime);
        let mut result = String::new();
        pipe.read_to_string(&mut result)?;
        Ok(result)
    }

    fn source(mime: &str, data: String) -> copy::MimeSource {
        copy::MimeSource {
            mime_type: copy::MimeType::Specific(mime.into()),
            source: copy::Source::Bytes(data.into_bytes().into_boxed_slice()),
        }
    }

    pub(super) fn run() -> Result<()> {
        let home = std::env::var("HOME")?;
        let display = std::env::var("WAYLAND_DISPLAY")?;
        ensure!(
            home.starts_with("/tmp/explorer-clipboard.")
                && std::env::var("XDG_RUNTIME_DIR")? == home
                && display.starts_with("wayland-")
                && !display.contains('/')
                && std::env::var_os("WAYLAND_SOCKET").is_none(),
            "run through scripts/test-clipboard.sh"
        );
        let arg = std::env::args().nth(1).unwrap_or_default();
        let uri = format!("file://{home}/files/out%20file");
        let sources = match arg.as_str() {
            "copy" | "cut" => {
                ensure!(read(GNOME)? == format!("{arg}\n{uri}"));
                ensure!(read(URI)? == uri);
                if arg == "cut" {
                    ensure!(read(KDE)? == "1");
                } else {
                    ensure!(
                        !paste::get_mime_types(
                            paste::ClipboardType::Regular,
                            paste::Seat::Unspecified
                        )?
                        .contains(KDE)
                    );
                }
                println!("Explorer → peer {arg} passed");
                return Ok(());
            }
            "gnome" => vec![source(
                GNOME,
                format!("copy\nfile://{home}/peer/new%20file"),
            )],
            "kde" => vec![
                source(URI, format!("file://{home}/peer/move%20file\r\n")),
                source(KDE, "1".into()),
            ],
            _ => bail!("expected an operation"),
        };
        let mut options = copy::Options::new();
        options.foreground(true);
        let publisher = options.prepare_copy_multi(sources)?;
        println!("ready");
        std::io::stdout().flush()?;
        publisher.serve()?;
        Ok(())
    }
}
