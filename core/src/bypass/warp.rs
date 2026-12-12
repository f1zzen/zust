//! Cloudflare WARP через mihomo: AmneziaWG с маскировкой и MASQUE. Прокси на том же
//! 127.0.0.1:9050, что и у TOR. Регистрация - напрямую в Cloudflare, а где api.cloudflareclient.com
//! не открывается - через воркер Z.UST.

use crate::Hub;
use crate::logger::info;
use crate::platform::{self, PROXY_HOST, PROXY_PORT, PidFile};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

const REG_DIRECT: &str = "https://api.cloudflareclient.com/v0a4471/reg";
const REG_WORKER: &str = "https://api.f1zzen.lol/warp/reg";
const MASKS: &str = include_str!("warp_masks.txt");
/// Куда стучится AWG (None - адрес из регистрации). Провайдеры режут разные порты,
/// поэтому выходов несколько: fallback берёт первый живой.
const AWG_ENDPOINTS: [(Option<&str>, u16); 4] = [
    (None, 2408),
    (Some("188.114.97.3"), 8886),
    (None, 4500),
    (Some("188.114.97.3"), 1701),
];
/// Управление mihomo: только для Z.UST, порт рядом с прокси.
const CONTROL: &str = "127.0.0.1:9051";
const GROUP: &str = "WARP";
const CHECK_URL: &str = "https://cp.cloudflare.com/generate_204";
const START_LIMIT: Duration = Duration::from_secs(45);

static GENERATION: AtomicU64 = AtomicU64::new(0);
/// Маски из gist или кэша; None - встроенные.
static REMOTE_MASKS: Mutex<Option<String>> = Mutex::new(None);

pub const NO_ROUTE: &str = "WARP не подключился: ни один протокол не ответил";
const NO_SERVER: &str = "Не удалось связаться с сервером WARP";
const BUSY: &str = "Сервер WARP перегружен, попробуйте через несколько минут";
const REG_FAILED: &str = "Регистрация WARP не прошла";
const EXITED: &str = "mihomo завершился";

/// WARP недоступен из этой сети - стоит предложить TOR.
pub fn tor_may_help(e: &str) -> bool {
    [NO_ROUTE, NO_SERVER, BUSY, REG_FAILED]
        .iter()
        .any(|p| e.starts_with(p))
}

/// Режим "весь компьютер" через TUN (любые программы и UDP).
pub const TUN: bool = cfg!(any(windows, target_os = "linux", target_os = "macos"));

/// Устройство WARP.
#[derive(Serialize, Deserialize, Clone)]
struct Device {
    key: String,
    v4: String,
    v6: String,
    peer: String,
    host: String,
}

/// Устройство AWG и MASQUE. more_wg / more_mq - отдельные устройства для остальных выходов,
/// если их зарегистрировали ранние сборки 3.1.0; новых не регистрируем: у Cloudflare лимит.
#[derive(Serialize, Deserialize, Clone)]
struct Account {
    /// WireGuard: свой ключ, адреса и ключ сервера
    wg_key: String,
    wg_v4: String,
    wg_v6: String,
    wg_peer: String,
    wg_host: String,
    /// MASQUE: ключ P-256 (SEC1 DER) и ключ сервера (SPKI DER), оба в base64.
    /// Пустой - MASQUE не зарегистрировался, попробуем при следующем запуске.
    mq_key: String,
    mq_v4: String,
    mq_v6: String,
    mq_peer: String,
    mq_host: String,
    #[serde(default)]
    more_wg: Vec<Device>,
    #[serde(default)]
    more_mq: Vec<Device>,
}

impl Account {
    fn wg(&self, i: usize) -> Device {
        if i == 0 {
            Device {
                key: self.wg_key.clone(),
                v4: self.wg_v4.clone(),
                v6: self.wg_v6.clone(),
                peer: self.wg_peer.clone(),
                host: self.wg_host.clone(),
            }
        } else {
            self.more_wg
                .get(i - 1)
                .cloned()
                .unwrap_or_else(|| self.wg(0))
        }
    }

    fn mq(&self, i: usize) -> Device {
        if i == 0 {
            Device {
                key: self.mq_key.clone(),
                v4: self.mq_v4.clone(),
                v6: self.mq_v6.clone(),
                peer: self.mq_peer.clone(),
                host: self.mq_host.clone(),
            }
        } else {
            self.more_mq
                .get(i - 1)
                .cloned()
                .unwrap_or_else(|| self.mq(0))
        }
    }

    fn has_mq(&self) -> bool {
        !self.mq_key.is_empty()
    }

    fn set_mq(&mut self, d: Device) {
        self.mq_key = d.key;
        self.mq_v4 = d.v4;
        self.mq_v6 = d.v6;
        self.mq_peer = d.peer;
        self.mq_host = d.host;
    }
}

#[derive(Deserialize)]
struct Reg {
    /// в ответе на смену ключа его нет
    #[serde(default)]
    id: String,
    token: Option<String>,
    config: RegConfig,
}

#[derive(Deserialize)]
struct RegConfig {
    interface: RegInterface,
    peers: Vec<RegPeer>,
}

#[derive(Deserialize)]
struct RegInterface {
    addresses: RegAddr,
}

#[derive(Deserialize)]
struct RegAddr {
    v4: String,
    v6: String,
}

#[derive(Deserialize)]
struct RegPeer {
    public_key: String,
    endpoint: RegEndpoint,
}

#[derive(Deserialize)]
struct RegEndpoint {
    v4: String,
}

/// "162.159.192.4:0" → "162.159.192.4"
fn host(endpoint: &str) -> String {
    endpoint
        .rsplit_once(':')
        .map_or(endpoint, |(h, _)| h)
        .to_string()
}

pub struct Warp;

impl Warp {
    pub fn dir() -> PathBuf {
        let dir = crate::paths::data_dir().join("warp");
        let _ = fs::create_dir_all(&dir);
        dir
    }

