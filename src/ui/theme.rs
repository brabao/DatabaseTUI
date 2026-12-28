//! Color themes: the built-in `dark` and `light` palettes in truecolor and in
//! the 256-color range, the `[theme]` overrides, and color-mode detection.

use ratatui::style::Color;

use crate::i18n::{trf, Msg};

/// Semantic colors used across the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// Accent color (titles, active items).
    pub accent: Color,
    /// Text drawn on the accent color (the vim mode label).
    pub on_accent: Color,
    /// Border of an unfocused panel.
    pub border: Color,
    /// Border of the focused panel.
    pub border_focused: Color,
    /// Default foreground.
    pub text: Color,
    /// De-emphasized foreground (gutter, hints).
    pub dim: Color,
    /// SQL keywords.
    pub keyword: Color,
    /// SQL string literals.
    pub string: Color,
    /// SQL numeric literals.
    pub number: Color,
    /// SQL comments.
    pub comment: Color,
    /// SQL identifiers.
    pub identifier: Color,
    /// `NULL` cells in result grids.
    pub null: Color,
    /// Background of selected text.
    pub selection_bg: Color,
    /// Background of the cursor line.
    pub cursor_line_bg: Color,
    /// Background of find matches.
    pub search_bg: Color,
    /// Background of the current find match.
    pub search_current_bg: Color,
    /// Background of snippet placeholders.
    pub placeholder_bg: Color,
    /// Error messages.
    pub error: Color,
    /// Warnings.
    pub warning: Color,
    /// Success messages.
    pub ok: Color,
    /// Marker for production connections.
    pub production: Color,
    /// Background of a button's tooltip.
    pub tooltip_bg: Color,
}

/// How many colors the terminal can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorMode {
    /// 24-bit colors (`Color::Rgb`).
    TrueColor,
    /// The 256-color palette (`Color::Indexed`).
    #[default]
    Indexed256,
}

/// The built-in palettes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Palette {
    Dark,
    Light,
}

/// Detects the color mode from the values of `COLORTERM` and `TERM`
/// (the caller reads the environment): truecolor when `COLORTERM` is
/// `truecolor` or `24bit`, or `TERM` ends in `-direct`; otherwise 256.
pub fn detect_modes(colorterm: Option<&str>, term: Option<&str>) -> ColorMode {
    let truecolor = colorterm.is_some_and(|c| {
        let c = c.trim();
        c.eq_ignore_ascii_case("truecolor") || c.eq_ignore_ascii_case("24bit")
    }) || term.is_some_and(|t| t.trim().ends_with("-direct"));
    if truecolor {
        ColorMode::TrueColor
    } else {
        ColorMode::Indexed256
    }
}

/// Levels of the 6x6x6 color cube (indices 16 to 231).
const CUBE: [i32; 6] = [0, 95, 135, 175, 215, 255];

/// Weighted squared RGB distance (the "redmean"-like weights 2/4/3).
fn dist(a: (i32, i32, i32), b: (i32, i32, i32)) -> i32 {
    let (dr, dg, db) = (a.0 - b.0, a.1 - b.1, a.2 - b.2);
    2 * dr * dr + 4 * dg * dg + 3 * db * db
}

/// The index (16 to 255) of the cube or gray-ramp color nearest to
/// `r, g, b`. The 16 system colors are never used: terminals remap them.
pub fn nearest_256(r: u8, g: u8, b: u8) -> u8 {
    let want = (i32::from(r), i32::from(g), i32::from(b));
    let mut best = (i32::MAX, 16u8);
    let mut consider = |d: i32, idx: u8| {
        if d < best.0 {
            best = (d, idx);
        }
    };
    for (ri, &cr) in CUBE.iter().enumerate() {
        for (gi, &cg) in CUBE.iter().enumerate() {
            for (bi, &cb) in CUBE.iter().enumerate() {
                // At most 5 * 36 + 5 * 6 + 5 + 16 = 231.
                let idx = 16 + 36 * ri + 6 * gi + bi;
                consider(dist(want, (cr, cg, cb)), idx as u8);
            }
        }
    }
    for i in 0..24i32 {
        let v = 8 + 10 * i;
        consider(dist(want, (v, v, v)), (232 + i) as u8);
    }
    best.1
}

