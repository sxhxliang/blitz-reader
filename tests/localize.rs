//! Image localisation against a local HTTP server: real downloads, magic-byte
//! validation, failure keeping the remote URL, and skip-existing reuse.

use std::io::{Read, Write};
use std::net::TcpListener;

use blitz_reader::{Article, LocalizeOptions, Options, localize_images};

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 5, 6, 7, 8];

/// Serve a fixed set of routes on 127.0.0.1 until the process exits.
fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let read = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..read]);
                let path = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                let (status, content_type, body): (&str, &str, &[u8]) = match path.as_str() {
                    "/hero.png" => ("200 OK", "image/png", PNG),
                    // No extension in the URL, JPEG bytes: extension must
                    // come from sniffing, not the URL.
                    "/photo" => ("200 OK", "application/octet-stream", JPEG),
                    // .jpg URL serving WebP bytes (CDNs do this).
                    "/actually-webp.jpg" => (
                        "200 OK",
                        "image/jpeg",
                        b"RIFF\x10\x00\x00\x00WEBPVP8 " as &[u8],
                    ),
                    // Anti-hotlink placeholder: 200 but HTML.
                    "/blocked.png" => ("200 OK", "text/html", b"<html>denied</html>"),
                    _ => ("404 Not Found", "text/plain", b"nope"),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.write_all(body);
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_rewrites_and_keeps_failures_remote() {
    let base = serve();
    let dir = std::env::temp_dir().join(format!("blitz-reader-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let hero = format!("{base}/hero.png");
    let photo = format!("{base}/photo");
    let webp = format!("{base}/actually-webp.jpg");
    let blocked = format!("{base}/blocked.png");
    let missing = format!("{base}/missing.png");
    let mut article = Article {
        title: Some("测试".to_string()),
        source_url: Some("https://example.com/post".to_string()),
        cover_image: Some(hero.clone()),
        images: vec![
            hero.clone(),
            photo.clone(),
            webp.clone(),
            blocked.clone(),
            missing.clone(),
            "data:image/gif;base64,R0lGODlhAQABAAAAACw=".to_string(),
        ],
        markdown: format!(
            "---\ncover: \"{hero}\"\n---\n\n# 测试\n\n![头图]({hero})\n\n![照片]({photo})\n\n\
             ![图]({webp})\n\n![被拦]({blocked})\n\n![缺失]({missing})\n"
        ),
        ..Default::default()
    };

    let report = localize_images(
        &mut article,
        &dir,
        "post.assets/",
        &Options::default(),
        &LocalizeOptions::default(),
    )
    .await
    .unwrap();

    assert_eq!(report.downloaded.len(), 3, "failed: {:?}", report.failed);
    assert_eq!(report.failed.len(), 2);
    assert_eq!(report.skipped, 1, "data: URI left alone");
    assert!(report.total_bytes > 0);

    // Files exist, extensions follow the bytes.
    let names: Vec<String> = report
        .downloaded
        .iter()
        .map(|image| {
            assert!(image.path.exists(), "{}", image.path.display());
            image
                .path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert!(
        names[0].starts_with("hero-") && names[0].ends_with(".png"),
        "{names:?}"
    );
    assert!(
        names[1].starts_with("photo-") && names[1].ends_with(".jpg"),
        "{names:?}"
    );
    assert!(names[2].ends_with(".webp"), "{names:?}");

    // Markdown, images list and cover rewritten; failures stay remote.
    assert!(article.markdown.contains("cover: \"post.assets/hero-"));
    assert!(article.markdown.contains("![头图](post.assets/hero-"));
    assert!(article.markdown.contains("![照片](post.assets/photo-"));
    assert!(article.markdown.contains(&format!("![被拦]({blocked})")));
    assert!(article.markdown.contains(&format!("![缺失]({missing})")));
    assert!(
        article
            .cover_image
            .unwrap()
            .starts_with("post.assets/hero-")
    );
    assert!(article.images[0].starts_with("post.assets/hero-"));
    assert_eq!(article.images[3], blocked);

    // Second run reuses existing files instead of downloading again.
    let mut again = Article {
        images: vec![hero.clone()],
        markdown: format!("![头图]({hero})"),
        ..Default::default()
    };
    let report = localize_images(
        &mut again,
        &dir,
        "post.assets/",
        &Options::default(),
        &LocalizeOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(report.downloaded.len(), 1);
    assert!(report.downloaded[0].reused);

    let _ = std::fs::remove_dir_all(&dir);
}
