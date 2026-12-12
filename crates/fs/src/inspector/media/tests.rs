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
