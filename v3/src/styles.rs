//! Свой стиль: цвета, скругление и шрифт поверх выбранной темы.
//! Настраивается в приложении; файлами .json в папке themes стилем можно поделиться.

use crate::notify::Kind;
use crate::{AppWindow, Backend, Theme};
use serde::{Deserialize, Serialize};
use slint::{Color, ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const BASES: [&str; 6] = ["m3e", "warm", "mono", "classic", "lite", "wave"];

/// Свой стиль в настройках интерфейса (ui-v3.json).
#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
pub struct Custom {
    pub enabled: bool,
    /// имя цвета темы -> 0xAARRGGBB
    pub colors: BTreeMap<String, u32>,
    /// 0 - как в теме
    pub radius: f32,
    /// "" - как в теме
    pub font: String,
    /// свой шрифт: файл в папке fonts
    pub font_file: String,
    /// картинки фона: файлы в папке backgrounds
    pub bg_main: String,
    pub bg_panel: String,
    /// затемнение картинок, 0..1; None - по умолчанию
    pub bg_dim: Option<f32>,
    /// шрифт заголовков; "" - как основной
    pub heading_font: String,
    /// масштаб надписей; None - 1
    pub text_scale: Option<f32>,
    /// толщина обводки карточек в px; None - как в теме
    pub card_border: Option<f32>,
    /// круглые кнопки; None - как в теме
    pub pill_buttons: Option<bool>,
    /// откуда стиль: "preset:<id>" или "file:<имя файла>"; "" - собран вручную
    pub source: String,
}

thread_local! {
    /// Файлы шрифта и картинок: их нет в Theme, а сохранять в настройки нужно.
    static FILES: std::cell::RefCell<(String, String, String)> = Default::default();
    /// Откуда включённый стиль (Custom::source) и акцент, от которого посчитано "Сияние".
    static SOURCE: std::cell::RefCell<(String, u32)> = Default::default();
    static WATCH: std::cell::RefCell<Option<slint::Timer>> = const { std::cell::RefCell::new(None) };
}

/// Файл стиля: то же самое плюс тема, светлая/тёмная и акцент.
/// Незнакомое поле - ошибка: так видна опечатка, и чужой JSON не сойдёт за стиль.
#[derive(Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct StyleFile {
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    base: Option<String>,
    /// с какими темами стиль работает: только эти или все, кроме этих
    #[serde(skip_serializing_if = "Vec::is_empty")]
    include: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    exclude: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dark: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    accent: Option<String>,
    colors: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    radius: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    font: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    heading_font: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text_scale: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    card_border: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pill_buttons: Option<bool>,
    /// картинки фона: ссылка https (скачивается при установке) или файл в папке backgrounds
    #[serde(skip_serializing_if = "Option::is_none")]
    bg_main: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bg_panel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bg_dim: Option<f32>,
    /// фон-градиент вместо картинки: рисуется самим приложением
    #[serde(skip_serializing_if = "Option::is_none")]
    gradient: Option<Gradient>,
    #[serde(skip_serializing_if = "Option::is_none")]
    panel_gradient: Option<Gradient>,
}

/// 2-4 цвета: сверху вниз, или с glow - первый цвет фон, остальные пятна света.
#[derive(Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Gradient {
    colors: Vec<String>,
    glow: bool,
}

/// Готовые стили: (id, файл). "Сияние" перекрашивается под акцент.
const PRESETS: [(&str, &str); 4] = [
    ("m3e-plus", include_str!("../themes/m3e-plus.json")),
    ("glow", include_str!("../themes/emerald.json")),
    ("luna", include_str!("../themes/luna.json")),
    ("xp", include_str!("../themes/xp.json")),
];
const GLOW: &str = "preset:glow";
/// зелёный из списка акцентов: при нём "Сияние" - ровно прежний Изумруд
const GLOW_GREEN: u32 = 0xff2f_b38c;

fn presets() -> Vec<(&'static str, StyleFile)> {
    PRESETS
        .iter()
        .filter_map(|(id, t)| Some((*id, serde_json::from_str(t).ok()?)))
        .collect()
}

fn hsv(c: Color) -> (f32, f32, f32) {
    let (r, g, b) = (
        c.red() as f32 / 255.0,
        c.green() as f32 / 255.0,
        c.blue() as f32 / 255.0,
    );
    let max = r.max(g).max(b);
    let d = max - r.min(g).min(b);
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h, if max == 0.0 { 0.0 } else { d / max }, max)
}