    fn pid_file() -> PathBuf {
        Self::dir().join("mihomo.pid")
    }

    fn binary() -> Result<PathBuf, String> {
        let name = if cfg!(windows) {
            "mihomo.exe"
        } else {
            "mihomo"
        };
        let bundled = crate::paths::resource_dir().join("mihomo").join(name);
        if bundled.is_file() {
            return Ok(bundled);
        }
        platform::find_in_path(name).ok_or_else(|| "Не найден mihomo для WARP".into())
    }

    pub fn is_running() -> bool {
        #[cfg(target_os = "macos")]
        if daemon::is_running() {
            return true;
        }
        PidFile::alive(&Self::pid_file(), "mihomo").is_some()
    }

    pub fn stop() {
        Self::halt(false);
    }

    /// keep_daemon: служба macOS сейчас же перезапустится с новым конфигом, лишний запрос пароля не нужен.
    fn halt(keep_daemon: bool) {
        GENERATION.fetch_add(1, Ordering::SeqCst);
        platform::disable_system_proxy_if_ours();
        PidFile::kill(&Self::pid_file(), "mihomo");
        #[cfg(target_os = "macos")]
        if !keep_daemon {
            daemon::stop();
        }
        #[cfg(not(target_os = "macos"))]
        let _ = keep_daemon;
    }

    fn log_file() -> PathBuf {
        #[cfg(target_os = "macos")]
        if daemon::installed() {
            return daemon::log_file();
        }
        Self::dir().join("mihomo.log")
    }

    /// WARP. tun - весь трафик компьютера через TUN, иначе только прокси 127.0.0.1:9050.
    pub async fn start(app: Hub, tun: bool) -> Result<(), String> {
        Self::halt(tun && cfg!(target_os = "macos"));
        crate::bypass::tor::Tor::stop();
        let generation = GENERATION.load(Ordering::SeqCst);
        let (account, remote) =
            tokio::join!(abortable(generation, Self::account(&app)), load_masks());
        let account = match account? {
            Ok(a) => a,
            // старая служба macOS держит весь трафик (например, TUN в уже выключенный TOR)
            #[cfg(target_os = "macos")]
            Err(_) if daemon::installed() => {
                daemon::stop();
                abortable(generation, Self::account(&app)).await??
            }
            Err(e) => return Err(e),
        };
        info(&app, "[WARP] Подключаюсь...");
        let mut r = Self::run(&app, &account, tun, generation).await?;
        if remote && r.as_ref().is_err_and(|e| e.starts_with(EXITED)) {
            info(
                &app,
                "[WARP] Маски из gist не подошли, использую встроенные",
            );
            *REMOTE_MASKS.lock().unwrap() = None;
            r = Self::run(&app, &account, tun, generation).await?;
        }
        match r {
            Ok(()) => {
                info(&app, "[WARP] Подключено.");
                tokio::spawn(watch(app, generation));
                Ok(())
            }
            Err(e) => {
                Self::stop();
                Err(e)
            }
        }
    }

    async fn run(
        app: &Hub,
        account: &Account,
        tun: bool,
        generation: u64,
    ) -> Result<Result<(), String>, String> {
        if let Err(e) = Self::launch(app, &config(account, tun), tun) {
            return Ok(Err(e));
        }
        abortable(generation, wait_ready()).await
    }

