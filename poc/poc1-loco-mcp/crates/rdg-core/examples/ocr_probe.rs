// OCR 真图探针：模型下载（首次）+ reader_rs 资产识别
#[tokio::main]
async fn main() {
    println!("[probe] init models (first use downloads ~6.2MB)...");
    match rdg_core::ocr::init_models() {
        Ok(()) => println!("[probe] models ready"),
        Err(e) => {
            eprintln!("[probe] init FAILED: {e}");
            return;
        }
    }
    let bytes = match std::fs::read("D:/repos/reader_rs/tests/assets/ocr-text.png") {
        Ok(b) => b,
        Err(e) => {
            eprintln!("[probe] asset missing: {e}");
            return;
        }
    };
    match rdg_core::ocr::ocr_image_bytes(&bytes) {
        Some(lines) => println!("[probe] OCR lines: {lines:?}"),
        None => println!("[probe] OCR returned None (engine unavailable)"),
    }
}