/// One color of a palette: its `#rrggbb` value and its 256-color index.
type Pair = (u32, u8);

/// Every field of a palette, in one table so truecolor and 256 stay in step.
struct Colors {
    accent: Pair,
    on_accent: Pair,
    border: Pair,
    border_focused: Pair,
    text: Pair,
    dim: Pair,
    keyword: Pair,
    string: Pair,
    number: Pair,
    comment: Pair,
    identifier: Pair,
    null: Pair,
    selection_bg: Pair,
    cursor_line_bg: Pair,
    search_bg: Pair,
    search_current_bg: Pair,
    placeholder_bg: Pair,
    error: Pair,
    warning: Pair,
    ok: Pair,
    production: Pair,
    tooltip_bg: Pair,
}

/// Dark palette (btop-like). The indices are the original 256-color theme.
const DARK: Colors = Colors {
    accent: (0x56b6c2, 73),
    on_accent: (0x16181d, 234),
    border: (0x585b63, 240),
    border_focused: (0x56b6c2, 73),
    text: (0xd0d4dc, 252),
    dim: (0x8a8f9a, 244),
    keyword: (0x7aa2f7, 111),
    string: (0x9ece6a, 114),
    number: (0xff9e64, 215),
    comment: (0x7c8493, 243),
    identifier: (0xb4d0f5, 153),
    null: (0xe06c9f, 168),
    selection_bg: (0x1f4a7a, 24),
    cursor_line_bg: (0x2a2d36, 236),
    search_bg: (0x5c5a1e, 58),
    search_current_bg: (0xb0602a, 130),
    placeholder_bg: (0x3d414b, 238),
    error: (0xf7768e, 196),
    warning: (0xe0af68, 214),
    ok: (0x9ece6a, 114),
    production: (0xd7263d, 160),
    tooltip_bg: (0x1c202b, 234),
};

/// Light palette, for light terminal backgrounds.
const LIGHT: Colors = Colors {
    accent: (0x0e7490, 30),
    on_accent: (0xffffff, 231),
    border: (0x9aa3ae, 248),
    border_focused: (0x0e7490, 30),
    text: (0x24292f, 235),
    dim: (0x6e7781, 242),
    keyword: (0x0550ae, 25),
    string: (0x1a7f37, 28),
    number: (0xb35900, 130),
    comment: (0x6a737d, 243),
    identifier: (0x24478f, 61),
    null: (0xb3365f, 125),
    selection_bg: (0xb6d4f5, 153),
    cursor_line_bg: (0xeef1f5, 255),
    search_bg: (0xf5e6a0, 229),
    search_current_bg: (0xf2b872, 215),
    placeholder_bg: (0xdde2e8, 253),
    error: (0xcf222e, 160),
    warning: (0x9a6700, 136),
    ok: (0x1a7f37, 28),
    production: (0xc4161c, 124),
    tooltip_bg: (0xf6f8fa, 255),
};

