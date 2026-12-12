//! TOR с мостами. На Windows используется tor.exe из комплекта, на Linux - системный tor.

use crate::Hub;
use crate::logger::info;
use crate::platform::{self, PROXY_HOST, PROXY_PORT, PidFile};
use regex::Regex;
use std::fs;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const WORKER_URL: &str = "https://api.f1zzen.lol/";
const MOAT_URL: &str = "https://bridges.torproject.org/moat/circumvention/settings";
/// Открытые списки мостов (обновляются каждые несколько часов).
/// Открытые списки мостов на GitHub: (репозиторий, ветка, файл).
const BRIDGE_LISTS: [(&str, &str, &str); 5] = [
    (
        "igareck/vpn-configs-for-russia",
        "main",
        "TOR-BRIDGES/TOR_BRIDGES_TOP100.txt",
    ),
    (
        "igareck/vpn-configs-for-russia",
        "main",
        "TOR-BRIDGES/TOR_BRIDGES_WEBTUNNEL.txt",
    ),
    (
        "igareck/vpn-configs-for-russia",
        "main",
        "TOR-BRIDGES/TOR_BRIDGES_OBFS4.txt",
    ),
    // собираются с torproject.org каждые 5 минут, в *_tested - те, что недавно отвечали
    (
        "scriptzteam/Tor-Bridges-Collector-v2",
        "main",
        "bridges/webtunnel_tested.txt",
    ),
    (
        "scriptzteam/Tor-Bridges-Collector-v2",
        "main",
        "bridges/obfs4_tested.txt",
    ),
];
/// Встроенные мосты Tor Browser (snowflake, meek): адреса посредников иногда меняются.
const BUILTIN_URL: &str = "https://bridges.torproject.org/moat/circumvention/builtin";
/// meek - медленный, но держится дольше всех: идёт через CDN. Пробуем последним.
const MEEK: &str = "meek_lite 192.0.2.20:80 url=https://1603026938.rsc.cdn77.org front=www.phpmyadmin.net utls=HelloRandomizedALPN";
/// Snowflake из Tor Browser 16 - на случай, если свежие строки получить не удалось.
const SNOWFLAKE: [&str; 2] = [
    "snowflake 192.0.2.3:80 2B280B23E1107BB62ABFC40DDCC8824814F80A72 fingerprint=2B280B23E1107BB62ABFC40DDCC8824814F80A72 url=https://1098762253.rsc.cdn77.org/ fronts=app.datapacket.com,www.datapacket.com ice=stun:stun.epygi.com:3478,stun:stun.uls.co.za:3478,stun:stun.voipgate.com:3478,stun:stun.mixvoip.com:3478,stun:stun.telnyx.com:3478,stun:stun.hot-chilli.net:3478,stun:stun.fitauto.ru:3478,stun:stun.m-online.net:3478 utls-imitate=hellorandomizedalpn",
    "snowflake 192.0.2.4:80 8838024498816A039FCBBAB14E6F40A0843051FA fingerprint=8838024498816A039FCBBAB14E6F40A0843051FA url=https://1098762253.rsc.cdn77.org/ fronts=app.datapacket.com,www.datapacket.com ice=stun:stun.epygi.com:3478,stun:stun.uls.co.za:3478,stun:stun.voipgate.com:3478,stun:stun.mixvoip.com:3478,stun:stun.telnyx.com:3478,stun:stun.hot-chilli.net:3478,stun:stun.fitauto.ru:3478,stun:stun.m-online.net:3478 utls-imitate=hellorandomizedalpn",
];
const LOG_FILE: &str = "latest.log";
const CACHE_FILE: &str = "bridges.json";
/// Сколько мостов даём tor за одну попытку и сколько попыток делаем.
const BATCH: usize = 10;
const MAX_BATCHES: usize = 4;
/// Нет роста "Bootstrapped N%" дольше этого - берём следующие мосты.
const STALL: Duration = Duration::from_secs(40);
const STALL_SNOWFLAKE: Duration = Duration::from_secs(120);
/// после 25% tor качает список узлов сети: через медленный мост это бывает долго
const STALL_CONSENSUS: Duration = Duration::from_secs(90);
const RUN_LIMIT: Duration = Duration::from_secs(240);
/// обычная пачка мостов: если за это время не дошли до половины, берём следующую
const BATCH_LIMIT: Duration = Duration::from_secs(100);
/// на 0% мосты даже не соединились - ждать дольше незачем
const STALL_ZERO: Duration = Duration::from_secs(25);
const GOOD_KEEP: usize = 30;
const POOL_KEEP: usize = 150;
const PROBE_TIMEOUT: Duration = Duration::from_millis(2500);
const PROBE_LIMIT: Duration = Duration::from_secs(15);
const PROBE_PARALLEL: usize = 80;
const PROBE_LISTS: usize = 300;
/// Сколько ещё ждать остальные источники, когда открытые списки уже пришли.
const FETCH_GRACE: Duration = Duration::from_secs(5);

/// Номер текущего запуска: поток чтения лога завершается, когда номер меняется.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// Последний процент "Bootstrapped N%".
static PROGRESS: AtomicU32 = AtomicU32::new(0);
/// Номер попытки внутри одного запуска: у каждой свой поток чтения лога.
static RUN: AtomicU64 = AtomicU64::new(0);

