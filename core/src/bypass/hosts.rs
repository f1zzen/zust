use crate::Hub;
use crate::logger::info;
use crate::mirror;
use crate::platform;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::fs;

pub struct Hosts;

impl Hosts {
    // малв, я надеюсь ты это менять не будешь. 🥹
    const MALW_START: &str = "### dns.malw.link: hosts file";
    const MALW_END: &str = "### dns.malw.link: end hosts file";

    const FLOW_START: &str = "### flowseal: hosts file";
    const FLOW_END: &str = "### flowseal: end hosts file";

    pub async fn fetch(app: &Hub) -> Result<String, String> {
        info(app, "Создаю запрос на получение актуальных файлов | HOSTS");
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .map_err(|e| e.to_string())?;
        // страница с ошибкой (404, 429) - не список: без проверки её текст попал бы в hosts
        let is_list = |t: &str| t.lines().any(Self::valid_entry);
        let (malw_res, flow_res) = tokio::join!(
            mirror::fetch_text(
                &client,
                mirror::repo_file("ImMALWARE/dns.malw.link", "master", "hosts"),
                is_list
            ),
            mirror::fetch_text(
                &client,
                mirror::repo_file("Flowseal/zapret-discord-youtube", "main", ".service/hosts"),
                is_list
            ),
        );
        let malw = match malw_res {
            Ok(text) => Some(text),
            Err(e) => {
                info(
                    app,
                    &format!("Не удалось получить хосты от MALW, подробнее: {}", e),
                );
                None
            }
        };
        let flow = match flow_res {
            Ok(text) => Some(text),
            Err(e) => {
                info(
                    app,
                    &format!("Не удалось получить хосты от FLOWSEAL, подробнее: {}", e),
                );
                None
            }
        };

        let mut combined = String::new();
        if let Some(m) = malw {
            info(app, "Списки от MALW получены, и отправлены на обработку.");
            combined.push_str(&format!(
                "{}\n{}\n{}\n",
                Self::MALW_START,
                m.trim(),
                Self::MALW_END
            ));
        }

        if let Some(f) = flow {
            info(
                app,
                "Списки от FLOWSEAL получены, и отправлены на обработку.",
            );
            combined.push_str(&format!(
                "{}\n# Discord & Telegram\n{}\n{}\n",
                Self::FLOW_START,
                f.trim(),
                Self::FLOW_END
            ));
        }

        if combined.is_empty() {
            return Err("По неизвестной нам с тобой причине, список пуст. Убедитесь, что ничего лишнего не нажимали и попробуйте снова.".to_string());
        }

        Ok(combined)
    }

    /// Проверка уже установленных категорий по свежим спискам. Если адреса поменялись
    /// или категория исчезла из списка, возвращает новый текст для `write`.
    /// Категории источника, который сейчас не скачался, остаются как были.
    pub async fn outdated(app: &Hub) -> Result<Option<String>, String> {
        let installed = Self::get_installed_categories();
        if installed.is_empty() {
            return Ok(None);
        }
        let fresh_text = Self::fetch(app).await?;
        let hosts = fs::read_to_string(platform::hosts_path()).unwrap_or_default();
        Ok(Self::plan_update(installed, &hosts, &fresh_text))
    }

    fn plan_update(installed: Vec<String>, hosts: &str, fresh_text: &str) -> Option<String> {
        let fresh = Self::get_categories(fresh_text);
        let current = Self::get_categories(hosts);

        let mut merged: HashMap<String, Vec<String>> = HashMap::new();
        let mut keep = Vec::new();
        let mut changed = false;
        for cat in installed {
            let start = if cat == "Discord & Telegram" {
                Self::FLOW_START
            } else {
                Self::MALW_START
            };
            let old = current.get(&cat).cloned().unwrap_or_default();
            let new = if fresh_text.contains(start) {
                fresh.get(&cat).cloned()
            } else {
                Some(old.clone())
            };
            match new {
                Some(lines) => {
                    changed |= lines != old;
                    merged.insert(cat.clone(), lines);
                    keep.push(cat);
                }
                // категории больше нет в списке - её записи убираем
                None => changed = true,
            }
        }
        changed.then(|| Self::build_selection(&merged, &keep))
    }

