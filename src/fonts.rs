//! Font discovery shared by the GUI and the framebuffer terminal renderer.

use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};

#[derive(Clone, Copy, Debug)]
pub enum FontRole {
    Cjk,
    Symbols,
    Icons,
}

#[derive(Debug)]
pub struct LoadedFont {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
    pub collection_index: u32,
}

#[derive(Clone, Debug, Default)]
pub struct FontLoadReport {
    pub cjk: Option<PathBuf>,
    pub symbols: Option<PathBuf>,
    pub icons: Option<PathBuf>,
}

pub fn install_gui_fonts(context: &egui::Context) -> FontLoadReport {
    let mut definitions = FontDefinitions::default();
    let mut report = FontLoadReport::default();

    if let Some(loaded) = load_font(FontRole::Icons) {
        report.icons = Some(loaded.path.clone());
        install_fallback(&mut definitions, "elterm-icons", loaded);
    }
    if let Some(loaded) = load_font(FontRole::Symbols) {
        report.symbols = Some(loaded.path.clone());
        install_fallback(&mut definitions, "elterm-symbols", loaded);
    }
    if let Some(loaded) = load_font(FontRole::Cjk) {
        report.cjk = Some(loaded.path.clone());
        install_fallback(&mut definitions, "elterm-cjk", loaded);
    }

    context.set_fonts(definitions);
    report
}

pub fn load_font(role: FontRole) -> Option<LoadedFont> {
    font_candidates(role).into_iter().find_map(|candidate| {
        fs::read(&candidate.path).ok().map(|bytes| LoadedFont {
            path: candidate.path,
            bytes,
            collection_index: candidate.collection_index,
        })
    })
}

fn install_fallback(definitions: &mut FontDefinitions, name: &str, loaded: LoadedFont) {
    let mut data = FontData::from_owned(loaded.bytes);
    data.index = loaded.collection_index;
    definitions
        .font_data
        .insert(name.to_owned(), Arc::new(data));

    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        if let Some(fallbacks) = definitions.families.get_mut(&family) {
            fallbacks.push(name.to_owned());
        }
    }
}

#[derive(Debug)]
struct FontCandidate {
    path: PathBuf,
    collection_index: u32,
}

impl FontCandidate {
    fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            collection_index: 0,
        }
    }
}

fn font_candidates(role: FontRole) -> Vec<FontCandidate> {
    let manifest_assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/fonts");
    let mut candidates = Vec::new();

    let environment_name = match role {
        FontRole::Cjk => "ELTERM_CJK_FONT",
        FontRole::Symbols => "ELTERM_SYMBOL_FONT",
        FontRole::Icons => "ELTERM_ICON_FONT",
    };
    if let Some(path) = env::var_os(environment_name) {
        candidates.push(FontCandidate::new(path));
    }

    match role {
        FontRole::Cjk => {
            candidates.extend([
                FontCandidate::new(manifest_assets.join("NotoSansCJK-Regular.ttc")),
                FontCandidate::new(manifest_assets.join("NotoSansJP-Regular.ttf")),
                FontCandidate::new("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc"),
                FontCandidate::new("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"),
                FontCandidate::new("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc"),
                FontCandidate::new("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc"),
                FontCandidate::new("/System/Library/Fonts/ヒラギノ丸ゴ ProN W4.ttc"),
            ]);
            append_windows_fonts(&mut candidates, &["YuGothR.ttc", "meiryo.ttc", "msyh.ttc"]);
        }
        FontRole::Symbols => {
            candidates.extend([
                FontCandidate::new(manifest_assets.join("NotoSansSymbols2-Regular.ttf")),
                FontCandidate::new("/usr/share/fonts/noto/NotoSansSymbols2-Regular.ttf"),
                FontCandidate::new("/usr/share/fonts/truetype/noto/NotoSansSymbols2-Regular.ttf"),
                FontCandidate::new("/System/Library/Fonts/Apple Symbols.ttf"),
            ]);
            append_windows_fonts(&mut candidates, &["seguisym.ttf", "segmdl2.ttf"]);
        }
        FontRole::Icons => {
            candidates.extend([
                FontCandidate::new(manifest_assets.join("SymbolsNerdFontMono-Regular.ttf")),
                FontCandidate::new(manifest_assets.join("NerdFont-Regular.ttf")),
                FontCandidate::new("/usr/share/fonts/TTF/SymbolsNerdFontMono-Regular.ttf"),
                FontCandidate::new(
                    "/usr/share/fonts/truetype/nerd-fonts/SymbolsNerdFontMono-Regular.ttf",
                ),
                FontCandidate::new(
                    "/usr/share/fonts/truetype/nerd-fonts/Symbols-2048-em Nerd Font Complete.ttf",
                ),
                FontCandidate::new("/usr/share/fonts/OTF/AtkynsonMonoNerdFont-Regular.otf"),
            ]);
            append_windows_fonts(
                &mut candidates,
                &[
                    "SymbolsNerdFontMono-Regular.ttf",
                    "CaskaydiaCoveNerdFont-Regular.ttf",
                ],
            );
        }
    }

    candidates
}

fn append_windows_fonts(candidates: &mut Vec<FontCandidate>, names: &[&str]) {
    if let Some(windows_directory) = env::var_os("WINDIR") {
        let fonts = PathBuf::from(windows_directory).join("Fonts");
        candidates.extend(
            names
                .iter()
                .map(|name| FontCandidate::new(fonts.join(name))),
        );
    }
}