struct Binaries {
    tor: PathBuf,
    /// ClientTransportPlugin для obfs4 (и webtunnel, если поддерживается)
    transport: Option<String>,
    webtunnel: bool,
    /// программа для Snowflake (в новых lyrebird он встроен)
    snowflake: Option<String>,
    geoip: Option<(String, String)>,
}

pub struct Tor;

impl Tor {
    pub fn dir() -> PathBuf {
        #[cfg(windows)]
        let name = "tor-expert-bundle";
        #[cfg(not(windows))]
        let name = "tor";
        let dir = crate::paths::data_dir().join(name);
        let _ = fs::create_dir_all(&dir);
        dir
    }

    fn pid_file() -> PathBuf {
        Self::dir().join("tor.pid")
    }

    #[cfg(windows)]
    fn binaries(app: &Hub) -> Result<Binaries, String> {
        Self::sync_resources(app)?;
        Ok(Binaries {
            tor: Self::dir().join("tor").join("tor.exe"),
            // относительный путь: exec в torrc не любит пробелы в путях
            transport: Some("./tor/pluggable_transports/lyrebird.exe".into()),
            webtunnel: true,
            snowflake: Some("./tor/pluggable_transports/lyrebird.exe".into()),
            geoip: Some(("./data/geoip".into(), "./data/geoip6".into())),
        })
    }

    /// macOS и Linux: TOR из папки приложения (Tor Expert Bundle), без него - установленный в системе.
    #[cfg(unix)]
    fn binaries(app: &Hub) -> Result<Binaries, String> {
        let bundled = crate::paths::resource_dir()
            .join("tor")
            .join("tor")
            .join("tor");
        if !bundled.is_file() {
            return Self::system_binaries();
        }
        Self::sync_resources(app)?;
        Ok(Binaries {
            tor: Self::dir().join("tor").join("tor"),
            transport: Some("./tor/pluggable_transports/lyrebird".into()),
            webtunnel: true,
            snowflake: Some("./tor/pluggable_transports/lyrebird".into()),
            geoip: Some(("./data/geoip".into(), "./data/geoip6".into())),
        })
    }

    /// tor и мосты, установленные в системе.
    #[cfg(unix)]
    fn system_binaries() -> Result<Binaries, String> {
        #[cfg(target_os = "macos")]
        let hint = "TOR не установлен. Установите его через Homebrew: brew install tor obfs4proxy";
        #[cfg(not(target_os = "macos"))]
        let hint =
            "TOR не установлен. Установите пакет tor (и lyrebird или obfs4proxy для мостов obfs4).";
        let tor = platform::find_in_path("tor").ok_or(hint)?;
        let lyrebird = platform::find_in_path("lyrebird");
        let webtunnel = lyrebird.is_some();
        let transport = lyrebird
            .or_else(|| platform::find_in_path("obfs4proxy"))
            .map(|p| p.to_string_lossy().to_string());
        let geoip = [
            "/usr/share/tor/geoip",
            "/usr/local/share/tor/geoip",
            "/opt/homebrew/share/tor/geoip",
        ]
        .into_iter()
        .find(|p| Path::new(p).exists())
        .map(|p| (p.to_string(), format!("{p}6")));
        Ok(Binaries {
            tor,
            transport,
            webtunnel,
            snowflake: platform::find_in_path("snowflake-client")
                .map(|p| p.to_string_lossy().to_string()),
            geoip,
        })
    }

    /// Копирует tor из ресурсов приложения. Повторно - после обновления Zust или если
    /// программы в рабочей папке отличаются от установленных: на Windows Z.UST работает
    /// от администратора, и подменённый там tor.exe получил бы те же права.
    fn sync_resources(app: &Hub) -> Result<(), String> {
        let target = Self::dir();
        let marker = target.join(".zust-version");
        let version = env!("CARGO_PKG_VERSION");
        let source = crate::paths::resource_dir().join("tor");
        if !source.is_dir() {
            return Err(format!("Не найдены файлы TOR: {}", source.display()));
        }
        if fs::read_to_string(&marker).ok().as_deref() == Some(version)
            && programs_match(&source.join("tor"), &target.join("tor"))
        {
            return Ok(());
        }
        let copied =
            copy_tree(&source, &target).map_err(|e| format!("Ошибка копирования TOR: {e}"))?;
        // карантин от скачанного zip: без снятия macOS не даст запустить tor
        #[cfg(target_os = "macos")]
        platform::run(
            "/usr/bin/xattr",
            &["-dr", "com.apple.quarantine", &target.to_string_lossy()],
        );
        let _ = fs::write(marker, version);
        info(app, &format!("[TOR] Ресурсы развёрнуты: {copied} файлов"));
        Ok(())
    }

    pub fn is_running() -> bool {
        PidFile::alive(&Self::pid_file(), "tor").is_some()
    }

    pub fn progress() -> u32 {
        PROGRESS.load(Ordering::Relaxed)
    }

    /// Последние строки лога TOR - чтобы показать их после перезапуска интерфейса.
    pub fn replay_logs(app: &Hub) {
        if let Ok(content) = fs::read_to_string(Self::dir().join(LOG_FILE)) {
            let lines: Vec<&str> = content.lines().collect();
            for line in &lines[lines.len().saturating_sub(15)..] {
                let _ = app.emit("log-event", format!("[TOR] {line}"));
            }
        }
    }

