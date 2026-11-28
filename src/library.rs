//! Reading font files: names, styles, metadata, glyphs. Folder scanning with a cache.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use ttf_parser::{name_id, Face};

#[path = "font_data.rs"]
mod font_data;
pub use font_data::*;
use font_data::{name_of, scripts_of};

/// Only the languages and writing direction of the faces in a file (for fonts read by an older FontCraft).
fn add_scripts(path: &Path, faces: &mut [FaceMeta]) {
    let Ok(data) = std::fs::read(path) else { return };
    for f in faces {
        if let Ok(face) = Face::parse(&data, f.index) {
            f.scripts = scripts_of(&face);
            f.rtl = crate::shape::rtl_script_of(&face, &f.family);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    System,
    Folder(PathBuf),
}

pub const FONT_EXTS: &[&str] = &["ttf", "otf", "ttc", "otc"];

/// Folders that aren't shown: hidden ones (".git", ".Trash") and the Mac's leftovers in zip files.
fn is_hidden_dir(e: &walkdir::DirEntry) -> bool {
    let n = e.file_name().to_string_lossy();
    e.file_type().is_dir() && (n.starts_with('.') || n == "__MACOSX")
}

pub fn is_font_file(p: &Path) -> bool {
    p.extension()
        .map(|e| FONT_EXTS.contains(&e.to_string_lossy().to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn parse_file(path: &Path) -> Vec<FaceMeta> {
    std::fs::read(path).map(|data| parse_font(path, &data)).unwrap_or_default()
}

/// What makes two fonts "the same font" when importing: the PostScript name, or (when a font
/// has none) its full name and style.
pub fn font_key(postscript: &str, full_name: &str, style: &str) -> String {
    if postscript.trim().is_empty() {
        format!("{}#{}", full_name.trim().to_lowercase(), style.trim().to_lowercase())
    } else {
        postscript.trim().to_lowercase()
    }
}

/// The keys (see `font_key`) and family names of the faces in a file, read quickly (names only).
/// Empty when the file is no readable font.
pub fn quick_names(path: &Path) -> Vec<(String, String)> {
    let Ok(data) = std::fs::read(path) else { return vec![] };
    let n = ttf_parser::fonts_in_collection(&data).unwrap_or(1);
    let mut out = vec![];
    for i in 0..n.min(64) {
        let Ok(face) = Face::parse(&data, i) else { continue };
        let ps = name_of(&face, name_id::POST_SCRIPT_NAME).unwrap_or_default();
        let family = name_of(&face, name_id::TYPOGRAPHIC_FAMILY).or_else(|| name_of(&face, name_id::FAMILY)).unwrap_or_default();
        let style = name_of(&face, name_id::TYPOGRAPHIC_SUBFAMILY).or_else(|| name_of(&face, name_id::SUBFAMILY)).unwrap_or_default();
        let full = name_of(&face, name_id::FULL_NAME).unwrap_or_else(|| format!("{family} {style}"));
        out.push((font_key(&ps, &full, &style), family));
    }
    out
}

// ---------------------------------------------------------------- scan cache

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct CacheEntry {
    pub mtime: u64,
    pub size: u64,
    pub faces: Vec<FaceMeta>,
    /// Entries from older FontCraft versions lack newer measurements and are read again.
    #[serde(default)]
    pub version: u32,
}

const CACHE_VERSION: u32 = 5;

pub type ScanCache = HashMap<String, CacheEntry>;

fn file_stamp(p: &Path) -> Option<(u64, u64)> {
    let m = std::fs::metadata(p).ok()?;
    let t = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some((t, m.len()))
}

pub enum ScanMsg {
    Progress { done: usize, total: usize },
    /// `offline`: library folders that could not be reached (a network share that is away)
    /// `network`: library folders that live on another computer
    /// `dirs`: every folder inside the library folders (also those without fonts)
    Done { faces: Vec<(FaceMeta, Origin)>, cache: ScanCache, offline: Vec<PathBuf>, network: Vec<PathBuf>, dirs: Vec<PathBuf> },
}

pub fn system_font_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    #[cfg(windows)]
    {
        let win = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        v.push(win.join("Fonts"));
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            v.push(PathBuf::from(l).join("Microsoft").join("Windows").join("Fonts"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        v.push(PathBuf::from("/System/Library/Fonts"));
        v.push(PathBuf::from("/Library/Fonts"));
        if let Some(h) = std::env::var_os("HOME") {
            v.push(PathBuf::from(h).join("Library/Fonts"));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        v.push(PathBuf::from("/usr/share/fonts"));
        v.push(PathBuf::from("/usr/local/share/fonts"));
        if let Some(h) = std::env::var_os("HOME") {
            v.push(PathBuf::from(&h).join(".local/share/fonts"));
            v.push(PathBuf::from(&h).join(".fonts"));
        }
    }
    v
}

/// Scan system font folders plus the user's library folders in the background.
pub fn spawn_scan(folders: Vec<PathBuf>, cache: ScanCache, ctx: egui::Context) -> Receiver<ScanMsg> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut files: Vec<(PathBuf, Origin)> = Vec::new();
        let mut seen = BTreeSet::new();
        // fonts FontCraft itself put in the system's font folders while they're active
        let placed = crate::activation::placed_files();
        for dir in system_font_dirs() {
            for e in walkdir::WalkDir::new(&dir).follow_links(false).into_iter().filter_map(|e| e.ok()) {
                let p = e.path();
                let name = e.file_name().to_string_lossy();
                if name.starts_with(crate::activation::LINK_PREFIX)
                    || p.components().any(|c| c.as_os_str() == "FontCraft")
                    || placed.contains(&p.to_string_lossy().to_lowercase())
                {
                    continue;
                }
                if e.file_type().is_file() && is_font_file(p) && seen.insert(p.to_path_buf()) {
                    files.push((p.to_path_buf(), Origin::System));
                }
            }
        }
        let mut offline = vec![];
        let mut network = vec![];
        let mut dirs = vec![];
        for dir in &folders {
            let net = crate::netfs::is_network_path(dir);
            if net {
                network.push(dir.clone());
            }
            let ok = if net {
                crate::netfs::reachable(dir, std::time::Duration::from_secs(4))
            } else {
                dir.is_dir()
            };
            if !ok {
                offline.push(dir.clone());
                continue;
            }
            // hidden folders (".git", "__MACOSX"…) are left out
            let walk = walkdir::WalkDir::new(dir).follow_links(true).into_iter().filter_entry(|e| e.depth() == 0 || !is_hidden_dir(e));
            for e in walk.filter_map(|e| e.ok()) {
                let p = e.path();
                // every sub-folder shows in the folder tree, also one without fonts (with 0)
                if e.file_type().is_dir() {
                    dirs.push(p.to_path_buf());
                    continue;
                }
                // only font files count; other files in the folder are ignored
                if e.file_type().is_file() && is_font_file(p) && seen.insert(p.to_path_buf()) {
                    files.push((p.to_path_buf(), Origin::Folder(dir.clone())));
                }
            }
        }
        let total = files.len();
        let mut new_cache = ScanCache::new();
        let mut faces = Vec::new();
        for (i, (p, origin)) in files.into_iter().enumerate() {
            let key = p.to_string_lossy().to_string();
            let stamp = file_stamp(&p).unwrap_or((0, 0));
            let entry = match cache.get(&key) {
                Some(c) if c.mtime == stamp.0 && c.size == stamp.1 && c.version == CACHE_VERSION => c.clone(),
                // read by an older FontCraft: only the languages and the writing direction are new
                Some(c) if c.mtime == stamp.0 && c.size == stamp.1 && (c.version == 3 || c.version == 4) => {
                    let mut c = c.clone();
                    add_scripts(&p, &mut c.faces);
                    c.version = CACHE_VERSION;
                    c
                }
                _ => CacheEntry { mtime: stamp.0, size: stamp.1, faces: parse_file(&p), version: CACHE_VERSION },
            };
            for f in &entry.faces {
                faces.push((f.clone(), origin.clone()));
            }
            new_cache.insert(key, entry);
            if i % 25 == 0 {
                let _ = tx.send(ScanMsg::Progress { done: i, total });
                ctx.request_repaint();
            }
        }
        // keep what is known about files in folders that are away, so they are quick when they're back
        for (k, v) in cache {
            if offline.iter().any(|o| Path::new(&k).starts_with(o)) {
                new_cache.entry(k).or_insert(v);
            }
        }
        let _ = tx.send(ScanMsg::Done { faces, cache: new_cache, offline, network, dirs });
        ctx.request_repaint();
    });
    rx
}

// ---------------------------------------------------------------- glyphs

pub fn glyph_list(path: &Path, index: u32) -> Vec<GlyphInfo> {
    std::fs::read(path).map(|data| font_glyphs(&data, index)).unwrap_or_default()
}

// ---------------------------------------------------------------- variable-font rendering

/// Render one line of text with chosen variable axis values into an image.
pub fn render_line(
    path: &Path,
    index: u32,
    text: &str,
    px: f32,
    variations: &[(String, f32)],
    color: egui::Color32,
) -> Option<egui::ColorImage> {
    use ab_glyph::{point, Font, FontVec, PxScale, ScaleFont, VariableFont};
    let data = std::fs::read(path).ok()?;
    let mut font = FontVec::try_from_vec_and_index(data, index).ok()?;
    for (tag, v) in variations {
        let b = tag.as_bytes();
        if b.len() == 4 {
            font.set_variation(&[b[0], b[1], b[2], b[3]], *v);
        }
    }
    let scale = PxScale::from(px);
    let sf = font.as_scaled(scale);
    let ascent = sf.ascent();
    let height = (sf.ascent() - sf.descent()).ceil().max(1.0);
    let mut x = 2.0f32;
    let mut glyphs = Vec::new();
    let mut prev = None;
    for c in text.chars() {
        let id = sf.glyph_id(c);
        if let Some(p) = prev {
            x += sf.kern(p, id);
        }
        glyphs.push(id.with_scale_and_position(scale, point(x, ascent)));
        x += sf.h_advance(id);
        prev = Some(id);
    }
    let w = (x.ceil() as usize + 4).clamp(1, 4000);
    let h = (height as usize + 4).clamp(1, 1000);
    let mut img = egui::ColorImage::new([w, h], egui::Color32::TRANSPARENT);
    for g in glyphs {
        if let Some(og) = font.outline_glyph(g) {
            let b = og.px_bounds();
            og.draw(|gx, gy, cov| {
                let px_ = b.min.x as i32 + gx as i32;
                let py_ = b.min.y as i32 + gy as i32;
                if px_ >= 0 && py_ >= 0 && (px_ as usize) < w && (py_ as usize) < h {
                    let a = (cov.clamp(0.0, 1.0) * 255.0) as u8;
                    let i = py_ as usize * w + px_ as usize;
                    let old = img.pixels[i].a();
                    let a = a.max(old);
                    img.pixels[i] = egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a);
                }
            });
        }
    }
    Some(img)
}

/// Friendly names for common OpenType feature tags.
pub fn feature_name(tag: &str) -> &'static str {
    match tag {
        "aalt" => "Access All Alternates",
        "c2sc" => "Small Capitals From Capitals",
        "calt" => "Contextual Alternates",
        "case" => "Case-Sensitive Forms",
        "ccmp" => "Glyph Composition",
        "cpsp" => "Capital Spacing",
        "cv01" | "cv02" | "cv03" | "cv04" | "cv05" | "cv06" | "cv07" | "cv08" | "cv09" => "Character Variant",
        "dlig" => "Discretionary Ligatures",
        "dnom" => "Denominators",
        "frac" => "Fractions",
        "hist" => "Historical Forms",
        "kern" => "Kerning",
        "liga" => "Standard Ligatures",
        "lnum" => "Lining Figures",
        "locl" => "Localized Forms",
        "mark" => "Mark Positioning",
        "mkmk" => "Mark to Mark Positioning",
        "numr" => "Numerators",
        "onum" => "Oldstyle Figures",
        "ordn" => "Ordinals",
        "pnum" => "Proportional Figures",
        "salt" => "Stylistic Alternates",
        "sinf" => "Scientific Inferiors",
        "smcp" => "Small Capitals",
        "subs" => "Subscript",
        "sups" => "Superscript",
        "swsh" => "Swash",
        "titl" => "Titling",
        "tnum" => "Tabular Figures",
        "zero" => "Slashed Zero",
        t if t.starts_with("ss") => "Stylistic Set",
        _ => "",
    }
}

// ---------------------------------------------------------------- Unicode blocks

const BLOCKS: &[(u32, u32, &str)] = &[
    (0x0000, 0x007F, "Basic Latin"),
    (0x0080, 0x00FF, "Latin-1 Supplement"),
    (0x0100, 0x017F, "Latin Extended-A"),
    (0x0180, 0x024F, "Latin Extended-B"),
    (0x0250, 0x02AF, "IPA Extensions"),
    (0x02B0, 0x02FF, "Spacing Modifier Letters"),
    (0x0300, 0x036F, "Combining Diacritical Marks"),
    (0x0370, 0x03FF, "Greek and Coptic"),
    (0x0400, 0x04FF, "Cyrillic"),
    (0x0500, 0x052F, "Cyrillic Supplement"),
    (0x0530, 0x058F, "Armenian"),
    (0x0590, 0x05FF, "Hebrew"),
    (0x0600, 0x06FF, "Arabic"),
    (0x0700, 0x074F, "Syriac"),
    (0x0750, 0x077F, "Arabic Supplement"),
    (0x0780, 0x07BF, "Thaana"),
    (0x07C0, 0x07FF, "NKo"),
    (0x0800, 0x08FF, "Samaritan, Mandaic and Arabic Extended"),
    (0x0900, 0x097F, "Devanagari"),
    (0x0980, 0x09FF, "Bengali"),
    (0x0A00, 0x0A7F, "Gurmukhi"),
    (0x0A80, 0x0AFF, "Gujarati"),
    (0x0B00, 0x0B7F, "Oriya"),
    (0x0B80, 0x0BFF, "Tamil"),
    (0x0C00, 0x0C7F, "Telugu"),
    (0x0C80, 0x0CFF, "Kannada"),
    (0x0D00, 0x0D7F, "Malayalam"),
    (0x0D80, 0x0DFF, "Sinhala"),
    (0x0E00, 0x0E7F, "Thai"),
    (0x0E80, 0x0EFF, "Lao"),
    (0x0F00, 0x0FFF, "Tibetan"),
    (0x1000, 0x109F, "Myanmar"),
    (0x10A0, 0x10FF, "Georgian"),
    (0x1100, 0x11FF, "Hangul Jamo"),
    (0x1200, 0x139F, "Ethiopic"),
    (0x13A0, 0x13FF, "Cherokee"),
    (0x1400, 0x167F, "Unified Canadian Aboriginal Syllabics"),
    (0x1680, 0x16FF, "Ogham and Runic"),
    (0x1700, 0x17FF, "Philippine scripts and Khmer"),
    (0x1800, 0x18AF, "Mongolian"),
    (0x1AB0, 0x1AFF, "Combining Diacritical Marks Extended"),
    (0x1B00, 0x1BFF, "Balinese, Sundanese and Batak"),
    (0x1C80, 0x1CFF, "Cyrillic Extended-C and Vedic"),
    (0x1D00, 0x1DBF, "Phonetic Extensions"),
    (0x1DC0, 0x1DFF, "Combining Diacritical Marks Supplement"),
    (0x1E00, 0x1EFF, "Latin Extended Additional"),
    (0x1F00, 0x1FFF, "Greek Extended"),
    (0x2000, 0x206F, "General Punctuation"),
    (0x2070, 0x209F, "Superscripts and Subscripts"),
    (0x20A0, 0x20CF, "Currency Symbols"),
    (0x20D0, 0x20FF, "Combining Marks for Symbols"),
    (0x2100, 0x214F, "Letterlike Symbols"),
    (0x2150, 0x218F, "Number Forms"),
    (0x2190, 0x21FF, "Arrows"),
    (0x2200, 0x22FF, "Mathematical Operators"),
    (0x2300, 0x23FF, "Miscellaneous Technical"),
    (0x2400, 0x245F, "Control Pictures and OCR"),
    (0x2460, 0x24FF, "Enclosed Alphanumerics"),
    (0x2500, 0x257F, "Box Drawing"),
    (0x2580, 0x259F, "Block Elements"),
    (0x25A0, 0x25FF, "Geometric Shapes"),
    (0x2600, 0x26FF, "Miscellaneous Symbols"),
    (0x2700, 0x27BF, "Dingbats"),
    (0x27C0, 0x27FF, "Mathematical Symbols and Arrows"),
    (0x2800, 0x28FF, "Braille Patterns"),
    (0x2900, 0x2BFF, "Arrows and Symbols"),
    (0x2C00, 0x2C7F, "Glagolitic and Latin Extended-C"),
    (0x2C80, 0x2CFF, "Coptic"),
    (0x2D00, 0x2DFF, "Georgian Supplement, Tifinagh and Ethiopic Extended"),
    (0x2E00, 0x2E7F, "Supplemental Punctuation"),
    (0x2E80, 0x2FFF, "CJK Radicals"),
    (0x3000, 0x303F, "CJK Symbols and Punctuation"),
    (0x3040, 0x309F, "Hiragana"),
    (0x30A0, 0x30FF, "Katakana"),
    (0x3100, 0x31FF, "Bopomofo and Kana Extensions"),
    (0x3200, 0x33FF, "Enclosed CJK Letters and Compatibility"),
    (0x3400, 0x4DBF, "CJK Unified Ideographs Extension A"),
    (0x4DC0, 0x4DFF, "Yijing Hexagram Symbols"),
    (0x4E00, 0x9FFF, "CJK Unified Ideographs"),
    (0xA000, 0xA4CF, "Yi"),
    (0xA4D0, 0xA63F, "Lisu and Vai"),
    (0xA640, 0xA69F, "Cyrillic Extended-B"),
    (0xA700, 0xA71F, "Modifier Tone Letters"),
    (0xA720, 0xA7FF, "Latin Extended-D"),
    (0xA800, 0xAB2F, "Indic and Southeast Asian scripts"),
    (0xAB30, 0xAB6F, "Latin Extended-E"),
    (0xAC00, 0xD7AF, "Hangul Syllables"),
    (0xE000, 0xF8FF, "Private Use Area"),
    (0xF900, 0xFAFF, "CJK Compatibility Ideographs"),
    (0xFB00, 0xFB4F, "Alphabetic Presentation Forms"),
    (0xFB50, 0xFDFF, "Arabic Presentation Forms-A"),
    (0xFE00, 0xFE0F, "Variation Selectors"),
    (0xFE10, 0xFE6F, "Vertical and Small Form Variants"),
    (0xFE70, 0xFEFF, "Arabic Presentation Forms-B"),
    (0xFF00, 0xFFEF, "Halfwidth and Fullwidth Forms"),
    (0xFFF0, 0xFFFF, "Specials"),
    (0x1D400, 0x1D7FF, "Mathematical Alphanumeric Symbols"),
    (0x1F000, 0x1F0FF, "Game Symbols"),
    (0x1F100, 0x1F2FF, "Enclosed Alphanumeric Supplement"),
    (0x1F300, 0x1F5FF, "Miscellaneous Symbols and Pictographs"),
    (0x1F600, 0x1F64F, "Emoticons"),
    (0x1F650, 0x1F6FF, "Transport and Map Symbols"),
    (0x1F700, 0x1FAFF, "Symbols and Pictographs Extended"),
];

/// The Unicode block a character belongs to.
pub fn unicode_block(c: char) -> &'static str {
    let u = c as u32;
    BLOCKS.iter().find(|(a, b, _)| u >= *a && u <= *b).map(|(_, _, n)| *n).unwrap_or("Other")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A font folder's sub-folders are all listed, also empty ones; hidden folders are not, and
    /// files that aren't fonts are ignored.
    #[test]
    fn lists_empty_folders_and_ignores_other_files() {
        let d = std::env::temp_dir().join("fontcraft-folders-test");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("Empty")).unwrap();
        std::fs::create_dir_all(d.join("With notes").join("Deeper")).unwrap();
        std::fs::create_dir_all(d.join(".hidden")).unwrap();
        std::fs::write(d.join("With notes").join("readme.txt"), b"not a font").unwrap();
        std::fs::write(d.join("With notes").join("picture.png"), b"not a font").unwrap();
        let rx = spawn_scan(vec![d.clone()], crate::config::load_cache(), egui::Context::default());
        let (faces, dirs) = loop {
            match rx.recv().unwrap() {
                ScanMsg::Done { faces, dirs, .. } => break (faces, dirs),
                ScanMsg::Progress { .. } => {}
            }
        };
        assert!(dirs.contains(&d.join("Empty")), "{dirs:?}");
        assert!(dirs.contains(&d.join("With notes").join("Deeper")));
        assert!(!dirs.iter().any(|x| x.ends_with(".hidden")));
        assert!(!faces.iter().any(|(_, o)| matches!(o, Origin::Folder(_))), "no font files in there");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn measures_shapes_of_installed_fonts() {
        let win = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let f = |n: &str| win.join("Fonts").join(n);
        let (Some(reg), Some(bold)) = (parse_file(&f("arial.ttf")).pop(), parse_file(&f("arialbd.ttf")).pop()) else { return };
        let (r, b) = (reg.shape.unwrap(), bold.shape.unwrap());
        assert!(b.weight > r.weight, "bold {b:?} regular {r:?}");
        if let Some(times) = parse_file(&f("times.ttf")).pop() {
            assert!(times.shape.unwrap().contrast > r.contrast, "times {:?} arial {:?}", times.shape, r);
            assert_eq!(times.class, "serif");
        }
        assert_eq!(unicode_block('A'), "Basic Latin");
        assert_eq!(unicode_block('€'), "Currency Symbols");
    }
}