    /// TUN поверх уже подключённого TOR: весь трафик компьютера уходит в 127.0.0.1:9050.
    pub async fn start_tor_tun(app: Hub) -> Result<(), String> {
        PidFile::kill(&Self::pid_file(), "mihomo");
        let generation = GENERATION.load(Ordering::SeqCst);
        Self::launch(&app, &tor_tun_config(), true)?;
        for _ in 0..30 {
            if !Self::is_running() {
                break;
            }
            if control_get(&format!("http://{CONTROL}/version"))
                .await
                .is_ok()
            {
                info(&app, "[TOR] Весь трафик компьютера идёт через TOR.");
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            if GENERATION.load(Ordering::SeqCst) != generation {
                return Err("interrupted".into());
            }
        }
        let log = fs::read_to_string(Self::log_file()).unwrap_or_default();
        let last = log
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        PidFile::kill(&Self::pid_file(), "mihomo");
        Err(format!("TUN не поднялся: {last}"))
    }

    fn launch(app: &Hub, config: &str, tun: bool) -> Result<(), String> {
        let mut bin = Self::binary()?;
        #[cfg(target_os = "linux")]
        if tun {
            bin = tun_binary(app, &bin)?;
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (app, tun, &mut bin);
        let dir = Self::dir();
        fs::write(dir.join("config.yaml"), config).map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        if tun {
            info(
                app,
                "[VPN] Нужны права администратора, чтобы включить VPN для всего компьютера.",
            );
            PidFile::kill(&Self::pid_file(), "mihomo");
            return daemon::start(&bin, &dir.join("config.yaml"));
        }
        #[cfg(target_os = "macos")]
        daemon::stop();
        let log = fs::File::create(dir.join("mihomo.log")).map_err(|e| e.to_string())?;
        let child = platform::command(&bin)
            .arg("-d")
            .arg(&dir)
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone().map_err(|e| e.to_string())?)
            .stderr(log)
            .spawn()
            .map_err(|e| format!("Не удалось запустить mihomo: {e}"))?;
        PidFile::write(&Self::pid_file(), child.id(), "");
        Ok(())
    }

    async fn account(app: &Hub) -> Result<Account, String> {
        if let Some(mut a) = Self::load() {
            if !a.has_mq() {
                // AWG уже есть: без MASQUE подключимся, ошибку только запишем
                match register_mq().await {
                    Ok(d) => {
                        a.set_mq(d);
                        Self::save(&a);
                    }
                    Err(e) => info(app, &format!("[WARP] MASQUE не зарегистрирован: {e}")),
                }
            }
            return Ok(a);
        }
        info(app, "[WARP] Регистрирую устройство в Cloudflare WARP...");
        let a = register(app).await?;
        Self::save(&a);
        Ok(a)
    }

    /// Регистрация (один раз) и config.yaml для mihomo. Возвращает папку с конфигом.
    pub async fn prepare(app: &Hub) -> Result<PathBuf, String> {
        let account = Self::account(app).await?;
        let dir = Self::dir();
        fs::write(dir.join("config.yaml"), config(&account, false)).map_err(|e| e.to_string())?;
        Ok(dir)
    }

    /// Задержка каждого выхода в мс, None - не отвечает. Для проверки и логов.
    pub async fn delays() -> Vec<(String, Option<u64>)> {
        let mut out = Vec::new();
        for (name, _) in outbounds() {
            let url = format!(
                "http://{CONTROL}/proxies/{}/delay?timeout=8000&url={CHECK_URL}",
                url::form_urlencoded::byte_serialize(name.as_bytes()).collect::<String>()
            );
            let ms = control_get(&url)
                .await
                .ok()
                .and_then(|v| v["delay"].as_u64());
            out.push((name, ms));
        }
        out
    }

    fn load() -> Option<Account> {
        serde_json::from_str(&fs::read_to_string(Self::dir().join("account.json")).ok()?).ok()
    }

    fn save(a: &Account) {
        let path = Self::dir().join("account.json");
        let _ = fs::write(&path, serde_json::to_string_pretty(a).unwrap_or_default());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
    }
}

async fn abortable<T>(
    generation: u64,
    fut: impl std::future::Future<Output = T>,
) -> Result<T, String> {
    let stopped = async {
        while GENERATION.load(Ordering::SeqCst) == generation {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::select! {
        v = fut => Ok(v),
        () = stopped => Err("interrupted".into()),
    }
}

/// Запрос к API регистрации: сначала напрямую (у каждого пользователя свой лимит Cloudflare),
/// если не вышло - через воркер Z.UST. path - "" или "/<id>".
async fn send(path: &str, token: Option<&str>, body: serde_json::Value) -> Result<Reg, String> {
    let direct = reqwest::Client::builder()
        .user_agent("WARP for Android")
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = direct
        .request(method(path), format!("{REG_DIRECT}{path}"))
        .header("CF-Client-Version", "a-6.35-4471")
        .json(&body);
    if let Some(t) = token {
        req = req.bearer_auth(t);
    }
    if let Ok(reg) = try_send(req).await {
        return Ok(reg);
    }
    let worker = reqwest::Client::builder()
        .user_agent("Zust/1.0")
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = worker
        .request(method(path), format!("{REG_WORKER}{path}"))
        .json(&body);
    if let Some(t) = token {
        req = req.bearer_auth(t);
    }
    try_send(req).await
}

/// Новое устройство - POST, смена ключа - PATCH.
fn method(path: &str) -> reqwest::Method {
    if path.is_empty() {
        reqwest::Method::POST
    } else {
        reqwest::Method::PATCH
    }
}

async fn try_send(req: reqwest::RequestBuilder) -> Result<Reg, String> {
    let res = req.send().await.map_err(|e| format!("{NO_SERVER}: {e}"))?;
    let status = res.status();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(BUSY.into());
    }
    if !status.is_success() {
        return Err(format!("{REG_FAILED}: {status}"));
    }
    let text = res.text().await.map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| {
        let head: String = text.chars().take(200).collect();
        format!("Непонятный ответ WARP ({e}): {head}")
    })
}

fn reg_body(key: &str) -> serde_json::Value {
    let tos = chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string();
    serde_json::json!({
        "key": key, "tos": tos, "model": "PC", "type": "Android", "locale": "en_US",
        "key_type": "curve25519", "tunnel_type": "wireguard",
    })
}

async fn register_wg() -> Result<Device, String> {
    let wg = x25519_dalek::StaticSecret::random_from_rng(rand::rngs::OsRng);
    let public = B64.encode(x25519_dalek::PublicKey::from(&wg).as_bytes());
    let a = send("", None, reg_body(&public)).await?;
    let peer = a.config.peers.first().ok_or("Пустой ответ WARP")?;
    Ok(Device {
        key: B64.encode(wg.to_bytes()),
        v4: a.config.interface.addresses.v4.clone(),
        v6: a.config.interface.addresses.v6.clone(),
        peer: peer.public_key.clone(),
        host: host(&peer.endpoint.v4),
    })
}

/// MASQUE: регистрируем устройство и меняем его ключ на P-256 (WireGuard-ключ при этом пропадает).
async fn register_mq() -> Result<Device, String> {
    let dummy = x25519_dalek::StaticSecret::random_from_rng(rand::rngs::OsRng);
    let b = send(
        "",
        None,
        reg_body(&B64.encode(x25519_dalek::PublicKey::from(&dummy).as_bytes())),
    )
    .await?;
    let token = b.token.ok_or("WARP не выдал токен")?;
    let mq = p256::SecretKey::random(&mut rand::rngs::OsRng);
    use p256::pkcs8::EncodePublicKey;
    let public = mq
        .public_key()
        .to_public_key_der()
        .map_err(|e| e.to_string())?;
    let m = send(
        &format!("/{}", b.id),
        Some(&token),
        serde_json::json!({
            "key": B64.encode(public.as_bytes()),
            "key_type": "secp256r1", "tunnel_type": "masque",
        }),
    )
    .await?;
    let peer = m.config.peers.first().ok_or("Пустой ответ WARP")?;
    Ok(Device {
        key: B64.encode(sec1_der(&mq)?),
        v4: m.config.interface.addresses.v4.clone(),
        v6: m.config.interface.addresses.v6.clone(),
        // PEM → base64 DER: без строк BEGIN/END
        peer: peer
            .public_key
            .lines()
            .filter(|l| !l.starts_with("-----"))
            .collect(),
        host: host(&peer.endpoint.v4),
    })
}

/// Без AWG не подключиться - это ошибка; MASQUE не вышел - зарегистрируем в следующий раз.
async fn register(app: &Hub) -> Result<Account, String> {
    let wg = register_wg().await?;
    let mut a = Account {
        wg_key: wg.key,
        wg_v4: wg.v4,
        wg_v6: wg.v6,
        wg_peer: wg.peer,
        wg_host: wg.host,
        mq_key: String::new(),
        mq_v4: String::new(),
        mq_v6: String::new(),
        mq_peer: String::new(),
        mq_host: String::new(),
        more_wg: Vec::new(),
        more_mq: Vec::new(),
    };
    match register_mq().await {
        Ok(d) => a.set_mq(d),
        Err(e) => info(app, &format!("[WARP] MASQUE не зарегистрирован: {e}")),
    }
    Ok(a)
}

/// SEC1 DER с идентификатором кривой: без него Go (mihomo) ключ не читает.
fn sec1_der(key: &p256::SecretKey) -> Result<Vec<u8>, String> {
    use p256::elliptic_curve::sec1::ToEncodedPoint;
    use sec1::der::Encode;
    let secret = key.to_bytes();
    let public = key.public_key().to_encoded_point(false);
    sec1::EcPrivateKey {
        private_key: &secret,
        parameters: Some(sec1::EcParameters::NamedCurve(
            sec1::der::asn1::ObjectIdentifier::new_unwrap("1.2.840.10045.3.1.7"),
        )),
        public_key: Some(public.as_bytes()),
    }
    .to_der()
    .map_err(|e| e.to_string())
}

/// Маски первого пакета AWG: (i1, строка с i2 или пустая).
fn masks() -> Vec<(String, String)> {
    let remote = REMOTE_MASKS.lock().unwrap().clone();
    parse_masks(remote.as_deref().unwrap_or(MASKS))
        .into_iter()
        .map(|(i1, i2)| {
            let i2 = if i2.is_empty() {
                String::new()
            } else {
                format!("\n    i2: {i2}")
            };
            (i1.to_string(), i2)
        })
        .collect()
}

/// Строки `имя|i1|i2`; неверные пропускаются: текст из gist попадает прямо в конфиг mihomo.
fn parse_masks(text: &str) -> Vec<(&str, &str)> {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|line| {
            let mut parts = line.trim_end_matches('\r').split('|');
            let (name, i1, i2) = (parts.next()?, parts.next()?, parts.next().unwrap_or(""));
            let ok = parts.next().is_none()
                && !name.is_empty()
                && name.len() <= 20
                && name.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'
                })
                && valid_mask(i1)
                && (i2.is_empty() || valid_mask(i2));
            ok.then_some((i1, i2))
        })
        .collect()
}