    /// Строка hosts: адрес и одно или несколько имён. Остальное в файл не пишем.
    fn valid_entry(line: &str) -> bool {
        let line = line.split('#').next().unwrap_or_default();
        let mut parts = line.split_whitespace();
        let ip = parts
            .next()
            .is_some_and(|p| p.parse::<std::net::IpAddr>().is_ok());
        let mut names = parts.peekable();
        ip && names.peek().is_some()
            && names.all(|n| {
                n.len() <= 253
                    && n.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
            })
    }

    pub fn clean(app: &Hub, content: &str, new_data: &str) -> String {
        let mut new_ips = HashSet::new();
        for line in new_data.lines() {
            if let Some(ip) = line.split_whitespace().next()
                && !ip.starts_with('#')
                && (ip.contains('.') || ip.contains(':'))
                // "пустые" адреса есть и в чужих записях (блокировка рекламы, лицензий):
                // по ним чужие строки не удаляем
                && ip
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|a| !a.is_unspecified() && !a.is_loopback())
            {
                new_ips.insert(ip.to_string());
            }
        }

        info(
            app,
            &format!(
                "В процессе чистки лишних IP-адресов, были найдены как минмум {}.",
                new_ips.len()
            ),
        );

        let re_malw = Regex::new(&format!(
            r"(?s){}.*?{}",
            regex::escape(Self::MALW_START),
            regex::escape(Self::MALW_END)
        ))
        .unwrap();
        let re_flow = Regex::new(&format!(
            r"(?s){}.*?{}",
            regex::escape(Self::FLOW_START),
            regex::escape(Self::FLOW_END)
        ))
        .unwrap();

        let cleaned_malw = re_malw.replace_all(content, "");
        let no_blocks = re_flow.replace_all(&cleaned_malw, "");

        let final_lines: Vec<&str> = no_blocks
            .lines()
            .filter(|line| {
                if let Some(ip) = line.split_whitespace().next() {
                    return !new_ips.contains(ip);
                }
                true
            })
            .collect();

