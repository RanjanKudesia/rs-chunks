//! Page rasterisation for scanned PDFs, via PDFium.
//!
//! Everything else about PDF — text, layout, images — is now parsed by this
//! crate ([`super::parse`]). What is left here is the one thing a parser cannot
//! do: *render* a page. `supported-formats.mdx` promises that a PDF with no
//! extractable text returns one image per page, and drawing a page means
//! executing its graphics, not reading it.
//!
//! It is therefore native-only and behind the `pdf-native` feature. On wasm32
//! there is no PDFium, so a text-less PDF reports that it has no text rather
//! than returning page renders.

use image::ImageEncoder;
use liteparse_pdfium::Library;

const DPI: f32 = 150.0;
/// A page's size is the file's own claim: a larger page is rendered smaller.
const MAX_PIXELS: f32 = 50e6;

/// Render every page of a PDF to PNG, keyed `page_{n}.png`.
pub fn render_pages(bytes: &[u8]) -> Result<crate::chunk::ExtractedImages, String> {
    let fail = |e: &dyn std::fmt::Display| format!("Failed to render PDF pages: {e}");
    // `try_init`, so a missing PDFium shared library is an error, not a panic.
    let library = Library::try_init().map_err(|e| fail(&e))?;
    let document = library
        .load_document_from_bytes(bytes, None)
        .map_err(|e| fail(&e))?;

    (0..document.page_count())
        .map(|index| {
            let page = document.page(index).map_err(|e| fail(&e))?;
            let inches = page.width() * page.height() * page.user_unit().powi(2) / (72.0 * 72.0);
            let bitmap = page
                .render(DPI.min((MAX_PIXELS / inches).sqrt()))
                .map_err(|e| fail(&e))?;
            let mut png = Vec::new();
            image::codecs::png::PngEncoder::new(&mut png)
                .write_image(
                    &bitmap.to_rgba(),
                    bitmap.width() as u32,
                    bitmap.height() as u32,
                    image::ExtendedColorType::Rgba8,
                )
                .map_err(|e| fail(&e))?;
            Ok((format!("page_{}.png", index + 1), png))
        })
        .collect()
}
