//! Favicon fetching, decoding and caching for 网址精灵.
//!
//! Cards get their icon from the site's own `/favicon.ico` on the card's origin. Lookups are
//! asynchronous on a small worker pool so the panel never blocks on the network; results are
//! cached both in memory (by the panel) and on disk under the config directory's `icons/`
//! folder. Failed lookups leave a short-lived marker so offline or iconless sites are not
//! retried on every launch. Missing icons simply fall back to the letter tile in the UI.

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cpui::Bitmap;

use super::model::origin_of;
use super::store::icons_dir;

const CACHE_MAGIC: &[u8; 4] = b"LMI1";
const CACHE_EXT: &str = "lmi";
const MISS_EXT: &str = "miss";
const MAX_ICON_BYTES: usize = 256 * 1024;
const MAX_SOURCE_EDGE: u32 = 1024;
const MAX_ICON_EDGE: u32 = 64;
const MISS_TTL_SECS: i64 = 7 * 24 * 60 * 60;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const IO_TIMEOUT: Duration = Duration::from_secs(4);
const WORKERS: usize = 3;
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Luma/0.1";

/// Cache key for a card URL: its origin, because favicons are served per host.
pub fn favicon_key(url: &str) -> String {
    origin_of(url).unwrap_or_else(|| url.trim_end_matches('/').to_owned())
}

