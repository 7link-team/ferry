//! Text out of uploaded files, for semantic search: plain text and source
//! files as they are, Word (.docx), PowerPoint (.pptx) and Excel (.xlsx)
//! documents from their XML, and PDF pages from their text layer (scanned
//! PDFs without one yield nothing). Every reader is bounded: archives by
//! entry count and inflated size, PDFs by decompressed stream size, and the
//! result by length.
use std::io::{Cursor, Read};

/// Extracted text beyond this is cut; search needs the gist, not everything.
pub(crate) const MAX_TEXT: usize = 400_000;
/// Uncompressed bytes read out of one Office archive.
const MAX_INFLATED: u64 = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 2_000;
/// Decompressed bytes one PDF page may expand to.
const MAX_PDF_STREAM: usize = 32 * 1024 * 1024;

const TEXT_EXTENSIONS: [&str; 30] = [
    "md", "markdown", "txt", "csv", "tsv", "json", "yaml", "yml", "toml", "xml", "log", "ini",
    "conf", "sql", "sh", "ps1", "py", "rs", "go", "java", "kt", "js", "ts", "tsx", "jsx", "c",
    "cpp", "h", "html", "css",
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Format {
    Text,
    Docx,
    Pptx,
    Xlsx,
    Pdf,
}

/// How a file's text can be read, if at all.
pub(crate) fn format(name: &str, mime: &str) -> Option<Format> {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "docx" => return Some(Format::Docx),
        "pptx" => return Some(Format::Pptx),
        "xlsx" => return Some(Format::Xlsx),
        "pdf" => return Some(Format::Pdf),
        _ => {}
    }
    match mime {
        "application/pdf" => Some(Format::Pdf),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => {
            Some(Format::Docx)
        }
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => {
            Some(Format::Pptx)
        }
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => Some(Format::Xlsx),
        "application/json" | "application/xml" | "application/toml" => Some(Format::Text),
        m if m.starts_with("text/") => Some(Format::Text),
        _ if TEXT_EXTENSIONS.contains(&ext.as_str()) => Some(Format::Text),
        _ => None,
    }
}

/// The file's text, or None when it has none that can be read.
pub(crate) fn text(format: Format, bytes: &[u8]) -> Option<String> {
    let text = match format {
        Format::Text => String::from_utf8_lossy(bytes).into_owned(),
        Format::Docx => office(bytes, |name| name == "word/document.xml", "p")?,
        Format::Pptx => office(
            bytes,
            |name| name.starts_with("ppt/slides/slide") && name.ends_with(".xml"),
            "p",
        )?,
        Format::Xlsx => sheets(bytes)?,
        Format::Pdf => pdf(bytes)?,
    };
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    Some(text.chars().take(MAX_TEXT).collect())
}

/// The `<t>` runs of the matching parts, one line per paragraph.
fn office(bytes: &[u8], wanted: impl Fn(&str) -> bool, paragraph: &str) -> Option<String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
    if archive.len() > MAX_ENTRIES {
        return None;
    }
    let mut names: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            archive
                .by_index(i)
                .ok()
                .and_then(|e| e.name().ok().map(|n| n.to_string()))
        })
        .filter(|name| wanted(name))
        .collect();
    // slide2 before slide10.
    names.sort_by_key(|name| {
        let digits: String = name.chars().filter(char::is_ascii_digit).collect();
        (digits.len(), digits)
    });
    let mut out = String::new();
    let mut budget = MAX_INFLATED;
    for name in names {
        let entry = archive.by_name(&name).ok()?;
        let mut xml = Vec::new();
        entry.take(budget + 1).read_to_end(&mut xml).ok()?;
        budget = budget.checked_sub(xml.len() as u64)?;
        runs(&xml, paragraph, &mut out);
        out.push('\n');
        if out.len() > MAX_TEXT * 4 {
            break;
        }
    }
    Some(out)
}

