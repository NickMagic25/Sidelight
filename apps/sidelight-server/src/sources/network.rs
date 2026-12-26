//! Treat every download and redirect as untrusted, including the links a
//! source returns. Keep temporary download URLs out of the API and logs.
use std::{
    net::{IpAddr, SocketAddr},
    path::Path,
    time::Duration,
};

use reqwest::{Client, Response, StatusCode, header, redirect};
use tempfile::{NamedTempFile, TempPath};
use tokio::{io::AsyncWriteExt, time::timeout};
use url::Url;

use super::{Error::*, Result};
use crate::catalog::MAX_IPA;

fn dns_name(host: &str) -> bool {
    let Some((_, suffix)) = host.rsplit_once('.') else {
        return false;
    };
    host.len() <= 253
        && suffix
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
        && !matches!(
            suffix,
            "localhost" | "local" | "internal" | "arpa" | "onion" | "home" | "lan"
        )
        && host.split('.').all(|s| {
            (1..=63).contains(&s.len())
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

// The owner supplies a public URL. Only generated requests, redirects and
// asset links may carry a query, for instance a temporary GitHub signature.
pub(super) fn link(raw: &str, user_input: bool) -> Result<Url> {
    if raw.len() > 8192
        || (user_input && (raw.len() > 2048 || raw.contains('?')))
        || raw.contains(['#', '\\'])
        || raw.chars().any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(InvalidLink);
    }
    let (scheme, rest) = raw.split_once("://").ok_or(InvalidLink)?;
    let authority = rest.split(['/', '?']).next().ok_or(InvalidLink)?;
    let url = Url::parse(raw).map_err(|_| InvalidLink)?;
    let domain = url.domain().ok_or(InvalidLink)?;
    if !scheme.eq_ignore_ascii_case("https")
        || !authority
            .strip_suffix(":443")
            .unwrap_or(authority)
            .eq_ignore_ascii_case(domain)
        || !dns_name(domain)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port_or_known_default() != Some(443)
    {
        return Err(InvalidLink);
    }
    Ok(url)
}

// Keep private, shared, link-local and special-purpose ranges out, including
// mapped IPv4, tunnel mechanisms, cloud infrastructure and documentation IPs.
fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            !v.is_private()
                && !v.is_loopback()
                && !v.is_link_local()
                && !v.is_documentation()
                && !matches!(
                    v.octets(),
                    [0 | 224..=255, ..]
                        | [100, 64..=127, ..]
                        | [168, 63, 129, 16]
                        | [192, 0, 0, _]
                        | [192, 31, 196, _]
                        | [192, 52, 193, _]
                        | [192, 88, 99, _]
                        | [192, 175, 48, _]
                        | [198, 18..=19, ..]
                )
        }
        IpAddr::V6(v) => {
            let s = v.segments();
            (0x2000..=0x3fff).contains(&s[0])
                && !matches!(
                    s,
                    [0x2001, 0..=0x1ff | 0xdb8, ..]
                        | [0x2002, ..]
                        | [0x2620, 0x4f, 0x8000, ..]
                        | [0x3fff, 0..=0x0fff, ..]
                )
        }
    }
}

fn pinned(host: &str, addresses: &[SocketAddr]) -> Result<Client> {
    if addresses.is_empty()
        || addresses
            .iter()
            .any(|a| a.port() != 443 || !public_ip(a.ip()))
    {
        return Err(InvalidLink);
    }
    // A fresh client per hop makes the complete, validated DNS answer the
    // only destination while retaining the original name for TLS and Host.
    Client::builder()
        .no_proxy()
        .https_only(true)
        .resolve_to_addrs(host, addresses)
        .user_agent("Sidelight")
        .referer(false)
        .redirect(redirect::Policy::none())
        .no_gzip()
        .no_deflate()
        .no_brotli()
        .no_zstd()
        .connect_timeout(Duration::from_secs(12))
        .read_timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| Unavailable)
}

fn next_link(url: &Url, location: &str) -> Result<Url> {
    if location.contains(['#', '\\']) || location.chars().any(|c| c.is_control()) {
        return Err(InvalidLink);
    }
    if location.contains("://") && !location.starts_with('/') {
        return link(location, false);
    }
    let next = url.join(location).map_err(|_| InvalidLink)?;
    link(next.as_str(), false)
}

