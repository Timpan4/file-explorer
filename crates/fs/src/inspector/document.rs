//! Extract text from a known document part. No embedded objects, templates,
//! scripts, relationships or external references are loaded.
use super::*;
use quick_xml::{Reader, events::Event};
use std::io::BufReader;

const PART_LIMIT: usize = 4 * 1024 * 1024;

pub(super) fn part(extension: &str) -> Option<&'static str> {
    match extension {
        "docx" | "docm" | "dotx" => Some("word/document.xml"),
        "pptx" | "pptm" => Some("ppt/slides/slide1.xml"),
        "xlsx" | "xlsm" => Some("xl/sharedStrings.xml"),
        "odt" | "ods" | "odp" | "odg" => Some("content.xml"),
        _ => None,
    }
}

pub(super) fn preview(
    file: File,
    part: &str,
    limits: &InspectLimits,
    cancel: &CancelFlag,
) -> Result<PreviewContent, FsError> {
    if file.metadata()?.len() > 128 * 1024 * 1024 {
        return Ok(PreviewContent::Unsupported(
            "document exceeds 128 MiB".into(),
        ));
    }
    let mut archive =
        zip::unstable::read::ZipIterable::try_new(BufReader::new(file), Default::default())
            .map_err(io::Error::other)?
            .enforce_header_consistency(true);
    if archive.len() > 10_000 {
        return Ok(PreviewContent::Unsupported(
            "too many document parts".into(),
        ));
    }
    let files = archive.files().map_err(io::Error::other)?;
    // A worksheet may precede the optional shared strings in the directory.
    // Keep only its entry, then decode a single bounded body.
    let mut selected = None;
    for item in files.by_ref() {
        check(cancel)?;
        let item = item.map_err(io::Error::other)?;
        if item.is_symlink() {
            continue;
        }
        if item.name_raw() == part.as_bytes() {
            selected = Some(item);
            break;
        }
        if part == "xl/sharedStrings.xml" && item.name_raw() == b"xl/worksheets/sheet1.xml" {
            selected = Some(item);
        }
    }
    if let Some(item) = selected {
        let worksheet = item.name_raw() == b"xl/worksheets/sheet1.xml";
        let mut reader = item
            .with_reader(files.reader_mut(), Default::default())
            .map_err(io::Error::other)?;
        let mut xml = Vec::new();
        read_bounded(&mut reader, &mut xml, PART_LIMIT + 1, cancel)?;
        let truncated = xml.len() > PART_LIMIT;
        xml.truncate(PART_LIMIT);
        return parse(&xml, truncated, limits.max_text_bytes, worksheet, cancel);
    }
    Ok(PreviewContent::Unsupported("no readable text part".into()))
}

fn parse(
    xml: &[u8],
    mut truncated: bool,
    limit: usize,
    worksheet: bool,
    cancel: &CancelFlag,
) -> Result<PreviewContent, FsError> {
    let xml = match std::str::from_utf8(xml) {
        Err(err) if truncated && err.error_len().is_none() => &xml[..err.valid_up_to()],
        _ => xml,
    };
    let mut reader = Reader::from_reader(xml);
    let mut text = String::new();
    let mut text_depth = 0usize;
    let text_tag = |name: &[u8]| matches!(name, b"p" | b"h" | b"t") || (worksheet && name == b"v");
    loop {
        check(cancel)?;
        match reader.read_event() {
            Ok(Event::Start(e)) if text_tag(e.local_name().as_ref()) => text_depth += 1,
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                name if text_tag(name) => {
                    text_depth = text_depth.saturating_sub(1);
                    if text_depth == 0 {
                        text.push('\n');
                    }
                }
                b"table-row" => text.push('\n'),
                _ => {}
            },
            Ok(Event::Empty(e)) if text_depth != 0 => match e.local_name().as_ref() {
                b"tab" => text.push('\t'),
                b"s" => {
                    let count = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.local_name().as_ref() == b"c")
                        .and_then(|a| std::str::from_utf8(&a.value).ok()?.parse::<usize>().ok())
                        .unwrap_or(1);
                    let remaining = limit.saturating_sub(text.len());
                    let count = count.min(remaining.saturating_add(1)).min(PART_LIMIT);
                    text.extend(std::iter::repeat_n(' ', count));
                }
                b"br" | b"line-break" => text.push('\n'),
                _ => {}
            },
            Ok(Event::Text(e)) if text_depth != 0 => {
                text.push_str(&e.decode().map_err(io::Error::other)?)
            }
            Ok(Event::CData(e)) if text_depth != 0 => {
                text.push_str(&e.decode().map_err(io::Error::other)?)
            }
            Ok(Event::GeneralRef(e)) if text_depth != 0 => {
                let reference = format!("&{};", e.decode().map_err(io::Error::other)?);
                if let Ok(value) = quick_xml::escape::unescape(&reference) {
                    text.push_str(&value);
                }
            }
            Ok(Event::Eof) => break,
            Ok(Event::DocType(_)) => {
                return Ok(PreviewContent::Unsupported(
                    "custom document types are disabled".into(),
                ));
            }
            Err(_) if truncated => break,
            Err(error) => return Err(io::Error::other(error).into()),
            _ => {}
        }
        if text.len() > limit {
            truncated = true;
            break;
        }
    }
    let mut bytes = text.into_bytes();
    bytes.truncate(limit);
    Ok(text_preview(bytes, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn repeated_spaces_and_a_partial_character_at_the_part_limit() {
        let xml = b"<text:p>one<text:s text:c=\"3\"/>two\xc3";
        let PreviewContent::Text {
            text, truncated, ..
        } = parse(xml, true, 32, false, &Default::default()).unwrap()
        else {
            panic!()
        };
        assert_eq!(text, "one   two");
        assert!(truncated);
    }
    #[test]
    fn sheet_without_shared_strings_previews_inline_text_and_numbers() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("sheet.xlsx");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        zip.start_file(
            "xl/worksheets/sheet1.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(br#"<worksheet><sheetData><row><c t="inlineStr"><is><t>Price</t></is></c><c><v>42.50</v></c></row></sheetData></worksheet>"#).unwrap();
        zip.finish().unwrap();
        let result = inspect(
            &path,
            &InspectLimits::new(10, 2048, 1024),
            &CancelFlag::default(),
        )
        .unwrap();
        let PreviewContent::Text {
            text, truncated, ..
        } = result.preview
        else {
            panic!("no worksheet")
        };
        assert_eq!(text, "Price\n42.5");
        assert!(truncated);
    }

    #[test]
    fn word_document_text_honors_paragraphs_entities_and_budget() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("test.docx");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        zip.start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"<doc><w:p><w:r><w:t>Salt &amp; pepper</w:t></w:r></w:p><w:p><w:t>Two</w:t></w:p></doc>").unwrap();
        zip.finish().unwrap();
        let inspection = inspect(
            &path,
            &InspectLimits::new(16, 2048, 1024),
            &CancelFlag::default(),
        )
        .unwrap();
        let PreviewContent::Text {
            text, truncated, ..
        } = inspection.preview
        else {
            panic!("expected a text preview")
        };
        assert_eq!(text, "Salt & pepper\nTw");
        assert!(truncated);
    }
}
