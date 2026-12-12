//! Снимки всех тем в PNG: cargo run --release --features shots --bin shots -- <папка>

use slint::Rgb8Pixel;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

slint::include_modules!();

#[path = "../gradient.rs"]
mod gradient;

fn color(v: &serde_json::Value) -> slint::Color {
    let h = v.as_str().unwrap_or("").trim_start_matches('#');
    let x = u32::from_str_radix(h, 16).unwrap_or(0);
    if h.len() == 8 {
        slint::Color::from_argb_encoded(x.rotate_right(8))
    } else {
        slint::Color::from_argb_encoded(0xff00_0000 | x)
    }
}

fn gradient_image(g: &serde_json::Value) -> slint::Image {
    let cols: Vec<[f32; 3]> = g["colors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let c = color(c);
            [c.red() as f32, c.green() as f32, c.blue() as f32]
        })
        .collect();
    let img = gradient::render(&cols, g["glow"].as_bool().unwrap_or(false), 640, 400);
    let buf = slint::SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(img.as_raw(), 640, 400);
    slint::Image::from_rgb8(buf)
}

/// Готовый стиль из v3/themes - упрощённо, только для снимков.
fn apply_preset(t: &Theme, f: &serde_json::Value) {
    let bases = ["m3e", "warm", "mono", "classic", "lite"];
    t.set_style(bases.iter().position(|b| f["base"] == *b).unwrap_or(3) as i32);
    t.set_dark(f["dark"].as_bool().unwrap_or(true));
    t.set_accent(color(&f["accent"]));
    for (k, v) in f["colors"].as_object().unwrap() {
        let c = color(v);
        match k.as_str() {
            "background" => {
                t.set_c_background(c);
                t.set_h_background(true)
            }
            "surface" => {
                t.set_c_surface(c);
                t.set_h_surface(true)
            }
            "surface-high" => {
                t.set_c_surface_high(c);
                t.set_h_surface_high(true)
            }
            "on-surface" => {
                t.set_c_on_surface(c);
                t.set_h_on_surface(true)
            }
            "on-surface-variant" => {
                t.set_c_on_surface_variant(c);
                t.set_h_on_surface_variant(true)
            }
            "outline" => {
                t.set_c_outline(c);
                t.set_h_outline(true)
            }
            "primary" => {
                t.set_c_primary(c);
                t.set_h_primary(true)
            }
            "on-primary" => {
                t.set_c_on_primary(c);
                t.set_h_on_primary(true)
            }
            "primary-container" => {
                t.set_c_primary_container(c);
                t.set_h_primary_container(true)
            }
            "on-primary-container" => {
                t.set_c_on_primary_container(c);
                t.set_h_on_primary_container(true)
            }
            "success" => {
                t.set_c_success(c);
                t.set_h_success(true)
            }
            "error" => {
                t.set_c_error(c);
                t.set_h_error(true)
            }
            _ => panic!("{k}"),
        }
    }
    t.set_c_radius(f["radius"].as_f64().unwrap_or(0.0) as f32);
    t.set_c_font(f["font"].as_str().unwrap_or("").into());
    t.set_c_heading_font(f["heading_font"].as_str().unwrap_or("").into());
    t.set_c_text_scale(f["text_scale"].as_f64().unwrap_or(1.0) as f32);
    t.set_c_card_border(f["card_border"].as_f64().unwrap_or(-1.0) as f32);
    t.set_c_pill(f["pill_buttons"].as_bool().map_or(-1, i32::from));
    t.set_bg_main(if f["gradient"].is_object() {
        gradient_image(&f["gradient"])
    } else {
        slint::Image::default()
    });
    t.set_bg_panel(if f["panel_gradient"].is_object() {
        gradient_image(&f["panel_gradient"])
    } else {
        slint::Image::default()
    });
    t.set_bg_dim(f["bg_dim"].as_f64().unwrap_or(0.4) as f32);
    t.set_custom(true);
}

thread_local! {
    static NOW: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

struct ShotPlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for ShotPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
    fn duration_since_start(&self) -> Duration {
        NOW.with(Cell::get)
    }
}

fn advance(ms: u64) {
    // шагами, чтобы пружинные анимации честно дошли до конца
    for _ in 0..(ms / 16) {
        NOW.with(|n| n.set(n.get() + Duration::from_millis(16)));
        slint::platform::update_timers_and_animations();
    }
}