    pub fn stop() {
        GENERATION.fetch_add(1, Ordering::SeqCst);
        PROGRESS.store(0, Ordering::Relaxed);
        platform::disable_system_proxy_if_ours();
        PidFile::kill(&Self::pid_file(), "tor");
    }

    pub async fn start(app: Hub) -> Result<(), String> {
        Self::stop();
        // тот же порт 9050
        crate::bypass::warp::Warp::stop();
        let generation = GENERATION.load(Ordering::SeqCst);
        let bins = Self::binaries(&app)?;
        let settings = crate::settings::load();
        let dir = Self::dir();
        // лог дописывается при каждом запуске: не даём ему расти бесконечно
        let log_path = dir.join(LOG_FILE);
        if fs::metadata(&log_path).is_ok_and(|m| m.len() > 1_000_000) {
            let _ = fs::remove_file(&log_path);
        }

        let mut cache = Cache::load(&dir);
        let usable = |list: &[String]| -> Vec<String> {
            list.iter()
                .filter(|b| bridge_supported(b, &bins))
                .cloned()
                .collect()
        };

        // 1. мосты, через которые получилось в прошлый раз
        let good = usable(&cache.good);
        if !settings.refresh_bridges && !good.is_empty() {
            let batch: Vec<String> = good.into_iter().take(BATCH).collect();
            info(
                &app,
                &format!("[TOR] Пробую прошлые рабочие мосты: {}", batch.len()),
            );
            if Self::run(&app, &bins, &batch, STALL, true, generation).await? {
                return Self::connected(&app, cache, batch);
            }
        }

        // 2. свежие мосты из всех источников, сначала те, что отвечают
        info(&app, "[TOR] Получаю новые мосты...");
        let (mut found, direct_failed) = abortable(generation, fetch_all(&app, None)).await?;
        if !found.snowflake.is_empty() {
            cache.snowflake = found.snowflake.clone();
        }
        if !found.meek.is_empty() {
            cache.meek = found.meek.clone();
        }
        // запас с прошлого раза: вдруг сеть источников сейчас недоступна
        found
            .bridges
            .extend(cache.pool.iter().map(|b| (Source::Lists, b.clone())));
        let candidates: Vec<(Source, String)> = dedup_bridges(found.bridges)
            .into_iter()
            .filter(|(_, b)| bridge_supported(b, &bins))
            .collect();
        info(
            &app,
            &format!(
                "[TOR] Мостов найдено: {}. Проверяю, какие отвечают...",
                candidates.len()
            ),
        );
        let queue = abortable(generation, probe(candidates)).await?;
        info(&app, &format!("[TOR] Отвечают: {}", queue.len()));
        cache.pool = queue.iter().take(POOL_KEEP).cloned().collect();
        cache.save(&dir);

        for batch in queue.chunks(BATCH).take(MAX_BATCHES) {
            info(
                &app,
                &format!("[TOR] Подключаюсь через {} мост(ов)...", batch.len()),
            );
            if Self::run(&app, &bins, batch, STALL, true, generation).await? {
                return Self::connected(&app, cache, batch.to_vec());
            }
        }

        // 3. Snowflake: мосты не нужны, соединение идёт через добровольцев
        if bins.snowflake.is_some() {
            let lines = if cache.snowflake.is_empty() {
                SNOWFLAKE.iter().map(|s| s.to_string()).collect()
            } else {
                cache.snowflake.clone()
            };
            info(
                &app,
                "[TOR] Мосты не подошли. Пробую Snowflake (может занять пару минут)...",
            );
            if Self::run(&app, &bins, &lines, STALL_SNOWFLAKE, false, generation).await? {
                return Self::connected(&app, cache, Vec::new());
            }
        }

        // 4. meek: через CDN, медленно, но блокируют его редко
        if bins.transport.is_some() {
            let lines = if cache.meek.is_empty() {
                vec![MEEK.to_string()]
            } else {
                cache.meek.clone()
            };
            info(
                &app,
                "[TOR] Пробую meek - запасной путь через CDN, работает медленно...",
            );
            if Self::run(&app, &bins, &lines, STALL_SNOWFLAKE, false, generation).await? {
                return Self::connected(&app, cache, Vec::new());
            }
        }

        Self::stop();
        // torproject.org заблокирован - предлагаем настроить zapret
        if queue.is_empty()
            && direct_failed
            && (!crate::bypass::zapret::Zapret::is_running()
                || !crate::bypass::zapret::Zapret::domain_in_list(
                    "list-general.txt",
                    "torproject.org",
                ))
        {
            let _ = app.emit("zapret_repair", ());
            return Err("Похоже, провайдер блокирует torproject.org".into());
        }
        Err(
            "TOR не подключился ни через один мост. Попробуйте ещё раз позже или включите zapret."
                .into(),
        )
    }