fn from_hsv(h: f32, s: f32, v: f32) -> String {
    let h = h.rem_euclid(360.0) / 60.0;
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    let to = |f: f32| ((f + m) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", to(r), to(g), to(b))
}

/// Главный цвет "Сияния": тёмные оттенки (синий, фиолетовый) тонут в пятнах фона,
/// поэтому светлеем, пока яркость не дотянет до зелёного Изумруда.
fn bright_enough(h: f32, s: f32) -> String {
    let lum = |c: &str| {
        let c = parse(c).unwrap_or_default();
        0.2126 * c.red() as f32 + 0.7152 * c.green() as f32 + 0.0722 * c.blue() as f32
    };
    let mut s = s;
    let mut c = from_hsv(h, s, 1.0);
    while lum(&c) < 150.0 && s > 0.2 {
        s -= 0.05;
        c = from_hsv(h, s, 1.0);
    }
    c
}

/// "Сияние": прежний Изумруд, но фон, главный цвет и пятна света - от акцента.
/// Пятна сдвинуты по оттенку так же, как у Изумруда относительно его зелёного.
fn glow(mut f: StyleFile, accent: Color) -> StyleFile {
    f.accent = None;
    if accent.as_argb_encoded() == GLOW_GREEN {
        return f;
    }
    let (h, s, _) = hsv(accent);
    let s = s.clamp(0.55, 0.8);
    let mix = |base: Color, k: f32| {
        let m = |a: u8, b: u8| (a as f32 * k + b as f32 * (1.0 - k)).round() as u8;
        format!(
            "#{:02x}{:02x}{:02x}",
            m(accent.red(), base.red()),
            m(accent.green(), base.green()),
            m(accent.blue(), base.blue())
        )
    };
    let primary = bright_enough(h, s);
    f.colors.insert(
        "background".into(),
        mix(Color::from_rgb_u8(10, 10, 11), 0.03),
    );
    f.colors.insert("primary".into(), primary);
    f.colors.insert("on-primary".into(), from_hsv(h, s, 0.1));
    f.gradient = Some(Gradient {
        colors: vec![
            mix(Color::from_rgb_u8(5, 5, 5), 0.05),
            from_hsv(h + 50.0, 0.85, 0.48),
            from_hsv(h - 10.0, 0.8, 0.6),
            from_hsv(h + 80.0, 0.92, 0.56),
        ],
        glow: true,
    });
    f
}

/// Цвета темы, которые можно задать: имя в файле и поля Theme (задан ли, значение).
macro_rules! colors {
    ($($k:literal => $sh:ident $sc:ident $gh:ident $gc:ident),* $(,)?) => {
        fn set_color(t: &Theme, key: &str, v: Option<Color>) {
            match key {
                $($k => {
                    if let Some(v) = v {
                        t.$sc(v);
                    }
                    t.$sh(v.is_some());
                })*
                _ => {}
            }
        }

        fn custom_colors(t: &Theme) -> BTreeMap<String, u32> {
            let mut m = BTreeMap::new();
            $(if t.$gh() {
                m.insert($k.to_string(), t.$gc().as_argb_encoded());
            })*
            m
        }

        const KEYS: &[&str] = &[$($k),*];
    };
}

colors!(
    "background" => set_h_background set_c_background get_h_background get_c_background,
    "surface" => set_h_surface set_c_surface get_h_surface get_c_surface,
    "surface-high" => set_h_surface_high set_c_surface_high get_h_surface_high get_c_surface_high,
    "on-surface" => set_h_on_surface set_c_on_surface get_h_on_surface get_c_on_surface,
    "on-surface-variant" => set_h_on_surface_variant set_c_on_surface_variant get_h_on_surface_variant get_c_on_surface_variant,
    "outline" => set_h_outline set_c_outline get_h_outline get_c_outline,
    "primary" => set_h_primary set_c_primary get_h_primary get_c_primary,
    "on-primary" => set_h_on_primary set_c_on_primary get_h_on_primary get_c_on_primary,
    "primary-container" => set_h_primary_container set_c_primary_container get_h_primary_container get_c_primary_container,
    "on-primary-container" => set_h_on_primary_container set_c_on_primary_container get_h_on_primary_container get_c_on_primary_container,
    "success" => set_h_success set_c_success get_h_success get_c_success,
    "error" => set_h_error set_c_error get_h_error get_c_error,
);

/// Записать свой стиль в Theme.
pub fn apply(ui: &AppWindow, c: &Custom) {
    let t = ui.global::<Theme>();
    for k in KEYS {
        set_color(
            &t,
            k,
            c.colors.get(*k).map(|v| Color::from_argb_encoded(*v)),
        );
    }
    t.set_c_radius(c.radius.max(0.0));
    t.set_c_font(c.font.as_str().into());
    t.set_c_heading_font(c.heading_font.as_str().into());
    t.set_c_text_scale(c.text_scale.unwrap_or(1.0).clamp(0.8, 1.4));
    t.set_c_card_border(c.card_border.map_or(-1.0, |b| b.clamp(0.0, 4.0)));
    t.set_c_pill(c.pill_buttons.map_or(-1, i32::from));
    t.set_custom(c.enabled);
}

/// Шрифт, картинки и затемнение - при запуске.
fn apply_files(ui: &AppWindow, c: &Custom) {
    if !c.font_file.is_empty() {
        match register_font(&fonts_dir().join(&c.font_file)) {
            Ok(name) => ui.global::<Backend>().set_font_file(name.into()),
            Err(e) => {
                crate::notify::toast(ui, Kind::Error, format!("Свой шрифт не загрузился: {e}"))
            }
        }
    }
    let t = ui.global::<Theme>();
    t.set_bg_main(load_image(&c.bg_main));
    t.set_bg_panel(load_image(&c.bg_panel));
    t.set_bg_dim(c.bg_dim.unwrap_or(0.4).clamp(0.0, 1.0));
    FILES.with(|f| *f.borrow_mut() = (c.font_file.clone(), c.bg_main.clone(), c.bg_panel.clone()));
    SOURCE.with(|s| {
        *s.borrow_mut() = (
            c.source.clone(),
            ui.global::<Theme>().get_accent().as_argb_encoded(),
        )
    });
}

fn fonts_dir() -> PathBuf {
    crate::backend::data_dir().join("fonts")
}

fn bg_dir() -> PathBuf {
    crate::backend::data_dir().join("backgrounds")
}

fn load_image(file: &str) -> slint::Image {
    if file.is_empty() {
        return slint::Image::default();
    }
    slint::Image::load_from_path(&bg_dir().join(file)).unwrap_or_default()
}

/// Регистрирует шрифт в Slint; возвращает имя семейства для font-family.
fn register_font(path: &Path) -> Result<String, String> {
    use slint::fontique_011::fontique;
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut coll = slint::fontique_011::shared_collection();
    let fonts = coll.register_fonts(fontique::Blob::new(std::sync::Arc::new(data)), None);
    let (id, _) = fonts.first().ok_or("это не файл шрифта")?;
    coll.family_name(*id)
        .map(str::to_string)
        .ok_or_else(|| "у шрифта нет названия".into())
}

/// Копия выбранного файла в папку данных: исходный могут удалить или переместить.
fn copy_in(src: &Path, dir: &Path, name: &str) -> Result<String, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let ext = src
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let file = format!("{name}.{ext}");
    // прежняя картинка могла быть другого формата
    for old in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if old.path().file_stem().is_some_and(|s| s == name) {
            let _ = std::fs::remove_file(old.path());
        }
    }
    std::fs::copy(src, dir.join(&file)).map_err(|e| e.to_string())?;
    Ok(file)
}

