use super::*;

fn preview(path: &Path) {
    let limits = InspectLimits::new(100, 8 * 1024 * 1024, 2_000_000);
    let preview = inspect(path, &limits, &CancelFlag::default())
        .unwrap()
        .preview;
    match preview {
        PreviewContent::Image {
            width,
            height,
            bgra_pixels,
        } => {
            assert!(width > 0 && height > 0 && width <= 1100 && height <= 1100);
            assert_eq!(bgra_pixels.len(), (width * height) as usize * 4);
        }
        other => panic!("expected image, got {other:?}"),
    }
}

#[test]
#[ignore = "uses the system FFmpeg decoder"]
fn video_frame_and_audio_waveform() {
    let temp = tempfile::tempdir().unwrap();
    for (name, source, codec) in [
        ("clip.mp4", "testsrc=size=320x200:rate=5", "mpeg4"),
        ("song.wav", "sine=frequency=600", "pcm_s16le"),
    ] {
        let path = temp.path().join(name);
        let status = Command::new("/usr/bin/ffmpeg")
            .args([
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                source,
                "-t",
                "1",
                "-threads",
                "1",
                "-c",
                codec,
            ])
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        preview(&path);
    }
}

#[test]
#[ignore = "uses the system Poppler decoder"]
fn pdf_first_page() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("paper.pdf");
    let mut pdf = String::from("%PDF-1.4\n");
    let mut ref_table = String::from("xref\n0 4\n0000000000 65535 f \n");
    for (i, body) in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 500] /Resources << >> >>",
    ]
    .iter()
    .enumerate()
    {
        use std::fmt::Write as _;
        writeln!(ref_table, "{:010} 00000 n ", pdf.len()).unwrap();
        writeln!(pdf, "{} 0 obj\n{}\nendobj", i + 1, body).unwrap();
    }
    pdf.push_str(&format!(
        "{ref_table}trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
        pdf.len()
    ));
    fs::write(&path, pdf).unwrap();
    preview(&path);
}

#[test]
#[ignore = "uses a sandboxed Poppler process with an open input pipe"]
fn cancelling_a_running_preview_stops_the_sandbox_and_decoder() {
    use rustix::process::{Pid, PidfdFlags, pidfd_open};
    let decoder = Decoder(
        Kind::Pdf
            .command()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    // Keep stdin open so the real decoder waits for data. Pin the descendant
    // we observed rather than inferring its exit from the wrapper's status.
    let wrapper = decoder.0.id();
    let deadline = Instant::now() + Duration::from_secs(5);
    let watch = loop {
        let mut children = vec![wrapper];
        let mut decoder_id = None;
        while let Some(pid) = children.pop() {
            let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
            if name.trim() == "pdftoppm" {
                decoder_id = Some(pid);
                break;
            }
            let ids = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
                .unwrap_or_default();
            children.extend(ids.split_whitespace().filter_map(|s| s.parse::<u32>().ok()));
        }
        if let Some(pid) = decoder_id {
            break pidfd_open(Pid::from_raw(pid as i32).unwrap(), PidfdFlags::empty()).unwrap();
        }
        assert!(Instant::now() < deadline, "sandboxed decoder did not start");
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut fds = [PollFd::new(&watch, PollFlags::IN)];
    assert_eq!(poll(&mut fds, Some(&Timespec::default())).unwrap(), 0);
    let cancel = CancelFlag::new(true);
    let start = Instant::now();
    let result = collect_preview(
        Kind::Pdf,
        decoder,
        &InspectLimits::new(100, 8 * 1024 * 1024, 2_000_000),
        &cancel,
    );
    assert!(matches!(result, Err(FsError::Cancelled)));
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(
        poll(
            &mut fds,
            Some(&Timespec::try_from(Duration::from_secs(2)).unwrap())
        )
        .unwrap(),
        1
    );
    assert!(!Path::new(&format!("/proc/{wrapper}")).exists());
}