/// Только теги AmneziaWG: <b 0x..>, <r N>, <rc N>, <rd N>, <t>, <c>.
fn valid_mask(s: &str) -> bool {
    static TAGS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^(?:<(?:b 0x(?:[0-9a-fA-F]{2})+|r[cd]? (?:\d{1,3}|1000)|t|c)>)+$")
            .unwrap()
    });
    s.len() <= 8000 && TAGS.is_match(s)
}

/// Маски: gist → кэш → встроенные. true - не встроенные.
async fn load_masks() -> bool {
    let cache = Warp::dir().join("masks.txt");
    let fresh = async {
        let client = reqwest::Client::builder().build().ok()?;
        crate::mirror::fetch_text(&client, crate::mirror::gist_file("warp_masks.txt"), |t| {
            !parse_masks(t).is_empty()
        })
        .await
        .ok()
    };
    let text = match tokio::time::timeout(Duration::from_secs(4), fresh).await {
        Ok(Some(t)) => {
            let _ = fs::write(&cache, &t);
            Some(t)
        }
        _ => fs::read_to_string(&cache)
            .ok()
            .filter(|t| !parse_masks(t).is_empty()),
    }
    .filter(|t| parse_masks(t) != parse_masks(MASKS));
    let remote = text.is_some();
    *REMOTE_MASKS.lock().unwrap() = text;
    remote
}

/// Выходы в порядке, в котором их пробует группа fallback: (имя, yaml без имени).
fn outbounds_for(a: &Account) -> Vec<(String, String)> {
    outbounds_with(a, &masks())
}

fn outbounds_with(a: &Account, masks: &[(String, String)]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (server, port) in AWG_ENDPOINTS {
        for (i1, i2) in masks {
            let n = out.len();
            let d = a.wg(n);
            let server = server.unwrap_or(&d.host);
            out.push((
                format!("AWG {}", n + 1),
                format!(
                    "  type: wireguard\n  server: {server}\n  port: {port}\n  ip: {}\n  ipv6: {}\n  \
                     private-key: {}\n  public-key: {}\n  allowed-ips: ['0.0.0.0/0', '::/0']\n  \
                     udp: true\n  mtu: 1280\n  remote-dns-resolve: true\n  dns: [1.1.1.1, 1.0.0.1]\n  \
                     amnezia-wg-option:\n    version: 3\n    jc: 6\n    jmin: 10\n    jmax: 50\n    \
                     i1: {i1}{i2}\n",
                    d.v4, d.v6, d.key, d.peer
                ),
            ));
        }
    }
    for (i, (name, extra)) in [("MASQUE", ""), ("MASQUE h2", "  network: h2\n")]
        .into_iter()
        .enumerate()
    {
        if !a.has_mq() {
            break;
        }
        let d = a.mq(i);
        out.push((
            name.into(),
            format!(
                "  type: masque\n  server: {}\n  port: 443\n  sni: 4pda.to\n  ip: {}\n  ipv6: {}\n  \
                 private-key: {}\n  public-key: {}\n  mtu: 1280\n  udp: true\n  \
                 remote-dns-resolve: true\n  dns: [1.1.1.1, 1.0.0.1]\n{extra}",
                d.host, d.v4, d.v6, d.key, d.peer
            ),
        ));
    }
    out
}