/// Прочитать свой стиль из Theme (для сохранения настроек).
pub fn read(ui: &AppWindow) -> Custom {
    let t = ui.global::<Theme>();
    let (font_file, bg_main, bg_panel) = FILES.with(|f| f.borrow().clone());
    Custom {
        enabled: t.get_custom(),
        colors: custom_colors(&t),
        radius: t.get_c_radius(),
        font: t.get_c_font().into(),
        font_file,
        bg_main,
        bg_panel,
        bg_dim: Some(t.get_bg_dim()),
        heading_font: t.get_c_heading_font().into(),
        text_scale: Some(t.get_c_text_scale()).filter(|v| (*v - 1.0).abs() > 0.01),
        card_border: Some(t.get_c_card_border()).filter(|v| *v >= 0.0),
        pill_buttons: match t.get_c_pill() {
            -1 => None,
            v => Some(v == 1),
        },
        source: SOURCE.with(|s| s.borrow().0.clone()),
    }
}

pub fn dir() -> PathBuf {
    crate::backend::data_dir().join("themes")
}

fn files() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    v.sort();
    v
}

fn hex(c: Color) -> String {
    let v = c.as_argb_encoded();
    if v >> 24 == 0xff {
        format!("#{:06x}", v & 0xff_ffff)
    } else {
        format!("#{:08x}", v.rotate_left(8))
    }
}

/// "#rrggbb" или "#rrggbbaa"
fn parse(s: &str) -> Option<Color> {
    let h = s.trim().trim_start_matches('#');
    let v = u32::from_str_radix(h, 16).ok()?;
    match h.len() {
        6 => Some(Color::from_argb_encoded(0xff00_0000 | v)),
        8 => Some(Color::from_argb_encoded(v.rotate_right(8))),
        _ => None,
    }
}

fn load_file(p: &Path) -> Result<StyleFile, String> {
    let text = std::fs::read_to_string(p).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

fn file_title(p: &Path) -> String {
    load_file(p)
        .ok()
        .map(|f| f.name)
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| p.file_stem().unwrap_or_default().to_string_lossy().into())
}

impl StyleFile {
    fn allows(&self, theme: &str) -> bool {
        let has = |v: &[String]| v.iter().any(|x| x.eq_ignore_ascii_case(theme));
        (self.include.is_empty() || has(&self.include)) && !has(&self.exclude)
    }
}

/// Стиль по Custom::source: "preset:<id>" или "file:<имя>".
fn style_of(source: &str) -> Option<StyleFile> {
    if let Some(id) = source.strip_prefix("preset:") {
        return presets()
            .into_iter()
            .find(|(x, _)| *x == id)
            .map(|(_, f)| f);
    }
    load_file(&dir().join(source.strip_prefix("file:")?)).ok()
}

