//! Проверка подключения TOR вживую: cargo run --example tor_smoke -- <папка данных> [папка ресурсов]
use zust_core::bypass::tor::Tor;

#[tokio::main]
async fn main() {
    let dir = std::env::args().nth(1).expect("папка данных");
    let res = std::env::args().nth(2).unwrap_or_default();
    zust_core::paths::init(dir.into(), res.into());
    let hub = zust_core::Hub::new(|event, value| println!("{event}: {value}"));
    let started = std::time::Instant::now();
    let r = Tor::start(hub).await;
    println!("итог: {r:?} за {:?}", started.elapsed());
    // фоновое обновление запаса мостов через TOR
    if r.is_ok() {
        tokio::time::sleep(std::time::Duration::from_secs(40)).await;
    }
    Tor::stop();
}