    /// Запомнить рабочие мосты и в фоне, уже через сам TOR, набрать свежих на следующий раз.
    fn connected(app: &Hub, mut cache: Cache, batch: Vec<String>) -> Result<(), String> {
        info(app, "[TOR] Подключение установлено.");
        let dir = Self::dir();
        if !batch.is_empty() {
            let mut good = batch;
            good.extend(cache.good.iter().cloned());
            good.dedup();
            let mut seen = std::collections::HashSet::new();
            good.retain(|b| seen.insert(b.clone()));
            good.truncate(GOOD_KEEP);
            cache.good = good;
        }
        cache.save(&dir);

        let generation = GENERATION.load(Ordering::SeqCst);
        let app = app.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(8)).await;
            if GENERATION.load(Ordering::SeqCst) != generation {
                return;
            }
            let proxy = format!("socks5h://{PROXY_HOST}:{PROXY_PORT}");
            let (found, _) = fetch_all(&Hub::silent(), Some(&proxy)).await;
            // открытые списки и так скачаются при следующем запуске; здесь ценны мосты
            // с torproject.org, до которого без TOR можно не достучаться
            let fresh: Vec<String> = dedup_bridges(found.bridges)
                .into_iter()
                .filter(|(s, _)| *s != Source::Lists)
                .map(|(_, b)| b)
                .collect();
            if fresh.is_empty() || GENERATION.load(Ordering::SeqCst) != generation {
                return;
            }
            let mut cache = Cache::load(&dir);
            let n = fresh.len();
            let mut pool = fresh;
            pool.extend(cache.pool);
            let mut seen = std::collections::HashSet::new();
            pool.retain(|b| seen.insert(b.clone()));
            pool.truncate(POOL_KEEP);
            cache.pool = pool;
            if !found.snowflake.is_empty() {
                cache.snowflake = found.snowflake;
            }
            if !found.meek.is_empty() {
                cache.meek = found.meek;
            }
            cache.save(&dir);
            info(
                &app,
                &format!("[TOR] Сохранено мостов на следующий раз: {n}"),
            );
        });
        Ok(())
    }

    fn config(bins: &Binaries, bridges: &[String]) -> String {
        let mut c = format!(
            "SocksPort {PROXY_HOST}:{PROXY_PORT}\n\
             DataDirectory ./data\n\
             UseBridges 1\n\
             UpdateBridgesFromAuthority 0\n\
             AvoidDiskWrites 1\n\
             SafeLogging 1\n\
             ClientOnly 1\n\
             KeepalivePeriod 30\n\
             Log notice file ./{LOG_FILE}\n"
        );
        if let Some((v4, v6)) = &bins.geoip {
            c.push_str(&format!("GeoIPFile {v4}\nGeoIPv6File {v6}\n"));
        }
        let has = |kind: &str| bridges.iter().any(|b| bridge_kind(b) == kind);
        if let Some(pt) = &bins.transport {
            let mut kinds = Vec::new();
            if has("obfs4") {
                kinds.push("obfs4");
            }
            if has("webtunnel") && bins.webtunnel {
                kinds.push("webtunnel");
            }
            if has("meek_lite") {
                kinds.push("meek_lite");
            }
            if !kinds.is_empty() {
                c.push_str(&format!(
                    "ClientTransportPlugin {} exec {pt}\n",
                    kinds.join(",")
                ));
            }
        }
        if let Some(pt) = &bins.snowflake
            && has("snowflake")
        {
            c.push_str(&format!("ClientTransportPlugin snowflake exec {pt}\n"));
        }
        for b in bridges {
            c.push_str(&format!("Bridge {}\n", strip_bridge(b)));
        }
        c
    }

    /// Мосты из torrc прошлых версий Z.UST (до bridges.json).
    fn bridges_from_file(path: &Path) -> Vec<String> {
        fs::read_to_string(path)
            .map(|t| {
                t.lines()
                    .filter(|l| l.starts_with("Bridge "))
                    .filter_map(parse_bridge)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Один запуск tor с этими мостами. Ok(true) - подключился и продолжает работать,
    /// Ok(false) - завис или завершился (процесс остановлен), Err - запуск отменён.
    async fn run(
        app: &Hub,
        bins: &Binaries,
        bridges: &[String],
        stall: Duration,
        // обычная пачка мостов: быстрее сдаёмся, чтобы успеть попробовать следующие
        quick: bool,
        generation: u64,
    ) -> Result<bool, String> {
        if GENERATION.load(Ordering::SeqCst) != generation {
            return Err("interrupted".into());
        }
        let dir = Self::dir();
        PidFile::kill(&Self::pid_file(), "tor");
        fs::write(dir.join("torrc"), Self::config(bins, bridges)).map_err(|e| e.to_string())?;

        let data = dir.join("data");
        let _ = fs::create_dir_all(&data);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&data, fs::Permissions::from_mode(0o700));
        }

        let log_path = dir.join(LOG_FILE);
        // читаем лог только с текущего конца, чтобы не подхватить строки прошлого запуска
        let offset = fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0);

        let mut cmd = platform::command(&bins.tor);
        // в Linux-сборке библиотеки tor лежат рядом с ним
        #[cfg(target_os = "linux")]
        if bins.tor.starts_with(&dir)
            && let Some(libs) = bins.tor.parent()
        {
            cmd.env("LD_LIBRARY_PATH", libs);
        }
        let child = cmd
            .args(["-f", "torrc"])
            .current_dir(&dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("Не удалось запустить TOR: {e}"))?;
        PidFile::write(&Self::pid_file(), child.id(), "");
        drop(child);

        PROGRESS.store(0, Ordering::Relaxed);
        let _ = app.emit("tor-progress", 0u32);
        let run = RUN.fetch_add(1, Ordering::SeqCst) + 1;
        tail_log(app.clone(), log_path.clone(), offset, generation, run);

        let started = Instant::now();
        let (mut best, mut best_at) = (0, Instant::now());
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if GENERATION.load(Ordering::SeqCst) != generation {
                return Err("interrupted".into());
            }
            let p = PROGRESS.load(Ordering::Relaxed);
            if p >= 100 {
                return Ok(true);
            }
            if p > best {
                (best, best_at) = (p, Instant::now());
            }
            let reason = if !Self::is_running() {
                let last = fs::read_to_string(&log_path)
                    .ok()
                    .and_then(|t| t.lines().last().map(str::to_string))
                    .unwrap_or_default();
                format!("TOR завершился: {last}")
            } else if best_at.elapsed()
                > match best {
                    0 if quick => STALL_ZERO,
                    25.. => stall.max(STALL_CONSENSUS),
                    _ => stall,
                }
            {
                format!("Подключение зависло на {best}%")
            } else if started.elapsed()
                > if quick && best < 50 {
                    BATCH_LIMIT
                } else {
                    RUN_LIMIT
                }
            {
                "Подключение идёт слишком долго".to_string()
            } else {
                continue;
            };
            info(app, &format!("[TOR] {reason}"));
            RUN.fetch_add(1, Ordering::SeqCst);
            PidFile::kill(&Self::pid_file(), "tor");
            return Ok(false);
        }
    }
}

