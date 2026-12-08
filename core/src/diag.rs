//! "Проверка сервисов": открываются ли популярные сервисы. Только факт, без советов.

use futures::future::join_all;
use std::time::Duration;
use tokio::net::{TcpStream, lookup_host};
use tokio::time::timeout;

pub struct Check {
    pub service: &'static str,
    pub ok: bool,
}

struct Service {
    name: &'static str,
    urls: &'static [&'static str],
    /// API: без ключа отвечает 401, из России - 403
    geo: bool,
}

const SERVICES: [Service; 7] = [
    Service {
        name: "YouTube",
        urls: &[
            "https://www.youtube.com/",
            // видео идёт с этих серверов: сайт может открываться, а видео нет
            "https://redirector.googlevideo.com/report_mapping",
        ],
        geo: false,
    },
    Service {
        name: "Discord",
        urls: &["https://discord.com/", "https://gateway.discord.gg/"],
        geo: false,
    },
    Service {
        name: "Telegram",
        urls: &["https://web.telegram.org/", "tcp://149.154.167.51:443"],
        geo: false,
    },
    Service {
        name: "Instagram",
        urls: &["https://www.instagram.com/"],
        geo: false,
    },
    Service {
        name: "X (Twitter)",
        urls: &["https://x.com/"],
        geo: false,
    },
    Service {
        name: "ChatGPT",
        urls: &["https://api.openai.com/v1/models"],
        geo: true,
    },
    Service {
        name: "Claude",
        urls: &["https://api.anthropic.com/v1/models"],
        geo: true,
    },
];

pub async fn run() -> Vec<Check> {
    let Ok(client) = reqwest::Client::builder()
        // как браузер без прокси: проверяем сеть, а не чужие настройки
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
    else {
        return Vec::new();
    };
    let checks = SERVICES.iter().map(|s| {
        let client = &client;
        async move {
            // сервис работает, только если открываются все его адреса
            let ok = join_all(s.urls.iter().map(|u| probe(client, u, s.geo)))
                .await
                .into_iter()
                .all(|ok| ok);
            Check {
                service: s.name,
                ok,
            }
        }
    });
    join_all(checks).await
}

async fn probe(client: &reqwest::Client, url: &str, geo: bool) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return true;
    };
    let host = parsed.host_str().unwrap_or_default();
    let port = parsed.port_or_known_default().unwrap_or(443);
    let Ok(Ok(mut addrs)) = timeout(Duration::from_secs(5), lookup_host((host, port))).await else {
        return false;
    };
    let Some(addr) = addrs.next() else {
        return false;
    };
    if !matches!(
        timeout(Duration::from_secs(5), TcpStream::connect(addr)).await,
        Ok(Ok(_))
    ) {
        return false;
    }
    if parsed.scheme() == "tcp" {
        return true;
    }
    match client.get(url).send().await {
        // API без ключа отвечает 401, а из России - 403
        Ok(res) => !(geo && res.status() == reqwest::StatusCode::FORBIDDEN),
        Err(_) => false,
    }
}
