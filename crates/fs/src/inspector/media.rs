//! A decoder receives a checked, already-open input descriptor. No selected
//! path is an argument, a playlist, a URL, or a command. Never play audio.
use super::*;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use std::io::Seek;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Pdf,
    Video,
    Audio,
}
impl Kind {
    pub fn detect(ext: &str, prefix: &[u8]) -> Option<Self> {
        if prefix.starts_with(b"%PDF-") {
            return Some(Self::Pdf);
        }
        match ext {
            "mp4" | "webm" | "mkv" | "mov" | "m4v" | "avi" | "mpeg" | "mpg" | "ogv" => {
                Some(Self::Video)
            }
            "mp3" | "flac" | "wav" | "oga" | "ogg" | "opus" | "m4a" | "aac" | "aif" | "aiff" => {
                Some(Self::Audio)
            }
            _ => None,
        }
    }

    fn program(self) -> &'static str {
        match self {
            Self::Pdf => "/usr/bin/pdftoppm",
            _ => "/usr/bin/ffmpeg",
        }
    }

    fn command(self) -> Command {
        let mut command = Command::new("/usr/bin/prlimit");
        command.env_clear().args([
            "--as=1610612736",
            "--cpu=6",
            "--core=0",
            "--",
            "/usr/bin/bwrap",
            "--unshare-all",
            "--unshare-user",
            "--disable-userns",
            "--new-session",
            "--die-with-parent",
            "--cap-drop",
            "ALL",
            "--clearenv",
            "--setenv",
            "LANG",
            "C.UTF-8",
            "--setenv",
            "OPENBLAS_NUM_THREADS",
            "1",
            "--dev",
            "/dev",
            "--chdir",
            "/",
            "--ro-bind",
            self.program(),
            self.program(),
        ]);
        for path in ["/usr/lib", "/lib", "/lib64", "/etc/ld.so.cache"] {
            command.args(["--ro-bind-try", path, path]);
        }
        if matches!(self, Self::Pdf) {
            for path in [
                "/etc/fonts",
                "/usr/share/fonts",
                "/usr/share/fontconfig",
                "/usr/share/poppler",
            ] {
                command.args(["--ro-bind-try", path, path]);
            }
        }
        command.args(["--remount-ro", "/", "--", self.program()]);
        if matches!(self, Self::Pdf) {
            command.args([
                "-f",
                "1",
                "-l",
                "1",
                "-singlefile",
                "-scale-to",
                "1100",
                "-png",
                "-",
            ]);
        } else {
            command.args(["-nostdin","-hide_banner","-loglevel","error","-threads","1","-filter_threads","1","-filter_complex_threads","1",
                "-max_alloc","67108864","-max_pixels","33554432","-probesize","4194304","-analyzeduration","2000000",
                "-protocol_whitelist","fd","-format_whitelist","mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,ogg,avi,mpeg,mpegvideo,mp3,flac,wav,aac,aiff",
                "-i","fd:"]);
            if matches!(self, Self::Audio) {
                command.args(["-filter_complex","[0:a:0]atrim=duration=30,aresample=12000,aformat=channel_layouts=mono,showwavespic=s=1000x240:colors=gray:filter=peak:draw=full[out]","-map","[out]"]);
            } else {
                command.args([
                    "-map",
                    "0:v:0",
                    "-vf",
                    "scale=1000:800:force_original_aspect_ratio=decrease",
                ]);
            }
            command.args([
                "-frames:v",
                "1",
                "-threads",
                "1",
                "-f",
                "image2pipe",
                "-c:v",
                "png",
                "pipe:1",
            ]);
        }
        command
    }
}

struct Decoder(Child);
impl Drop for Decoder {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

pub(super) fn render(
    kind: Kind,
    mut file: File,
    limits: &InspectLimits,
    cancel: &CancelFlag,
) -> Result<PreviewContent, FsError> {
    check(cancel)?;
    let len = file.metadata()?.len();
    if len == 0
        || len
            > match kind {
                Kind::Pdf => 128 << 20,
                Kind::Audio => 512 << 20,
                Kind::Video => 16u64 << 30,
            }
    {
        return Ok(PreviewContent::Unsupported(
            "outside the media preview size limit".into(),
        ));
    }
    if !Path::new(kind.program()).is_file() {
        return Ok(PreviewContent::Unsupported(format!(
            "{} is unavailable",
            kind.program()
        )));
    }
    if !Path::new("/usr/bin/bwrap").is_file() || !Path::new("/usr/bin/prlimit").is_file() {
        return Ok(PreviewContent::Unsupported(
            "media sandbox is unavailable".into(),
        ));
    }
    file.rewind()?;
    let decoder = Decoder(
        kind.command()
            .stdin(Stdio::from(file))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    collect_preview(kind, decoder, limits, cancel)
}

fn collect_preview(
    kind: Kind,
    mut decoder: Decoder,
    limits: &InspectLimits,
    cancel: &CancelFlag,
) -> Result<PreviewContent, FsError> {
    let mut output = decoder
        .0
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing decoder output"))?;
    fcntl_setfl(
        &output,
        fcntl_getfl(&output).map_err(io::Error::from)? | OFlags::NONBLOCK,
    )
    .map_err(io::Error::from)?;
    let deadline = Instant::now() + Duration::from_secs(6);
    let pause = Timespec::try_from(Duration::from_millis(40)).map_err(io::Error::other)?;
    let mut chunk = [0; 32 * 1024];
    let mut png = Vec::new();
    loop {
        check(cancel)?;
        if Instant::now() >= deadline {
            return Ok(PreviewContent::Unsupported(
                "media preview took too long".into(),
            ));
        }
        match output.read(&mut chunk) {
            Ok(0) => {
                if let Some(status) = decoder.0.try_wait()? {
                    if !status.success() || png.is_empty() {
                        return Ok(PreviewContent::Unsupported(
                            match kind{
                                Kind::Pdf=>"Cannot preview this PDF. Check Poppler and Bubblewrap user namespace support.",
                                Kind::Video|Kind::Audio=>"Cannot preview this media. Check FFmpeg fd: input and Bubblewrap user namespace support.",
                            }.into(),
                        ));
                    }
                    break;
                }
                if let Err(error) = poll(&mut [], Some(&pause))
                    && error != rustix::io::Errno::INTR
                {
                    return Err(io::Error::from(error).into());
                }
            }
            Ok(n) => {
                if (png.len() + n) as u64 > limits.max_image_bytes.min(6 * 1024 * 1024) {
                    return Ok(PreviewContent::Unsupported(
                        "decoder output too large".into(),
                    ));
                }
                png.extend_from_slice(&chunk[..n]);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let mut fds = [PollFd::new(&output, PollFlags::IN)];
                if let Err(error) = poll(&mut fds, Some(&pause))
                    && error != rustix::io::Errno::INTR
                {
                    return Err(io::Error::from(error).into());
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
    decode_image(
        png,
        image::ImageFormat::Png,
        limits.max_image_pixels,
        cancel,
    )
}

#[cfg(test)]
mod tests;