fn runs(xml: &[u8], paragraph: &str, out: &mut String) {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut inside = false;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) if e.local_name().as_ref() == "t" => inside = true,
            Ok(Event::End(e)) if e.local_name().as_ref() == "t" => inside = false,
            Ok(Event::End(e)) if e.local_name().as_ref() == paragraph => out.push('\n'),
            Ok(Event::Empty(e)) if matches!(e.local_name().as_ref(), "tab") => out.push('\t'),
            Ok(Event::Empty(e)) if matches!(e.local_name().as_ref(), "br") => out.push('\n'),
            Ok(Event::Text(t)) if inside => out.push_str(&t.xml10_content()),
            Ok(Event::GeneralRef(r)) if inside => match r.resolve_char_ref() {
                Ok(Some(c)) => out.push(c),
                _ => out.push_str(match &*r {
                    "amp" => "&",
                    "lt" => "<",
                    "gt" => ">",
                    "quot" => "\"",
                    "apos" => "'",
                    _ => "",
                }),
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

/// Every sheet: its name, then its rows with cells separated by tabs.
fn sheets(bytes: &[u8]) -> Option<String> {
    use calamine::{Reader, Xlsx};
    let mut book: Xlsx<_> = Xlsx::new(Cursor::new(bytes)).ok()?;
    let mut out = String::new();
    for name in book.sheet_names() {
        let Ok(range) = book.worksheet_range(&name) else {
            continue;
        };
        out.push_str(&name);
        out.push('\n');
        for row in range.rows() {
            let cells: Vec<String> = row.iter().map(ToString::to_string).collect();
            let line = cells.join("\t");
            if !line.trim().is_empty() {
                out.push_str(line.trim_end());
                out.push('\n');
            }
            if out.len() > MAX_TEXT * 4 {
                return Some(out);
            }
        }
        out.push('\n');
    }
    Some(out)
}

fn pdf(bytes: &[u8]) -> Option<String> {
    let document = lopdf::Document::load_mem(bytes).ok()?;
    let mut out = String::new();
    for page in document.get_pages().keys() {
        if let Ok(text) = document.extract_text_with_limit(&[*page], MAX_PDF_STREAM) {
            out.push_str(&text);
            out.push('\n');
        }
        if out.len() > MAX_TEXT * 4 {
            break;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn archive(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, body) in parts {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(body.as_bytes()).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn formats_come_from_the_extension_or_the_type() {
        assert_eq!(
            format("a.DOCX", "application/octet-stream"),
            Some(Format::Docx)
        );
        assert_eq!(format("scan", "application/pdf"), Some(Format::Pdf));
        assert_eq!(
            format("notes.md", "application/octet-stream"),
            Some(Format::Text)
        );
        assert_eq!(format("a.bin", "text/plain"), Some(Format::Text));
        assert_eq!(format("photo.png", "image/png"), None);
        assert_eq!(format("old.doc", "application/msword"), None);
    }

    #[test]
    fn word_and_powerpoint_text_reads_in_order() {
        let docx = archive(&[
            ("[Content_Types].xml", "<Types/>"),
            (
                "word/document.xml",
                r#"<w:document xmlns:w="w"><w:body><w:p><w:r><w:t>部署前</w:t></w:r><w:r><w:t xml:space="preserve"> 先备份 &amp; 校验</w:t></w:r></w:p><w:p><w:r><w:t>再升级</w:t></w:r></w:p></w:body></w:document>"#,
            ),
        ]);
        assert_eq!(
            text(Format::Docx, &docx).unwrap(),
            "部署前 先备份 & 校验\n再升级"
        );
        let pptx = archive(&[
            (
                "ppt/slides/slide10.xml",
                r#"<p:sld xmlns:a="a" xmlns:p="p"><a:p><a:r><a:t>Ten</a:t></a:r></a:p></p:sld>"#,
            ),
            (
                "ppt/slides/slide2.xml",
                r#"<p:sld xmlns:a="a" xmlns:p="p"><a:p><a:r><a:t>Two</a:t></a:r></a:p></p:sld>"#,
            ),
            ("ppt/notesSlides/notesSlide1.xml", r#"<a:t>hidden</a:t>"#),
        ]);
        let slides = text(Format::Pptx, &pptx).unwrap();
        assert!(slides.find("Two").unwrap() < slides.find("Ten").unwrap());
        assert!(!slides.contains("hidden"));
        assert_eq!(text(Format::Docx, b"not a zip"), None);
    }

    #[test]
    fn spreadsheets_read_sheet_by_sheet() {
        let mut book = rust_xlsxwriter::Workbook::new();
        let sheet = book.add_worksheet().set_name("库存").unwrap();
        sheet.write(0, 0, "商品").unwrap();
        sheet.write(0, 1, "数量").unwrap();
        sheet.write(1, 0, "螺丝").unwrap();
        sheet.write(1, 1, 42).unwrap();
        let bytes = book.save_to_buffer().unwrap();
        assert_eq!(
            text(Format::Xlsx, &bytes).unwrap(),
            "库存\n商品\t数量\n螺丝\t42"
        );
    }

    #[test]
    fn pdf_text_layers_are_read_and_garbage_is_not() {
        use lopdf::content::{Content, Operation};
        use lopdf::{Document, Object, Stream, dictionary};
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier",
        });
        let resources_id = doc.add_object(dictionary! {
            "Font" => dictionary! { "F1" => font_id },
        });
        let content = Content {
            operations: vec![
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 24.into()]),
                Operation::new("Td", vec![100.into(), 600.into()]),
                Operation::new("Tj", vec![Object::string_literal("Rollback plan B")]),
                Operation::new("ET", vec![]),
            ],
        };
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "Contents" => content_id,
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1,
                "Resources" => resources_id, "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            }),
        );
        let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        assert!(
            text(Format::Pdf, &bytes)
                .unwrap()
                .contains("Rollback plan B")
        );
        assert_eq!(text(Format::Pdf, b"%PDF-1.4 nonsense"), None);
    }
}