/// Ждёт `fut`, но сразу бросает его, если TOR остановили.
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

/// Запомненные мосты: `good` - через них подключались, `pool` - запас на следующий раз.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Cache {
    good: Vec<String>,
    pool: Vec<String>,
    snowflake: Vec<String>,
    meek: Vec<String>,
}

impl Cache {
    fn load(dir: &Path) -> Self {
        let clean = |v: Vec<String>| v.iter().filter_map(|b| parse_bridge(b)).collect();
        match fs::read_to_string(dir.join(CACHE_FILE))
            .ok()
            .and_then(|t| serde_json::from_str::<Cache>(&t).ok())
        {
            Some(c) => Cache {
                good: clean(c.good),
                pool: clean(c.pool),
                snowflake: clean(c.snowflake),
                meek: clean(c.meek),
            },
            None => Cache {
                good: Tor::bridges_from_file(&dir.join("torrc")),
                ..Default::default()
            },
        }
    }

    fn save(&self, dir: &Path) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(dir.join(CACHE_FILE), json);
        }
    }
}

/// Поток, который читает лог TOR и пересылает строки и прогресс в интерфейс.
fn tail_log(app: Hub, path: PathBuf, offset: u64, generation: u64, run: u64) {
    std::thread::spawn(move || {
        let re = Regex::new(r"Bootstrapped (\d+)%").unwrap();
        let alive =
            || GENERATION.load(Ordering::SeqCst) == generation && RUN.load(Ordering::SeqCst) == run;

        while !path.exists() {
            if !alive() {
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let Ok(mut file) = fs::File::open(&path) else {
            return;
        };
        // лог мог быть пересоздан - тогда читаем с начала
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        let _ = file.seek(SeekFrom::Start(if offset <= len { offset } else { 0 }));
        let mut reader = BufReader::new(file);
        let mut line = String::new();

        while alive() {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => std::thread::sleep(Duration::from_millis(300)),
                Ok(_) => {
                    let text = line.trim();
                    let _ = app.emit("log-event", format!("[TOR] {text}"));
                    if let Some(p) = re.captures(text).and_then(|c| c[1].parse::<u32>().ok()) {
                        PROGRESS.store(p, Ordering::Relaxed);
                        let _ = app.emit("tor-progress", p);
                    }
                }
            }
        }
    });
}

// ---------- мосты: разбор, источники, проверка ----------

fn strip_bridge(b: &str) -> &str {
    b.trim().trim_start_matches("Bridge ").trim()
}

/// Тип моста: obfs4, webtunnel, snowflake или "" для обычного (адрес без транспорта).
fn bridge_kind(bridge: &str) -> &str {
    let first = strip_bridge(bridge)
        .split_whitespace()
        .next()
        .unwrap_or_default();
    match first {
        "obfs4" | "webtunnel" | "snowflake" | "meek_lite" => first,
        _ => "",
    }
}

/// Поддерживает ли установленный набор программ этот тип моста.
fn bridge_supported(bridge: &str, bins: &Binaries) -> bool {
    match bridge_kind(bridge) {
        "obfs4" | "meek_lite" => bins.transport.is_some(),
        "webtunnel" => bins.transport.is_some() && bins.webtunnel,
        "snowflake" => bins.snowflake.is_some(),
        _ => true,
    }
}

const ADDR: &str = r"(?:\[[0-9a-fA-F:]+\]|\d{1,3}(?:\.\d{1,3}){3}):\d{1,5}";
/// Параметры моста `ключ=значение`: без пробелов, кавычек и угловых скобок.
const PARAM: &str = r#"[A-Za-z0-9-]+=[^\s"'<>\\]+"#;

fn bridge_patterns() -> &'static [Regex; 5] {
    static RE: std::sync::OnceLock<[Regex; 5]> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        let fp = "[0-9a-fA-F]{40}";
        [
            format!(r"obfs4 +{ADDR} +{fp} +cert=[A-Za-z0-9+/]+ +iat-mode=[0-2]"),
            format!(r"webtunnel +{ADDR} +{fp} +url=https://[^\s\x22'<>\\]+(?: +{PARAM})*"),
            format!(r"snowflake +{ADDR} +{fp}(?: +{PARAM})+"),
            format!(r"meek_lite +{ADDR}(?: +{fp})?(?: +{PARAM})+"),
            // обычный мост: только адрес и отпечаток
            format!(r"(?m)^(?:Bridge +)?{ADDR} +{fp}$"),
        ]
        .map(|p| Regex::new(&p).unwrap())
    })
}