fn refresh(ui: &AppWindow) {
    let files = files();
    let names: Vec<SharedString> = files.iter().map(|p| file_title(p).into()).collect();
    let b = ui.global::<Backend>();
    if names != b.get_style_files().iter().collect::<Vec<_>>() {
        b.set_style_files(ModelRc::new(VecModel::from(names)));
    }
    let names: Vec<SharedString> = presets().into_iter().map(|(_, f)| f.name.into()).collect();
    b.set_style_presets(ModelRc::new(VecModel::from(names)));
    let source = SOURCE.with(|s| s.borrow().0.clone());
    let allowed: Vec<bool> = match style_of(&source) {
        Some(f) => BASES.iter().map(|b| f.allows(b)).collect(),
        None => Vec::new(),
    };
    if allowed != b.get_style_themes().iter().collect::<Vec<_>>() {
        b.set_style_themes(ModelRc::new(VecModel::from(allowed)));
    }
    let index = |prefix: &str, keys: Vec<String>| {
        source
            .strip_prefix(prefix)
            .and_then(|k| keys.iter().position(|x| x == k))
            .map_or(-1, |i| i as i32)
    };
    b.set_active_preset(index(
        "preset:",
        PRESETS.iter().map(|(id, _)| id.to_string()).collect(),
    ));
    b.set_active_file(index(
        "file:",
        files
            .iter()
            .map(|p| p.file_name().unwrap_or_default().to_string_lossy().into())
            .collect(),
    ));
}

/// Запомнить, откуда включённый стиль, и подсветить его в списке.
fn set_source(ui: &AppWindow, source: String) {
    let accent = ui.global::<Theme>().get_accent().as_argb_encoded();
    SOURCE.with(|s| *s.borrow_mut() = (source, accent));
    refresh(ui);
}

fn apply_preset(ui: &AppWindow, i: usize) -> Result<String, String> {
    let (id, f) = presets().into_iter().nth(i).ok_or("нет такого стиля")?;
    let name = f.name.clone();
    let f = if id == "glow" {
        glow(f, ui.global::<Theme>().get_accent())
    } else {
        f
    };
    apply_style(ui, f)?;
    set_source(ui, format!("preset:{id}"));
    Ok(name)
}

/// Сменили акцент при включённом "Сиянии" - перекрасить его.
pub fn accent_changed(ui: &AppWindow) {
    let t = ui.global::<Theme>();
    let accent = t.get_accent().as_argb_encoded();
    let (source, was) = SOURCE.with(|s| s.borrow().clone());
    if !t.get_custom() || source != GLOW || accent == was {
        return;
    }
    if let Some(i) = PRESETS
        .iter()
        .position(|(id, _)| format!("preset:{id}") == GLOW)
    {
        let _ = apply_preset(ui, i);
    }
}

/// Добавить стиль из файла: копия в папку стилей, сразу применить.
fn add_file(ui: &AppWindow, src: &Path) -> Result<String, String> {
    let f = load_file(src).map_err(|e| format!("это не файл стиля: {e}"))?;
    validate(&f)?;
    let stem = zust_core::paths::sanitize_file_name(&f.name)
        .or_else(|| zust_core::paths::sanitize_file_name(&src.file_stem()?.to_string_lossy()))
        .unwrap_or_else(|| "Стиль".into());
    let stem: String = stem.chars().take(60).collect();
    std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let file = (1..)
        .map(|i| {
            if i == 1 {
                format!("{stem}.json")
            } else {
                format!("{stem} {i}.json")
            }
        })
        .find(|n| !dir().join(n).exists())
        .unwrap_or_else(|| format!("{stem}.json"));
    std::fs::copy(src, dir().join(&file)).map_err(|e| e.to_string())?;
    load_into(ui, &dir().join(&file))?;
    set_source(ui, format!("file:{file}"));
    Ok(file_title(&dir().join(&file)))
}

/// Стиль из файла: тема, акцент и свои цвета; неизвестные поля - ошибка с понятным текстом.
/// Ошибка в файле стиля - понятным текстом; ничего не применяет.
fn validate(f: &StyleFile) -> Result<(), String> {
    if let Some(b) = &f.base
        && !BASES.iter().any(|x| x.eq_ignore_ascii_case(b))
    {
        return Err(format!("base: нет темы \"{b}\""));
    }
    for (k, v) in [("include", &f.include), ("exclude", &f.exclude)] {
        if let Some(b) = v
            .iter()
            .find(|b| !BASES.iter().any(|x| x.eq_ignore_ascii_case(b)))
        {
            return Err(format!("{k}: нет темы \"{b}\""));
        }
    }
    if BASES.iter().all(|b| !f.allows(b)) {
        return Err("include/exclude: не осталось ни одной темы".into());
    }
    if let Some(b) = &f.base
        && !f.allows(b)
    {
        return Err(format!("base: тема \"{b}\" исключена"));
    }
    if let Some(a) = &f.accent
        && parse(a).is_none()
    {
        return Err(format!("accent: не цвет \"{a}\""));
    }
    for (k, v) in &f.colors {
        if !KEYS.contains(&k.as_str()) {
            return Err(format!("нет такого цвета: \"{k}\""));
        }
        if parse(v).is_none() {
            return Err(format!("{k}: не цвет \"{v}\""));
        }
    }
    for (k, g) in [
        ("gradient", &f.gradient),
        ("panel_gradient", &f.panel_gradient),
    ] {
        let Some(g) = g else { continue };
        if !(2..=4).contains(&g.colors.len()) {
            return Err(format!("{k}: нужно от 2 до 4 цветов"));
        }
        if let Some(c) = g.colors.iter().find(|c| parse(c).is_none()) {
            return Err(format!("{k}: не цвет \"{c}\""));
        }
    }
    Ok(())
}

