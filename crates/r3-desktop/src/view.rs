//! Showing files without saving them first: text, photos the interface
//! can't draw itself, and PDF pages. Text is decoded here; photos and PDFs
//! are drawn by the system (Windows here, Android in a separate process),
//! never by a decoder in this process of our own.

use hyper::body::Bytes;
use r3_core::client::ClientError;

use crate::proxy::Conn;

/// Text shown at most; longer files are cut, and say so.
pub const MAX_TEXT: usize = 1024 * 1024;
/// Largest photo converted.
const MAX_PHOTO: usize = 80 * 1024 * 1024;
/// Largest PDF shown (it is kept in memory on the PC).
const MAX_PDF: usize = 256 * 1024 * 1024;

/// Text in whatever encoding it has: UTF-8, UTF-16 with its mark, or else
/// the old Western European one (many subtitle files).
pub fn decode_text(bytes: &[u8]) -> String {
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => match std::str::from_utf8(bytes) {
            Ok(s) => s.to_string(),
            // Cut in the middle of a letter at the very end.
            Err(e) if e.error_len().is_none() => String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned(),
            Err(_) => bytes.iter().map(|b| windows_1252(*b)).collect(),
        },
    }
}

fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    String::from_utf16_lossy(&bytes.chunks_exact(2).map(|p| unit([p[0], p[1]])).collect::<Vec<_>>())
}

fn windows_1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}', '\u{90}', '‘', '’',
        '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}', 'ž', 'Ÿ',
    ];
    if (0x80..0xA0).contains(&b) { HIGH[b as usize - 0x80] } else { b as char }
}

/// Photo formats the interface can't show, but the system may.
pub fn needs_converting(path: &str) -> bool {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "heic" | "heif" | "tif" | "tiff")
}

async fn whole(c: &Conn, path: &str, limit: usize, what: &str) -> Result<Vec<u8>, String> {
    let (bytes, more) = c.client.read_start(&c.session, path, limit).await.map_err(|e: ClientError| e.to_string())?;
    if more {
        return Err(format!("This {what} is too big to show here. Save it to open it."));
    }
    Ok(bytes)
}

/// A photo as a JPEG.
pub async fn photo(c: &Conn, path: &str, system: &System) -> Result<Bytes, String> {
    let bytes = whole(c, path, MAX_PHOTO, "photo").await?;
    system.photo(bytes).await
}

pub async fn open_pdf(c: &Conn, path: &str, system: &System) -> Result<Pdf, String> {
    let bytes = whole(c, path, MAX_PDF, "PDF").await?;
    system.pdf(bytes).await
}

const NO_PDF: &str = "This PDF can't be shown here. It may need a password, or be damaged. Save it to open it in another app.";

#[cfg(windows)]
mod system {
    use super::*;
    use r3_core::winimg;
    use std::sync::Arc;

    #[derive(Clone, Default)]
    pub struct System;

    /// An open PDF.
    pub struct Pdf {
        doc: Arc<winimg::Pdf>,
        turn: tokio::sync::Semaphore,
    }

    async fn off_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
        tokio::task::spawn_blocking(f).await.map_err(|e| e.to_string())
    }

    impl System {
        pub async fn photo(&self, bytes: Vec<u8>) -> Result<Bytes, String> {
            off_thread(move || winimg::photo_to_jpeg(&bytes)).await?.map(Bytes::from).map_err(|_| {
                "Windows can't open this photo. For HEIC photos it needs the HEVC Video Extensions from the \
                 Microsoft Store. You can still save it."
                    .to_string()
            })
        }

        pub async fn pdf(&self, bytes: Vec<u8>) -> Result<Pdf, String> {
            let doc = off_thread(move || winimg::Pdf::open(&bytes)).await?.map_err(|_| NO_PDF.to_string())?;
            Ok(Pdf { doc: Arc::new(doc), turn: tokio::sync::Semaphore::new(2) })
        }
    }

    impl Pdf {
        pub fn pages(&self) -> &[(f32, f32)] {
            &self.doc.pages
        }

        /// A page as a picture, and its type.
        pub async fn page(&self, index: u32, width: u32) -> Result<(Bytes, &'static str), String> {
            let _turn = self.turn.acquire().await.map_err(|e| e.to_string())?;
            let doc = self.doc.clone();
            let png = off_thread(move || doc.page(index, width)).await?.map_err(|e| e.to_string())?;
            Ok((png.into(), "image/png"))
        }
    }
}

#[cfg(target_os = "android")]
mod system {
    use super::*;
    use crate::android::Native;
    use std::path::{Path, PathBuf};

    /// Android draws in processes of their own (DrawService.kt); files are
    /// handed over through a folder only this app can read.
    #[derive(Clone)]
    pub struct System {
        native: Native,
        dir: PathBuf,
    }