async fn fetch(address: &str) -> Result<Response> {
    let mut url = link(address, false)?;
    for hop in 0..=5 {
        let host = url.domain().ok_or(InvalidLink)?;
        let fqdn = format!("{host}.");
        let addresses: Vec<_> = timeout(
            Duration::from_secs(12),
            tokio::net::lookup_host((fqdn.as_str(), 443)),
        )
        .await
        .map_err(|_| Unavailable)?
        .map_err(|_| Unavailable)?
        .collect();
        let response = pinned(host, &addresses)?
            .get(url.clone())
            .send()
            .await
            .map_err(|_| Unavailable)?;
        match response.status() {
            StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
                if hop < 5 =>
            {
                let location = response
                    .headers()
                    .get(header::LOCATION)
                    .ok_or(InvalidLink)?
                    .to_str()
                    .map_err(|_| InvalidLink)?;
                url = next_link(&url, location)?;
            }
            StatusCode::OK => {
                if response
                    .headers()
                    .get_all(header::CONTENT_ENCODING)
                    .iter()
                    .any(|enc| !enc.as_bytes().eq_ignore_ascii_case(b"identity"))
                {
                    return Err(Unavailable);
                }
                return Ok(response);
            }
            _ => return Err(Unavailable),
        }
    }
    Err(Unavailable)
}

pub(super) async fn metadata(address: &str) -> Result<Vec<u8>> {
    timeout(Duration::from_secs(30), async {
        const MAX: usize = 20_000_000;
        let mut res = fetch(address).await?;
        if res.content_length().is_some_and(|n| n > MAX as u64) {
            return Err(SourceTooLarge);
        }
        let mut data = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(|_| Unavailable)? {
            if chunk.len() > MAX - data.len() {
                return Err(SourceTooLarge);
            }
            data.extend_from_slice(&chunk);
        }
        Ok(data)
    })
    .await
    .map_err(|_| Unavailable)?
}

/// `max` can only lower the server's own limit.
pub(super) async fn archive(address: &str, dir: &Path, max: u64) -> Result<TempPath> {
    let res = fetch(address).await?;
    store_body(res, dir, max.min(MAX_IPA)).await
}

async fn store_body(mut res: Response, dir: &Path, limit: u64) -> Result<TempPath> {
    if res.content_length().is_some_and(|n| n > limit) {
        return Err(TooLarge);
    }
    let (file, path) = NamedTempFile::new_in(dir)
        .map_err(|_| Storage)?
        .into_parts();
    let mut file = tokio::fs::File::from_std(file);
    let mut left = limit;
    while let Some(chunk) = res.chunk().await.map_err(|_| Unavailable)? {
        left = left.checked_sub(chunk.len() as u64).ok_or(TooLarge)?;
        file.write_all(&chunk).await.map_err(|_| Storage)?;
    }
    file.flush().await.map_err(|_| Storage)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_private_mixed_and_special_answers() {
        let good = "8.8.8.8:443".parse().unwrap();
        assert!(public_ip("2606:4700:4700::1111".parse().unwrap()));
        assert!(public_ip("8.8.8.8".parse().unwrap()));
        assert!(pinned("source.example", &[]).is_err());
        for ip in [
            "0.0.0.1",
            "127.0.0.1",
            "10.0.1.1",
            "192.168.0.1",
            "172.31.255.255",
            "100.64.1.1",
            "169.254.169.254",
            "168.63.129.16",
            "192.0.2.1",
            "198.18.0.1",
            "192.0.0.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::1",
            "::ffff:127.0.0.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
            "fe80::1",
            "fc00::1",
            "2001:db8::1",
            "2001::1",
            "3fff::1",
        ] {
            let bad = SocketAddr::new(ip.parse().unwrap(), 443);
            assert!(pinned("source.example", &[good, bad]).is_err(), "{ip}");
        }
    }

    #[test]
    fn check_redirects_and_block_user_queries() {
        let base = link("https://downloads.example/file.ipa", true).unwrap();
        for raw in [
            "http://site.example/",
            "https://host.example:444/",
            "https://host.example:/",
            "https://user:pw@example.org/",
            "https://127.0.0.1/",
            "https://[::1]/",
            "https://localhost/",
            "https://metadata.google.internal/",
            "https://API.default.svc.cluster.local/",
            "https://127.1/",
            "https://public.example#secret",
            "https://user@downloads.example/",
            "https://%6cocalhost/",
        ] {
            assert!(link(raw, true).is_err(), "{raw}");
            assert!(next_link(&base, raw).is_err(), "{raw}");
        }
        assert!(next_link(&base, "//169.254.169.254/latest").is_err());
        let signed = "https://cdn.example/a?token=temporary";
        assert!(link(signed, true).is_err());
        assert_eq!(next_link(&base, signed).unwrap().as_str(), signed);
    }

    #[tokio::test]
    async fn stream_to_private_temporary_file_and_reject_oversize() {
        let dir = tempfile::tempdir().unwrap();
        let response = axum::http::Response::new("offline");
        let path = store_body(Response::from(response), dir.path(), 7)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"offline");
        drop(path);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        let large = axum::http::Response::new("abc");
        assert!(matches!(
            store_body(Response::from(large), dir.path(), 2).await,
            Err(TooLarge)
        ));
    }
}
