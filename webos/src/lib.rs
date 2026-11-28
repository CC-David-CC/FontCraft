#[path = "../../src/font_data.rs"]
mod font_data;
#[path = "../../src/shape.rs"]
mod shape;

use wasm_bindgen::prelude::*;
use std::path::Path;

#[wasm_bindgen]
pub fn inspect_font(name: &str, bytes: &[u8]) -> Result<String, JsValue> {
    let faces = font_data::parse_font(Path::new(name), bytes);
    let face = faces.first().ok_or_else(|| JsValue::from_str("Choose a readable TrueType or OpenType font."))?;
    let glyphs = font_data::font_glyphs(bytes, face.index);
    serde_json::to_string(&(face, glyphs)).map_err(|e| JsValue::from_str(&e.to_string()))
}
