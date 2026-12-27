//! Visible country flags for Happ server names.
//!
//! Subscription names usually start with a pair of Unicode regional-indicator letters. Windows
//! does not render those as flag emoji with the fonts Smooth uses, so we take the pair out of
//! the text and paint a small flag swatch ourselves.
use crate::ui::Ui;
use smooth_core::color::rgb;
use smooth_core::{rect, Rect};

fn regional(c: char) -> Option<u8> {
    (0x1F1E6..=0x1F1FF).contains(&(c as u32)).then(|| (c as u32 - 0x1F1E6) as u8 + b'A')
}

/// Splits a Happ server name into its first country code (if any) and text without flag emoji.
pub fn split(name: &str) -> (Option<String>, String) {
    let mut code = None;
    let mut out = String::with_capacity(name.len());
    let mut chars = name.chars().peekable();
    while let Some(ch) = chars.next() {
        if regional(ch).is_some() {
            if let Some(next) = chars.next_if(|n| regional(*n).is_some()) {
                if code.is_none() {
                    let mut letters = [0u8; 2];
                    letters[0] = regional(ch).unwrap();
                    letters[1] = regional(next).unwrap();
                    code = Some(String::from_utf8(letters.to_vec()).unwrap_or_default());
                }
                // Regional indicators may be followed by the emoji presentation selector.
                let _ = chars.next_if(|n| *n == '\u{FE0F}');
            }
            continue;
        }
        out.push(ch);
    }
    let clean = out.split_whitespace().collect::<Vec<_>>().join(" ");
    (code, clean)
}

/// The text to show for a server without flag glyphs, keeping the name when it has no flag.
#[allow(dead_code)]
pub fn clean(name: &str) -> String {
    let (_, text) = split(name);
    if text.is_empty() { name.trim().to_string() } else { text }
}

fn bands_h(ui: &Ui, r: Rect, colors: &[u32]) {
    let n = colors.len() as f32;
    for (i, &col) in colors.iter().enumerate() {
        let top = r.y + r.h * i as f32 / n;
        let bottom = r.y + r.h * (i + 1) as f32 / n;
        ui.p.fill(rect(r.x, top, r.w, bottom - top), 0.0, rgb(col));
    }
}

fn bands_v(ui: &Ui, r: Rect, colors: &[u32]) {
    let n = colors.len() as f32;
    for (i, &col) in colors.iter().enumerate() {
        let left = r.x + r.w * i as f32 / n;
        let right = r.x + r.w * (i + 1) as f32 / n;
        ui.p.fill(rect(left, r.y, right - left, r.h), 0.0, rgb(col));
    }
}

fn vertical_cross(ui: &Ui, r: Rect, bg: u32, cross: u32, inner: Option<u32>) {
    ui.p.fill(r, 0.0, rgb(bg));
    let x = r.x + r.w * 0.35;
    let y = r.y + r.h * 0.5;
    let arm = r.h * 0.21;
    let bar = r.w * 0.17;
    for (col, scale) in [(Some(cross), 1.0), (inner, 0.48)] {
        let Some(col) = col else { continue };
        let aw = bar * scale;
        let ah = arm * scale;
        ui.p.fill(rect(x - aw / 2.0, r.y, aw, r.h), 0.0, rgb(col));
        ui.p.fill(rect(r.x, y - ah / 2.0, r.w, ah), 0.0, rgb(col));
    }
}

fn dot(ui: &Ui, r: Rect, fx: f32, fy: f32, radius: f32, col: u32) {
    ui.p.circle(r.x + r.w * fx, r.y + r.h * fy, r.h * radius, rgb(col));
}

