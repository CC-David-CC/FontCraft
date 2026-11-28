//! Font metadata and glyphs from the original file bytes on all platforms.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::{Path, PathBuf}};
use ttf_parser::{name_id, Face, Language};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Axis {
    pub tag: String,
    pub name: String,
    pub min: f32,
    pub def: f32,
    pub max: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FaceMeta {
    pub path: PathBuf,
    pub index: u32,
    pub family: String,
    pub style: String,
    pub full_name: String,
    pub postscript: String,
    pub version: String,
    pub designer: String,
    pub manufacturer: String,
    pub description: String,
    pub license: String,
    pub copyright: String,
    pub url: String,
    pub weight: u16,
    pub width: u16,
    pub italic: bool,
    pub monospace: bool,
    pub glyph_count: u16,
    pub axes: Vec<Axis>,
    pub features: Vec<String>,
    pub format: String,
    pub file_size: u64,
    /// Measured shape, for Super search (None for symbol fonts without an "o").
    #[serde(default)]
    pub shape: Option<Shape>,
    /// serif / sans / script / display / symbol (from the font's PANOSE class), or empty.
    #[serde(default)]
    pub class: String,
    /// The languages / writing systems it has letters for: one bit per entry of `LANGUAGES`.
    #[serde(default)]
    pub scripts: u32,
    /// The right-to-left script the font is made for ("Arabic", "Hebrew"…), or empty.
    #[serde(default)]
    pub rtl: String,
}

/// Languages and writing systems, each with letters a font needs to have for it.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("Latin (Western Europe)", "aeéèüöñçßAÉ"),
    ("Central European", "ąčęłőřšžĄŁ"),
    ("Vietnamese", "ơưạảấầẩẫậắđ"),
    ("Turkish", "ğışĞİŞ"),
    ("Greek", "αβγδΩΣ"),
    ("Cyrillic", "абвгджЖЯ"),
    ("Arabic", "ابتثجح"),
    ("Hebrew", "אבגדה"),
    ("Devanagari (Hindi)", "कखगघ"),
    ("Bengali", "কখগঘ"),
    ("Tamil", "கஙசஞ"),
    ("Thai", "กขฃค"),
    ("Armenian", "ԱԲԳաբգ"),
    ("Georgian", "აბგდ"),
    ("Chinese", "中文字国"),
    ("Japanese", "あいうアイウ"),
    ("Korean", "한글가나"),
];

/// Which of `LANGUAGES` the face has all letters for.
pub(crate) fn scripts_of(face: &Face) -> u32 {
    let mut bits = 0;
    for (k, (_, chars)) in LANGUAGES.iter().enumerate() {
        if chars.chars().all(|c| face.glyph_index(c).is_some()) {
            bits |= 1 << k;
        }
    }
    bits
}

/// Shape measurements, each 0..1.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Shape {
    /// 0 = even strokes everywhere, 1 = very thin hairlines next to thick stems
    pub contrast: f32,
    /// 0 = very narrow letters, 1 = very wide
    pub proportion: f32,
    /// 0 = tiny lowercase, 1 = lowercase almost as tall as capitals
    pub xheight: f32,
    /// 0 = hairline, 1 = black
    pub weight: f32,
}

impl Shape {
    pub fn get(&self, k: usize) -> f32 {
        [self.contrast, self.proportion, self.xheight, self.weight][k]
    }
}

pub const SHAPE_NAMES: [&str; 4] = ["Contrast", "Proportion", "x-height", "Weight"];

