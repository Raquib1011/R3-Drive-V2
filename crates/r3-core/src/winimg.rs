//! Pictures and PDF pages drawn by Windows itself (no codecs of our own):
//! small previews of shared files, photo formats the interface can't show
//! (HEIC, TIFF), and PDF pages. Everything stays in memory.
//!
//! These calls wait for Windows, so run them off the async threads.

use windows::{
    core::{Interface, Result, HSTRING},
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapEncoder, BitmapInterpolationMode, BitmapPixelFormat, BitmapTransform,
        ColorManagementMode, ExifOrientationMode,
    },
    Storage::Streams::{DataReader, DataWriter, IRandomAccessStream, InMemoryRandomAccessStream},
    Win32::{
        Graphics::Gdi::{
            GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        },
        System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER},
        UI::Shell::{
            IShellItem, IThumbnailCache, LocalThumbnailCache, SHCreateItemFromParsingName, WTS_EXTRACTDONOTCACHE,
        },
    },
};

/// Longest side of a converted photo: sharp on any screen, and a small file
/// can't unpack into something that fills the memory.
const MAX_SIDE: u32 = 4096;

fn stream_of(bytes: &[u8]) -> Result<InMemoryRandomAccessStream> {
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(bytes)?;
    writer.StoreAsync()?.join()?;
    writer.DetachStream()?;
    stream.Seek(0)?;
    Ok(stream)
}

fn bytes_of(stream: &InMemoryRandomAccessStream) -> Result<Vec<u8>> {
    let len = stream.Size()? as u32;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    reader.LoadAsync(len)?.join()?;
    let mut out = vec![0u8; len as usize];
    reader.ReadBytes(&mut out)?;
    Ok(out)
}

/// Pixels (blue, green, red, unused; top row first) as a JPEG.
fn encode_jpeg(pixels: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let out = InMemoryRandomAccessStream::new()?;
    let encoder = BitmapEncoder::CreateAsync(BitmapEncoder::JpegEncoderId()?, &out)?.join()?;
    encoder.SetPixelData(BitmapPixelFormat::Bgra8, BitmapAlphaMode::Ignore, width, height, 96.0, 96.0, pixels)?;
    encoder.FlushAsync()?.join()?;
    bytes_of(&out)
}

/// A photo in any format this PC can open, as a JPEG the right way up.
/// HEIC works only where Windows has its HEVC add-on.
pub fn photo_to_jpeg(bytes: &[u8]) -> Result<Vec<u8>> {
    let stream: IRandomAccessStream = stream_of(bytes)?.cast()?;
    let decoder = BitmapDecoder::CreateAsync(&stream)?.join()?;
    // The transform works on the picture as stored, before it is turned.
    let (w, h) = (decoder.PixelWidth()?.max(1), decoder.PixelHeight()?.max(1));
    let shrink = (MAX_SIDE as f64 / w.max(h) as f64).min(1.0);
    let transform = BitmapTransform::new()?;
    transform.SetScaledWidth(((w as f64 * shrink) as u32).max(1))?;
    transform.SetScaledHeight(((h as f64 * shrink) as u32).max(1))?;
    transform.SetInterpolationMode(BitmapInterpolationMode::Fant)?;
    let bitmap = decoder
        .GetSoftwareBitmapTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Ignore,
            &transform,
            ExifOrientationMode::RespectExifOrientation,
            ColorManagementMode::ColorManageToSRgb,
        )?
        .join()?;
    let out = InMemoryRandomAccessStream::new()?;
    let encoder = BitmapEncoder::CreateAsync(BitmapEncoder::JpegEncoderId()?, &out)?.join()?;
    encoder.SetSoftwareBitmap(&bitmap)?;
    encoder.FlushAsync()?.join()?;
    bytes_of(&out)
}

/// An open PDF. Its pages are drawn one at a time, as they are looked at.
pub struct Pdf {
    doc: PdfDocument,
    /// Each page's width and height.
    pub pages: Vec<(f32, f32)>,
}

/// More pages than any real document; a broken file can't claim millions.
const MAX_PAGES: u32 = 5000;

impl Pdf {
    pub fn open(bytes: &[u8]) -> Result<Self> {
        let doc = PdfDocument::LoadFromStreamAsync(&stream_of(bytes)?)?.join()?;
        let pages = (0..doc.PageCount()?.min(MAX_PAGES))
            .map(|i| doc.GetPage(i).and_then(|p| p.Size()).map(|s| (s.Width.max(1.0), s.Height.max(1.0))))
            .collect::<Result<_>>()?;
        Ok(Self { doc, pages })
    }

