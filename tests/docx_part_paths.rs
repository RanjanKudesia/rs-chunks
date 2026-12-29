//! A main part that is not `word/document.xml` keeps its links and pictures
//! in Markdown, as it does in JSON.

use std::io::{Cursor, Write};

use chunks_rs::formats::docx;

#[test]
fn markdown_follows_the_main_part_relationships() {
    let r = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let parts: [(&str, String); 4] = [
        (
            "_rels/.rels",
            format!("<Relationships><Relationship Id=\"r1\" Type=\"{r}/officeDocument\" Target=\"doc/main.xml\"/></Relationships>"),
        ),
        (
            "doc/_rels/main.xml.rels",
            format!(
                "<Relationships><Relationship Id=\"l\" Type=\"{r}/hyperlink\" Target=\"https://example.com/\" TargetMode=\"External\"/>\
                 <Relationship Id=\"i\" Type=\"{r}/image\" Target=\"pics/a.png\"/></Relationships>"
            ),
        ),
        (
            "doc/main.xml",
            format!(
                "<w:document xmlns:w=\"w\" xmlns:r=\"{r}\"><w:body><w:p>\
                 <w:hyperlink r:id=\"l\"><w:r><w:t>Site</w:t></w:r></w:hyperlink></w:p>\
                 <w:p><w:r><w:drawing><a:blip r:embed=\"i\"/></w:drawing></w:r></w:p></w:body></w:document>"
            ),
        ),
        ("doc/pics/a.png", "\u{89}PNG\r\n\u{1a}\n picture".into()),
    ];
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in parts {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    let file = zip.finish().unwrap().into_inner();

    let md = docx::to_markdown_from_bytes(&file).unwrap();
    assert!(md.contains("[Site](https://example.com/)"), "{md}");
    let (md, images) = docx::to_markdown_with_images_from_bytes(&file).unwrap();
    assert_eq!(images.len(), 1, "{md}");
    let (_, images) = docx::chunk_with_images_from_bytes(&file, "default", 3, 0, 3, 10).unwrap();
    assert_eq!(images.len(), 1);
}
