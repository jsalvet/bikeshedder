//! Images referenced from comments, downloaded once through the forge CLI (authenticated) and cached.

use crate::forge::Forge;
use gpui::{Image, ImageFormat, ImageSource, SharedUri};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

enum Entry {
    Loading,
    Failed,
    Ready(Arc<Image>),
}

static CACHE: LazyLock<Mutex<HashMap<String, Entry>>> = LazyLock::new(Default::default);

/// 1×1 transparent PNG shown while an image loads or when it can't be fetched.
const PLACEHOLDER: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

static PLACEHOLDER_IMAGE: LazyLock<Arc<Image>> =
    LazyLock::new(|| Arc::new(Image::from_bytes(ImageFormat::Png, PLACEHOLDER.to_vec())));

fn sniff(bytes: &[u8]) -> Option<ImageFormat> {
    Some(match bytes {
        [0x89, b'P', b'N', b'G', ..] => ImageFormat::Png,
        [0xFF, 0xD8, ..] => ImageFormat::Jpeg,
        [b'G', b'I', b'F', ..] => ImageFormat::Gif,
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => ImageFormat::Webp,
        [b'B', b'M', ..] => ImageFormat::Bmp,
        _ if bytes.starts_with(b"<svg") || bytes.starts_with(b"<?xml") => ImageFormat::Svg,
        _ => return None,
    })
}

/// A resolver for markdown views. `on_loaded` is called (from a worker thread) when an image arrives.
pub fn resolver(
    forge: Arc<dyn Forge>,
    on_loaded: Arc<dyn Fn() + Send + Sync>,
) -> impl Fn(&SharedUri) -> ImageSource + Send + Sync + 'static {
    move |uri: &SharedUri| {
        ImageSource::Image(
            get(&forge, &uri.to_string(), &on_loaded).unwrap_or_else(|| PLACEHOLDER_IMAGE.clone()),
        )
    }
}

/// The image at `url`, starting its download on the first ask. `None` while it loads or when it
/// can't be fetched; `on_loaded` is called (from a worker thread) when the download ends.
pub fn get(
    forge: &Arc<dyn Forge>,
    url: &str,
    on_loaded: &Arc<dyn Fn() + Send + Sync>,
) -> Option<Arc<Image>> {
    if url.is_empty() {
        return None;
    }
    let mut cache = CACHE.lock().unwrap();
    match cache.get(url) {
        Some(Entry::Ready(img)) => return Some(img.clone()),
        Some(_) => return None,
        None => {}
    }
    cache.insert(url.to_string(), Entry::Loading);
    drop(cache);
    let (forge, on_loaded, url) = (forge.clone(), on_loaded.clone(), url.to_string());
    std::thread::spawn(move || {
        let entry = match forge.fetch_image(&url) {
            Ok(bytes) => match sniff(&bytes) {
                Some(fmt) => Entry::Ready(Arc::new(Image::from_bytes(fmt, bytes))),
                None => Entry::Failed,
            },
            Err(e) => {
                log::warn!("image {url}: {e:#}");
                Entry::Failed
            }
        };
        CACHE.lock().unwrap().insert(url, entry);
        on_loaded();
    });
    None
}
