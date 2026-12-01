//! 本地 PNG/JPEG 的有界后台读取与解码。
//!
//! 取消覆盖读取、解码前和发布前。解码器不提供中途取消回调；关闭或滚出时主线程不等待，
//! 晚到结果由任务代际丢弃。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

pub const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_DIMENSION: u32 = 8192;
pub const MAX_PIXELS: u64 = 16 * 1024 * 1024;
pub const MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl DecodedImage {
    pub fn memory_bytes(&self) -> usize {
        self.rgba.len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageState {
    Loading,
    Ready(Arc<DecodedImage>),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageSlot {
    pub path: PathBuf,
    pub state: ImageState,
}

pub struct ImageMessage {
    pub path: PathBuf,
    pub generation: u64,
    pub result: Result<DecodedImage, String>,
}

pub struct ImageTask {
    pub generation: u64,
    cancel: Arc<AtomicBool>,
}

impl ImageTask {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for ImageTask {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub fn spawn(
    path: PathBuf,
    generation: u64,
    sender: mpsc::Sender<ImageMessage>,
    notify: impl FnOnce() + Send + 'static,
) -> Result<ImageTask, String> {
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let handle = std::thread::Builder::new()
        .name("pdc-image".into())
        .spawn(move || {
            let result = load(&path, &worker_cancel);
            if !worker_cancel.load(Ordering::Relaxed) {
                let _ = sender.send(ImageMessage {
                    path,
                    generation,
                    result,
                });
                notify();
            }
        })
        .map_err(|error| format!("无法启动图片读取线程：{error}"))?;
    drop(handle);
    Ok(ImageTask { generation, cancel })
}

pub fn load(path: &Path, cancel: &AtomicBool) -> Result<DecodedImage, String> {
    let bytes = read_bounded(path, MAX_FILE_BYTES, cancel)?;
    decode(&bytes, cancel)
}

fn read_bounded(
    path: &Path,
    limit: u64,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let mut file = std::fs::File::open(path)
        .map_err(|error| format!("打不开图片 {}：{error}", path.display()))?;
    let length = file
        .metadata()
        .map_err(|error| format!("读不到图片大小 {}：{error}", path.display()))?
        .len();
    if length > limit {
        return Err(format!(
            "图片超过 {} MiB 上限：{}",
            limit / 1024 / 1024,
            path.display()
        ));
    }
    let mut bytes = Vec::with_capacity(length as usize);
    let mut chunk = [0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("图片读取已取消".into());
        }
        let n = file
            .read(&mut chunk)
            .map_err(|error| format!("读取图片失败 {}：{error}", path.display()))?;
        if n == 0 {
            break;
        }
        if bytes.len().saturating_add(n) as u64 > limit {
            return Err(format!("图片超过读取上限：{}", path.display()));
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    Ok(bytes)
}

fn decode(bytes: &[u8], cancel: &AtomicBool) -> Result<DecodedImage, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("图片解码已取消".into());
    }
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| format!("无法识别图片格式：{error}"))?;
    let format = reader.format().ok_or_else(|| "只支持 PNG / JPEG 图片".to_string())?;
    if !matches!(format, image::ImageFormat::Png | image::ImageFormat::Jpeg) {
        return Err("只支持 PNG / JPEG 图片".into());
    }
    let (width, height) = reader
        .into_dimensions()
        .map_err(|error| format!("读取图片尺寸失败：{error}"))?;
    check_dimensions(width, height)?;
    if cancel.load(Ordering::Relaxed) {
        return Err("图片解码已取消".into());
    }
    let decoded = image::ImageReader::with_format(std::io::Cursor::new(bytes), format)
        .decode()
        .map_err(|error| format!("图片解码失败：{error}"))?
        .to_rgba8();
    if cancel.load(Ordering::Relaxed) {
        return Err("图片解码已取消".into());
    }
    let rgba = decoded.into_raw();
    let expected = width as usize * height as usize * 4;
    if rgba.len() != expected {
        return Err("图片解码后的像素尺寸不一致".into());
    }
    Ok(DecodedImage {
        width,
        height,
        rgba,
    })
}

fn check_dimensions(width: u32, height: u32) -> Result<(), String> {
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if width == 0 || height == 0 {
        return Err("图片尺寸不能为 0".into());
    }
    if width > MAX_DIMENSION || height > MAX_DIMENSION || pixels > MAX_PIXELS {
        return Err(format!(
            "图片尺寸超限：{width}×{height}（最大边 {MAX_DIMENSION}，最大像素 {MAX_PIXELS}）"
        ));
    }
    Ok(())
}

pub fn fit_size(width: u32, height: u32, max_width: i32, max_height: i32) -> (i32, i32) {
    if width == 0 || height == 0 || max_width <= 0 || max_height <= 0 {
        return (0, 0);
    }
    let scale = (max_width as f64 / width as f64)
        .min(max_height as f64 / height as f64)
        .min(1.0);
    (
        (width as f64 * scale).round().max(1.0) as i32,
        (height as f64 * scale).round().max(1.0) as i32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(format: image::ImageFormat) -> Vec<u8> {
        let mut image = image::RgbaImage::new(2, 1);
        image.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
        image.put_pixel(1, 0, image::Rgba([0, 255, 0, 128]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        let image = image::DynamicImage::ImageRgba8(image);
        let image = if format == image::ImageFormat::Jpeg {
            image::DynamicImage::ImageRgb8(image.to_rgb8())
        } else {
            image
        };
        image.write_to(&mut bytes, format).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn decodes_real_png_and_jpeg() {
        for format in [image::ImageFormat::Png, image::ImageFormat::Jpeg] {
            let decoded = decode(&encoded(format), &AtomicBool::new(false)).unwrap();
            assert_eq!((decoded.width, decoded.height), (2, 1));
            assert_eq!(decoded.rgba.len(), 8);
        }
    }

    #[test]
    fn rejects_corrupt_unsupported_and_oversized_images() {
        assert!(decode(b"not an image", &AtomicBool::new(false)).is_err());
        assert!(check_dimensions(9000, 10).is_err());
        assert!(check_dimensions(4096, 4097).is_err());
        assert!(check_dimensions(0, 1).is_err());
        let path = projectdocs_testutil::TempPath::with_name(
            "shell/image",
            "too-large",
            &vec![0; 1024],
        );
        let error = read_bounded(path.path(), 16, &AtomicBool::new(false)).unwrap_err();
        assert!(error.contains("上限"), "{error}");
    }

    #[test]
    fn cancellation_stops_reading_and_discards_results() {
        let cancel = AtomicBool::new(true);
        assert!(decode(&encoded(image::ImageFormat::Png), &cancel).is_err());
        let path = projectdocs_testutil::TempPath::with_name("shell/image", "cancel", b"x");
        assert!(read_bounded(path.path(), 1024, &cancel).is_err());
    }

    #[test]
    fn fitting_never_upscales_or_exceeds_the_panel() {
        assert_eq!(fit_size(100, 50, 50, 50), (50, 25));
        assert_eq!(fit_size(20, 10, 50, 50), (20, 10));
        assert_eq!(fit_size(100, 0, 50, 50), (0, 0));
    }
}
