//! Файлы с GitHub через запасные пути: в России GitHub открывается не всегда.
//! Источники опрашиваются наперегонки, берётся первый ответ, прошедший проверку.

use std::time::Duration;

/// Воркер Z.UST (Cloudflare): мосты, а также копии файлов с GitHub.
pub const WORKER: &str = "https://api.f1zzen.lol";

/// Файл последнего релиза Z.UST через воркер: скачивается даже там, где GitHub не открывается.
pub fn release_download(file: &str) -> String {
    format!("{WORKER}/dl/zust/{file}")
}

/// Воркер - запасной путь: вступает, если GitHub не ответил сразу (у воркера лимит запросов в сутки).
const WORKER_DELAY: u64 = 2;
/// jsDelivr кэширует до 12 часов, поэтому вступает позже - когда первые не ответили.
const CDN_DELAY: u64 = 4;

pub struct Source {
    url: String,
    delay: u64,
}

fn src(url: String, delay: u64) -> Source {
    Source { url, delay }
}

/// Файл репозитория: GitHub, воркер и jsDelivr.
pub fn repo_file(repo: &str, branch: &str, path: &str) -> Vec<Source> {
    vec![
        src(
            format!("https://raw.githubusercontent.com/{repo}/refs/heads/{branch}/{path}"),
            0,
        ),
        src(format!("{WORKER}/raw/{repo}/{branch}/{path}"), WORKER_DELAY),
        src(
            format!("https://cdn.jsdelivr.net/gh/{repo}@{branch}/{path}"),
            CDN_DELAY,
        ),
    ]
}

/// Файл гиста Z.UST (новости, сообщество): GitHub и воркер.
pub fn gist_file(file: &str) -> Vec<Source> {
    vec![
        src(
            format!(
                "https://gist.githubusercontent.com/f1zzen/92a5742eb95e6e1922b268e9dd586f45/raw/{file}"
            ),
            0,
        ),
        src(format!("{WORKER}/gist/{file}"), WORKER_DELAY),
    ]
}

/// Последний релиз Z.UST (GitHub API): GitHub и воркер.
pub fn latest_release() -> Vec<Source> {
    vec![
        src(
            "https://api.github.com/repos/f1zzen/zust/releases/latest".into(),
            0,
        ),
        src(format!("{WORKER}/release"), WORKER_DELAY),
    ]
}

pub async fn fetch(
    client: &reqwest::Client,
    sources: Vec<Source>,
    check: impl Fn(&[u8]) -> bool,
) -> Result<Vec<u8>, String> {
    let check = &check;
    let tries = sources.into_iter().map(|s| {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_secs(s.delay)).await;
            let bytes = get(client, &s.url).await?;
            if check(&bytes) {
                Ok(bytes)
            } else {
                Err(format!("{}: неверный ответ", s.url))
            }
        })
    });
    futures::future::select_ok(tries)
        .await
        .map(|(bytes, _)| bytes)
}

/// То же, но ответ - текст.
pub async fn fetch_text(
    client: &reqwest::Client,
    sources: Vec<Source>,
    check: impl Fn(&str) -> bool,
) -> Result<String, String> {
    let bytes = fetch(client, sources, |b| {
        std::str::from_utf8(b).is_ok_and(&check)
    })
    .await?;
    Ok(String::from_utf8(bytes).unwrap_or_default())
}

pub async fn get(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    let res = client
        .get(url)
        // воркер отвечает только на этот User-Agent; GitHub API без User-Agent отвечает 403
        .header("User-Agent", "Zust/1.0")
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("{url}: {}", res.status()));
    }
    Ok(res.bytes().await.map_err(|e| e.to_string())?.to_vec())
}
