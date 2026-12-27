//! How PhpStorm draws a project: a rounded square with the project's initials
//! on one of nine colour gradients (or the project's own `.idea/icon.svg`),
//! and the same colour fading out along the left of the title bar.
//!
//! A project gets the next colour in the cycle the first time it is shown and
//! keeps it; "Change Project Color" picks another. Colours and the "Show
//! Project Gradient" switch live in the key-value store.

use std::path::{Path, PathBuf};

use collections::HashMap;
use db::kvp::KeyValueStore;
use gpui::{
    AnyElement, App, AppContext as _, Background, FontWeight, Global, Hsla, Pixels, img,
    linear_color_stop, linear_gradient, prelude::*, px, rgb,
};
use theme::ActiveTheme as _;
use ui::prelude::*;
use util::ResultExt as _;

const NAMESPACE: &str = "vega_project_colors";
const LAST_INDEX: &str = "__last_index";
const GRADIENT: &str = "__show_gradient";

pub(crate) struct Swatch {
    pub name: &'static str,
    start: u32,
    end: u32,
}

/// PhpStorm's `RecentProject.ColorN` palette (New UI dark).
pub(crate) const PALETTE: [Swatch; 9] = [
    swatch("Amber", 0xE08855, 0xE9806F),
    swatch("Rust", 0xB08B14, 0xBB7F19),
    swatch("Olive", 0xA1A359, 0x87AA59),
    swatch("Sky", 0x3B92B8, 0x6183EC),
    swatch("Cobalt", 0x3574F0, 0x7A64F0),
    swatch("Plum", 0xC84D8F, 0xA956CF),
    swatch("Violet", 0x955AE0, 0xA84DE0),
    swatch("Ocean", 0x24A394, 0x279CCD),
    swatch("Grass", 0x5FAD65, 0x3D968B),
];

/// The order of "Change Project Color": Amber, Rust, Olive, Grass, Ocean,
/// Sky, Cobalt, Violet, Plum.
pub(crate) const MENU_ORDER: [usize; 9] = [0, 1, 2, 8, 7, 3, 4, 6, 5];

const fn swatch(name: &'static str, start: u32, end: u32) -> Swatch {
    Swatch { name, start, end }
}

#[derive(Default)]
struct Looks {
    colors: HashMap<String, Option<usize>>,
    icons: HashMap<(PathBuf, bool), Option<PathBuf>>,
    gradient: Option<bool>,
}

impl Global for Looks {}

fn read(key: &str, cx: &App) -> Option<String> {
    KeyValueStore::global(cx)
        .scoped(NAMESPACE)
        .read(key)
        .log_err()
        .flatten()
}

fn write(key: &str, value: String, cx: &App) {
    let store = KeyValueStore::global(cx);
    let key = key.to_string();
    cx.background_spawn(async move {
        store.scoped(NAMESPACE).write(key, value).await.log_err();
    })
    .detach();
}

/// The colour saved for the project, if it has one.
fn saved_color(key: &str, cx: &mut App) -> Option<usize> {
    if let Some(saved) = cx.default_global::<Looks>().colors.get(key) {
        return *saved;
    }
    let saved = read(key, cx)
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|ix| *ix < PALETTE.len());
    cx.default_global::<Looks>()
        .colors
        .insert(key.to_string(), saved);
    saved
}

/// The project's colour; a project seen for the first time takes the next one
/// in the cycle, as in PhpStorm.
pub(crate) fn assign_color(key: &str, cx: &mut App) -> usize {
    if let Some(ix) = saved_color(key, cx) {
        return ix;
    }
    let last = read(LAST_INDEX, cx)
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or_else(|| fallback_color(key));
    let ix = (last + 1) % PALETTE.len();
    set_color(key, ix, cx);
    write(LAST_INDEX, ix.to_string(), cx);
    ix
}

/// The colour to draw a project in without giving it one (recent projects).
pub(crate) fn color(key: &str, cx: &mut App) -> usize {
    saved_color(key, cx).unwrap_or_else(|| fallback_color(key))
}

fn fallback_color(key: &str) -> usize {
    let hash = key.bytes().fold(0usize, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(byte as usize)
    });
    hash % PALETTE.len()
}

pub(crate) fn set_color(key: &str, ix: usize, cx: &mut App) {
    cx.default_global::<Looks>()
        .colors
        .insert(key.to_string(), Some(ix));
    write(key, ix.to_string(), cx);
}

pub(crate) fn gradient_shown(cx: &mut App) -> bool {
    if let Some(shown) = cx.default_global::<Looks>().gradient {
        return shown;
    }
    let shown = read(GRADIENT, cx).is_none_or(|value| value != "false");
    cx.default_global::<Looks>().gradient = Some(shown);
    shown
}

pub(crate) fn set_gradient_shown(shown: bool, cx: &mut App) {
    cx.default_global::<Looks>().gradient = Some(shown);
    write(GRADIENT, shown.to_string(), cx);
}

const ICON_FILES: [&str; 4] = ["icon_dark.svg", "icon_dark.png", "icon.svg", "icon.png"];

/// The project's own icon, looked up in `.idea/` the way PhpStorm does:
/// `icon_dark.svg`, `icon_dark.png` (dark themes only), `icon.svg`, `icon.png`.
pub(crate) fn custom_icon(root: &Path, dark: bool, cx: &mut App) -> Option<PathBuf> {
    let cache_key = (root.to_path_buf(), dark);
    if let Some(found) = cx.default_global::<Looks>().icons.get(&cache_key) {
        return found.clone();
    }
    let idea = root.join(".idea");
    let found = ICON_FILES
        .iter()
        .filter(|name| dark || !name.starts_with("icon_dark"))
        .map(|name| idea.join(name))
        .find(|path| path.is_file());
    cx.default_global::<Looks>()
        .icons
        .insert(cache_key, found.clone());
    found
}