/// Rasterise "o" and measure its strokes; read x-height and letter widths.
fn measure_shape(data: &[u8], index: u32, face: &Face) -> Option<Shape> {
    use ab_glyph::{Font, FontRef, PxScale};
    let font = FontRef::try_from_slice_and_index(data, index).ok()?;
    let gid = font.glyph_id('o');
    if gid.0 == 0 {
        return None;
    }
    let scale = PxScale::from(600.0);
    let glyph = gid.with_scale_and_position(scale, ab_glyph::point(0.0, 0.0));
    let og = font.outline_glyph(glyph)?;
    let b = og.px_bounds();
    let (w, h) = (b.width().ceil() as usize + 1, b.height().ceil() as usize + 1);
    if w < 8 || h < 8 || w > 2000 || h > 2000 {
        return None;
    }
    let mut ink = vec![false; w * h];
    og.draw(|x, y, c| {
        if c > 0.5 && (x as usize) < w && (y as usize) < h {
            ink[y as usize * w + x as usize] = true;
        }
    });
    let run = |cells: &mut dyn Iterator<Item = bool>| -> usize {
        let mut started = false;
        let mut n = 0;
        for c in cells {
            if c {
                started = true;
                n += 1;
            } else if started {
                break;
            }
        }
        n
    };
    let cy = h / 2;
    let cx = w / 2;
    let thick = run(&mut (0..w).map(|x| ink[cy * w + x])).max(run(&mut (0..w).rev().map(|x| ink[cy * w + x]))) as f32;
    let thin = run(&mut (0..h).map(|y| ink[y * w + cx])).min(run(&mut (0..h).rev().map(|y| ink[y * w + cx]))) as f32;
    if thick < 1.0 {
        return None;
    }
    let contrast = (1.0 - thin / thick).clamp(0.0, 1.0);
    let weight = ((thick / h as f32 - 0.04) / 0.32).clamp(0.0, 1.0);
    let upem = face.units_per_em() as f32;
    let xh = face
        .x_height()
        .filter(|v| *v > 0)
        .map(|v| v as f32)
        .or_else(|| face.glyph_index('x').and_then(|g| face.glyph_bounding_box(g)).map(|r| r.y_max as f32))?;
    let xheight = ((xh / upem - 0.3) / 0.35).clamp(0.0, 1.0);
    // letter widths in font units (same units as the x-height)
    let mut adv = 0.0;
    let mut n = 0.0;
    for c in "abcdefghijklmnopqrstuvwxyz".chars() {
        if let Some(a) = face.glyph_index(c).and_then(|g| face.glyph_hor_advance(g)) {
            adv += a as f32;
            n += 1.0;
        }
    }
    let ratio = if n > 0.0 && xh > 0.0 { adv / n / xh } else { 1.0 };
    let proportion = ((ratio - 0.6) / 1.0).clamp(0.0, 1.0);
    Some(Shape { contrast, proportion, xheight, weight })
}

/// PANOSE classification from the OS/2 table.
fn panose_class(face: &Face) -> String {
    let Some(os2) = face.raw_face().table(ttf_parser::Tag::from_bytes(b"OS/2")) else { return String::new() };
    if os2.len() < 42 {
        return String::new();
    }
    let (family, serif) = (os2[32], os2[33]);
    match family {
        2 => match serif {
            2..=10 => "serif",
            11..=15 => "sans",
            _ => "",
        },
        3 => "script",
        4 => "display",
        5 => "symbol",
        _ => "",
    }
    .to_string()
}

pub(crate) fn name_of(face: &Face, id: u16) -> Option<String> {
    let mut best: Option<String> = None;
    for n in face.names() {
        if n.name_id != id {
            continue;
        }
        if let Some(s) = n.to_string() {
            let s = s.trim().to_string();
            if s.is_empty() {
                continue;
            }
            if n.language() == Language::English_UnitedStates {
                return Some(s);
            }
            if best.is_none() {
                best = Some(s);
            }
        }
    }
    best
}

fn tag_str(t: ttf_parser::Tag) -> String {
    String::from_utf8_lossy(&t.to_bytes()).trim().to_string()
}

