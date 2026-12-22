//! Print the structured JSON document (`get_json`) for one file.
//!     cargo run --release --example docx_json -- path/to/file.docx
fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: docx_json <file.docx>");
    match chunks_rs::get_json(&path) {
        Ok(json) => println!("{json}"),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}