fn outbounds() -> Vec<(String, String)> {
    Warp::load().map(|a| outbounds_for(&a)).unwrap_or_default()
}

/// Домашняя сеть (роутер, принтеры) - напрямую, не в WARP или TOR.
const LAN_RULES: &str = "- IP-CIDR,10.0.0.0/8,DIRECT,no-resolve\n- IP-CIDR,172.16.0.0/12,DIRECT,no-resolve\n\
                         - IP-CIDR,192.168.0.0/16,DIRECT,no-resolve\n- IP-CIDR,169.254.0.0/16,DIRECT,no-resolve\n";

/// TUN: весь трафик, DNS через fake-ip - имена сайтов разрешает уже выход (WARP или TOR).
const TUN_BLOCK: &str = "tun:\n  enable: true\n  stack: system\n  auto-route: true\n  \
    auto-detect-interface: true\n  dns-hijack: ['any:53', 'tcp://any:53']\n\
    dns:\n  enable: true\n  ipv6: true\n  enhanced-mode: fake-ip\n  fake-ip-range: 198.18.0.1/16\n  \
    fake-ip-filter: ['*.lan', '+.local', '+.localhost']\n  nameserver: ['77.88.8.8', '1.1.1.1']\n\n";

fn config(a: &Account, tun: bool) -> String {
    config_with(a, tun, &masks())
}

fn config_with(a: &Account, tun: bool, masks: &[(String, String)]) -> String {
    let list = outbounds_with(a, masks);
    let mut c = format!(
        "mixed-port: {PROXY_PORT}\nbind-address: {PROXY_HOST}\nallow-lan: false\nipv6: true\n\
         mode: rule\nlog-level: {}\nexternal-controller: {CONTROL}\n\
         profile:\n  store-selected: false\n\n",
        log_level()
    );
    if tun {
        c.push_str(TUN_BLOCK);
    }
    c.push_str("proxies:\n");
    for (name, body) in &list {
        c.push_str(&format!("- name: \"{name}\"\n{body}"));
    }
    c.push_str(&format!(
        "\nproxy-groups:\n- name: {GROUP}\n  type: fallback\n  url: {CHECK_URL}\n  \
         interval: 60\n  timeout: 3000\n  lazy: false\n  max-failed-times: 2\n  proxies:\n"
    ));
    for (name, _) in &list {
        c.push_str(&format!("    - \"{name}\"\n"));
    }
    c.push_str("\nrules:\n");
    if tun {
        c.push_str(LAN_RULES);
    }
    c.push_str(&format!("- MATCH,{GROUP}\n"));
    c
}

/// ZUST_WARP_LOG=debug - подробный журнал mihomo для разбора проблем.
fn log_level() -> String {
    std::env::var("ZUST_WARP_LOG").unwrap_or_else(|_| "warning".into())
}

/// TUN в TOR. Сам tor и мосты идут напрямую, иначе их трафик ушёл бы в TOR по кругу.
fn tor_tun_config() -> String {
    let mut c = format!(
        "ipv6: true\nmode: rule\nlog-level: warning\nexternal-controller: {CONTROL}\n\
         find-process-mode: always\n\n{TUN_BLOCK}proxies:\n- name: TOR\n  type: socks5\n  \
         server: {PROXY_HOST}\n  port: {PROXY_PORT}\n  udp: false\n\nrules:\n"
    );
    for name in ["tor", "lyrebird", "snowflake-client", "obfs4proxy"] {
        c.push_str(&format!(
            "- PROCESS-NAME,{name},DIRECT\n- PROCESS-NAME,{name}.exe,DIRECT\n"
        ));
    }
    c.push_str(LAN_RULES);
    c.push_str("- MATCH,TOR\n");
    c
}

/// macOS: TUN (utun) создаёт только root, поэтому mihomo работает службой launchd, как zapret.
#[cfg(target_os = "macos")]
mod daemon {
    use crate::platform::{PidFile, run_privileged, shell_quote};
    use std::path::{Path, PathBuf};

    const BASE: &str = "/Library/Application Support/Z.UST/warp";
    const LABEL: &str = "com.f1zzen.zust.warp";
    /// DNS туннеля в динамических настройках macOS (как у VPN через Network Extension):
    /// иначе системный DNS (mDNSResponder - Safari, curl) остаётся роутерным и мимо туннеля.
    const DNS_KEY: &str = "State:/Network/Service/com.f1zzen.zust.warp/DNS";
    // не в /Library/LaunchDaemons: после перезагрузки служба сама не поднимется и не заберёт сеть без Z.UST
    const PLIST: &str = "/Library/Application Support/Z.UST/warp/com.f1zzen.zust.warp.plist";

    pub fn log_file() -> PathBuf {
        Path::new(BASE).join("mihomo.log")
    }

    pub fn installed() -> bool {
        Path::new(PLIST).exists()
    }

    pub fn is_running() -> bool {
        PidFile::alive(&Path::new(BASE).join("mihomo.pid"), "mihomo").is_some()
    }