/// Paints a flag inside `r`, or a code chip when no flag design is known.
pub fn draw(ui: &mut Ui, r: Rect, code: &str) {
    let code = code.to_ascii_uppercase();
    let border = ui.c.text.alpha(0.30);
    ui.p.fill(r, 3.0, border);
    let f = rect(r.x + 1.0, r.y + 1.0, (r.w - 2.0).max(1.0), (r.h - 2.0).max(1.0));
    let rail = |ui: &mut Ui, col: u32| ui.p.fill(f, 1.2, rgb(col));
    match code.as_str() {
        "EU" => {
            rail(ui, 0x003399);
            let (cx, cy, rad) = (f.x + f.w * 0.5, f.y + f.h * 0.5, f.h * 0.30);
            for i in 0..12 {
                let a = i as f32 * std::f32::consts::TAU / 12.0;
                ui.p.circle(cx + rad * a.cos(), cy + rad * a.sin(), (f.h * 0.055).max(0.55), rgb(0xFFCC00));
            }
        }
        "AT" => bands_h(ui, f, &[0xED2939, 0xFFFFFF, 0xED2939]),
        "NL" => bands_h(ui, f, &[0xAE1C28, 0xFFFFFF, 0x21468B]),
        "DE" => bands_h(ui, f, &[0x000000, 0xDD0000, 0xFFCE00]),
        "PL" => bands_h(ui, f, &[0xFFFFFF, 0xDC143C]),
        "RU" => bands_h(ui, f, &[0xFFFFFF, 0x0039A6, 0xD52B1E]),
        "LT" => bands_h(ui, f, &[0xFDB913, 0x006A44, 0xC1272D]),
        "SE" => vertical_cross(ui, f, 0x006AA7, 0xFECC00, None),
        "FI" => vertical_cross(ui, f, 0xFFFFFF, 0x003580, None),
        "DK" => vertical_cross(ui, f, 0xC60C28, 0xFFFFFF, None),
        "NO" => vertical_cross(ui, f, 0xBA0C2F, 0xFFFFFF, Some(0x00205B)),
        "IS" => vertical_cross(ui, f, 0x02529C, 0xFFFFFF, Some(0xDC1E35)),
        "FR" => bands_v(ui, f, &[0x0055A4, 0xFFFFFF, 0xEF4135]),
        "IT" => bands_v(ui, f, &[0x009246, 0xFFFFFF, 0xCE2B37]),
        "IE" => bands_v(ui, f, &[0x169B62, 0xFFFFFF, 0xFF883E]),
        "BE" => bands_v(ui, f, &[0x000000, 0xFDDA24, 0xEF3340]),
        "RO" => bands_v(ui, f, &[0x002B7F, 0xFCD116, 0xCE1126]),
        "ES" => bands_h(ui, f, &[0xAA151B, 0xF1BF00, 0xAA151B]),
        "UA" => bands_h(ui, f, &[0x0057B7, 0xFFD700]),
        "PT" => {
            ui.p.fill(rect(f.x, f.y, f.w * 0.4, f.h), 0.0, rgb(0x006600));
            ui.p.fill(rect(f.x + f.w * 0.4, f.y, f.w * 0.6, f.h), 0.0, rgb(0xFF0000));
            dot(ui, f, 0.4, 0.5, 0.19, 0xFFE900);
        }
        "GR" => {
            bands_h(ui, f, &[0x0D5EAF, 0xFFFFFF, 0x0D5EAF, 0xFFFFFF, 0x0D5EAF, 0xFFFFFF, 0x0D5EAF, 0xFFFFFF, 0x0D5EAF]);
            ui.p.fill(rect(f.x, f.y, f.w * 0.37, f.h * 0.56), 0.0, rgb(0x0D5EAF));
            let cx = f.x + f.w * 0.185;
            let cy = f.y + f.h * 0.28;
            ui.p.fill(rect(cx - f.h * 0.055, f.y + f.h * 0.05, f.h * 0.11, f.h * 0.46), 0.0, rgb(0xFFFFFF));
            ui.p.fill(rect(f.x + f.w * 0.03, cy - f.h * 0.055, f.w * 0.31, f.h * 0.11), 0.0, rgb(0xFFFFFF));
        }
        "CH" => {
            rail(ui, 0xD52B1E);
            ui.p.fill(rect(f.x + f.w * 0.42, f.y + f.h * 0.18, f.w * 0.16, f.h * 0.64), 0.0, rgb(0xFFFFFF));
            ui.p.fill(rect(f.x + f.w * 0.24, f.y + f.h * 0.40, f.w * 0.52, f.h * 0.20), 0.0, rgb(0xFFFFFF));
        }
        "TR" => {
            rail(ui, 0xE30A17);
            dot(ui, f, 0.47, 0.5, 0.28, 0xFFFFFF);
            dot(ui, f, 0.54, 0.5, 0.22, 0xE30A17);
            dot(ui, f, 0.69, 0.5, 0.10, 0xFFFFFF);
        }
        "JP" => {
            rail(ui, 0xFFFFFF);
            dot(ui, f, 0.5, 0.5, 0.28, 0xBC002D);
        }
        "KZ" => {
            rail(ui, 0x00AFCA);
            let gold = 0xFEC50C;
            ui.p.fill(rect(f.x + f.w * 0.07, f.y, f.w * 0.09, f.h), 0.0, rgb(gold));
            ui.p.fill(rect(f.x + f.w * 0.045, f.y + f.h * 0.25, f.w * 0.14, f.h * 0.12), 0.0, rgb(0x00AFCA));
            ui.p.fill(rect(f.x + f.w * 0.045, f.y + f.h * 0.63, f.w * 0.14, f.h * 0.12), 0.0, rgb(0x00AFCA));
            dot(ui, f, 0.55, 0.48, 0.22, gold);
            let (cx, cy) = (f.x + f.w * 0.55, f.y + f.h * 0.48);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                let (s, c) = a.sin_cos();
                ui.p.circle(cx + c * f.h * 0.31, cy + s * f.h * 0.31, f.h * 0.045, rgb(gold));
            }
        }
        "US" => {
            bands_h(ui, f, &[0xB22234, 0xFFFFFF, 0xB22234, 0xFFFFFF, 0xB22234, 0xFFFFFF, 0xB22234, 0xFFFFFF, 0xB22234, 0xFFFFFF, 0xB22234, 0xFFFFFF, 0xB22234]);
            let canton = rect(f.x, f.y, f.w * 0.42, f.h * 7.0 / 13.0);
            ui.p.fill(canton, 0.0, rgb(0x3C3B6E));
            for row in 0..3 {
                for col in 0..4 {
                    ui.p.circle(canton.x + canton.w * (0.16 + col as f32 * 0.23), canton.y + canton.h * (0.20 + row as f32 * 0.30), (f.h * 0.045).max(0.55), rgb(0xFFFFFF));
                }
            }
        }
        "IN" => {
            bands_h(ui, f, &[0xFF9933, 0xFFFFFF, 0x138808]);
            dot(ui, f, 0.5, 0.5, 0.13, 0x000080);
            ui.p.stroke(rect(f.x + f.w * 0.35, f.y + f.h * 0.36, f.h * 0.28, f.h * 0.28), f.h * 0.14, 0.6, rgb(0x000080));
        }
        "IL" => {
            rail(ui, 0xFFFFFF);
            ui.p.fill(rect(f.x, f.y + f.h * 0.16, f.w, f.h * 0.14), 0.0, rgb(0x0038B8));
            ui.p.fill(rect(f.x, f.y + f.h * 0.70, f.w, f.h * 0.14), 0.0, rgb(0x0038B8));
            dot(ui, f, 0.5, 0.5, 0.15, 0x0038B8);
        }
        "AE" => {
            bands_h(ui, f, &[0x00732F, 0xFFFFFF, 0x000000]);
            ui.p.fill(rect(f.x, f.y, f.w * 0.28, f.h), 0.0, rgb(0xFF0000));
        }
        "CN" => {
            rail(ui, 0xDE2910);
            dot(ui, f, 0.27, 0.32, 0.16, 0xFFDE00);
            for (x, y) in [(0.46, 0.20), (0.54, 0.38), (0.48, 0.55), (0.38, 0.68)] {
                dot(ui, f, x, y, 0.06, 0xFFDE00);
            }
        }
        _ => {
            ui.p.fill(f, 1.2, ui.c.card.mix(ui.c.text, 0.12));
            if !code.is_empty() {
                let label: String = code.chars().take(2).collect();
                let text_rect = rect(f.x, f.y, f.w, f.h);
                ui.p.text(
                    &label,
                    text_rect,
                    smooth_compose::TextStyle { size: (f.h * 0.56).clamp(6.0, 9.0), weight: 700, align: smooth_compose::Align::Center, color: ui.c.text, wrap: false },
                );
            }
            return;
        }
    }
    // A subtle edge keeps white fields visible on light glass.
    ui.p.stroke(r, 3.0, 1.0, ui.c.text.alpha(0.18));
}

