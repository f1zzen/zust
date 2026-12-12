//! Новости, спонсоры и сообщество. Данные лежат в гисте, поэтому обновляются без релиза
//! и одинаковы у v2, v3 и телефона. Если гист недоступен - встроенные списки.

use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct News {
    pub title: String,
    pub body: String,
}

impl News {
    /// По нему запоминаем, что новость уже показали.
    pub fn id(&self) -> String {
        format!("{}\n{}", self.title, self.body)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Person {
    pub name: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct People {
    #[serde(default)]
    pub sponsors: Vec<Person>,
    #[serde(default)]
    pub community: Vec<Person>,
}

impl Default for People {
    fn default() -> Self {
        let p = |name: &str, note: &str| Person {
            name: name.into(),
            note: note.into(),
        };
        Self {
            sponsors: vec![
                p("neton4ik", "400₽"),
                p("Рустам", "1063₽"),
                p("Ломен", "1800₽"),
            ],
            community: vec![
                p("neton4ik", "Первый донат на бусти"),
                p("Анархист", "Первый обзор на Z.UST"),
                p("радостева", "Z.UST-тян"),
                p("ks", "Z.UST-тян"),
                p("Исчадие", "Z.UST-тян"),
                p("П.Ф", "Z.UST-тян"),
                p("T0ko", "Z.UST-тян"),
            ],
        }
    }
}

/// `check` отсекает чужой ответ: страницу блокировки или ответ воркера на другой путь.
async fn get(file: &str, check: impl Fn(&str) -> bool) -> Option<String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .ok()?;
    crate::mirror::fetch_text(&client, crate::mirror::gist_file(file), check)
        .await
        .ok()
}

/// Первая строка - заголовок (`# ...`), дальше текст. Пусто или `#` - новостей нет.
pub fn parse_news(text: &str) -> Option<News> {
    let text = text.trim();
    if text.is_empty() || text == "#" {
        return None;
    }
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    Some(News {
        title: first.trim_start_matches('#').trim().to_string(),
        body: plain_markdown(rest.trim()),
    })
}

/// Markdown → обычный текст: без **, `, # и со ссылками в виде "текст (адрес)".
fn plain_markdown(s: &str) -> String {
    let mut out = String::new();
    for line in s.lines() {
        let mut l = line.trim_start_matches('#').trim_start().to_string();
        if let Some(rest) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
            l = format!("• {rest}");
        }
        l = l.replace("**", "").replace("__", "").replace('`', "");
        while let Some(start) = l.find('[') {
            let Some(mid) = l[start..].find("](").map(|i| start + i) else {
                break;
            };
            let Some(end) = l[mid..].find(')').map(|i| mid + i) else {
                break;
            };
            let (text, url) = (&l[start + 1..mid], &l[mid + 2..end]);
            l = format!("{}{text} ({url}){}", &l[..start], &l[end + 1..]);
        }
        out.push_str(&l);
        out.push('\n');
    }
    out.trim().to_string()
}

pub async fn news() -> Option<News> {
    // новость - markdown, а не HTML или JSON
    let text = get("warning", |t| {
        !matches!(t.trim_start().chars().next(), Some('<' | '{'))
    })
    .await?;
    parse_news(&text)
}

pub async fn people() -> People {
    get("community.json", |t| {
        serde_json::from_str::<serde_json::Value>(t)
            .is_ok_and(|v| v.get("sponsors").is_some() || v.get("community").is_some())
    })
    .await
    .and_then(|t| serde_json::from_str(&t).ok())
    .unwrap_or_default()
}

/// Новый релиз Z.UST на GitHub: версия без "v" и ссылка на страницу загрузки.
#[derive(Clone, Debug, Deserialize)]
pub struct Release {
    #[serde(rename = "tag_name")]
    pub version: String,
    #[serde(rename = "html_url")]
    pub url: String,
    /// Описание релиза ("что нового"), уже обычным текстом.
    #[serde(rename = "body", default)]
    pub notes: String,
}

/// Описание релиза с GitHub → текст для окна "Что нового": без таблицы загрузок,
/// HTML и раздела "Скачать".
pub fn release_notes(body: &str) -> String {
    let mut text = String::new();
    let mut rest = body;
    // таблица с кнопками загрузки
    while let Some(start) = rest.find("<table") {
        text.push_str(&rest[..start]);
        rest = match rest[start..].find("</table>") {
            Some(end) => &rest[start + end + "</table>".len()..],
            None => "",
        };
    }
    text.push_str(rest);

    let mut out = Vec::new();
    let mut skip = false;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('#') {
            skip = l
                .trim_start_matches('#')
                .trim()
                .eq_ignore_ascii_case("скачать")
                || l.to_lowercase().contains("скачать");
        }
        if skip || l.contains("SHA256SUMS") || l.starts_with('<') {
            continue;
        }
        out.push(line);
    }
    let mut plain = plain_markdown(&out.join("\n"));
    while plain.contains("\n\n\n") {
        plain = plain.replace("\n\n\n", "\n\n");
    }
    // окно небольшое: слишком длинное описание обрезаем по строке
    const LIMIT: usize = 4000;
    if plain.len() > LIMIT {
        let cut = plain
            .char_indices()
            .take_while(|(i, _)| *i < LIMIT)
            .filter(|(_, c)| *c == '\n')
            .last()
            .map_or(0, |(i, _)| i);
        plain.truncate(cut);
        plain.push_str("\n…");
    }
    plain
}

/// Последний опубликованный релиз (черновики GitHub не отдаёт), если он новее `current`.
pub async fn newer_release(current: &str) -> Option<Release> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .ok()?;
    let body = crate::mirror::fetch(&client, crate::mirror::latest_release(), |b| {
        serde_json::from_slice::<Release>(b).is_ok()
    })
    .await
    .ok()?;
    let mut r: Release = serde_json::from_slice(&body).ok()?;
    r.version = r.version.trim_start_matches('v').to_string();
    r.notes = release_notes(&r.notes);
    is_newer(&r.version, current).then_some(r)
}

/// 3.0.10 > 3.0.9; "3.1.0-beta" сравнивается как 3.1.0.
fn is_newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Vec<u32> {
        v.split(['-', '+'])
            .next()
            .unwrap_or("")
            .split('.')
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    };
    parse(a) > parse(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("3.0.1", "3.0.0"));
        assert!(is_newer("3.0.10", "3.0.9"));
        assert!(is_newer("3.1", "3.0.5"));
        assert!(!is_newer("3.0.0", "3.0.0"));
        assert!(!is_newer("2.0.1", "3.0.0"));
    }

    #[test]
    fn notes_drop_downloads() {
        let body = "Небольшое обновление.\n\n### Скачать\n\n<table>\n<tr><td>x</td></tr>\n</table>\n\nПроверить: `SHA256SUMS.txt`.\n\n### Новое\n\n- **Свой цвет.** Любой.\n";
        assert_eq!(
            release_notes(body),
            "Небольшое обновление.\n\nНовое\n\n• Свой цвет. Любой."
        );
    }

    #[test]
    fn news_parsing() {
        assert_eq!(parse_news("  #  "), None);
        let n = parse_news("# Обновление\n**Важно**: см. [релиз](https://x.y)\n- раз").unwrap();
        assert_eq!(n.title, "Обновление");
        assert_eq!(n.body, "Важно: см. релиз (https://x.y)\n• раз");
    }
}
