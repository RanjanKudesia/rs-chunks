//! Several `/Contents` streams read as if white space parted them.

use chunks_rs::formats::pdf;
use lopdf::{dictionary, Document, Object, Stream};

#[test]
fn operators_do_not_merge_across_content_streams() {
    let mut doc = Document::with_version("1.7");
    let pages = doc.new_object_id();
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let contents: Vec<Object> = [
        "BT /F1 12 Tf 72 720 Td (First) Tj",
        "ET BT /F1 12 Tf 72 700 Td (Second) Tj ET",
    ]
    .iter()
    .map(|c| Object::Reference(doc.add_object(Stream::new(dictionary! {}, c.as_bytes().to_vec()))))
    .collect();
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => contents,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    let tree = dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 };
    doc.objects.insert(pages, Object::Dictionary(tree));
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();

    let md = pdf::to_markdown_from_bytes(&bytes).unwrap();
    assert!(md.contains("First") && md.contains("Second"), "{md:?}");
}