/// Size of a flag swatch in a list row or tile.
pub fn swatch(h: f32) -> (f32, f32) {
    (h * 1.42, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_flag_emoji_and_keeps_code() {
        let (code, text) = split("\u{1F1F3}\u{1F1F1} \u{041D}\u{0438}\u{0434}\u{0435}\u{0440}\u{043B}\u{0430}\u{043D}\u{0434}\u{044B}");
        assert_eq!(code.as_deref(), Some("NL"));
        assert_eq!(text, "\u{041D}\u{0438}\u{0434}\u{0435}\u{0440}\u{043B}\u{0430}\u{043D}\u{0434}\u{044B}");
        assert_eq!(clean("\u{1F1F3}\u{1F1F1} \u{041D}\u{0438}\u{0434}\u{0435}\u{0440}\u{043B}\u{0430}\u{043D}\u{0434}\u{044B}"), text);
    }

    #[test]
    fn removes_repeated_flags_and_presentation_selectors() {
        let raw = "\u{1F1EA}\u{1F1FA} Auto \u{1F1EA}\u{1F1FA}\u{FE0F}";
        let (code, text) = split(raw);
        assert_eq!(code.as_deref(), Some("EU"));
        assert_eq!(text, "Auto");
        assert_eq!(split("\u{1F1FA}\u{1F1F8} US"), (Some("US".into()), "US".into()));
        assert_eq!(split("\u{1F1F0}\u{1F1FF} KZ"), (Some("KZ".into()), "KZ".into()));
    }

    #[test]
    fn leaves_plain_names_alone() {
        let (code, text) = split("  My  server  ");
        assert_eq!(code, None);
        assert_eq!(text, "My server");
        assert_eq!(clean("  My  server  "), "My server");
        assert_eq!(split("\u{1F1F3} lone"), (None, "lone".into()));
    }
}