/// The icon files in `.idea/` that "Remove Custom Project Icon" deletes.
pub(crate) fn custom_icon_files(root: &Path) -> Vec<PathBuf> {
    let idea = root.join(".idea");
    ICON_FILES
        .iter()
        .map(|name| idea.join(name))
        .filter(|path| path.is_file())
        .collect()
}

pub(crate) fn forget_icons(cx: &mut App) {
    cx.default_global::<Looks>().icons.clear();
}

/// PhpStorm's `AvatarUtils.initials`: "VegaTheme" → "VT", "vega-deploy-test"
/// → "VT", "my cool app" → "MA", "vega" → "V", "api, web" → "AW".
pub(crate) fn initials(name: &str) -> String {
    if name.contains(',') {
        let joined: String = name
            .split(',')
            .take(2)
            .filter_map(|part| part.trim().chars().next())
            .collect();
        if !joined.is_empty() {
            return joined.to_uppercase();
        }
    }

    let word: String = name
        .trim_start_matches(|c: char| !c.is_alphabetic())
        .chars()
        .take_while(|c| c.is_alphanumeric())
        .collect();
    let camel: String = word
        .chars()
        .enumerate()
        .filter(|(ix, c)| *ix == 0 || c.is_uppercase())
        .map(|(_, c)| c)
        .take(2)
        .collect::<String>()
        .to_uppercase();
    if camel.chars().count() == 2 {
        return camel;
    }

    let cleaned: String = name.chars().filter(|c| (*c as u32) < 0x10000).collect();
    let cleaned = cleaned.trim();
    let separators: [&[char]; 6] = [&[' '], &[','], &['-'], &['_'], &['.'], &['`', '\'', '"']];
    for separator in separators {
        let parts: Vec<String> = cleaned
            .split(separator)
            .map(|part| part.chars().filter(|c| c.is_alphanumeric()).collect())
            .filter(|part: &String| !part.is_empty())
            .collect();
        if let [first, .., last] = &parts[..] {
            let pair: String = first.chars().take(1).chain(last.chars().take(1)).collect();
            return pair.to_uppercase();
        }
    }
    if camel.is_empty() {
        name.chars().take(1).collect::<String>().to_uppercase()
    } else {
        camel
    }
}

fn hsla(color: u32) -> Hsla {
    rgb(color).into()
}

pub(crate) fn swatch_square(ix: usize, size: Pixels) -> AnyElement {
    let swatch = &PALETTE[ix];
    div()
        .flex_none()
        .size(size)
        .rounded(size * 0.3)
        .bg(linear_gradient(
            45.,
            linear_color_stop(hsla(swatch.end), 0.),
            linear_color_stop(hsla(swatch.start), 1.),
        ))
        .into_any_element()
}

/// The project icon: the custom one if the project has it, otherwise white
/// initials on the project's gradient (grey when the project is missing).
pub(crate) fn avatar(
    name: &str,
    color: usize,
    root: Option<&Path>,
    size: Pixels,
    cx: &mut App,
) -> AnyElement {
    let dark = !cx.theme().appearance().is_light();
    if let Some(icon) = root.and_then(|root| custom_icon(root, dark, cx)) {
        return img(icon).flex_none().size(size).into_any_element();
    }
    let swatch = &PALETTE[color % PALETTE.len()];
    div()
        .flex_none()
        .size(size)
        .rounded(size * 0.4)
        .bg(linear_gradient(
            45.,
            linear_color_stop(hsla(swatch.end), 0.),
            linear_color_stop(hsla(swatch.start), 1.),
        ))
        .flex()
        .items_center()
        .justify_center()
        .text_size(size * 0.5)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(gpui::white())
        .child(initials(name))
        .into_any_element()
}

/// The project colour fading out from the left of the title bar ("Show
/// Project Gradient").
///
/// PhpStorm uses fixed dark colours made for its own `#2B2D30` bar. On a
/// theme with a lighter bar those are as dark as the bar and can't be seen, so
/// the avatar's colour is laid over the bar instead; at 40% it comes out close
/// to PhpStorm's colours on a PhpStorm-like bar.
pub(crate) fn toolbar_gradient(color: usize, cx: &App) -> Background {
    let swatch = &PALETTE[color % PALETTE.len()];
    let opacity = if cx.theme().appearance().is_light() {
        0.22
    } else {
        0.4
    };
    let tint = hsla(swatch.start).opacity(opacity);
    linear_gradient(
        90.,
        linear_color_stop(tint, 0.),
        linear_color_stop(tint.opacity(0.), 1.),
    )
}

pub(crate) const TITLE_BAR_GRADIENT_WIDTH: Pixels = px(520.);

#[cfg(test)]
mod tests {
    use super::initials;

    #[test]
    fn initials_like_phpstorm() {
        for (name, expected) in [
            ("VegaTheme", "VT"),
            ("PhpStorm", "PS"),
            ("vega-deploy-test", "VT"),
            ("my cool app", "MA"),
            ("vega", "V"),
            ("api, web", "AW"),
            ("snake_case_name", "SN"),
            ("2024 report", "2R"),
            ("", ""),
        ] {
            assert_eq!(initials(name), expected, "{name:?}");
        }
    }
}
