//! Только регистрация WARP и config.yaml, без запуска: cargo run --example warp_config -- <папка данных>
use zust_core::bypass::warp::Warp;

#[tokio::main]
async fn main() {
    let dir = std::env::args().nth(1).expect("папка данных");
    zust_core::paths::init(dir.into(), Default::default());
    let hub = zust_core::Hub::new(|event, value| println!("{event}: {value}"));
    println!("{:?}", Warp::prepare(&hub).await);
}