/// Рисует градиент в PNG в папке картинок; возвращает имя файла.
fn render_gradient(g: &Gradient, slot: &str) -> Result<String, String> {
    let cols: Vec<[f32; 3]> = g
        .colors
        .iter()
        .map(|s| {
            let c = parse(s).unwrap_or_default();
            [c.red() as f32, c.green() as f32, c.blue() as f32]
        })
        .collect();
    let img = crate::gradient::render(&cols, g.glow, 1280, 800);
    std::fs::create_dir_all(bg_dir()).map_err(|e| e.to_string())?;
    // своё имя на каждый градиент: Slint кэширует картинки по пути
    let key = format!("{}{}", g.colors.join(""), g.glow);
    let hash = key.bytes().fold(0x811c_9dc5u32, |h, b| {
        (h ^ b as u32).wrapping_mul(0x0100_0193)
    });
    let prefix = format!("gradient-{slot}-");
    for old in std::fs::read_dir(bg_dir()).into_iter().flatten().flatten() {
        if old.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = std::fs::remove_file(old.path());
        }
    }
    let file = format!("{prefix}{hash:08x}.png");
    img.save(bg_dir().join(&file)).map_err(|e| e.to_string())?;
    Ok(file)
}

fn load_into(ui: &AppWindow, p: &Path) -> Result<(), String> {
    apply_style(ui, load_file(p)?)
}

fn apply_style(ui: &AppWindow, f: StyleFile) -> Result<(), String> {
    validate(&f)?;
    let allowed: Vec<bool> = BASES.iter().map(|b| f.allows(b)).collect();
    let bg_main = match &f.gradient {
        Some(g) => Some(render_gradient(g, "main")?),
        None => f.bg_main,
    };
    let bg_panel = match &f.panel_gradient {
        Some(g) => Some(render_gradient(g, "panel")?),
        None => f.bg_panel,
    };
    let t = ui.global::<Theme>();
    if let Some(b) = &f.base {
        let i = BASES
            .iter()
            .position(|x| x.eq_ignore_ascii_case(b))
            .ok_or(format!("base: нет темы \"{b}\""))?;
        t.set_style(i as i32);
    } else if !allowed
        .get(t.get_style() as usize)
        .copied()
        .unwrap_or(false)
    {
        // текущая тема стилю не подходит - первая подходящая
        if let Some(i) = allowed.iter().position(|a| *a) {
            t.set_style(i as i32);
        }
    }
    if let Some(d) = f.dark {
        t.set_dark(d);
    }
    if let Some(a) = &f.accent {
        t.set_accent(parse(a).ok_or(format!("accent: не цвет \"{a}\""))?);
    }
    let mut colors = BTreeMap::new();
    for (k, v) in &f.colors {
        if !KEYS.contains(&k.as_str()) {
            return Err(format!("нет такого цвета: \"{k}\""));
        }
        let c = parse(v).ok_or(format!("{k}: не цвет \"{v}\""))?;
        colors.insert(k.clone(), c.as_argb_encoded());
    }
    let (font_file, _, _) = FILES.with(|x| x.borrow().clone());
    let custom = Custom {
        enabled: true,
        colors,
        radius: f.radius.unwrap_or(0.0),
        font: f.font.unwrap_or_default(),
        font_file,
        bg_main: bg_main
            .filter(|b| bg_dir().join(b).is_file())
            .unwrap_or_default(),
        bg_panel: bg_panel
            .filter(|b| bg_dir().join(b).is_file())
            .unwrap_or_default(),
        bg_dim: f.bg_dim,
        heading_font: f.heading_font.unwrap_or_default(),
        text_scale: f.text_scale,
        card_border: f.card_border,
        pill_buttons: f.pill_buttons,
        source: String::new(),
    };
    apply(ui, &custom);
    let t = ui.global::<Theme>();
    t.set_bg_main(load_image(&custom.bg_main));
    t.set_bg_panel(load_image(&custom.bg_panel));
    t.set_bg_dim(custom.bg_dim.unwrap_or(0.4).clamp(0.0, 1.0));
    FILES.with(|x| {
        let mut x = x.borrow_mut();
        x.1 = custom.bg_main.clone();
        x.2 = custom.bg_panel.clone();
    });
    Ok(())
}

