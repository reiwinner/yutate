//! URL картинок, которые декодирует WIC в Windows 8.1 (только JPEG).
//!
//! Задача 0.6: миниатюры из InnerTube с `?sqp=` — это WebP под расширением `.jpg`,
//! поэтому URL миниатюр строим сами; аватарки переводим на суффикс `-rj` (JPEG).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThumbSize {
    /// 320×180, `mqdefault.jpg` — плитки.
    Medium,
    /// 480×360 (с полосами), `hqdefault.jpg` — крупная плитка / заставка плеера.
    High,
}

pub fn video_thumb(video_id: &str, size: ThumbSize) -> String {
    let name = match size {
        ThumbSize::Medium => "mqdefault.jpg",
        ThumbSize::High => "hqdefault.jpg",
    };
    format!("https://i.ytimg.com/vi/{video_id}/{name}")
}

/// Приводит URL аватарки Google (`yt3.ggpht.com`, `yt3.googleusercontent.com`) к JPEG нужного размера.
pub fn avatar_jpeg(url: &str, size_px: u32) -> String {
    let url = crate::json_util::normalize_url(url);
    // Параметры идут после последнего '=' в пути: `...=s88-c-k-c0x00ffffff-no-rj`.
    if let Some(eq) = url.rfind('=') {
        let (base, params) = url.split_at(eq + 1);
        if params.starts_with('s') || params.starts_with('w') {
            return format!("{base}s{size_px}-c-k-c0x00ffffff-no-rj");
        }
    }
    format!("{url}=s{size_px}-c-k-c0x00ffffff-no-rj")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumb_is_jpeg_without_sqp() {
        let u = video_thumb("dQw4w9WgXcQ", ThumbSize::Medium);
        assert_eq!(u, "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg");
    }

    #[test]
    fn avatar_forced_to_jpeg() {
        let u = avatar_jpeg("//yt3.ggpht.com/abc=s68-c-k-c0x00ffffff-no-rw", 88);
        assert_eq!(u, "https://yt3.ggpht.com/abc=s88-c-k-c0x00ffffff-no-rj");
        let u2 = avatar_jpeg("https://yt3.googleusercontent.com/xyz", 88);
        assert!(u2.ends_with("=s88-c-k-c0x00ffffff-no-rj"));
    }
}