        final_lines.join("\n").trim().to_string()
    }

    pub fn write(app: &Hub, new_data: &str) -> Result<(), String> {
        let path = platform::hosts_path();
        let current_content = fs::read_to_string(&path).unwrap_or_default();

        info(
            app,
            "Очистка hosts-файла от старых записей, дубликатов и подобного..",
        );
        let base_content = Self::clean(app, &current_content, new_data);

        let final_content = format!("{}\n\n{}", new_data.trim(), base_content);

        match platform::write_hosts(&final_content) {
            Ok(_) => {
                info(app, &format!("DNS переопределён в {}", path.display()));
                let _ = platform::flush_dns();
                Ok(())
            }
            Err(e) => {
                let err_msg = format!("Не удалось записать hosts: {e}");
                info(app, &err_msg);
                Err(err_msg)
            }
        }
    }

    pub fn build_selection(
        categories: &HashMap<String, Vec<String>>,
        selected: &[String],
    ) -> String {
        let (mut malw, mut flow) = (String::new(), String::new());
        for cat in selected {
            let Some(lines) = categories.get(cat) else {
                continue;
            };
            let block = format!("# {cat}\n{}\n", lines.join("\n"));
            if cat == "Discord & Telegram" {
                flow.push_str(&block);
            } else {
                malw.push_str(&block);
            }
        }
        let mut body = String::new();
        if !malw.is_empty() {
            body.push_str(&format!("{}\n{malw}{}\n", Self::MALW_START, Self::MALW_END));
        }
        if !flow.is_empty() {
            body.push_str(&format!("{}\n{flow}{}\n", Self::FLOW_START, Self::FLOW_END));
        }
        body.trim().to_string()
    }

    pub fn get_update_date(content: &str) -> String {
        content
            .lines()
            .find(|line| line.contains("Последнее обновление"))
            .map(|line| {
                line.trim_start_matches('#')
                    .replace("Последнее обновление:", "")
                    .trim()
                    .to_string()
            })
            .unwrap_or_else(|| "Неизвестно".to_string())
    }

    pub fn get_installed_categories() -> Vec<String> {
        let path = platform::hosts_path();
        let content = fs::read_to_string(&path).unwrap_or_default();
        let mut installed = Vec::new();
        let mut inside_our_block = false;
        for line in content.lines() {
            let l = line.trim();
            if l == Self::MALW_START || l == Self::FLOW_START {
                inside_our_block = true;
                continue;
            }
            if l == Self::MALW_END || l == Self::FLOW_END {
                inside_our_block = false;
                continue;
            }
            if inside_our_block && l.starts_with("# ") {
                let cat_name = l.trim_start_matches("# ").trim().to_string();
                if !cat_name.is_empty() && !cat_name.contains("Последнее обновление")
                {
                    installed.push(cat_name);
                }
            }
        }
        installed
    }

    pub fn get_categories(content: &str) -> HashMap<String, Vec<String>> {
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        let mut current_category = "Базовая".to_string();
        let mut inside_our_block = false;

        for line in content.lines() {
            let l = line.trim();
            if l.is_empty() {
                continue;
            }

            if l == Self::MALW_START || l == Self::FLOW_START {
                inside_our_block = true;
                continue;
            }
            if l == Self::MALW_END || l == Self::FLOW_END {
                inside_our_block = false;
                continue;
            }

            if inside_our_block {
                if l.starts_with('#') {
                    let comment = l.trim_start_matches('#').trim();
                    if comment.contains("Последнее обновление") || comment.is_empty()
                    {
                        continue;
                    }
                    current_category = if comment.to_lowercase().contains("базов") {
                        "Базовая".to_string()
                    } else {
                        comment.to_string()
                    };
                } else if Self::valid_entry(l) {
                    map.entry(current_category.clone())
                        .or_default()
                        .push(l.to_string());
                }
            }
        }
        map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(start: &str, end: &str, body: &str) -> String {
        format!("{start}\n{body}\n{end}\n")
    }

    #[test]
    fn update_follows_fresh_lists() {
        let malw = |b: &str| block(Hosts::MALW_START, Hosts::MALW_END, b);
        let hosts = format!(
            "127.0.0.1 localhost\n{}",
            malw("# Google\n1.1.1.1 gemini.google.com\n# Spotify\n2.2.2.2 spotify.com")
        );
        let installed = || vec!["Google".to_string(), "Spotify".to_string()];

        // ничего не изменилось
        let same = malw(
            "# Google\n1.1.1.1 gemini.google.com\n# Spotify\n2.2.2.2 spotify.com\n# Claude\n3.3.3.3 claude.ai",
        );
        assert_eq!(Hosts::plan_update(installed(), &hosts, &same), None);

        // адрес сменился, а категория Spotify исчезла
        let moved = malw("# Google\n9.9.9.9 gemini.google.com");
        let body = Hosts::plan_update(installed(), &hosts, &moved).unwrap();
        assert!(body.contains("9.9.9.9 gemini.google.com"));
        assert!(!body.contains("spotify"));

        // источник не скачался: его записи остаются как были
        let only_flow = block(
            Hosts::FLOW_START,
            Hosts::FLOW_END,
            "# Discord & Telegram\n5.5.5.5 discord.com",
        );
        assert_eq!(Hosts::plan_update(installed(), &hosts, &only_flow), None);
    }

    #[test]
    fn only_host_entries_are_taken() {
        assert!(Hosts::valid_entry("1.2.3.4 a.example b.example"));
        assert!(Hosts::valid_entry("2a00::1 a.example # заметка"));
        assert!(!Hosts::valid_entry("404: Not Found"));
        assert!(!Hosts::valid_entry("1.2.3.4"));
        assert!(!Hosts::valid_entry("<html>"));
        let text = block(Hosts::MALW_START, Hosts::MALW_END, "404: Not Found");
        assert!(Hosts::get_categories(&text).is_empty());
    }

    #[test]
    fn clean_keeps_foreign_null_routes() {
        let old = "0.0.0.0 ads.example\n7.7.7.7 old.example\n127.0.0.1 localhost";
        let new = "0.0.0.0 tracker.example\n7.7.7.7 new.example";
        let out = Hosts::clean(&crate::Hub::silent(), old, new);
        assert!(out.contains("0.0.0.0 ads.example"));
        assert!(out.contains("127.0.0.1 localhost"));
        assert!(!out.contains("old.example"));
    }
}