fn main() {
    let out = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "shots".into()));
    std::fs::create_dir_all(&out).unwrap();
    let (w, h) = (960u32, 660u32);

    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(ShotPlatform {
        window: window.clone(),
    }))
    .unwrap();
    window.set_size(slint::PhysicalSize::new(w, h));

    let ui = AppWindow::new().unwrap();
    let be = ui.global::<Backend>();
    let names: Vec<SharedString> = [
        "general",
        "general (ALT)",
        "general (ALT2)",
        "general (ALT3)",
        "general (FAKE TLS AUTO)",
        "Zust Special 1",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    be.set_strategies(ModelRc::new(VecModel::from(names)));
    be.set_strategy(1);
    be.set_renderer("программная отрисовка".into());
    be.set_memory("29 МБ".into());
    be.set_version("v3.0.0".into());
    let log = |time: &str, tag: &str, text: &str, kind, count| LogEntry {
        time: time.into(),
        tag: tag.into(),
        text: text.into(),
        kind,
        count,
    };
    be.set_logs(ModelRc::new(VecModel::from(vec![
        log("02:10:01", "", "Z.UST v3.1.0 - linux x86_64", 0, 1),
        log("02:10:03", "", "Запуск zapret: general (ALT)", 0, 1),
        log("02:10:04", "", "zapret запущен", 1, 1),
        log("02:11:20", "WARP", "Подключаюсь...", 0, 1),
        log(
            "02:11:22",
            "WARP",
            "mihomo: [WG](AWG 1) connect to server: i/o timeout",
            3,
            4,
        ),
        log("02:11:26", "WARP", "Подключено.", 1, 1),
        log("02:11:26", "WARP", "Протокол: MASQUE", 0, 1),
        log(
            "02:15:02",
            "TOR",
            "Не удалось получить мосты: timeout",
            2,
            1,
        ),
    ])));
    be.set_proxies(ModelRc::new(VecModel::from(vec![
        ProxyItem {
            country: "DE".into(),
            address: "de1.example-proxy.net:443".into(),
        },
        ProxyItem {
            country: "NL".into(),
            address: "nl.example-proxy.net:8443".into(),
        },
        ProxyItem {
            country: "FI".into(),
            address: "fi2.example-proxy.net:443".into(),
        },
    ])));
    let diag = |service: &str, ok: bool| DiagItem {
        service: service.into(),
        ok,
    };
    be.set_diag_items(ModelRc::new(VecModel::from(vec![
        diag("YouTube", false),
        diag("Discord", false),
        diag("Telegram", false),
        diag("Instagram", true),
        diag("X (Twitter)", true),
        diag("ChatGPT", false),
        diag("Claude", false),
    ])));
    be.set_tor_state(1);
    be.set_tor_progress(45);
    be.set_tor_log(
        "Bootstrapped 45% (requesting_descriptors): Asking for relay descriptors".into(),
    );
    be.set_uptime("· 12 мин".into());
    be.set_ipsets(ModelRc::new(VecModel::from(vec![
        SharedString::from("Только домены"),
        "Все адреса".into(),
        "ipset-all".into(),
        "мой список".into(),
    ])));
    be.set_updates(ModelRc::new(VecModel::from(vec![
        SharedString::from("general (ALT)"),
        "general (ALT9)".into(),
    ])));
    be.set_launcher_supported(true);
    be.set_launcher_offer(false);
    be.set_hosts_categories(ModelRc::new(VecModel::from(vec![
        HostsCategory {
            name: "Базовая".into(),
            count: 12,
            selected: true,
        },
        HostsCategory {
            name: "Discord & Telegram".into(),
            count: 40,
            selected: false,
        },
        HostsCategory {
            name: "Gemini".into(),
            count: 9,
            selected: true,
        },
        HostsCategory {
            name: "ChatGPT".into(),
            count: 6,
            selected: false,
        },
        HostsCategory {
            name: "Spotify".into(),
            count: 14,
            selected: false,
        },
    ])));
    be.set_hosts_date("30.10.2026".into());
    be.set_dns_choice(2);
    be.set_update_version("3.0.2".into());
    be.set_update_notes(
        "Небольшое обновление.\n\nНовое\n\n• TOR подключается надёжнее: мосты из нескольких источников.\n• Окно DNS: Comss.one и dns.malw.link.\n\nИсправлено\n\n• Страницы больше не едут при изменении размера окна."
            .into(),
    );
    // настоящие заметки к релизу: SHOTS_NOTES=<файл> SHOTS_NOTES_VERSION=3.0.1
    if let Ok(path) = std::env::var("SHOTS_NOTES") {
        let body = std::fs::read_to_string(path).unwrap_or_default();
        be.set_update_notes(zust_core::info::release_notes(&body).into());
        be.set_update_version(
            std::env::var("SHOTS_NOTES_VERSION")
                .unwrap_or_default()
                .into(),
        );
    }
    be.set_link_title("Настройка zapret".into());
    be.set_link_text("Некоторых файлов нет - сначала добавьте их (или обновите стратегии).".into());
    be.set_link_confirm_text("Применить".into());
    be.set_link_rows(ModelRc::new(VecModel::from(vec![
        LinkRow {
            label: "Стратегия".into(),
            value: "general (ALT5)".into(),
            ok: true,
        },
        LinkRow {
            label: "Фильтр по IP".into(),
            value: "discord.txt".into(),
            ok: false,
        },
        LinkRow {
            label: "GameFilter".into(),
            value: "включить".into(),
            ok: true,
        },
    ])));
    be.set_lists_entries(ModelRc::new(VecModel::from(vec![
        slint::SharedString::from("rutracker.org"),
        "kinozal.tv".into(),
        "nnmclub.to".into(),
    ])));
    be.set_lists_changed(true);
    be.set_news_title("Z.UST 3.0 уже скоро".into());
    be.set_news_body("Новый интерфейс, пять тем и свои списки сайтов.\n\n• Классика по умолчанию\n• Анимированный знак\n\nСпасибо, что вы с нами!".into());
    let person = |n: &str, t: &str| Person {
        name: n.into(),
        note: t.into(),
    };
    be.set_style_presets(ModelRc::new(VecModel::from(
        ["M3E++", "Сияние", "Луна", "XP"]
            .map(SharedString::from)
            .to_vec(),
    )));
    be.set_style_files(ModelRc::new(VecModel::from(vec![SharedString::from(
        "Мой стиль 1",
    )])));
    be.set_sponsors(ModelRc::new(VecModel::from(vec![
        person("neton4ik", "400₽"),
        person("Рустам", "1063₽"),
        person("Ломен", "1800₽"),
    ])));
    be.set_community(ModelRc::new(VecModel::from(vec![
        person("neton4ik", "Первый донат на бусти"),
        person("Анархист", "Первый обзор на Z.UST"),
        person("радостева", "Z.UST-тян"),
        person("ks", "Z.UST-тян"),
        person("Исчадие", "Z.UST-тян"),
    ])));
    ui.show().unwrap();

    let styles = ["m3e", "warm", "mono", "classic", "lite"];
    // по умолчанию везде тёмная тема и фиолетовый; плюс тёплая светлая с терракотой для сравнения
    let variants: [(usize, &str, bool, u32); 11] = [
        (0, styles[0], true, 0xff8e6cef),
        (0, "m3e-light", false, 0xff8e6cef),
        (1, styles[1], true, 0xff8e6cef),
        (1, "warm-light", false, 0xffc96442),
        (2, styles[2], true, 0xff8e6cef),
        (3, styles[3], true, 0xff8e6cef),
        (4, styles[4], true, 0xff8e6cef),
        (0, "m3e-right", true, 0xff8e6cef),
        (1, "warm-right", true, 0xff8e6cef),
        (3, "classic-right", true, 0xff8e6cef),
        (5, "wave", true, 0xff8e6cef),
    ];
    // (страница, состояние zapret, суффикс)
    let shots = [
        (0, 0, "home-off"),
        (0, 2, "home-on"),
        (1, 2, "configs"),
        (2, 2, "proxy"),
        (3, 0, "settings"),
        (4, 0, "logs"),
        (10, 0, "hosts"),
        (20, 0, "link"),
        (31, 2, "lists"),
        (40, 0, "news"),
        (42, 0, "community"),
        (70, 0, "update"),
        (80, 0, "diag"),
    ];

    let mut buf = vec![Rgb8Pixel::default(); (w * h) as usize];
    for (si, style, dark, accent) in variants {
        let t = ui.global::<Theme>();
        t.set_style(si as i32);
        t.set_accent(slint::Color::from_argb_encoded(accent));
        t.set_dark(dark);
        t.set_nav_side(style.ends_with("-right") as i32);
        for (page, state, suffix) in shots {
            // десятки - открытое окно поверх страницы
            ui.global::<Ui>().set_dialog(page / 10);
            ui.global::<Ui>().set_page(page % 10);
            // окно 4: единицы - вкладка, а не страница
            if page / 10 == 4 {
                be.set_about_tab(page % 10);
                ui.global::<Ui>().set_page(3);
            }
            be.set_state(state);
            advance(1500);
            window.request_redraw();
            window.draw_if_needed(|r| {
                r.render(&mut buf, w as usize);
            });
            let bytes: Vec<u8> = buf.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
            let path = out.join(format!("{si}-{style}-{suffix}.png"));
            image::save_buffer(&path, &bytes, w, h, image::ExtendedColorType::Rgb8).unwrap();
            println!("{}", path.display());
        }
        // палитры тёмной M3E: основные снимки - нейтральная
        if si == 0 && dark {
            for (tone, name) in [(1, "colored"), (2, "amoled")] {
                t.set_tone(tone);
                for (page, suffix) in [(0, "home-off"), (3, "settings")] {
                    ui.global::<Ui>().set_dialog(0);
                    ui.global::<Ui>().set_page(page);
                    be.set_state(0);
                    advance(1500);
                    window.request_redraw();
                    window.draw_if_needed(|r| {
                        r.render(&mut buf, w as usize);
                    });
                    let bytes: Vec<u8> = buf.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
                    let path = out.join(format!("{si}-{style}-{name}-{suffix}.png"));
                    image::save_buffer(&path, &bytes, w, h, image::ExtendedColorType::Rgb8)
                        .unwrap();
                    println!("{}", path.display());
                }
            }
            t.set_tone(0);
        }
        let toast = |id, text: &str, kind| Toast {
            id,
            text: text.into(),
            kind,
            shown: true,
        };
        be.set_toasts(ModelRc::new(VecModel::from(vec![
            toast(
                1,
                "Есть обновления стратегий: 2. Их можно скачать на вкладке \"Стратегии\"",
                0,
            ),
            toast(2, "TOR подключён", 1),
            toast(
                3,
                "zapret не запустился. Подробности на вкладке \"Логи\"",
                2,
            ),
        ])));
        ui.global::<Ui>().set_dialog(0);
        ui.global::<Ui>().set_page(0);
        be.set_state(2);
        advance(1500);
        window.request_redraw();
        window.draw_if_needed(|r| {
            r.render(&mut buf, w as usize);
        });
        let bytes: Vec<u8> = buf.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
        let path = out.join(format!("{si}-{style}-toasts.png"));
        image::save_buffer(&path, &bytes, w, h, image::ExtendedColorType::Rgb8).unwrap();
        be.set_toasts(ModelRc::new(VecModel::<Toast>::default()));
        if style == "classic" {
            ui.global::<Ui>().set_page(0);
            ui.global::<Ui>().set_picker(true);
            advance(800);
            window.request_redraw();
            window.draw_if_needed(|r| {
                r.render(&mut buf, w as usize);
            });
            let bytes: Vec<u8> = buf.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
            let path = out.join(format!("{si}-{style}-picker.png"));
            image::save_buffer(&path, &bytes, w, h, image::ExtendedColorType::Rgb8).unwrap();
            ui.global::<Ui>().set_picker(false);
            advance(800);
        }
    }

    // готовые стили: SHOTS_PRESETS=1
    if std::env::var_os("SHOTS_PRESETS").is_some() {
        let t = ui.global::<Theme>();
        t.set_nav_side(0);
        for name in ["m3e-plus", "emerald", "luna", "xp"] {
            let text = std::fs::read_to_string(format!("themes/{name}.json")).unwrap();
            apply_preset(&t, &serde_json::from_str(&text).unwrap());
            for (page, state, suffix) in [(0, 2, "home"), (3, 0, "settings"), (2, 2, "proxy")] {
                ui.global::<Ui>().set_dialog(0);
                ui.global::<Ui>().set_page(page);
                be.set_state(state);
                advance(1500);
                window.request_redraw();
                window.draw_if_needed(|r| {
                    r.render(&mut buf, w as usize);
                });
                let bytes: Vec<u8> = buf.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
                let path = out.join(format!("preset-{name}-{suffix}.png"));
                image::save_buffer(&path, &bytes, w, h, image::ExtendedColorType::Rgb8).unwrap();
                println!("{}", path.display());
            }
        }
    }
}