/// Все мосты из текста (страница bridges.torproject.org, список с GitHub, ответ воркера).
/// Строки уходят в torrc, поэтому берём только то, что точно похоже на мост.
fn extract_bridges(text: &str) -> Vec<String> {
    let text = text
        .replace("&#43;", "+")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("<br />", "\n")
        .replace("<br>", "\n");
    let mut out = Vec::new();
    for re in bridge_patterns() {
        for m in re.find_iter(&text) {
            let b = strip_bridge(m.as_str())
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            out.push(b);
        }
    }
    out
}

/// Одна строка → мост в нормальном виде, если это мост.
fn parse_bridge(line: &str) -> Option<String> {
    let line = strip_bridge(line);
    let found = extract_bridges(line);
    (found.len() == 1
        && found[0].len() == line.split_whitespace().collect::<Vec<_>>().join(" ").len())
    .then(|| found[0].clone())
}

/// Откуда мост: чем раньше в списке, тем раньше его пробуем.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Source {
    /// подборка Tor Project именно для России
    Moat,
    /// bridges.torproject.org и воркер Z.UST
    Official,
    /// открытые списки на GitHub
    Lists,
}

#[derive(Default)]
struct Found {
    bridges: Vec<(Source, String)>,
    snowflake: Vec<String>,
    meek: Vec<String>,
}

fn dedup_bridges(mut list: Vec<(Source, String)>) -> Vec<(Source, String)> {
    list.sort_by_key(|(s, _)| *s);
    let mut seen = std::collections::HashSet::new();
    list.retain(|(_, b)| seen.insert(b.clone()));
    list
}

fn http_client(proxy: Option<&str>, secs: u64) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder()
        .timeout(Duration::from_secs(secs))
        .user_agent(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:128.0) Gecko/20100101 Firefox/128.0",
        );
    if let Some(p) = proxy {
        b = b.proxy(reqwest::Proxy::all(p).map_err(|e| e.to_string())?);
    }
    b.build().map_err(|e| e.to_string())
}

/// Все источники сразу. `proxy` - SOCKS уже работающего TOR. Второе значение -
/// true, если torproject.org не ответил вообще (похоже на блокировку).
async fn fetch_all(app: &Hub, proxy: Option<&str>) -> (Found, bool) {
    // без TOR заблокированные источники висят до таймаута; не ждём их, когда списки уже есть
    let (done, waiting) = tokio::sync::watch::channel(false);
    let lists = async {
        let r = fetch_lists(proxy).await;
        if r.is_ok() && proxy.is_none() {
            let _ = done.send(true);
        }
        r
    };
    let (moat, worker, direct, lists, builtin) = tokio::join!(
        or_late(fetch_moat(proxy), waiting.clone()),
        or_late(fetch_worker(proxy), waiting.clone()),
        or_late(fetch_direct(proxy), waiting.clone()),
        lists,
        or_late(fetch_builtin(proxy), waiting)
    );
    let mut found = Found::default();
    let note = |name: &str, r: &Result<Vec<String>, String>| match r {
        Ok(b) => info(app, &format!("[TOR] {name}: {}", b.len())),
        Err(e) => info(app, &format!("[TOR] {name}: не удалось ({e})")),
    };
    let direct_failed = moat.is_err() && direct.is_err();
    note("Мосты Tor Project для России", &moat);
    note("Мосты от воркера Z.UST", &worker);
    note("Мосты с bridges.torproject.org", &direct);
    note("Мосты из открытых списков", &lists);
    for (source, r) in [
        (Source::Moat, moat),
        (Source::Official, worker),
        (Source::Official, direct),
        (Source::Lists, lists),
        (Source::Official, builtin),
    ] {
        for b in r.unwrap_or_default() {
            if bridge_kind(&b) == "snowflake" {
                found.snowflake.push(b);
            } else if bridge_kind(&b) == "meek_lite" {
                found.meek.push(b);
            } else {
                found.bridges.push((source, b));
            }
        }
    }
    found.snowflake.sort();
    found.snowflake.dedup();
    found.meek.sort();
    found.meek.dedup();
    (found, direct_failed)
}

async fn or_late(
    fut: impl std::future::Future<Output = Result<Vec<String>, String>>,
    mut done: tokio::sync::watch::Receiver<bool>,
) -> Result<Vec<String>, String> {
    tokio::select! {
        r = fut => r,
        _ = async {
            if done.wait_for(|d| *d).await.is_err() {
                std::future::pending::<()>().await;
            }
            tokio::time::sleep(FETCH_GRACE).await
        } => Err("не ответил вовремя".into()),
    }
}