fn save(ui: &AppWindow) -> Result<PathBuf, String> {
    let t = ui.global::<Theme>();
    let c = read(ui);
    std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let n = (1..)
        .find(|i| !dir().join(format!("Мой стиль {i}.json")).exists())
        .unwrap_or(1);
    let file = StyleFile {
        name: format!("Мой стиль {n}"),
        description: String::new(),
        base: BASES.get(t.get_style() as usize).map(|s| s.to_string()),
        include: Vec::new(),
        exclude: Vec::new(),
        dark: Some(t.get_dark()),
        accent: Some(hex(t.get_accent())),
        colors: c
            .colors
            .iter()
            .map(|(k, v)| (k.clone(), hex(Color::from_argb_encoded(*v))))
            .collect(),
        radius: (c.radius > 0.0).then_some(c.radius),
        font: (!c.font.is_empty()).then_some(c.font),
        heading_font: (!c.heading_font.is_empty()).then_some(c.heading_font),
        text_scale: c.text_scale,
        card_border: c.card_border,
        pill_buttons: c.pill_buttons,
        // картинки - своими файлами; чтобы поделиться, замените их на ссылки https
        bg_main: (!c.bg_main.is_empty()).then_some(c.bg_main),
        bg_panel: (!c.bg_panel.is_empty()).then_some(c.bg_panel),
        bg_dim: c.bg_dim,
        gradient: None,
        panel_gradient: None,
    };
    let path = dir().join(format!("Мой стиль {n}.json"));
    let text = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| e.to_string())?;
    Ok(path)
}

// ---------- установка по ссылке (zust://style?url=...) ----------

const MAX_STYLE: usize = 256 * 1024;
const MAX_IMAGE: usize = 10 * 1024 * 1024;

async fn download(client: &reqwest::Client, url: &str, limit: usize) -> Result<Vec<u8>, String> {
    if !url.starts_with("https://") {
        return Err(format!("только ссылки https: {url}"));
    }
    let res = client
        .get(url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?;
    // и после перенаправлений только https
    if res.url().scheme() != "https" {
        return Err("ссылка перенаправила не на https".into());
    }
    if res.content_length().is_some_and(|n| n as usize > limit) {
        return Err("файл слишком большой".into());
    }
    let bytes = res.bytes().await.map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err("файл слишком большой".into());
    }
    Ok(bytes.to_vec())
}

/// Картинка фона по ссылке → файл в папке backgrounds; только PNG и JPEG.
async fn download_image(client: &reqwest::Client, url: &str, name: &str) -> Result<String, String> {
    let bytes = download(client, url, MAX_IMAGE).await?;
    let ext = if bytes.starts_with(b"\x89PNG") {
        "png"
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "jpg"
    } else {
        return Err("картинка фона - не PNG и не JPEG".into());
    };
    std::fs::create_dir_all(bg_dir()).map_err(|e| e.to_string())?;
    let file = format!("{name}.{ext}");
    std::fs::write(bg_dir().join(&file), bytes).map_err(|e| e.to_string())?;
    Ok(file)
}

/// Скачать стиль и его картинки, проверить и сохранить в папку стилей.
pub async fn install(url: String) -> Result<PathBuf, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    let bytes = download(&client, &url, MAX_STYLE).await?;
    let mut f: StyleFile =
        serde_json::from_slice(&bytes).map_err(|e| format!("это не файл стиля: {e}"))?;
    validate(&f)?;
    let stem = zust_core::paths::sanitize_file_name(&f.name)
        .or_else(|| {
            zust_core::paths::sanitize_file_name(url.rsplit('/').next()?.trim_end_matches(".json"))
        })
        .unwrap_or_else(|| "Стиль".into());
    let stem: String = stem.chars().take(60).collect();
    if f.name.is_empty() {
        f.name = stem.clone();
    }
    // картинки по ссылкам скачиваем; имена файлов из чужого стиля не принимаем
    for (slot, field) in [("main", &mut f.bg_main), ("panel", &mut f.bg_panel)] {
        *field = match field.take() {
            Some(u) if u.starts_with("https://") => {
                Some(download_image(&client, &u, &format!("{stem}-{slot}")).await?)
            }
            _ => None,
        };
    }
    std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let path = dir().join(format!("{stem}.json"));
    let text = serde_json::to_string_pretty(&f).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Стиль установлен - обновить список и сразу применить.
