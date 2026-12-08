//! Готовые DNS-серверы, которые открывают сервисы, недоступные из России
//! (ChatGPT, Claude, Copilot и др.), и режут рекламу. Ставятся системным DNS.

use crate::{paths, platform};

pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    pub servers: [&'static str; 2],
    pub doh: &'static str,
}

pub const PROVIDERS: [Provider; 2] = [
    Provider {
        id: "comss",
        name: "Comss.one DNS",
        servers: ["212.109.221.20", "212.109.195.93"],
        doh: "https://dns.comss.one/dns-query",
    },
    Provider {
        id: "malw",
        name: "dns.malw.link",
        servers: ["179.254.166.171", "164.5.224.81"],
        doh: "https://dns.malw.link/dns-query",
    },
];

pub struct Dns;

impl Dns {
    fn backup() -> std::path::PathBuf {
        paths::data_dir().join("dns-backup.txt")
    }

    /// Какой из наших DNS сейчас стоит в системе.
    pub fn current() -> Option<&'static Provider> {
        PROVIDERS.iter().find(|p| platform::dns_uses(p.servers[0]))
    }

    /// Поставить DNS с этим `id`; None - вернуть прежние.
    pub fn set(id: Option<&str>) -> Result<(), String> {
        let target = match id {
            Some(id) => Some(
                PROVIDERS
                    .iter()
                    .find(|p| p.id == id)
                    .ok_or("Неизвестный DNS")?,
            ),
            None => None,
        };
        let current = Self::current();
        if current.map(|p| p.id) == target.map(|p| p.id) {
            return Ok(());
        }
        // сначала возвращаем прежние: иначе в сохранённых "прежних" окажется наш же DNS
        if let Some(p) = current {
            platform::restore_dns(&Self::backup(), p.servers[0])?;
        }
        match target {
            Some(p) => platform::set_dns(&p.servers, p.doh, &Self::backup()),
            None => Ok(()),
        }
    }
}