pub fn parse_font(path: &Path, data: &[u8]) -> Vec<FaceMeta> {
    let count = ttf_parser::fonts_in_collection(data).unwrap_or(1);
    let is_collection = ttf_parser::fonts_in_collection(data).is_some();
    let mut out = Vec::new();
    for index in 0..count.min(64) {
        let Ok(face) = Face::parse(data, index) else { continue };
        // Make sure the renderer can read it too.
        if ab_glyph::FontRef::try_from_slice_and_index(data, index).is_err() {
            continue;
        }
        let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let family = name_of(&face, name_id::TYPOGRAPHIC_FAMILY)
            .or_else(|| name_of(&face, name_id::FAMILY))
            .unwrap_or_else(|| stem.clone());
        let style = name_of(&face, name_id::TYPOGRAPHIC_SUBFAMILY)
            .or_else(|| name_of(&face, name_id::SUBFAMILY))
            .unwrap_or_else(|| "Regular".into());
        let mut features = BTreeSet::new();
        if let Some(t) = face.tables().gsub {
            for f in t.features {
                features.insert(tag_str(f.tag));
            }
        }
        if let Some(t) = face.tables().gpos {
            for f in t.features {
                features.insert(tag_str(f.tag));
            }
        }
        let axes = face
            .variation_axes()
            .into_iter()
            .filter(|a| !a.hidden)
            .map(|a| Axis {
                tag: tag_str(a.tag),
                name: name_of(&face, a.name_id).unwrap_or_else(|| tag_str(a.tag)),
                min: a.min_value,
                def: a.def_value,
                max: a.max_value,
            })
            .collect::<Vec<_>>();
        let cff = face.tables().cff.is_some() || face.tables().cff2.is_some();
        let mut format = if cff { "OpenType (PostScript outlines)".to_string() } else { "TrueType".to_string() };
        if is_collection {
            format.push_str(" collection");
        }
        if !axes.is_empty() {
            format.push_str(", variable");
        }
        out.push(FaceMeta {
            path: path.to_path_buf(),
            index,
            full_name: name_of(&face, name_id::FULL_NAME).unwrap_or_else(|| format!("{family} {style}")),
            postscript: name_of(&face, name_id::POST_SCRIPT_NAME).unwrap_or_default(),
            version: name_of(&face, name_id::VERSION).unwrap_or_default(),
            designer: name_of(&face, name_id::DESIGNER).unwrap_or_default(),
            manufacturer: name_of(&face, name_id::MANUFACTURER).unwrap_or_default(),
            description: name_of(&face, name_id::DESCRIPTION).unwrap_or_default(),
            license: name_of(&face, name_id::LICENSE).unwrap_or_default(),
            copyright: name_of(&face, name_id::COPYRIGHT_NOTICE).unwrap_or_default(),
            url: name_of(&face, name_id::DESIGNER_URL)
                .or_else(|| name_of(&face, name_id::VENDOR_URL))
                .unwrap_or_default(),
            weight: face.weight().to_number(),
            width: face.width().to_number(),
            italic: face.is_italic() || face.is_oblique(),
            monospace: face.is_monospaced(),
            glyph_count: face.number_of_glyphs(),
            axes,
            features: features.into_iter().collect(),
            format,
            file_size: data.len() as u64,
            shape: measure_shape(data, index, &face),
            class: panose_class(&face),
            scripts: scripts_of(&face),
            rtl: crate::shape::rtl_script_of(&face, &family),
            family,
            style,
        });
    }
    out
}

#[derive(Serialize)]
pub struct GlyphInfo {
    pub ch: char,
    pub name: Option<String>,
}

pub fn font_glyphs(data: &[u8], index: u32) -> Vec<GlyphInfo> {
    let Ok(face) = Face::parse(data, index) else { return vec![] };
    let mut set = BTreeSet::new();
    if let Some(cmap) = face.tables().cmap {
        for st in cmap.subtables {
            if st.is_unicode() {
                st.codepoints(|cp| {
                    set.insert(cp);
                });
            }
        }
        if set.is_empty() {
            for st in cmap.subtables {
                st.codepoints(|cp| {
                    set.insert(cp);
                });
            }
        }
    }
    set.into_iter()
        .filter_map(char::from_u32)
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .map(|ch| GlyphInfo {
            ch,
            name: face.glyph_index(ch).and_then(|g| face.glyph_name(g)).map(|s| s.to_string()),
        })
        .collect()
}