    /// A file that is gone once it is no longer needed.
    struct Temp(PathBuf);

    impl Temp {
        fn new(dir: &Path) -> Self {
            Self(dir.join(uuid::Uuid::new_v4().to_string()))
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    pub struct Pdf {
        native: Native,
        dir: PathBuf,
        file: Temp,
        pages: Vec<(f32, f32)>,
        turn: tokio::sync::Semaphore,
    }

    #[derive(serde::Deserialize)]
    struct Opened {
        /// Width and height of each page, one after the other.
        sizes: Vec<f32>,
    }

    impl System {
        pub fn new(native: Native, data_dir: &Path) -> Self {
            let dir = data_dir.join("view");
            // Left over if the app was closed in the middle.
            let _ = std::fs::remove_dir_all(&dir);
            let _ = std::fs::create_dir_all(&dir);
            Self { native, dir }
        }

        async fn put(&self, bytes: Vec<u8>) -> Result<Temp, String> {
            let file = Temp::new(&self.dir);
            tokio::fs::write(&file.0, bytes).await.map_err(|e| e.to_string())?;
            Ok(file)
        }

        pub async fn photo(&self, bytes: Vec<u8>) -> Result<Bytes, String> {
            let (file, out) = (self.put(bytes).await?, Temp::new(&self.dir));
            let args = serde_json::json!({ "path": file.0, "out": out.0 });
            self.native
                .call::<serde_json::Value>("photo", args)
                .await
                .map_err(|_| "This phone can't show this photo. You can still save it.".to_string())?;
            tokio::fs::read(&out.0).await.map(Bytes::from).map_err(|e| e.to_string())
        }

        pub async fn pdf(&self, bytes: Vec<u8>) -> Result<Pdf, String> {
            let file = self.put(bytes).await?;
            let args = serde_json::json!({ "path": file.0 });
            let opened: Opened = self.native.call("pdfOpen", args).await.map_err(|_| NO_PDF.to_string())?;
            Ok(Pdf {
                native: self.native.clone(),
                dir: self.dir.clone(),
                file,
                pages: opened.sizes.chunks_exact(2).map(|s| (s[0].max(1.0), s[1].max(1.0))).collect(),
                turn: tokio::sync::Semaphore::new(1),
            })
        }
    }

    impl Pdf {
        pub fn pages(&self) -> &[(f32, f32)] {
            &self.pages
        }

        pub async fn page(&self, index: u32, width: u32) -> Result<(Bytes, &'static str), String> {
            let _turn = self.turn.acquire().await.map_err(|e| e.to_string())?;
            let out = Temp::new(&self.dir);
            let args = serde_json::json!({ "path": self.file.0, "index": index, "width": width, "out": out.0 });
            self.native.call::<serde_json::Value>("pdfPage", args).await?;
            let jpeg = tokio::fs::read(&out.0).await.map_err(|e| e.to_string())?;
            Ok((jpeg.into(), "image/jpeg"))
        }
    }
}

#[cfg(not(any(windows, target_os = "android")))]
mod system {
    use super::*;

    #[derive(Clone, Default)]
    pub struct System;
    pub struct Pdf;

    impl System {
        pub async fn photo(&self, _: Vec<u8>) -> Result<Bytes, String> {
            Err("This photo can't be shown here. You can still save it.".into())
        }
        pub async fn pdf(&self, _: Vec<u8>) -> Result<Pdf, String> {
            Err(NO_PDF.into())
        }
    }
    impl Pdf {
        pub fn pages(&self) -> &[(f32, f32)] {
            &[]
        }
        pub async fn page(&self, _: u32, _: u32) -> Result<(Bytes, &'static str), String> {
            Err(NO_PDF.into())
        }
    }
}

pub use system::{Pdf, System};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_read_in_the_encoding_it_has() {
        assert_eq!(decode_text("naïve 日本".as_bytes()), "naïve 日本");
        assert_eq!(decode_text(b"\xEF\xBB\xBFhi"), "hi");
        assert_eq!(decode_text(b"\xFF\xFEh\0\xE9\0"), "hé");
        assert_eq!(decode_text(b"\xFE\xFF\0h\0\xE9"), "hé");
        // Old subtitles: "Café – 5€" in Windows-1252.
        assert_eq!(decode_text(b"Caf\xE9 \x96 5\x80 ok"), "Café – 5€ ok");
        // Cut in the middle of a letter.
        assert_eq!(decode_text(&"né".as_bytes()[..2]), "n");
        assert_eq!(decode_text(b""), "");
    }

    #[test]
    fn only_formats_the_page_cannot_show_are_converted() {
        assert!(needs_converting("a/IMG_1.HEIC") && needs_converting("scan.tiff"));
        assert!(!needs_converting("a.jpg") && !needs_converting("heic") && !needs_converting("x.heic/a.png"));
    }
}