fn fnv1a(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn cache_file(key: &str) -> PathBuf {
    icons_dir().join(format!("{:016x}.{CACHE_EXT}", fnv1a(key)))
}

fn miss_file(key: &str) -> PathBuf {
    icons_dir().join(format!("{:016x}.{MISS_EXT}", fnv1a(key)))
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

fn encode_cache(bitmap: &Bitmap) -> Vec<u8> {
    let (width, height) = bitmap.size();
    let mut bytes = Vec::with_capacity(12 + bitmap.rgba().len());
    bytes.extend_from_slice(CACHE_MAGIC);
    bytes.extend_from_slice(&width.to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.extend_from_slice(bitmap.rgba());
    bytes
}

fn decode_cache(bytes: &[u8]) -> Option<Bitmap> {
    if bytes.len() < 12 || &bytes[..4] != CACHE_MAGIC {
        return None;
    }
    let width = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let height = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    Bitmap::from_rgba(width, height, bytes[12..].to_vec())
}

/// Loads a previously fetched favicon from disk, if present and valid.
pub fn read_cached(key: &str) -> Option<Bitmap> {
    let bytes = fs::read(cache_file(key)).ok()?;
    decode_cache(&bytes)
}

fn write_cache(key: &str, bitmap: &Bitmap) -> Result<(), String> {
    let dir = icons_dir();
    fs::create_dir_all(&dir).map_err(|error| format!("无法创建图标缓存目录：{error}"))?;
    let path = cache_file(key);
    let tmp = path.with_extension("lmi.tmp");
    fs::write(&tmp, encode_cache(bitmap)).map_err(|error| format!("无法写入图标缓存：{error}"))?;
    fs::rename(&tmp, &path).map_err(|error| {
        let _ = fs::remove_file(&tmp);
        format!("无法保存图标缓存：{error}")
    })
}

/// True while a recent failed lookup should suppress another network attempt.
pub fn recently_failed(key: &str) -> bool {
    let Ok(text) = fs::read_to_string(miss_file(key)) else {
        return false;
    };
    let Ok(at) = text.trim().parse::<i64>() else {
        return false;
    };
    now_unix().saturating_sub(at) < MISS_TTL_SECS
}

fn mark_failed(key: &str) {
    if fs::create_dir_all(icons_dir()).is_ok() {
        let _ = fs::write(miss_file(key), now_unix().to_string());
    }
}

/// Removes every cached favicon and failure marker; used by 「重新抓取全部图标」.
pub fn clear_cache() {
    let Ok(entries) = fs::read_dir(icons_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let extension = path.extension().and_then(|value| value.to_str());
        if matches!(extension, Some(CACHE_EXT | MISS_EXT | "tmp")) {
            let _ = fs::remove_file(path);
        }
    }
}

/// Downloads and decodes `/favicon.ico` from the origin `key`. Returns `None` on any failure.
fn fetch_remote(key: &str) -> Option<Bitmap> {
    if !(key.starts_with("https://") || key.starts_with("http://")) {
        return None;
    }
    let url = format!("{key}/favicon.ico");
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(CONNECT_TIMEOUT)
        .timeout_read(IO_TIMEOUT)
        .timeout_write(IO_TIMEOUT)
        .redirects(4)
        .user_agent(USER_AGENT)
        .build();
    let response = agent.get(&url).call().ok()?;
    if !(200..300).contains(&response.status()) {
        return None;
    }
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take((MAX_ICON_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty() || bytes.len() > MAX_ICON_BYTES {
        return None;
    }
    decode_icon(&bytes)
}

fn decode_icon(bytes: &[u8]) -> Option<Bitmap> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_EDGE);
    limits.max_image_height = Some(MAX_SOURCE_EDGE);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let edge = width.max(height);
    if edge > MAX_ICON_EDGE {
        let scale = MAX_ICON_EDGE as f32 / edge as f32;
        let new_width = ((width as f32 * scale).round() as u32).max(1);
        let new_height = ((height as f32 * scale).round() as u32).max(1);
        let resized = image::imageops::thumbnail(&rgba, new_width, new_height);
        Bitmap::from_rgba(new_width, new_height, resized.into_raw())
    } else {
        Bitmap::from_rgba(width, height, rgba.into_raw())
    }
}

fn fetch_and_store(key: &str) -> Option<Bitmap> {
    // A sibling worker may have filled the cache while this request was queued.
    if let Some(cached) = read_cached(key) {
        return Some(cached);
    }
    // A recent failure is still remembered: skip the network until the marker expires.
    if recently_failed(key) {
        return None;
    }
    match fetch_remote(key) {
        Some(bitmap) => {
            let _ = write_cache(key, &bitmap);
            let _ = fs::remove_file(miss_file(key));
            Some(bitmap)
        }
        None => {
            mark_failed(key);
            None
        }
    }
}

type Notify = Arc<dyn Fn() + Send + Sync>;

/// Asynchronous favicon loader backed by a small worker pool.
///
/// Requests are keyed by [`favicon_key`]. Each worker wakes the UI through the `notify` callback
/// once a result is ready; the UI drains results with [`IconService::poll`].
pub struct IconService {
    requests: Vec<Sender<String>>,
    results: Receiver<(String, Option<Bitmap>)>,
    queued: HashSet<String>,
    next_worker: usize,
}

impl IconService {
    pub fn new(notify: Notify) -> Self {
        let (results_tx, results) = mpsc::channel();
        let mut requests = Vec::with_capacity(WORKERS);
        for index in 0..WORKERS {
            let (request_tx, request_rx) = mpsc::channel::<String>();
            let results_tx = results_tx.clone();
            let notify = Arc::clone(&notify);
            let spawned = thread::Builder::new()
                .name(format!("luma-favicon-{index}"))
                .spawn(move || {
                    while let Ok(key) = request_rx.recv() {
                        let bitmap = fetch_and_store(&key);
                        if results_tx.send((key, bitmap)).is_err() {
                            break;
                        }
                        notify();
                    }
                });
            if spawned.is_ok() {
                requests.push(request_tx);
            }
        }
        Self {
            requests,
            results,
            queued: HashSet::new(),
            next_worker: 0,
        }
    }

    /// Queues a lookup for `key` unless it is already in flight.
    pub fn request(&mut self, key: &str) {
        if self.requests.is_empty() || self.queued.contains(key) {
            return;
        }
        let key = key.to_owned();
        if self.requests[self.next_worker % self.requests.len()]
            .send(key.clone())
            .is_ok()
        {
            self.queued.insert(key);
            self.next_worker = self.next_worker.wrapping_add(1);
        }
    }

    pub fn is_pending(&self, key: &str) -> bool {
        self.queued.contains(key)
    }

    /// Drains finished lookups. A `None` bitmap means the fetch failed or was undecodable.
    pub fn poll(&mut self) -> Vec<(String, Option<Bitmap>)> {
        let mut finished = Vec::new();
        while let Ok((key, bitmap)) = self.results.try_recv() {
            self.queued.remove(&key);
            finished.push((key, bitmap));
        }
        finished
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favicon_key_is_origin() {
        assert_eq!(favicon_key("https://github.com/foo/bar?x=1"), "https://github.com");
        assert_eq!(favicon_key("http://localhost:3000/app"), "http://localhost:3000");
    }

    #[test]
    fn cache_round_trips_rgba_payload() {
        let bitmap = Bitmap::from_rgba(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 255]).unwrap();
        let bytes = encode_cache(&bitmap);
        let decoded = decode_cache(&bytes).unwrap();
        assert_eq!(decoded.size(), (2, 1));
        assert_eq!(decoded.rgba(), bitmap.rgba());
        assert!(decode_cache(b"broken").is_none());
        assert!(decode_cache(b"LMI1\x02\0\0\0\x01\0\0\0bad").is_none());
    }
}