    /// Скрипт службы: PID, DNS через туннель и mihomo. sh через exec становится mihomo - PID тот же.
    /// DNS роутера (192.168.x.1) иначе идёт мимо utun, и имена сайтов разрешает провайдер (с заглушками).
    /// Маршруты пропадают вместе с utun - после выключения или падения в системе ничего не остаётся.
    fn run_script() -> String {
        format!(
            r#"#!/bin/sh
cd "{BASE}" || exit 1
echo $$ > mihomo.pid
chmod 644 mihomo.pid
MAIN=$$
(
    IF=
    DNSIF=
    while kill -0 "$MAIN" 2>/dev/null; do
        if [ -z "$IF" ] || ! /sbin/ifconfig "$IF" 2>/dev/null | /usr/bin/grep -q "inet 198.18.0.1 "; then
            IF=$(/sbin/ifconfig | /usr/bin/awk '/^utun[0-9]+:/ {{ i = $1; sub(":", "", i) }} /inet 198\.18\.0\.1 / {{ print i; exit }}')
        fi
        if [ -n "$IF" ]; then
            FLUSH=
            if [ "$DNSIF" != "$IF" ]; then
                printf 'd.init\nd.add ServerAddresses * 1.1.1.1\nd.add SupplementalMatchDomains * ""\nd.add SearchOrder # 1\nd.add InterfaceName %s\nset {DNS_KEY}\n' "$IF" | /usr/sbin/scutil
                DNSIF=$IF
                FLUSH=1
            fi
            for d in $(/usr/sbin/scutil --dns | /usr/bin/awk '$1 ~ /^nameserver/ && $3 ~ /^[0-9.]+$/ {{ print $3 }}' | /usr/bin/sort -u); do
                /sbin/route -n get "$d" 2>/dev/null | /usr/bin/grep -q "interface: $IF$" && continue
                /sbin/route -n add -host "$d" -interface "$IF" >/dev/null 2>&1 && FLUSH=1
            done
            # старые ответы DNS (с заглушками провайдера) - из кэша
            if [ -n "$FLUSH" ]; then /usr/bin/dscacheutil -flushcache; /usr/bin/killall -HUP mDNSResponder; fi
        fi
        sleep 3
    done
    # mihomo завершился - DNS туннеля убираем, иначе у системы не будет DNS
    printf 'remove {DNS_KEY}\n' | /usr/sbin/scutil
    /usr/bin/dscacheutil -flushcache; /usr/bin/killall -HUP mDNSResponder
) &
exec ./mihomo -d .
"#
        )
    }

    fn plist() -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n<dict>\n\
             \x20   <key>Label</key><string>{LABEL}</string>\n\
             \x20   <key>ProgramArguments</key>\n\
             \x20   <array><string>/bin/sh</string><string>{BASE}/run.sh</string></array>\n\
             \x20   <key>RunAtLoad</key><true/>\n\
             \x20   <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>\n\
             \x20   <key>ThrottleInterval</key><integer>2</integer>\n\
             \x20   <key>StandardOutPath</key><string>{BASE}/mihomo.log</string>\n\
             \x20   <key>StandardErrorPath</key><string>{BASE}/mihomo.log</string>\n\
             </dict>\n</plist>\n"
        )
    }

    fn stop_snippet() -> String {
        let b = shell_quote(BASE);
        format!(
            "/bin/launchctl bootout system/{LABEL} >/dev/null 2>&1 || true\n\
             rm -f {p} {b}/mihomo.pid\n\
             printf 'remove {DNS_KEY}\\n' | /usr/sbin/scutil 2>/dev/null || true\n\
             /usr/bin/dscacheutil -flushcache 2>/dev/null || true\n\
             /usr/bin/killall -HUP mDNSResponder 2>/dev/null || true\n",
            p = shell_quote(PLIST),
        )
    }

    pub fn start(bin: &Path, config: &Path) -> Result<(), String> {
        let plist_file = super::Warp::dir().join("zust-warp.plist");
        std::fs::write(&plist_file, plist()).map_err(|e| e.to_string())?;
        let run_file = super::Warp::dir().join("zust-warp.sh");
        std::fs::write(&run_file, run_script()).map_err(|e| e.to_string())?;
        let q = |p: &Path| shell_quote(&p.to_string_lossy());
        let b = shell_quote(BASE);
        // в конфиге ключи WARP: читает только root
        run_privileged(&format!(
            "set -e\n{stop}\
             mkdir -p {b}\n\
             cp {bin} {b}/mihomo\n\
             cp {config} {b}/config.yaml\n\
             cp {run} {b}/run.sh\n\
             : > {b}/mihomo.log\n\
             /usr/bin/xattr -dr com.apple.quarantine {b} 2>/dev/null || true\n\
             chown -R root:wheel {b}\n\
             chmod 755 {b} {b}/mihomo {b}/run.sh\n\
             chmod 600 {b}/config.yaml\n\
             chmod 644 {b}/mihomo.log\n\
             cp {plist} {p}\n\
             chown root:wheel {p}\n\
             chmod 644 {p}\n\
             I=0\n\
             until /bin/launchctl bootstrap system {p} 2>/dev/null; do\n\
             \x20 I=$((I + 1)); [ $I -lt 10 ] || {{ echo 'launchctl bootstrap не удался' >&2; exit 1; }}\n\
             \x20 sleep 0.5\n\
             done\n\
             I=0\n\
             until [ -s {b}/mihomo.pid ]; do\n\
             \x20 I=$((I + 1)); [ $I -lt 50 ] || {{ tail -n 20 {b}/mihomo.log >&2; exit 1; }}\n\
             \x20 sleep 0.1\n\
             done\n",
            stop = stop_snippet(),
            bin = q(bin),
            config = q(config),
            plist = q(&plist_file),
            run = q(&run_file),
            p = shell_quote(PLIST),
        ))
        .map(|_| ())
        .map_err(|e| format!("mihomo не запустился: {e}"))
    }

    pub fn stop() {
        // нечего останавливать - не спрашиваем пароль
        if installed() {
            let _ = run_privileged(&stop_snippet());
        }
    }
}