    /// Page `index` (from 0) as a picture `width` pixels wide.
    pub fn page(&self, index: u32, width: u32) -> Result<Vec<u8>> {
        let page = self.doc.GetPage(index)?;
        let size = page.Size()?;
        let shape = (size.Height.max(1.0) / size.Width.max(1.0)) as f64;
        // A very long page is drawn less sharp instead of using huge memory.
        let width = (width.clamp(64, MAX_SIDE) as f64).min(MAX_SIDE as f64 * 2.0 / shape.max(0.01)).max(1.0);
        let options = PdfPageRenderOptions::new()?;
        options.SetDestinationWidth(width as u32)?;
        options.SetDestinationHeight(((width * shape) as u32).max(1))?;
        options.SetIsIgnoringHighContrast(true)?;
        options.SetBitmapEncoderId(BitmapEncoder::PngEncoderId()?)?;
        let out = InMemoryRandomAccessStream::new()?;
        page.RenderWithOptionsToStreamAsync(&out, &options)?.join()?;
        bytes_of(&out)
    }
}

/// The small picture Explorer would show for a file, as a JPEG at most
/// `size` pixels wide and high. An error when Windows has none. The calling
/// thread must have initialised COM.
pub fn thumbnail(path: &std::path::Path, size: u32) -> Result<Vec<u8>> {
    // The shell doesn't take the \\?\ form that canonical paths have.
    let text = path.to_string_lossy();
    let plain = match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_string(),
    };
    // SAFETY: plain COM and GDI calls. Every pointer is to a local that
    // outlives the call, and the pixel buffer is as large as GetDIBits is told.
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(plain), None)?;
        let cache: IThumbnailCache = CoCreateInstance(&LocalThumbnailCache, None, CLSCTX_INPROC_SERVER)?;
        let mut shared = None;
        // "Do not cache": nothing about the file is left in Windows' own
        // thumbnail store.
        cache.GetThumbnail(&item, size, WTS_EXTRACTDONOTCACHE, Some(&mut shared), None, None)?;
        let shared = shared.ok_or_else(windows::core::Error::empty)?;
        let handle = shared.GetSharedBitmap()?; // belongs to `shared`

        let mut info = BITMAP::default();
        GetObjectW(handle.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut info as *mut _ as *mut _));
        let (w, h) = (info.bmWidth, info.bmHeight.abs());
        if !(1..=2048).contains(&w) || !(1..=2048).contains(&h) {
            return Err(windows::core::Error::empty());
        }
        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top row first
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; w as usize * h as usize * 4];
        let dc = GetDC(None);
        let rows = GetDIBits(dc, handle, 0, h as u32, Some(pixels.as_mut_ptr() as *mut _), &mut header, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        if rows != h {
            return Err(windows::core::Error::empty());
        }
        encode_jpeg(&pixels, w as u32, h as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: u32, h: u32) -> Vec<u8> {
        encode_jpeg(&[40, 90, 200, 255].repeat((w * h) as usize), w, h).unwrap()
    }

    #[test]
    fn photos_become_jpegs_of_a_sane_size() {
        let jpeg = photo_to_jpeg(&picture(60, 40)).unwrap();
        assert_eq!(jpeg[..3], [0xFF, 0xD8, 0xFF]);
        assert!(photo_to_jpeg(b"not a picture").is_err());
        assert!(photo_to_jpeg(b"").is_err());
        let big = photo_to_jpeg(&picture(5000, 100)).unwrap();
        let d = BitmapDecoder::CreateAsync(&stream_of(&big).unwrap()).unwrap().join().unwrap();
        assert_eq!(d.PixelWidth().unwrap(), MAX_SIDE);
    }

    #[test]
    fn pdf_pages_are_drawn_and_broken_files_refused() {
        // The smallest PDF with two empty pages, one upright and one wide.
        let mut pdf = String::from("%PDF-1.4\n");
        let mut table = String::from("xref\n0 5\n0000000000 65535 f \n");
        for (i, body) in [
            "/Type/Catalog/Pages 2 0 R",
            "/Type/Pages/Kids[3 0 R 4 0 R]/Count 2",
            "/Type/Page/Parent 2 0 R/MediaBox[0 0 300 600]",
            "/Type/Page/Parent 2 0 R/MediaBox[0 0 600 300]",
        ]
        .iter()
        .enumerate()
        {
            table += &format!("{:010} 00000 n \n", pdf.len());
            pdf += &format!("{} 0 obj\n<<{body}>>\nendobj\n", i + 1);
        }
        let start = pdf.len();
        pdf += &format!("{table}trailer\n<</Size 5/Root 1 0 R>>\nstartxref\n{start}\n%%EOF\n");
        let doc = Pdf::open(pdf.as_bytes()).unwrap();
        assert_eq!(doc.pages.len(), 2);
        assert!((doc.pages[0].1 / doc.pages[0].0 - 2.0).abs() < 0.01);
        let png = doc.page(1, 400).unwrap();
        let d = BitmapDecoder::CreateAsync(&stream_of(&png).unwrap()).unwrap().join().unwrap();
        assert_eq!((d.PixelWidth().unwrap(), d.PixelHeight().unwrap()), (400, 200));
        assert!(doc.page(2, 400).is_err());
        assert!(Pdf::open(b"not a pdf").is_err());
    }
}
