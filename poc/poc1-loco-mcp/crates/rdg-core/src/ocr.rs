//! OCR 兜底（PoC-8）：ppocr-rs 原生 CPU 内核跑 PP-OCRv6 tiny。
//! 供 extract 管线对无文本层 PDF/图片文件兜底（模型缓存自管：
//! RDG_OCR_CACHE_DIR 或平台缓存目录 rdg-mcp/ocr-models，
//! 首用自动下载约 6.2MB，三级源回退在 ppocr-rs 内建）。
//!
//! 判例：hayro（页渲染）与 lancedb 0.21 的 bytemuck_derive 版本硬冲突
//! ——本模块只处理图片字节；扫描 PDF 的整页渲染待 hayro 兼容版。

use std::path::PathBuf;
use std::sync::OnceLock;

use ppocr_rs::{ModelAccess, ModelKind, ModelSize, ModelStore, OcrEngine, OcrOptions};

/// OCR 引擎进程级单例（模型加载 30s 级，懒加载一次复用）。
static ENGINE: OnceLock<Option<OcrEngine>> = OnceLock::new();

fn cache_dir() -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("RDG_OCR_CACHE_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
    };
    base.map(|b| b.join("rdg-mcp").join("ocr-models"))
        .ok_or_else(|| "无法定位缓存目录（可设 RDG_OCR_CACHE_DIR）".to_string())
}

fn build_engine() -> Option<OcrEngine> {
    let dir = cache_dir().ok()?;
    let store = ModelStore::new(&dir);
    let options = OcrOptions {
        threads: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        detector_size: ModelSize::Tiny,
        recognizer_size: ModelSize::Tiny,
        ..OcrOptions::default()
    };
    // 在线：先零网络探测（标记有效走快路径），未就位由 store 下载
    // （ppocr-rs 内建源链）；任何失败返回 None（OCR 面静默禁用，
    // 调用方如实 skip 不硬失败）
    match store.resolve_pair(ModelSize::Tiny, ModelSize::Tiny, ModelAccess::Offline) {
        Ok(paths) => OcrEngine::load(&paths.detector.weights, &paths.recognizer.weights, &paths.recognizer.inference, options).ok(),
        Err(_) => OcrEngine::load_from_store(&store, options).ok(),
    }
}

fn engine() -> Option<&'static OcrEngine> {
    ENGINE.get_or_init(build_engine).as_ref()
}

/// 对图片字节做 OCR（png/jpg 等，image crate 解码：首帧、EXIF 方向、
/// alpha 白底合成——reader_rs 同款预处理契约）。
/// 返回行级文本（空行滤除）；引擎不可用返回 None（如实 skip）。
pub fn ocr_image_bytes(bytes: &[u8]) -> Option<Vec<String>> {
    use image::ImageDecoder;
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder).ok()?;
    img.apply_orientation(orientation);
    let rgb = blend_alpha_on_white(&img).ok()?;
    let eng = engine()?;
    let result = eng.recognize(&rgb).ok()?;
    Some(
        result
            .lines
            .into_iter()
            .map(|l| l.text)
            .filter(|t| !t.trim().is_empty())
            .collect(),
    )
}

/// alpha 合成白底（透明像素直接丢 alpha 染黑坑；无 alpha 格式恒等）。
fn blend_alpha_on_white(img: &image::DynamicImage) -> Result<ppocr_rs::RgbImage, String> {
    use image::GenericImageView;
    let (w, h) = img.dimensions();
    let rgba = img.to_rgba8();
    let mut raw = Vec::with_capacity(w as usize * h as usize * 3);
    for pixel in rgba.pixels() {
        let a = pixel.0[3] as u32;
        for &c in &pixel.0[..3] {
            raw.push(((c as u32 * a + 255 * (255 - a)) / 255) as u8);
        }
    }
    ppocr_rs::RgbImage::new(w, h, raw).map_err(|e| format!("位图尺寸非法: {e}"))
}

/// 模型是否就位（诊断面；不触发下载）。
pub fn models_ready() -> bool {
    let Ok(dir) = cache_dir() else {
        return false;
    };
    let store = ModelStore::new(&dir);
    [ModelKind::Detector, ModelKind::Recognizer]
        .iter()
        .all(|&kind| {
            store
                .resolve(kind, ModelSize::Tiny, ModelAccess::Verify)
                .is_ok()
        })
}

/// 预下载模型（显式初始化；幂等）。
pub fn init_models() -> Result<(), String> {
    let dir = cache_dir()?;
    let store = ModelStore::new(&dir);
    for kind in [ModelKind::Detector, ModelKind::Recognizer] {
        store
            .resolve(kind, ModelSize::Tiny, ModelAccess::Online)
            .map_err(|e| format!("模型 {kind:?}: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 门控：模型在缓存才跑（CI 无模型跳过）。
    #[test]
    fn ocr_image_smoke() {
        if !models_ready() {
            return;
        }
        // 最小纯白 PNG：不 panic 即过
        let img = image::GrayImage::from_pixel(8, 8, image::Luma([255u8]));
        let mut buf = Vec::new();
        image::DynamicImage::ImageLuma8(img)
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        let _ = ocr_image_bytes(&buf);
    }

    /// 真图端到端（reader_rs 资产 READER SMOKE 12345；盘缺失跳过）。
    #[test]
    fn ocr_real_image_reads_text() {
        let sample = "D:/repos/reader_rs/tests/assets/ocr-text.png";
        let Ok(bytes) = std::fs::read(sample) else {
            return;
        };
        if !models_ready() {
            return;
        }
        let lines = ocr_image_bytes(&bytes).expect("OCR 应出文本");
        let joined = lines.join(" ");
        assert!(
            joined.contains("READER") || joined.contains("SMOKE"),
            "真图应识出词: {joined}"
        );
    }
}
