use std::time::Duration;

use base64::Engine;

pub struct Proxies;

/// Открытые прокси mtproxy.bar: собраны из открытых источников и оценены ботом @mtphubbot.
/// Список зашифрован; ключ дал автор сервиса для Z.UST.
const PUBLIC_URL: &str = "https://proxy-public.llimonix.dev/v1/public-proxies";
const PUBLIC_KEY: &str = "ZWdBvAuh78EF+ZalPojLYf0070isoiKQryiBtJVvME4=";

#[derive(Clone)]
pub struct ListedProxy {
    pub link: String,
    /// код страны (US, DE...) или "??"
    pub country: String,
}

#[derive(serde::Deserialize)]
struct Encrypted {
    iv: String,
    ct: String,
}

#[derive(serde::Deserialize)]
struct Entry {
    host: String,
    port: serde_json::Value,
    secret: String,
    #[serde(default)]
    country: Option<String>,
}

impl Proxies {
    pub async fn get_proxy_list() -> Result<Vec<ListedProxy>, String> {
        let res = reqwest::Client::new()
            .get(PUBLIC_URL)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("сервер прокси ответил {}", res.status()));
        }
        let encrypted: Encrypted = res.json().await.map_err(|e| e.to_string())?;
        Ok(decrypt(&encrypted)?
            .into_iter()
            .filter_map(listed)
            .collect())
    }
}

fn decrypt(data: &Encrypted) -> Result<Vec<Entry>, String> {
    use aes_gcm::aead::{Aead, KeyInit};
    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.decode(s);
    let key = b64(PUBLIC_KEY).map_err(|e| e.to_string())?;
    let iv = b64(&data.iv).map_err(|e| e.to_string())?;
    let ct = b64(&data.ct).map_err(|e| e.to_string())?;
    if iv.len() != 12 {
        return Err("неверный формат списка прокси".into());
    }
    let cipher = aes_gcm::Aes256Gcm::new_from_slice(&key).map_err(|e| e.to_string())?;
    let plain = cipher
        .decrypt(aes_gcm::Nonce::from_slice(&iv), ct.as_slice())
        .map_err(|_| "список прокси не расшифровался: возможно, сменился ключ".to_string())?;
    serde_json::from_slice(&plain).map_err(|e| e.to_string())
}

fn listed(e: Entry) -> Option<ListedProxy> {
    let port = match e.port {
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => s,
        _ => return None,
    };
    // пустой порт - прокси через веб (tg://webproxy), такие не проверяем
    if e.host.is_empty() || port.is_empty() || e.secret.is_empty() {
        return None;
    }
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("server", &e.host)
        .append_pair("port", &port)
        .append_pair("secret", &e.secret)
        .finish();
    let country = e
        .country
        .filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_alphabetic()))
        .map_or("??".into(), |c| c.to_ascii_uppercase());
    Some(ListedProxy {
        link: format!("tg://proxy?{query}"),
        country,
    })
}