/// Встроенные мосты Tor Browser; obfs4 из них давно известны цензорам, берём snowflake и meek.
async fn fetch_builtin(proxy: Option<&str>) -> Result<Vec<String>, String> {
    let json: serde_json::Value = http_client(proxy, 20)?
        .get(BUILTIN_URL)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let bridges: Vec<String> = ["snowflake", "meek"]
        .iter()
        .flat_map(|k| json[k].as_array().into_iter().flatten())
        .filter_map(|v| v.as_str().and_then(parse_bridge))
        .collect();
    if bridges.is_empty() {
        Err("пустой ответ".into())
    } else {
        Ok(bridges)
    }
}

/// Тот же запрос, которым Tor Browser подбирает мосты под страну ("Connection Assist").
async fn fetch_moat(proxy: Option<&str>) -> Result<Vec<String>, String> {
    let json: serde_json::Value = http_client(proxy, 20)?
        .post(MOAT_URL)
        .header("Content-Type", "application/vnd.api+json")
        .body(r#"{"country":"ru"}"#)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let bridges: Vec<String> = json["settings"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|s| {
            s["bridges"]["bridge_strings"]
                .as_array()
                .into_iter()
                .flatten()
        })
        .filter_map(|v| v.as_str().and_then(parse_bridge))
        .collect();
    if bridges.is_empty() {
        Err("пустой ответ".into())
    } else {
        Ok(bridges)
    }
}

async fn fetch_worker(proxy: Option<&str>) -> Result<Vec<String>, String> {
    let json: serde_json::Value = http_client(proxy, 30)?
        .get(WORKER_URL)
        // воркер пропускает только точную строку "Zust/1.0", с номером версии отвечает 403
        .header("User-Agent", "Zust/1.0")
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let bridges: Vec<String> = json["bridges"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().and_then(parse_bridge))
        .collect();
    if bridges.is_empty() {
        Err("список пуст".into())
    } else {
        Ok(bridges)
    }
}

async fn fetch_direct(proxy: Option<&str>) -> Result<Vec<String>, String> {
    let client = http_client(proxy, 20)?;
    let urls = ["webtunnel", "obfs4", "vanilla"]
        .map(|t| format!("https://bridges.torproject.org/bridges?transport={t}"));
    let responses = futures::future::join_all(urls.iter().map(|u| {
        client
            .get(u)
            .header("Accept-Language", "ru-RU,ru;q=0.9,en;q=0.8")
            .send()
    }))
    .await;
    let mut html = String::new();
    for r in responses.into_iter().flatten() {
        if let Ok(t) = r.text().await {
            html.push_str(&t);
            html.push('\n');
        }
    }
    if html.is_empty() {
        return Err("сайт не ответил".into());
    }
    let bridges = extract_bridges(&html);
    if bridges.is_empty() {
        Err("мостов в ответе нет (возможно, капча)".into())
    } else {
        Ok(bridges)
    }
}

/// Открытые списки мостов на GitHub (и через запасные пути, если GitHub не открывается).
async fn fetch_lists(proxy: Option<&str>) -> Result<Vec<String>, String> {
    let client = http_client(proxy, 15)?;
    let lists = BRIDGE_LISTS.iter().map(|(repo, branch, path)| {
        let sources = crate::mirror::repo_file(repo, branch, path);
        crate::mirror::fetch_text(&client, sources, |t| !extract_bridges(t).is_empty())
    });
    let mut bridges = Vec::new();
    for text in futures::future::join_all(lists).await.into_iter().flatten() {
        bridges.extend(extract_bridges(&text));
    }
    if bridges.is_empty() {
        Err("списки не скачались".into())
    } else {
        Ok(bridges)
    }
}

/// Куда стучаться, чтобы понять, жив ли мост: сам адрес, а для webtunnel - его сайт.
fn probe_target(bridge: &str) -> Option<String> {
    let mut parts = bridge.split_whitespace();
    let first = parts.next()?;
    match first {
        "webtunnel" => {
            let url = parts.find_map(|p| p.strip_prefix("url="))?;
            let u = url::Url::parse(url).ok()?;
            Some(format!("{}:{}", u.host_str()?, u.port().unwrap_or(443)))
        }
        "obfs4" => parts.next().map(str::to_string),
        _ => Some(first.to_string()),
    }
}

/// Оставляет мосты, до которых есть TCP-соединение, в порядке: источник, потом скорость
/// ответа; webtunnel и obfs4 вперемешку. Заблокированные по IP и мёртвые отпадают здесь,
/// а не за минуты ожидания внутри tor.
async fn probe(candidates: Vec<(Source, String)>) -> Vec<String> {
    use futures::StreamExt;
    use rand::seq::SliceRandom;

    // из больших списков берём случайную часть: все не проверить за разумное время
    let (mut lists, mut rest): (Vec<_>, Vec<_>) = candidates
        .into_iter()
        .partition(|(s, _)| *s == Source::Lists);
    lists.shuffle(&mut rand::thread_rng());
    lists.truncate(PROBE_LISTS);
    rest.extend(lists);

    let checks = rest.into_iter().map(|(source, bridge)| async move {
        let target = probe_target(&bridge)?;
        let started = Instant::now();
        let ok = tokio::time::timeout(PROBE_TIMEOUT, tokio::net::TcpStream::connect(&target))
            .await
            .is_ok_and(|r| r.is_ok());
        ok.then(|| (source, started.elapsed(), bridge))
    });
    let stream = futures::stream::iter(checks).buffer_unordered(PROBE_PARALLEL);
    let mut alive: Vec<(Source, Duration, String)> = tokio::time::timeout(
        PROBE_LIMIT,
        stream.filter_map(|r| async move { r }).collect(),
    )
    .await
    .unwrap_or_default();
    alive.sort_by_key(|(s, t, _)| (*s, *t));
    interleave(alive.into_iter().map(|(s, _, b)| (s, b)).collect())
}