/// Linux: TUN требует CAP_NET_ADMIN. mihomo кладётся в папку root и получает право
/// на сеть один раз (pkexec); повторно - только если сборка mihomo сменилась.
#[cfg(target_os = "linux")]
fn tun_binary(app: &Hub, src: &std::path::Path) -> Result<PathBuf, String> {
    let dst = std::path::Path::new("/usr/local/lib/zust/mihomo");
    let same = fs::read(dst)
        .ok()
        .is_some_and(|d| fs::read(src).is_ok_and(|s| s == d));
    let caps = platform::command("getcap")
        .arg(dst)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("cap_net_admin"))
        .unwrap_or(false);
    if same && caps {
        return Ok(dst.to_path_buf());
    }
    info(
        app,
        "[VPN] Нужны права администратора, чтобы включить VPN для всего компьютера.",
    );
    let src = platform::shell_quote(&src.to_string_lossy());
    platform::run_privileged(&format!(
        "set -e\nmkdir -p /usr/local/lib/zust\ninstall -m 755 {src} /usr/local/lib/zust/mihomo\n\
         setcap cap_net_admin,cap_net_raw,cap_net_bind_service+ep /usr/local/lib/zust/mihomo\n"
    ))?;
    Ok(dst.to_path_buf())
}

async fn control_get(url: &str) -> Result<serde_json::Value, String> {
    let res = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?
        .get(url)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    res.json().await.map_err(|e| e.to_string())
}

fn proxied_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .proxy(
            reqwest::Proxy::all(format!("socks5h://{PROXY_HOST}:{PROXY_PORT}"))
                .map_err(|e| e.to_string())?,
        )
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| e.to_string())
}

/// Проверочный адрес открывается через прокси - значит, хотя бы один выход WARP жив.
async fn alive(client: &reqwest::Client) -> bool {
    client
        .get(CHECK_URL)
        .send()
        .await
        .is_ok_and(|r| r.status().as_u16() == 204)
}

