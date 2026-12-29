//! Notebook outputs: every picture kind the image list carries, and HTML
//! tables as tables.

use chunks_rs::formats::ipynb;

#[test]
fn jpeg_outputs_and_html_tables() {
    let notebook = br#"{"nbformat":4,"nbformat_minor":5,"metadata":{},"cells":[
        {"cell_type":"code","source":"x","outputs":[
          {"output_type":"display_data","data":{"image/jpeg":"/9j/4AAQ"}},
          {"output_type":"display_data","data":{"text/html":
            "<table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table>"}}
        ]}]}"#;
    let (md, images) = ipynb::to_markdown_with_images_from_bytes(notebook).unwrap();
    assert!(md.contains("![](") && images.len() == 1, "{md}");
    assert!(md.contains("| A | B |"), "{md}");
}