pub fn installed(ui: &AppWindow, path: &Path) -> Result<(), String> {
    load_into(ui, path)?;
    set_source(
        ui,
        format!(
            "file:{}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ),
    );
    ui.global::<Backend>().invoke_settings_changed();
    Ok(())
}

pub fn connect(ui: &AppWindow, custom: &Custom) {
    apply(ui, custom);
    apply_files(ui, custom);
    // "Сияние" считается заново: формула могла поменяться с прошлой версии
    if custom.enabled
        && custom.source == GLOW
        && let Some(i) = PRESETS
            .iter()
            .position(|(id, _)| format!("preset:{id}") == GLOW)
    {
        let _ = apply_preset(ui, i);
    }
    refresh(ui);
    connect_files(ui);
    // файл, положенный в папку стилей, появляется в списке сам
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_secs(3),
        {
            let weak = ui.as_weak();
            move || {
                if let Some(ui) = weak.upgrade() {
                    refresh(&ui);
                }
            }
        },
    );
    WATCH.with(|w| *w.borrow_mut() = Some(timer));
    let b = ui.global::<Backend>();
    b.on_style_add({
        let weak = ui.as_weak();
        move || {
            let weak = weak.clone();
            crate::backend::spawn(async move {
                let Some(f) = rfd::AsyncFileDialog::new()
                    .set_title("Добавить стиль")
                    .add_filter("Стиль Z.UST", &["json"])
                    .pick_file()
                    .await
                else {
                    return;
                };
                let src = f.path().to_path_buf();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    match add_file(&ui, &src) {
                        Ok(name) => crate::notify::toast(
                            &ui,
                            Kind::Ok,
                            format!("Стиль \"{name}\" добавлен"),
                        ),
                        Err(e) => crate::notify::toast(
                            &ui,
                            Kind::Error,
                            format!("Стиль не добавлен: {e}"),
                        ),
                    }
                    ui.global::<Backend>().invoke_settings_changed();
                });
            });
        }
    });
    b.on_color_hex(hex_ss);
    b.on_hex_valid(|s| parse(&s).is_some());
    b.on_hex_color(|s| parse(&s).unwrap_or_default());
    b.on_styles_reload({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                refresh(&ui);
            }
        }
    });
    b.on_style_load({
        let weak = ui.as_weak();
        move |i| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(p) = usize::try_from(i)
                .ok()
                .and_then(|i| files().get(i).cloned())
            else {
                return;
            };
            match load_into(&ui, &p) {
                Ok(()) => {
                    set_source(
                        &ui,
                        format!(
                            "file:{}",
                            p.file_name().unwrap_or_default().to_string_lossy()
                        ),
                    );
                    crate::notify::toast(
                        &ui,
                        Kind::Info,
                        format!("Стиль \"{}\" применён", file_title(&p)),
                    )
                }
                Err(e) => {
                    crate::notify::toast(&ui, Kind::Error, format!("Стиль не загрузился: {e}"))
                }
            }
            ui.global::<Backend>().invoke_settings_changed();
        }
    });
    b.on_preset_load({
        let weak = ui.as_weak();
        move |i| {
            let Some(ui) = weak.upgrade() else { return };
            let Ok(i) = usize::try_from(i) else { return };
            match apply_preset(&ui, i) {
                Ok(name) => {
                    crate::notify::toast(&ui, Kind::Info, format!("Стиль \"{name}\" применён"))
                }
                Err(e) => {
                    crate::notify::toast(&ui, Kind::Error, format!("Стиль не загрузился: {e}"))
                }
            }
            ui.global::<Backend>().invoke_settings_changed();
        }
    });
    b.on_style_save({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            match save(&ui) {
                Ok(p) => {
                    refresh(&ui);
                    let _ = open::that_detached(dir());
                    crate::notify::toast(
                        &ui,
                        Kind::Info,
                        format!(
                            "Сохранено: {}",
                            p.file_name().unwrap_or_default().to_string_lossy()
                        ),
                    );
                }
                Err(e) => crate::notify::toast(
                    &ui,
                    Kind::Error,
                    format!("Не удалось сохранить стиль: {e}"),
                ),
            }
        }
    });
}

fn hex_ss(c: Color) -> SharedString {
    hex(c).into()
}