/// Ждёт, пока через прокси откроется проверочный адрес.
async fn wait_ready() -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + START_LIMIT;
    let proxied = proxied_client()?;
    while tokio::time::Instant::now() < deadline {
        if !Warp::is_running() {
            let log = fs::read_to_string(Warp::log_file()).unwrap_or_default();
            let last = log
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("");
            return Err(format!("{EXITED}: {last}"));
        }
        // проверка всех протоколов сразу: до неё весь трафик шёл бы в первый, даже мёртвый
        if test_group().await && alive(&proxied).await {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    Err(NO_ROUTE.into())
}

/// Проверить все выходы группы: fallback сразу переходит на первый живой. true - хоть один ответил.
async fn test_group() -> bool {
    control_get(&format!(
        "http://{CONTROL}/group/{GROUP}/delay?url={CHECK_URL}&timeout=4000"
    ))
    .await
    .ok()
    .and_then(|v| v.as_object().map(|o| o.values().any(|d| d.is_u64())))
    .unwrap_or(false)
}

/// Через какой выход идёт трафик. Сразу после запуска mihomo может ещё не знать.
async fn current() -> Option<String> {
    for _ in 0..20 {
        let now = control_get(&format!("http://{CONTROL}/proxies/{GROUP}"))
            .await
            .ok()
            .and_then(|v| v["now"].as_str().map(String::from))
            .filter(|n| !n.is_empty() && n != GROUP);
        if now.is_some() {
            return now;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    None
}

/// Пересоздать соединения mihomo: после смены сети он шлёт пакеты со старого адреса.
async fn reload() -> bool {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
    else {
        return false;
    };
    client
        .put(format!("http://{CONTROL}/configs?force=true"))
        .json(&serde_json::json!({ "path": "" }))
        .send()
        .await
        .is_ok_and(|r| r.status().is_success())
}

/// Локальный адрес, через который идёт интернет. UDP connect пакетов не отправляет.
fn local_route() -> Option<std::net::IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("1.1.1.1:53").ok()?;
    s.local_addr().ok().map(|a| a.ip())
}

/// Smart-switch: смена сети (раз в 5 с) или две неудачные проверки подряд (раз в 20 с) -
/// mihomo переподключается, но не чаще раза в 45 с из-за нестабильности.
async fn watch(app: Hub, generation: u64) {
    if let Some(name) = current().await {
        info(&app, &format!("[WARP] Протокол: {name}"));
    }
    let Ok(proxied) = proxied_client() else {
        return;
    };
    let mut route = local_route();
    let mut fails = 0;
    let mut tick = 0u32;
    let mut last_reload = tokio::time::Instant::now();
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        if GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        tick += 1;
        let now_route = local_route();
        let reason = if now_route != route && now_route.is_some() {
            route = now_route;
            Some("Сеть сменилась")
        } else if tick.is_multiple_of(4) {
            fails = if alive(&proxied).await { 0 } else { fails + 1 };
            (fails >= 2 && last_reload.elapsed() > Duration::from_secs(45))
                .then_some("Соединение нестабильно")
        } else {
            None
        };
        let Some(reason) = reason else { continue };
        fails = 0;
        last_reload = tokio::time::Instant::now();
        if reload().await && GENERATION.load(Ordering::SeqCst) == generation {
            let name = current()
                .await
                .map(|n| format!(" ({n})"))
                .unwrap_or_default();
            info(&app, &format!("[WARP] {reason} - переподключено{name}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> Account {
        Account {
            wg_key: "k".into(),
            wg_v4: "172.16.0.2".into(),
            wg_v6: "2606::1".into(),
            wg_peer: "p".into(),
            wg_host: "162.159.192.4".into(),
            mq_key: "mk".into(),
            mq_v4: "172.16.0.2".into(),
            mq_v6: "2606::2".into(),
            mq_peer: "mp".into(),
            mq_host: "162.159.198.2".into(),
            more_wg: (2..=4)
                .map(|i| Device {
                    key: format!("k{i}"),
                    v4: "172.16.0.2".into(),
                    v6: "2606::1".into(),
                    peer: "p".into(),
                    host: "162.159.192.4".into(),
                })
                .collect(),
            more_mq: vec![Device {
                key: "mk2".into(),
                v4: "172.16.0.2".into(),
                v6: "2606::2".into(),
                peer: "mp".into(),
                host: "162.159.198.2".into(),
            }],
        }
    }

    #[test]
    fn outbounds_in_order() {
        let names: Vec<String> = outbounds_for(&account()).into_iter().map(|o| o.0).collect();
        assert_eq!(
            names,
            ["AWG 1", "AWG 2", "AWG 3", "AWG 4", "MASQUE", "MASQUE h2"]
        );
    }

    #[test]
    fn own_device_per_outbound() {
        let keys: std::collections::HashSet<String> = outbounds_for(&account())
            .iter()
            .filter_map(|(_, y)| {
                y.lines()
                    .find(|l| l.contains("private-key"))
                    .map(String::from)
            })
            .collect();
        assert_eq!(keys.len(), 6);
    }

    #[test]
    fn one_device_serves_all_outbounds() {
        let mut a = account();
        a.more_wg.clear();
        a.more_mq.clear();
        let out = outbounds_for(&a);
        assert_eq!(out.len(), 6);
        assert!(out.iter().all(|(n, y)| {
            y.contains(if n.starts_with("AWG") {
                "private-key: k\n"
            } else {
                "private-key: mk\n"
            })
        }));
    }

    #[test]
    fn no_masque_until_registered() {
        let mut a = account();
        a.mq_key.clear();
        let names: Vec<String> = outbounds_for(&a).into_iter().map(|o| o.0).collect();
        assert_eq!(names, ["AWG 1", "AWG 2", "AWG 3", "AWG 4"]);
    }

    #[test]
    fn config_has_group_and_port() {
        let c = config(&account(), false);
        assert!(c.contains("mixed-port: 9050"));
        assert!(c.contains("type: fallback"));
        assert!(c.contains("port: 8886"));
        assert!(c.ends_with("- MATCH,WARP\n"));
    }

    /// Конфиг с ключами настоящего формата проходит `mihomo -t`: cargo test -- --ignored
    #[test]
    #[ignore]
    fn mihomo_accepts_config() {
        use p256::pkcs8::EncodePublicKey;
        let wg = x25519_dalek::StaticSecret::random_from_rng(rand::rngs::OsRng);
        let mq = p256::SecretKey::random(&mut rand::rngs::OsRng);
        let peer = p256::SecretKey::random(&mut rand::rngs::OsRng);
        let mut a = account();
        a.wg_key = B64.encode(wg.to_bytes());
        a.wg_peer = B64.encode(x25519_dalek::PublicKey::from(&wg).as_bytes());
        a.mq_key = B64.encode(sec1_der(&mq).unwrap());
        a.mq_peer = B64.encode(peer.public_key().to_public_key_der().unwrap().as_bytes());
        for d in &mut a.more_wg {
            d.key = a.wg_key.clone();
            d.peer = a.wg_peer.clone();
        }
        for d in &mut a.more_mq {
            d.key = a.mq_key.clone();
            d.peer = a.mq_peer.clone();
        }
        mihomo_check("zust-warp-test", &config(&a, true));
        // две маски, вторая с i2 - как может прийти из gist
        let mut masks = masks();
        masks.push(("<b 0xc700><r 16><t>".into(), "\n    i2: <rc 8><c>".into()));
        mihomo_check("zust-warp-masks-test", &config_with(&a, false, &masks));
    }

    fn mihomo_check(name: &str, config: &str) {
        let dir = std::env::temp_dir().join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.yaml"), config).unwrap();
        let out = std::process::Command::new(Warp::binary().unwrap())
            .args(["-t", "-d"])
            .arg(&dir)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string()
            + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{text}");
    }

    #[test]
    #[ignore]
    fn mihomo_accepts_tor_tun() {
        let dir = std::env::temp_dir().join("zust-warp-tor-test");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.yaml"), tor_tun_config()).unwrap();
        let out = std::process::Command::new(Warp::binary().unwrap())
            .args(["-t", "-d"])
            .arg(&dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    #[test]
    fn builtin_masks_valid() {
        assert_eq!(parse_masks(MASKS).len(), 1);
        assert_eq!(masks().len(), 1);
    }

    #[test]
    fn bad_masks_rejected() {
        for m in [
            "",
            "<b 0xc7>\n",
            "<b 0xc7>\"",
            "<b 0xc7>: x",
            "<b 0xc7>{}",
            "<b 0xc>",
            "<r 1001>",
            "<x>",
            "<b 0xc7> <t>",
        ] {
            assert!(!valid_mask(m), "{m:?}");
        }
        assert!(!valid_mask(&format!("<b 0x{}>", "ab".repeat(4000))));
        assert!(valid_mask("<b 0xc7aB><r 1000><rc 5><rd 0><t><c>"));
    }

    #[test]
    fn mask_lines_filtered() {
        let text = "# x\nok|<t>|\nBad|<t>|\nyaml|<t>\"}|\nlong_name_over_twenty|<t>|\nwin|<c>|<t>\r\nthree|<t>|<t>|<t>\n";
        assert_eq!(parse_masks(text), [("<t>", ""), ("<c>", "<t>")]);
        let two = config_with(
            &account(),
            false,
            &[("<t>".into(), String::new()), ("<c>".into(), String::new())],
        );
        assert!(two.contains("\"AWG 8\"") && !two.contains("\"AWG 9\""));
    }

    #[test]
    fn tor_hint() {
        assert!(tor_may_help(NO_ROUTE));
        assert!(tor_may_help(&format!("{NO_SERVER}: timeout")));
        assert!(!tor_may_help("Не найден mihomo для WARP"));
    }

    #[test]
    fn endpoint_host() {
        assert_eq!(host("162.159.192.4:0"), "162.159.192.4");
    }
}
