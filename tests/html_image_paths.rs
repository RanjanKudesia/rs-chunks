//! `<img src>` is chosen by the document, so it may only read image files in the
//! document's own folder or below it.

#[test]
fn an_img_src_cannot_leave_the_documents_folder() {
    let root = std::env::temp_dir().join(format!("html_img_paths_{}", std::process::id()));
    let docs = root.join("docs");
    std::fs::create_dir_all(docs.join("a")).unwrap();
    let png = |n: u8| [b"\x89PNG\r\n\x1a\n".as_slice(), &[n; 16]].concat();
    std::fs::write(root.join("secret.png"), png(1)).unwrap();
    std::fs::write(docs.join("ok.png"), png(2)).unwrap();
    std::fs::write(docs.join("a/deep.png"), png(3)).unwrap();
    let mut srcs = vec![
        "../secret.png".to_string(),
        "a/../../secret.png".to_string(),
        root.join("secret.png").display().to_string(),
    ];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("secret.png"), docs.join("link.png")).unwrap();
        std::os::unix::fs::symlink(&root, docs.join("up")).unwrap();
        srcs.extend(["link.png".to_string(), "up/secret.png".to_string()]);
    }
    let images = |srcs: &[String]| {
        let html: String = srcs.iter().map(|s| format!("<img src=\"{s}\">")).collect();
        let path = docs.join("page.html");
        std::fs::write(&path, html).unwrap();
        let path = path.to_str().unwrap().to_string();
        chunks_rs::formats::html::to_markdown_with_images(&path)
            .unwrap()
            .1
            .into_iter()
            .map(|(_, bytes)| bytes)
            .collect::<Vec<_>>()
    };
    assert!(images(&srcs).is_empty());
    let ok = ["ok.png", "./a/deep.png", "a/../ok.png"].map(String::from);
    assert_eq!(images(&ok), [png(2), png(3)]);
    std::fs::remove_dir_all(&root).unwrap();
}
