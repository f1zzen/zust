//! Проверка WARP вживую: cargo run --example warp_smoke -- <папка данных> [папка ресурсов]
//! Скорость напрямую и через каждый выход по отдельности (только прокси, без TUN).
use std::time::{Duration, Instant};
use zust_core::bypass::warp::Warp;

const SPEED_URL: &str = "https://speed.cloudflare.com/__down?bytes=20000000";

async fn speed(client: &reqwest::Client) -> String {
    let started = Instant::now();
    let Ok(res) = client.get(SPEED_URL).send().await else {
        return "не отвечает".into();
    };
    match res.bytes().await {
        Ok(b) => {
            let s = started.elapsed().as_secs_f64();
            format!("{:.1} Мбит/с", b.len() as f64 * 8.0 / s / 1e6)
        }
        Err(e) => format!("оборвалось: {e}"),
    }
}

fn client(proxy: bool) -> reqwest::Client {
    let mut b = reqwest::Client::builder().timeout(Duration::from_secs(60));
    b = if proxy {
        b.proxy(reqwest::Proxy::all("socks5h://127.0.0.1:9050").unwrap())
    } else {
        b.no_proxy()
    };
    b.build().unwrap()
}

#[tokio::main]
async fn main() {
    let dir = std::env::args().nth(1).expect("папка данных");
    let res = std::env::args().nth(2).unwrap_or_default();
    zust_core::paths::init(dir.into(), res.into());
    println!("напрямую: {}", speed(&client(false)).await);
    let hub = zust_core::Hub::new(|event, value| println!("{event}: {value}"));
    let started = Instant::now();
    let r = Warp::start(hub, false).await;
    println!("итог: {r:?} за {:?}", started.elapsed());
    if r.is_ok() {
        let control = reqwest::Client::builder().no_proxy().build().unwrap();
        for (name, ms) in Warp::delays().await {
            let Some(ms) = ms else {
                println!("{name}: не отвечает");
                continue;
            };
            // fallback можно закрепить на одном выходе - так меряем каждый
            let _ = control
                .put("http://127.0.0.1:9051/proxies/WARP")
                .json(&serde_json::json!({ "name": name }))
                .send()
                .await;
            println!("{name}: {ms} мс, {}", speed(&client(true)).await);
        }
        let trace = client(true)
            .get("https://www.cloudflare.com/cdn-cgi/trace")
            .send()
            .await;
        if let Ok(t) = trace {
            let body = t.text().await.unwrap_or_default();
            for l in body
                .lines()
                .filter(|l| l.starts_with("warp=") || l.starts_with("loc="))
            {
                println!("{l}");
            }
        }
    }
    let log = std::fs::read_to_string(Warp::dir().join("mihomo.log")).unwrap_or_default();
    std::fs::write("/tmp/zust-warp-mihomo.log", &log).ok();
    println!(
        "журнал mihomo: /tmp/zust-warp-mihomo.log ({} строк)",
        log.lines().count()
    );
    Warp::stop();
}
