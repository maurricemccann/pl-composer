//! The pictures (S374, his words 12-28: "we need to see instead of it being purely text based").
//!
//! Every element and every card already has a picture on disk; this finds it and decodes it off
//! the UI thread so a library of 1,300 clips never stalls a frame. Nothing is generated here:
//!   a clip        its poster beside it      `public\cinematic\X.mp4` -> `public\cinematic-poster\X.jpg`
//!   a still       itself                    `.png` / `.jpg`
//!   his pen path  the finished drawing      `<job folder>\last.png`, else `art.png`
//!   a curve       the manifest's thumbnail  `thumbs.json` beside the manifest (asset id -> JPEG data URL)
//! An element with none of these (a track, a model) shows its kind instead. That is not an error.

use crate::types::Asset;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

/// The longest side a picture is kept at. Tiles are about 130 wide and cards about 230.
const EDGE: u32 = 360;

pub enum Src {
    File(PathBuf),
    Bytes(Vec<u8>),
    /// The last frame of a clip, pulled once with ffmpeg and kept.
    ClipEnd(PathBuf),
}

pub struct Pictures {
    textures: HashMap<String, egui::TextureHandle>,
    asked: HashSet<String>,
    tx: mpsc::Sender<(String, Src, egui::Context)>,
    rx: mpsc::Receiver<(String, egui::ColorImage)>,
    /// `thumbs.json`: asset id -> `data:image/jpeg;base64,...`
    thumbs: HashMap<String, String>,
}

impl Default for Pictures {
    fn default() -> Self {
        let (tx, work) = mpsc::channel::<(String, Src, egui::Context)>();
        let (done, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for (key, src, ctx) in work {
                let img = match src {
                    Src::File(p) => image::open(p).ok(),
                    Src::Bytes(b) => image::load_from_memory(&b).ok(),
                    Src::ClipEnd(clip) => clip_end(&clip).and_then(|f| image::open(f).ok()),
                };
                // A picture that will not decode is skipped; the tile keeps its kind label.
                let Some(img) = img else { continue };
                let small = img.thumbnail(EDGE, EDGE).to_rgba8();
                let size = [small.width() as usize, small.height() as usize];
                if done.send((key, egui::ColorImage::from_rgba_unmultiplied(size, &small))).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
        Pictures { textures: HashMap::new(), asked: HashSet::new(), tx, rx, thumbs: HashMap::new() }
    }
}

impl Pictures {
    /// Read `thumbs.json` from beside the manifest. Missing is normal.
    pub fn load_thumbs(&mut self, manifest_path: &str) {
        let file = Path::new(manifest_path).with_file_name("thumbs.json");
        self.thumbs = std::fs::read_to_string(file)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| serde_json::from_value(v.get("thumbs")?.clone()).ok())
            .unwrap_or_default();
    }

    fn get(&mut self, ctx: &egui::Context, key: &str, src: impl FnOnce(&Self) -> Option<Src>) -> Option<egui::TextureHandle> {
        while let Ok((k, img)) = self.rx.try_recv() {
            let t = ctx.load_texture(&k, img, egui::TextureOptions::LINEAR);
            self.textures.insert(k, t);
        }
        if let Some(t) = self.textures.get(key) {
            return Some(t.clone());
        }
        if self.asked.insert(key.to_string()) {
            if let Some(s) = src(self) {
                let _ = self.tx.send((key.to_string(), s, ctx.clone()));
            }
        }
        None
    }

    /// An element's picture, or `None` while it loads or when it has none.
    pub fn asset(&mut self, ctx: &egui::Context, a: &Asset) -> Option<egui::TextureHandle> {
        self.get(ctx, &a.id, |me| asset_src(a, &me.thumbs))
    }

    /// A picture file by path (a card's poster, a render's newest frame). `key` names it in the cache.
    pub fn file(&mut self, ctx: &egui::Context, key: &str, path: PathBuf) -> Option<egui::TextureHandle> {
        self.get(ctx, key, |_| path.is_file().then_some(Src::File(path)))
    }

    /// The last frame of a clip. `None` while it loads, and for good when ffmpeg is not on this machine.
    pub fn clip_end(&mut self, ctx: &egui::Context, key: &str, clip: PathBuf) -> Option<egui::TextureHandle> {
        self.get(ctx, key, |_| clip.is_file().then_some(Src::ClipEnd(clip)))
    }

    /// A picture already loaded under `key`, without asking for it.
    pub fn loaded(&self, key: &str) -> Option<egui::TextureHandle> {
        self.textures.get(key).cloned()
    }
}

/// A clip's last frame as a file, made once in `%LOCALAPPDATA%\PL Composer\frames`. A filed clip never changes, so the file is kept.
fn clip_end(clip: &Path) -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("PL Composer").join("frames");
    let out = dir.join(clip.file_stem()?).with_extension("jpg");
    if !out.is_file() {
        std::fs::create_dir_all(&dir).ok()?;
        let mut cmd = std::process::Command::new("ffmpeg");
        cmd.args(["-v", "error", "-y", "-sseof", "-1", "-i"]).arg(clip).args(["-update", "1", "-q:v", "4"]).arg(&out);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // no console window flashes up
        cmd.status().ok()?;
    }
    out.is_file().then_some(out)
}