fn connect_files(ui: &AppWindow) {
    let b = ui.global::<Backend>();
    b.on_font_pick({
        let weak = ui.as_weak();
        move || {
            let weak = weak.clone();
            crate::backend::spawn(async move {
                let Some(f) = rfd::AsyncFileDialog::new()
                    .set_title("Свой шрифт")
                    .add_filter("Шрифты", &["ttf", "otf"])
                    .pick_file()
                    .await
                else {
                    return;
                };
                let src = f.path().to_path_buf();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let r = copy_in(&src, &fonts_dir(), "font").and_then(|file| {
                        register_font(&fonts_dir().join(&file)).map(|name| (file, name))
                    });
                    match r {
                        Ok((file, name)) => {
                            FILES.with(|f| f.borrow_mut().0 = file);
                            ui.global::<Backend>().set_font_file(name.as_str().into());
                            ui.global::<Theme>().set_c_font(name.as_str().into());
                            ui.global::<Backend>().invoke_settings_changed();
                        }
                        Err(e) => {
                            crate::notify::toast(&ui, Kind::Error, format!("Шрифт не подошёл: {e}"))
                        }
                    }
                });
            });
        }
    });
    b.on_bg_pick({
        let weak = ui.as_weak();
        move |slot| {
            let weak = weak.clone();
            crate::backend::spawn(async move {
                let Some(f) = rfd::AsyncFileDialog::new()
                    .set_title("Картинка фона")
                    .add_filter("Картинки", &["png", "jpg", "jpeg"])
                    .pick_file()
                    .await
                else {
                    return;
                };
                let src = f.path().to_path_buf();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let r = copy_in(&src, &bg_dir(), &slot).and_then(|file| {
                        let img = load_image(&file);
                        if img.size().width == 0 {
                            Err("картинка не открылась".to_string())
                        } else {
                            Ok((file, img))
                        }
                    });
                    match r {
                        Ok((file, img)) => {
                            let t = ui.global::<Theme>();
                            if slot == "panel" {
                                t.set_bg_panel(img);
                                FILES.with(|f| f.borrow_mut().2 = file);
                            } else {
                                t.set_bg_main(img);
                                FILES.with(|f| f.borrow_mut().1 = file);
                            }
                            ui.global::<Backend>().invoke_settings_changed();
                        }
                        Err(e) => crate::notify::toast(
                            &ui,
                            Kind::Error,
                            format!("Картинка не подошла: {e}"),
                        ),
                    }
                });
            });
        }
    });
    b.on_bg_clear({
        let weak = ui.as_weak();
        move |slot| {
            let Some(ui) = weak.upgrade() else { return };
            let t = ui.global::<Theme>();
            let file = FILES.with(|f| {
                let mut f = f.borrow_mut();
                std::mem::take(if slot == "panel" { &mut f.2 } else { &mut f.1 })
            });
            if slot == "panel" {
                t.set_bg_panel(slint::Image::default());
            } else {
                t.set_bg_main(slint::Image::default());
            }
            if !file.is_empty() {
                let _ = std::fs::remove_file(bg_dir().join(file));
            }
            ui.global::<Backend>().invoke_settings_changed();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_parse() {
        assert_eq!(presets().len(), PRESETS.len());
    }

    #[test]
    fn style_files_are_checked() {
        let ok: StyleFile = serde_json::from_str(
            r##"{"name": "Тест", "base": "warm", "accent": "#ff8800", "text_scale": 1.1,
                "pill_buttons": false, "card_border": 2, "colors": {"surface": "#11223344"}}"##,
        )
        .unwrap();
        assert!(validate(&ok).is_ok());
        // чужой JSON и опечатки не проходят
        assert!(serde_json::from_str::<StyleFile>(r#"{"name": "x", "version": "1.0"}"#).is_err());
        let bad: StyleFile = serde_json::from_str(r##"{"colors": {"surfase": "#fff"}}"##).unwrap();
        assert!(validate(&bad).is_err());
        let bad: StyleFile = serde_json::from_str(r#"{"base": "neon"}"#).unwrap();
        assert!(validate(&bad).is_err());
        let bad: StyleFile =
            serde_json::from_str(r##"{"gradient": {"colors": ["#000"]}}"##).unwrap();
        assert!(validate(&bad).is_err());
        let bad: StyleFile = serde_json::from_str(r#"{"include": ["neon"]}"#).unwrap();
        assert!(validate(&bad).is_err());
        let bad: StyleFile =
            serde_json::from_str(r#"{"base": "classic", "exclude": ["classic"]}"#).unwrap();
        assert!(validate(&bad).is_err());
        let bad: StyleFile =
            serde_json::from_str(r#"{"include": ["mono"], "exclude": ["mono"]}"#).unwrap();
        assert!(validate(&bad).is_err());
    }

    #[test]
    fn include_exclude() {
        let f: StyleFile = serde_json::from_str(r#"{"include": ["lite", "Mono"]}"#).unwrap();
        assert!(f.allows("mono") && f.allows("lite") && !f.allows("m3e"));
        let f: StyleFile = serde_json::from_str(r#"{"exclude": ["classic"]}"#).unwrap();
        assert!(f.allows("wave") && !f.allows("classic"));
    }

    #[test]
    fn glow_follows_accent() {
        let emerald = || {
            presets()
                .into_iter()
                .find(|(id, _)| *id == "glow")
                .unwrap()
                .1
        };
        // зелёный из списка - прежний Изумруд один в один
        let green = glow(emerald(), Color::from_argb_encoded(GLOW_GREEN));
        assert_eq!(green.colors["primary"], "#3bd46a");
        assert!(green.accent.is_none());
        let blue = glow(emerald(), Color::from_argb_encoded(0xff4f_8cf7));
        validate(&blue).unwrap();
        assert_ne!(blue.colors["primary"], "#3bd46a");
        let (h, _, _) = hsv(parse(&blue.colors["primary"]).unwrap());
        assert!((h - 218.0).abs() < 3.0, "{h}");
        // фиолетовый - светлый, чтобы не тонуть в фоне
        let violet = glow(emerald(), Color::from_argb_encoded(0xff8e_6cef));
        let c = parse(&violet.colors["primary"]).unwrap();
        assert!(
            0.2126 * c.red() as f32 + 0.7152 * c.green() as f32 + 0.0722 * c.blue() as f32 >= 150.0
        );
    }

    #[test]
    fn hsv_round_trip() {
        for c in ["#3bd46a", "#8e6cef", "#e8833a", "#000000"] {
            let (h, s, v) = hsv(parse(c).unwrap());
            assert_eq!(from_hsv(h, s, v), c);
        }
    }

    #[test]
    fn presets_are_valid() {
        for (_, t) in PRESETS {
            let f: StyleFile = serde_json::from_str(t).unwrap();
            assert!(!f.name.is_empty());
            validate(&f).unwrap();
        }
    }
}