/// `#rrggbb` as a `Color::Rgb`.
fn rgb(hex: u32) -> Color {
    Color::Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// The theme names `[theme] name` accepts.
const NAMES: &str = "dark, light";

/// The values `[theme] colors` accepts.
const COLOR_MODES: &str = "auto, truecolor, 256";

impl Theme {
    /// The color of a token of `kind`, in the editor and in a result's text.
    pub fn token_color(&self, kind: crate::lang::TokenKind) -> Color {
        use crate::lang::TokenKind;
        match kind {
            TokenKind::Keyword => self.keyword,
            TokenKind::Identifier | TokenKind::QuotedIdentifier => self.identifier,
            TokenKind::String => self.string,
            TokenKind::Number => self.number,
            TokenKind::Comment => self.comment,
            TokenKind::Parameter => self.accent,
            _ => self.text,
        }
    }

    /// A built-in palette in `mode`.
    fn builtin(palette: Palette, mode: ColorMode) -> Theme {
        let c = match palette {
            Palette::Dark => &DARK,
            Palette::Light => &LIGHT,
        };
        let pick = |p: Pair| match mode {
            ColorMode::TrueColor => rgb(p.0),
            ColorMode::Indexed256 => Color::Indexed(p.1),
        };
        Theme {
            accent: pick(c.accent),
            on_accent: pick(c.on_accent),
            border: pick(c.border),
            border_focused: pick(c.border_focused),
            text: pick(c.text),
            dim: pick(c.dim),
            keyword: pick(c.keyword),
            string: pick(c.string),
            number: pick(c.number),
            comment: pick(c.comment),
            identifier: pick(c.identifier),
            null: pick(c.null),
            selection_bg: pick(c.selection_bg),
            cursor_line_bg: pick(c.cursor_line_bg),
            search_bg: pick(c.search_bg),
            search_current_bg: pick(c.search_current_bg),
            placeholder_bg: pick(c.placeholder_bg),
            error: pick(c.error),
            warning: pick(c.warning),
            ok: pick(c.ok),
            production: pick(c.production),
            tooltip_bg: pick(c.tooltip_bg),
        }
    }

    /// The field called `name` (one of [`FIELDS`]).
    fn field_mut(&mut self, name: &str) -> Option<&mut Color> {
        Some(match name {
            "accent" => &mut self.accent,
            "on_accent" => &mut self.on_accent,
            "border" => &mut self.border,
            "border_focused" => &mut self.border_focused,
            "text" => &mut self.text,
            "dim" => &mut self.dim,
            "keyword" => &mut self.keyword,
            "string" => &mut self.string,
            "number" => &mut self.number,
            "comment" => &mut self.comment,
            "identifier" => &mut self.identifier,
            "null" => &mut self.null,
            "selection_bg" => &mut self.selection_bg,
            "cursor_line_bg" => &mut self.cursor_line_bg,
            "search_bg" => &mut self.search_bg,
            "search_current_bg" => &mut self.search_current_bg,
            "placeholder_bg" => &mut self.placeholder_bg,
            "error" => &mut self.error,
            "warning" => &mut self.warning,
            "ok" => &mut self.ok,
            "production" => &mut self.production,
            "tooltip_bg" => &mut self.tooltip_bg,
            _ => return None,
        })
    }

    /// Builds the theme from the `[theme]` value of `config.toml` (`None`
    /// when the section is absent) and the detected color mode. Every
    /// problem becomes a warning (already in the current locale) and leaves
    /// that field at its default; the other fields still apply.
    pub fn resolve(table: Option<&toml::Value>, detected: ColorMode) -> (Theme, Vec<String>) {
        let mut warnings = Vec::new();
        let empty = toml::Table::new();
        let table = match table {
            None => &empty,
            Some(toml::Value::Table(t)) => t,
            Some(other) => {
                warnings.push(trf(Msg::ThemeNotATable, &[("value", &other)]));
                &empty
            }
        };
        let mut palette = Palette::Dark;
        let mut mode = detected;
        if let Some(v) = table.get("name") {
            match v.as_str() {
                Some("dark") => {}
                Some("light") => palette = Palette::Light,
                _ => warnings.push(trf(
                    Msg::ThemeBadName,
                    &[("value", &show(v)), ("names", &NAMES)],
                )),
            }
        }
        if let Some(v) = table.get("colors") {
            match v.as_str() {
                Some("auto") => {}
                Some("truecolor") => mode = ColorMode::TrueColor,
                Some("256") => mode = ColorMode::Indexed256,
                _ => warnings.push(trf(
                    Msg::ThemeBadColors,
                    &[("value", &show(v)), ("modes", &COLOR_MODES)],
                )),
            }
        }
        let mut theme = Theme::builtin(palette, mode);
        for (key, v) in table {
            if key == "name" || key == "colors" {
                continue;
            }
            let Some(slot) = theme.field_mut(key) else {
                warnings.push(trf(Msg::ThemeUnknownKey, &[("key", key)]));
                continue;
            };
            match parse_color(v, mode) {
                Some(c) => *slot = c,
                None => warnings.push(trf(
                    Msg::ThemeBadColor,
                    &[("key", key), ("value", &show(v))],
                )),
            }
        }
        (theme, warnings)
    }
}

/// A value as the user wrote it, for messages.
fn show(v: &toml::Value) -> String {
    match v {
        toml::Value::String(s) => format!("\"{s}\""),
        other => other.to_string(),
    }
}

/// `"#rrggbb"` (nearest index in 256 mode) or an integer from 0 to 255.
fn parse_color(v: &toml::Value, mode: ColorMode) -> Option<Color> {
    match v {
        toml::Value::Integer(n) => u8::try_from(*n).ok().map(Color::Indexed),
        toml::Value::String(s) => {
            let hex = s.strip_prefix('#')?;
            if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let n = u32::from_str_radix(hex, 16).ok()?;
            Some(match mode {
                ColorMode::TrueColor => rgb(n),
                ColorMode::Indexed256 => {
                    Color::Indexed(nearest_256((n >> 16) as u8, (n >> 8) as u8, n as u8))
                }
            })
        }
        _ => None,
    }
}

impl Default for Theme {
    /// The dark palette in the 256-color range.
    fn default() -> Self {
        Theme::builtin(Palette::Dark, ColorMode::Indexed256)
    }
}

/// The color of a Nerd Font folder (schemas, folders of Files); the other
/// sets keep the emoji's own colors.
pub fn folder_color() -> Color {
    Color::Rgb(0xe0, 0xaf, 0x68)
}

/// The brand color of an engine's Nerd Font logo; the other sets keep the
/// emoji's own colors.
pub fn engine_color(kind: crate::db::types::DriverKind) -> Option<Color> {
    Some(match kind {
        crate::db::types::DriverKind::Postgres => Color::Rgb(0x6a, 0xa5, 0xdc),
        crate::db::types::DriverKind::Mysql => Color::Rgb(0x5d, 0x87, 0xa1),
        crate::db::types::DriverKind::Mariadb => Color::Rgb(0xc4, 0x9a, 0x6c),
        crate::db::types::DriverKind::Sqlite => Color::Rgb(0x5b, 0xb6, 0xe8),
        crate::db::types::DriverKind::Mongodb => Color::Rgb(0x4f, 0xaa, 0x41),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names of the overridable fields, in `Theme` order.
    const FIELDS: [&str; 22] = [
        "accent",
        "on_accent",
        "border",
        "border_focused",
        "text",
        "dim",
        "keyword",
        "string",
        "number",
        "comment",
        "identifier",
        "null",
        "selection_bg",
        "cursor_line_bg",
        "search_bg",
        "search_current_bg",
        "placeholder_bg",
        "error",
        "warning",
        "ok",
        "production",
        "tooltip_bg",
    ];

    fn table(s: &str) -> toml::Value {
        toml::Value::Table(s.parse().unwrap())
    }

    fn all(t: &Theme) -> [Color; 22] {
        [
            t.accent,
            t.on_accent,
            t.border,
            t.border_focused,
            t.text,
            t.dim,
            t.keyword,
            t.string,
            t.number,
            t.comment,
            t.identifier,
            t.null,
            t.selection_bg,
            t.cursor_line_bg,
            t.search_bg,
            t.search_current_bg,
            t.placeholder_bg,
            t.error,
            t.warning,
            t.ok,
            t.production,
            t.tooltip_bg,
        ]
    }

    #[test]
    fn detect_modes_cases() {
        use ColorMode::*;
        assert_eq!(detect_modes(Some("truecolor"), None), TrueColor);
        assert_eq!(
            detect_modes(Some("24bit"), Some("xterm-256color")),
            TrueColor
        );
        assert_eq!(detect_modes(None, Some("xterm-direct")), TrueColor);
        assert_eq!(detect_modes(None, None), Indexed256);
        assert_eq!(
            detect_modes(Some("yes"), Some("xterm-256color")),
            Indexed256
        );
    }

    #[test]
    fn nearest_256_known_colors() {
        assert_eq!(nearest_256(0, 0, 0), 16);
        assert_eq!(nearest_256(255, 255, 255), 231);
        assert!((232..=255).contains(&nearest_256(0x80, 0x80, 0x80)));
        assert_eq!(nearest_256(255, 0, 0), 196);
        for (r, g, b) in [(1, 0, 0), (3, 3, 3), (0, 0, 9), (20, 10, 5)] {
            assert!(nearest_256(r, g, b) >= 16);
        }
    }

    #[test]
    fn dark_256_is_todays_palette() {
        let t = Theme::builtin(Palette::Dark, ColorMode::Indexed256);
        let want = [
            73, 234, 240, 73, 252, 244, 111, 114, 215, 243, 153, 168, 24, 236, 58, 130, 238, 196,
            214, 114, 160, 234,
        ];
        assert_eq!(all(&t), want.map(Color::Indexed));
        assert_eq!(t, Theme::default());
    }

    #[test]
    fn truecolor_palettes_are_rgb() {
        for p in [Palette::Dark, Palette::Light] {
            for c in all(&Theme::builtin(p, ColorMode::TrueColor)) {
                assert!(matches!(c, Color::Rgb(..)), "{c:?}");
            }
            for c in all(&Theme::builtin(p, ColorMode::Indexed256)) {
                assert!(matches!(c, Color::Indexed(_)), "{c:?}");
            }
        }
    }

    /// Relative luminance (WCAG) of a palette color.
    fn luminance(c: Color) -> f64 {
        let (r, g, b) = match c {
            Color::Rgb(r, g, b) => (r, g, b),
            Color::Indexed(i) => {
                let i = i32::from(i);
                if i >= 232 {
                    let v = (8 + 10 * (i - 232)) as u8;
                    (v, v, v)
                } else {
                    let n = i - 16;
                    (
                        CUBE[(n / 36) as usize] as u8,
                        CUBE[((n / 6) % 6) as usize] as u8,
                        CUBE[(n % 6) as usize] as u8,
                    )
                }
            }
            other => panic!("unexpected {other:?}"),
        };
        let lin = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    }

    #[test]
    fn light_has_contrast() {
        for mode in [ColorMode::TrueColor, ColorMode::Indexed256] {
            let t = Theme::builtin(Palette::Light, mode);
            for bg in [t.selection_bg, t.cursor_line_bg] {
                let d = (luminance(t.text) - luminance(bg)).abs();
                assert!(d >= 0.4, "{mode:?} {bg:?}: {d}");
            }
        }
    }

    #[test]
    fn overrides() {
        crate::i18n::init(crate::i18n::Locale::En);
        let dark_tc = Theme::builtin(Palette::Dark, ColorMode::TrueColor);
        let dark_256 = Theme::default();

        let t = table("keyword = \"#7aa2f7\"");
        let (th, w) = Theme::resolve(Some(&t), ColorMode::TrueColor);
        assert!(w.is_empty());
        assert_eq!(th.keyword, Color::Rgb(0x7a, 0xa2, 0xf7));
        let (th, w) = Theme::resolve(Some(&t), ColorMode::Indexed256);
        assert!(w.is_empty());
        assert_eq!(th.keyword, Color::Indexed(nearest_256(0x7a, 0xa2, 0xf7)));

        let t = table("keyword = 111");
        for mode in [ColorMode::TrueColor, ColorMode::Indexed256] {
            let (th, w) = Theme::resolve(Some(&t), mode);
            assert!(w.is_empty());
            assert_eq!(th.keyword, Color::Indexed(111));
        }

        let (th, w) = Theme::resolve(Some(&table("keyword = \"azul\"")), ColorMode::Indexed256);
        assert_eq!(w.len(), 1);
        assert!(w[0].contains("keyword"), "{w:?}");
        assert_eq!(th, dark_256);
        let (th, w) = Theme::resolve(Some(&table("keyword = 300")), ColorMode::Indexed256);
        assert_eq!((w.len(), th), (1, dark_256));

        let (th, w) = Theme::resolve(Some(&table("foo = \"#000000\"")), ColorMode::Indexed256);
        assert_eq!((w.len(), th), (1, dark_256));
        assert!(w[0].contains("foo"));

        let (th, w) = Theme::resolve(Some(&table("name = \"solarized\"")), ColorMode::TrueColor);
        assert_eq!((w.len(), th), (1, dark_tc));

        let (th, w) = Theme::resolve(Some(&table("colors = \"16\"")), ColorMode::TrueColor);
        assert_eq!((w.len(), th), (1, dark_tc));

        // `colors` forces the mode; `name` picks the palette; a bad field
        // does not spoil the others.
        let t = table("name = \"light\"\ncolors = \"256\"\nbad = 1\nkeyword = \"x\"\nstring = 2");
        let (th, w) = Theme::resolve(Some(&t), ColorMode::TrueColor);
        assert_eq!(w.len(), 2);
        assert_eq!(th.string, Color::Indexed(2));
        assert_eq!(
            th.text,
            Theme::builtin(Palette::Light, ColorMode::Indexed256).text
        );

        let (th, w) = Theme::resolve(None, ColorMode::TrueColor);
        assert_eq!((w.len(), th), (0, dark_tc));
        let (_, w) = Theme::resolve(Some(&toml::Value::Integer(3)), ColorMode::TrueColor);
        assert_eq!(w.len(), 1);
    }

    #[test]
    fn fields_list_matches_theme() {
        let mut t = Theme::default();
        for f in FIELDS {
            assert!(t.field_mut(f).is_some(), "{f}");
        }
    }

    #[test]
    fn default_theme_focus_uses_accent() {
        let t = Theme::default();
        assert_eq!(t.border_focused, t.accent);
        assert_ne!(t.border, t.border_focused);
        assert_ne!(t.keyword, t.string);
        for p in [Palette::Dark, Palette::Light] {
            for mode in [ColorMode::TrueColor, ColorMode::Indexed256] {
                let t = Theme::builtin(p, mode);
                for bg in [t.search_bg, t.search_current_bg] {
                    assert_ne!(bg, t.selection_bg);
                    assert_ne!(bg, t.cursor_line_bg);
                }
                assert_ne!(t.search_bg, t.search_current_bg);
            }
        }
    }

    /// Files that may name `Color::` besides `src/ui/theme.rs`: none.
    const COLOR_EXCEPTIONS: [&str; 0] = [];

    fn rs_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                rs_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    #[test]
    fn no_color_outside_theme() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rs_files(&src, &mut files);
        assert!(files.len() > 20);
        let mut offenders = Vec::new();
        for f in files {
            let rel = f
                .strip_prefix(&src)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if rel == "ui/theme.rs" || COLOR_EXCEPTIONS.contains(&rel.as_str()) {
                continue;
            }
            let text = std::fs::read_to_string(&f).unwrap();
            if text.contains("Color::") {
                offenders.push(rel);
            }
        }
        assert!(
            offenders.is_empty(),
            "Color:: outside theme.rs: {offenders:?}"
        );
    }
}