/// Where a clip's poster lives: `...\cinematic\X.mp4` -> `...\cinematic-poster\X.jpg`.
pub fn poster_of(clip: &Path) -> Option<PathBuf> {
    let dir = clip.parent()?;
    let name = format!("{}-poster", dir.file_name()?.to_string_lossy());
    Some(dir.with_file_name(name).join(clip.file_stem()?).with_extension("jpg"))
}

fn asset_src(a: &Asset, thumbs: &HashMap<String, String>) -> Option<Src> {
    let p = Path::new(&a.path);
    let found = match (a.kind.as_str(), a.ext.to_lowercase().as_str()) {
        ("path", _) => ["last.png", "art.png"].iter().map(|f| p.join(f)).find(|f| f.is_file()),
        (_, ".png" | ".jpg" | ".jpeg") => p.is_file().then(|| p.to_path_buf()),
        ("media", _) => poster_of(p).filter(|f| f.is_file()),
        _ => None,
    };
    found.map(Src::File).or_else(|| thumbs.get(&a.id).and_then(|d| unbase64(d.split_once("base64,")?.1)).map(Src::Bytes))
}

/// Standard base64, padding optional. `None` on any character outside the alphabet.
fn unbase64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes().filter(|c| *c != b'=' && !c.is_ascii_whitespace()) {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// Fit a picture inside a box, keeping its shape, centred.
pub fn fit(tex: &egui::TextureHandle, inside: egui::Rect) -> egui::Rect {
    let s = tex.size_vec2();
    let k = (inside.width() / s.x).min(inside.height() / s.y);
    egui::Rect::from_center_size(inside.center(), s * k)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_finds_its_poster_and_a_thumbnail_decodes() {
        assert_eq!(
            poster_of(Path::new(r"C:\g\public\cinematic\pl-short-01.mp4")),
            Some(PathBuf::from(r"C:\g\public\cinematic-poster\pl-short-01.jpg"))
        );
        assert_eq!(unbase64("aGlzIGhhbmQ=").as_deref(), Some(&b"his hand"[..]));
        assert_eq!(unbase64("aGlzIGhhbmQ").as_deref(), Some(&b"his hand"[..]));
        assert_eq!(unbase64("not base64!"), None);

        // A pen path shows the finished drawing from its own folder.
        let dir = std::env::temp_dir().join(format!("pl-composer-pictures-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("art.png"), b"x").unwrap();
        let a: Asset = serde_json::from_value(serde_json::json!({"id": "p1", "kind": "path", "name": "p", "path": dir.to_string_lossy(), "ext": ".job"})).unwrap();
        assert!(matches!(asset_src(&a, &HashMap::new()), Some(Src::File(f)) if f.ends_with("art.png")));
        let track: Asset = serde_json::from_value(serde_json::json!({"id": "a1", "kind": "audio", "name": "t", "path": "t.wav", "ext": ".wav"})).unwrap();
        assert!(asset_src(&track, &HashMap::new()).is_none());
        let _ = std::fs::remove_file(dir.join("art.png"));
        let _ = std::fs::remove_dir(&dir);
    }
}