/// Внутри каждого источника: два webtunnel, один obfs4, обычные - в конце.
fn interleave(sorted: Vec<(Source, String)>) -> Vec<String> {
    let mut out = Vec::with_capacity(sorted.len());
    for source in [Source::Moat, Source::Official, Source::Lists] {
        let of = |kind: &str| -> std::collections::VecDeque<String> {
            sorted
                .iter()
                .filter(|(s, b)| *s == source && bridge_kind(b) == kind)
                .map(|(_, b)| b.clone())
                .collect()
        };
        let (mut wt, mut ob, mut plain) = (of("webtunnel"), of("obfs4"), of(""));
        while !wt.is_empty() || !ob.is_empty() {
            out.extend(wt.pop_front());
            out.extend(wt.pop_front());
            out.extend(ob.pop_front());
        }
        out.extend(plain.drain(..));
    }
    out
}

/// Все файлы из `src` (tor, lyrebird и остальное рядом) байт в байт такие же в `dst`.
fn programs_match(src: &Path, dst: &Path) -> bool {
    let Ok(entries) = fs::read_dir(src) else {
        return false;
    };
    entries.flatten().all(|e| {
        let (from, to) = (e.path(), dst.join(e.file_name()));
        if from.is_dir() {
            return programs_match(&from, &to);
        }
        let same_size = matches!(
            (fs::metadata(&from), fs::metadata(&to)),
            (Ok(a), Ok(b)) if a.len() == b.len()
        );
        same_size && matches!((fs::read(&from), fs::read(&to)), (Ok(a), Ok(b)) if a == b)
    })
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<u32> {
    fs::create_dir_all(dst)?;
    let mut n = 0;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            n += copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
            n += 1;
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OBFS4: &str = "obfs4 142.176.27.162:54321 4295CC6445FF1DE0247E7AE1623BA24096DCCE67 cert=Lk5/wc+zcAee8L3mDZ3WrXp3zsVQ8kZ1LSFeUp09gqQLNYU4cPxB+95oqJvvb/cZnJRGNw iat-mode=0";
    const WT: &str = "webtunnel [2001:db8:bdee:efbf:624e:cea1:95d3:eb74]:443 E87BF288409E3EC49E7F1265275EE6D72DCD6D65 url=https://example.org/AP5Q6vnI ver=0.0.3";
    const PLAIN: &str = "158.174.147.118:1976 D4E5A442C3D14B739BDDD75D222811278CCECD18";

    #[test]
    fn parses_known_kinds() {
        for b in [OBFS4, WT, PLAIN, SNOWFLAKE[0]] {
            assert_eq!(parse_bridge(b).as_deref(), Some(b), "{b}");
            assert_eq!(parse_bridge(&format!("Bridge {b}")).as_deref(), Some(b));
        }
        assert_eq!(bridge_kind(WT), "webtunnel");
        assert_eq!(bridge_kind(PLAIN), "");
    }

    #[test]
    fn rejects_what_is_not_a_bridge() {
        for b in [
            "",
            "obfs4 1.2.3.4:443",
            "SocksPort 0.0.0.0:9050",
            "obfs4 1.2.3.4:443 4295CC6445FF1DE0247E7AE1623BA24096DCCE67 cert=abc iat-mode=0\nSocksPort 0.0.0.0:9050",
            "webtunnel 1.2.3.4:443 4295CC6445FF1DE0247E7AE1623BA24096DCCE67 url=http://plain.example/",
        ] {
            assert_eq!(parse_bridge(b), None, "{b}");
        }
    }

    #[test]
    fn extracts_from_html_and_lists() {
        let html = format!(
            "<div class=\"bridge-lines\">{}<br />{WT}<br /></div>\n# comment\n{PLAIN}\n",
            OBFS4.replace('+', "&#43;")
        );
        let found = extract_bridges(&html);
        assert_eq!(found, vec![OBFS4, WT, PLAIN]);
    }

    #[test]
    fn probe_targets() {
        assert_eq!(probe_target(OBFS4).as_deref(), Some("142.176.27.162:54321"));
        assert_eq!(probe_target(WT).as_deref(), Some("example.org:443"));
        assert_eq!(probe_target(PLAIN).as_deref(), Some("158.174.147.118:1976"));
    }

    #[test]
    fn order_mixes_kinds_and_keeps_sources() {
        let list = vec![
            (Source::Moat, OBFS4.to_string()),
            (Source::Lists, WT.to_string()),
            (Source::Lists, PLAIN.to_string()),
        ];
        assert_eq!(interleave(list), vec![OBFS4, WT, PLAIN]);
    }
}
