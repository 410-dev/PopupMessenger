//! Previews of links in chats. The sender's device makes them, so that reading a message
//! never contacts a site, and the server neither. Shared by the desktop and mobile clients.

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::OnceCell;
use tokio_rustls::rustls::{crypto::ring, ClientConfig, RootCertStore};
use url::{Host, Url};

const PAGE_MAX: usize = 2 << 20;
const PICTURE_MAX: usize = 8 << 20;
/// Of the picture in the preview, as sent.
const IMAGE_MAX: usize = 48 << 10;
const WAIT: Duration = Duration::from_secs(10);

/// The links in a text, as the page finds them (ui/core.js linkify).
pub fn links(text: &str) -> Vec<String> {
    let low = text.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = low[at..].find("http").map(|i| i + at) {
        let rest = &low[i..];
        if !rest.starts_with("http://") && !rest.starts_with("https://") {
            at = i + 4;
            continue;
        }
        let end = text[i..].find(|c: char| c.is_whitespace() || "<>\"'`".contains(c)).map_or(text.len(), |n| i + n);
        let raw = text[i..end].trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '"', ')', ']', '}', '>']);
        if let Ok(u) = Url::parse(raw) {
            if u.username().is_empty() && u.password().is_none() && u.host_str().is_some_and(|h| !h.is_empty()) {
                out.push(u.to_string());
            }
        }
        at = end;
    }
    out
}

/// The preview of a page: {url, title, desc, site, image, w, h}; `None` if it has none.
/// Asked for twice, it is fetched once.
pub async fn get(url: &str) -> Option<Value> {
    type Cache = HashMap<String, Arc<OnceCell<Option<Value>>>>;
    static SEEN: OnceLock<Mutex<Cache>> = OnceLock::new();
    let cell = {
        let mut seen = SEEN.get_or_init(Mutex::default).lock().unwrap();
        if seen.len() > 60 {
            seen.clear();
        }
        seen.entry(url.to_string()).or_default().clone()
    };
    let r = cell.get_or_init(|| async { tokio::time::timeout(WAIT * 2, make(url)).await.ok().and_then(Result::ok) }).await.clone();
    if r.is_none() {
        // Another time it may be reachable.
        SEEN.get_or_init(Mutex::default).lock().unwrap().remove(url);
    }
    r
}

/// Made by someone else's device: only what the page expects, and not too much of it.
pub fn clean(v: &Value) -> Value {
    let text = |k: &str, max: usize| -> String { v[k].as_str().unwrap_or("").chars().take(max).collect() };
    let url = text("url", 4000);
    if !Url::parse(&url).is_ok_and(|u| ["http", "https"].contains(&u.scheme())) || text("title", 1).is_empty() {
        return Value::Null;
    }
    json!({ "url": url, "title": text("title", 200), "desc": text("desc", 300), "site": text("site", 80),
            "image": picture(&v["image"], 200 << 10), "w": v["w"].as_u64().unwrap_or(0).min(4000), "h": v["h"].as_u64().unwrap_or(0).min(4000) })
}

/// A small JPEG as a data URL, or "".
pub fn picture(v: &Value, max: usize) -> String {
    let ok = |s: &&str| {
        s.len() <= max && s.strip_prefix("data:image/jpeg;base64,").is_some_and(|b| b.bytes().all(|c| c.is_ascii_alphanumeric() || b"+/=".contains(&c)))
    };
    v.as_str().filter(ok).unwrap_or("").to_string()
}

// ---------------------------------------------------------------- fetching

/// Addresses in private networks are not looked at: what is there is often not meant for
/// the person the link is sent to, and asking can have effects.
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let [x, y, z, _] = a.octets();
            !(a.is_private() || a.is_loopback() || a.is_link_local() || a.is_broadcast() || a.is_multicast() || a.is_documentation()
                || x == 0 || x >= 240 || (x == 100 && y & 0xc0 == 64) || (x == 198 && y & 0xfe == 18) || (x == 192 && y == 0 && z == 0))
        }
        IpAddr::V6(a) => {
            let s = a.segments();
            if let Some(v4) = a.to_ipv4_mapped() {
                return public(v4.into());
            }
            // Through NAT64, as on some mobile networks.
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return public(Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8).into());
            }
            s[0] & 0xe000 == 0x2000 && !(s[0] == 0x2001 && s[1] == 0xdb8)
        }
    }
}

fn tls() -> Result<ClientConfig, String> {
    let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let c = ClientConfig::builder_with_provider(Arc::new(ring::default_provider())).with_safe_default_protocol_versions().map_err(|e| e.to_string())?;
    Ok(c.with_root_certificates(roots).with_no_client_auth())
}

/// (final address, content type, the first `max` bytes)
async fn fetch(url: &Url, accept: &str, max: usize, whole: bool) -> Result<(Url, String, Vec<u8>), String> {
    let mut url = url.clone();
    for _ in 0..6 {
        let port = url.port_or_known_default().ok_or("port")?;
        let addrs: Vec<SocketAddr> = match url.host() {
            Some(Host::Ipv4(a)) => vec![(a, port).into()],
            Some(Host::Ipv6(a)) => vec![(a, port).into()],
            Some(Host::Domain(d)) => tokio::net::lookup_host((d, port)).await.map_err(|e| e.to_string())?.collect(),
            None => return Err("host".into()),
        };
        if addrs.is_empty() || !addrs.iter().all(|a| allowed(a.ip())) {
            return Err("not a public address".into());
        }
        // Connects to the addresses just checked; each redirect is checked again.
        let mut b = reqwest::Client::builder().tls_backend_preconfigured(tls()?).redirect(reqwest::redirect::Policy::none()).no_proxy().timeout(WAIT);
        if let Some(Host::Domain(d)) = url.host() {
            b = b.resolve_to_addrs(d, &addrs);
        }
        let r = b.build().map_err(|e| e.to_string())?.get(url.clone());
        let mut r = r
            .header("user-agent", "Mozilla/5.0 (compatible; LinkPreview/1.0)")
            .header("accept", accept)
            .header("accept-language", "ko,en;q=0.8")
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if r.status().is_redirection() {
            let to = r.headers().get("location").and_then(|l| l.to_str().ok()).ok_or("redirect")?;
            url = url.join(to).map_err(|e| e.to_string())?;
            if !["http", "https"].contains(&url.scheme()) {
                return Err("redirect".into());
            }
            continue;
        }
        if !r.status().is_success() {
            return Err(r.status().to_string());
        }
        let kind = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
        let mut out = Vec::new();
        while let Some(c) = r.chunk().await.map_err(|e| e.to_string())? {
            out.extend_from_slice(&c);
            if out.len() > max {
                if whole {
                    return Err("too large".into());
                }
                break;
            }
        }
        return Ok((url, kind, out));
    }
    Err("too many redirects".into())
}

/// Tests serve pages on this computer.
#[cfg(test)]
fn allowed(ip: IpAddr) -> bool {
    public(ip) || ip.is_loopback()
}
#[cfg(not(test))]
fn allowed(ip: IpAddr) -> bool {
    public(ip)
}

async fn make(url: &str) -> Result<Value, String> {
    let asked = Url::parse(url).map_err(|e| e.to_string())?;
    let (at, kind, body) = fetch(&asked, "text/html,application/xhtml+xml,image/*;q=0.8", PAGE_MAX, false).await?;
    let host = at.host_str().unwrap_or("").trim_start_matches("www.").to_string();
    if kind.starts_with("image/") {
        let (image, w, h) = shrink(body).await.ok_or("not a picture")?;
        let name = at.path_segments().and_then(|mut s| s.next_back().map(str::to_string)).filter(|s| !s.is_empty()).unwrap_or(host.clone());
        return Ok(json!({ "url": url, "title": name, "desc": "", "site": host, "image": image, "w": w, "h": h }));
    }
    if !kind.is_empty() && !kind.contains("html") {
        return Err("not a page".into());
    }
    let p = read_page(&decode(&body, &kind));
    if p.title.is_empty() {
        return Err("no title".into());
    }
    let mut out = json!({ "url": url, "title": p.title, "desc": p.desc, "site": if p.site.is_empty() { host } else { p.site }, "image": "", "w": 0, "h": 0 });
    if let Ok(u) = at.join(&p.image) {
        if !p.image.is_empty() && ["http", "https"].contains(&u.scheme()) {
            if let Ok((_, _, b)) = fetch(&u, "image/jpeg,image/png,image/webp,image/gif", PICTURE_MAX, true).await {
                if let Some((image, w, h)) = shrink(b).await {
                    (out["image"], out["w"], out["h"]) = (json!(image), json!(w), json!(h));
                }
            }
        }
    }
    Ok(clean(&out))
}

/// A picture small enough to go with a message.
async fn shrink(b: Vec<u8>) -> Option<(String, u32, u32)> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut r = image::ImageReader::new(std::io::Cursor::new(b)).with_guessed_format().ok()?;
        let mut l = image::Limits::default();
        (l.max_image_width, l.max_image_height, l.max_alloc) = (Some(12_000), Some(12_000), Some(256 << 20));
        r.limits(l);
        let i = r.decode().ok()?;
        for (side, quality) in [(640, 72), (480, 66), (360, 60), (240, 50)] {
            let s = if i.width().max(i.height()) > side { i.thumbnail(side, side) } else { i.clone() }.to_rgba8();
            // Transparent parts become white.
            let flat = image::RgbImage::from_fn(s.width(), s.height(), |x, y| {
                let [r, g, b, a] = s.get_pixel(x, y).0;
                let on = |c: u8| ((c as u32 * a as u32 + 255 * (255 - a as u32)) / 255) as u8;
                image::Rgb([on(r), on(g), on(b)])
            });
            let mut out = Vec::new();
            flat.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)).ok()?;
            if out.len() <= IMAGE_MAX {
                return Some((format!("data:image/jpeg;base64,{}", B64.encode(out)), flat.width(), flat.height()));
            }
        }
        None
    })
    .await
    .ok()?
}

// ---------------------------------------------------------------- reading the page

#[derive(Default, Debug)]
struct Page {
    title: String,
    desc: String,
    site: String,
    image: String,
}

/// Korean sites are not all in UTF-8.
fn decode(b: &[u8], kind: &str) -> String {
    let label = |s: &str| -> Option<&'static encoding_rs::Encoding> {
        let l = s.split_once("charset=")?.1.trim_start_matches(['"', '\'']);
        encoding_rs::Encoding::for_label(l.split(['"', '\'', ';', ' ', '>', '/']).next()?.as_bytes())
    };
    let head = String::from_utf8_lossy(&b[..b.len().min(4096)]).to_ascii_lowercase();
    let enc = label(kind).or_else(|| label(&head)).unwrap_or(encoding_rs::UTF_8);
    enc.decode(b).0.into_owned()
}

fn entities(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.char_indices().take(12).find(|c| c.1 == ';').map(|c| c.0);
        let c = end.and_then(|e| {
            let name = &rest[1..e];
            if let Some(n) = name.strip_prefix('#') {
                let n = n.strip_prefix(['x', 'X']).map_or_else(|| n.parse().ok(), |h| u32::from_str_radix(h, 16).ok())?;
                return char::from_u32(n).map(|c| (e, c));
            }
            let c = match name {
                "amp" => '&', "lt" => '<', "gt" => '>', "quot" => '"', "apos" => '\'', "nbsp" => ' ', "middot" => '·', "hellip" => '…',
                "ndash" => '–', "mdash" => '—', "lsquo" => '‘', "rsquo" => '’', "ldquo" => '“', "rdquo" => '”', "copy" => '©', "reg" => '®', "trade" => '™', "bull" => '•',
                _ => return None,
            };
            Some((e, c))
        });
        match c {
            Some((e, c)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

fn tidy(s: &str) -> String {
    entities(s).chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The attributes of a tag, from after its name to its end.
fn attrs(s: &str) -> (HashMap<String, String>, usize) {
    let mut out = HashMap::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i] != b'>' {
        if b[i].is_ascii_whitespace() || b[i] == b'/' {
            i += 1;
            continue;
        }
        let from = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && !b"=>".contains(&b[i]) {
            i += 1;
        }
        let name = s[from..i].to_ascii_lowercase();
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = "";
        if b.get(i) == Some(&b'=') {
            i += 1;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            let quote = b.get(i).copied().filter(|q| b"\"'".contains(q));
            i += quote.is_some() as usize;
            let from = i;
            while i < b.len() && quote.map_or(!b[i].is_ascii_whitespace() && b[i] != b'>', |q| b[i] != q) {
                i += 1;
            }
            value = &s[from..i];
            i += (quote.is_some() && i < b.len()) as usize;
        } else if i == from {
            i += 1;
        }
        out.entry(name).or_insert_with(|| value.to_string());
    }
    (out, i)
}

fn read_page(s: &str) -> Page {
    let low = s.to_ascii_lowercase(); // same length: only ASCII changes
    let mut meta: HashMap<String, String> = HashMap::new();
    let mut title = String::new();
    let mut at = 0;
    while let Some(i) = low[at..].find('<').map(|i| i + at) {
        let rest = &low[i..];
        let skip = |end: &str| rest.find(end).map_or(s.len(), |n| i + n + end.len());
        if rest.starts_with("<!--") {
            at = skip("-->");
        } else if rest.starts_with("<script") {
            at = skip("</script>");
        } else if rest.starts_with("<style") {
            at = skip("</style>");
        } else if rest.starts_with("<svg") {
            at = skip("</svg>");
        } else if rest.starts_with("<title") && title.is_empty() {
            let from = rest.find('>').map_or(s.len(), |n| i + n + 1);
            let to = low[from..].find("</title").map_or(s.len(), |n| from + n);
            title = tidy(&s[from..to]);
            at = to;
        } else if rest.starts_with("<meta") {
            let (a, n) = attrs(&s[i + 5..]);
            let key = ["property", "name", "itemprop"].iter().find_map(|k| a.get(*k)).map(|k| k.to_ascii_lowercase());
            if let (Some(k), Some(v)) = (key, a.get("content")) {
                let v = tidy(v);
                if !v.is_empty() {
                    meta.entry(k).or_insert(v);
                }
            }
            at = i + 5 + n;
        } else {
            at = i + 1;
        }
    }
    let mut pick = |keys: &[&str]| keys.iter().find_map(|k| meta.remove(*k)).unwrap_or_default();
    let own = pick(&["og:title", "twitter:title"]);
    Page {
        title: if own.is_empty() { title } else { own },
        desc: pick(&["og:description", "twitter:description", "description"]),
        site: pick(&["og:site_name", "application-name"]),
        image: pick(&["og:image:secure_url", "og:image", "og:image:url", "twitter:image", "twitter:image:src"]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn finds_links_like_the_page() {
        assert_eq!(links("보세요 https://Example.com/a?b=1. 그리고 (http://x.kr/가)"), ["https://example.com/a?b=1", "http://x.kr/%EA%B0%80"]);
        assert_eq!(links("HTTP://A.com"), ["http://a.com/"]);
        assert!(links("http https:// ftp://a.com https://me:pw@a.com/ httpx").is_empty());
    }

    #[test]
    fn reads_pages() {
        let p = read_page(r#"<html><head><!-- <meta property="og:title" content="no"> --><script>var a = '<meta property="og:title" content="no">';</script>
            <title> Plain
            title &amp; more</title><META content='나의 "글" &#39;하나&#39; &#xAC00;' property=og:title>
            <meta name="description" content="설명입니다&hellip; A&B"/><meta property="og:image" content="/i.png?a=1&amp;b=2"></head>"#);
        assert_eq!((p.title.as_str(), p.desc.as_str(), p.image.as_str()), ("나의 \"글\" '하나' 가", "설명입니다… A&B", "/i.png?a=1&b=2"));
        assert_eq!(read_page("<title>Only").title, "Only");
        for odd in ["<meta", "<meta =", "<meta a=\"", "<title", "<", "<meta content='가", "&", "<!--가"] {
            read_page(odd);
        }
        let (euc, ..) = encoding_rs::EUC_KR.encode("<meta charset=\"euc-kr\"><title>한글</title>");
        assert_eq!(read_page(&decode(&euc, "text/html")).title, "한글");
    }

    #[test]
    fn only_public_addresses() {
        for a in ["10.0.0.1", "127.0.0.1", "192.168.0.5", "100.95.10.27", "169.254.169.254", "0.0.0.0", "::1", "fd7a:115c:a1e0::1", "fe80::1", "::ffff:10.0.0.1", "64:ff9b::a00:1"] {
            assert!(!public(a.parse().unwrap()), "{a}");
        }
        for a in ["1.1.1.1", "2606:4700::1111", "64:ff9b::101:101"] {
            assert!(public(a.parse().unwrap()), "{a}");
        }
    }

    #[test]
    fn previews_from_others_are_checked() {
        let ok = json!({ "url": "https://a.com/", "title": "t".repeat(900), "image": "data:image/jpeg;base64,AAAA" });
        let c = clean(&ok);
        assert!(c["title"].as_str().unwrap().len() == 200 && c["image"] != "");
        assert!(clean(&json!({ "url": "javascript:alert(1)", "title": "t" })).is_null());
        assert!(clean(&Value::Null).is_null());
        assert_eq!(clean(&json!({ "url": "https://a.com/", "title": "t", "image": "https://track.er/x.png" }))["image"], "");
    }

    /// `LINKS="https://… https://…" cargo test -- --ignored real_pages --nocapture`
    #[tokio::test]
    #[ignore]
    async fn real_pages() {
        for u in std::env::var("LINKS").unwrap_or_default().split_whitespace() {
            let t = std::time::Instant::now();
            match make(u).await {
                Ok(v) => println!("{u}\n  {} | {} | {} | image {} {}x{} {:?}", v["title"], v["site"], v["desc"], v["image"].as_str().unwrap_or("").len(), v["w"], v["h"], t.elapsed()),
                Err(e) => println!("{u}\n  none: {e} {:?}", t.elapsed()),
            }
        }
    }

    #[tokio::test]
    async fn makes_a_preview() {
        let noise = image::RgbImage::from_fn(1600, 900, |x, y| image::Rgb([(x * 7 + y * 13) as u8, (x * y) as u8, (x ^ y) as u8]));
        let mut png = std::io::Cursor::new(Vec::new());
        noise.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let png = png.into_inner();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let png = png.clone();
                tokio::spawn(async move {
                    let mut b = vec![0; 4096];
                    let n = s.read(&mut b).await.unwrap_or(0);
                    let path = String::from_utf8_lossy(&b[..n]).split(' ').nth(1).unwrap_or("").to_string();
                    let (head, body) = match path.as_str() {
                        "/go" => ("302 Found\r\nlocation: /page", vec![]),
                        "/page" => ("200 OK\r\ncontent-type: text/html", b"<title>T</title><meta property='og:image' content='i.png'>".to_vec()),
                        "/i.png" => ("200 OK\r\ncontent-type: image/png", png),
                        "/inside" => ("302 Found\r\nlocation: http://10.0.0.1/", vec![]),
                        _ => ("404 Not Found", vec![]),
                    };
                    let _ = s.write_all(format!("HTTP/1.1 {head}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len()).as_bytes()).await;
                    let _ = s.write_all(&body).await;
                });
            }
        });
        let v = get(&format!("http://{at}/go")).await.unwrap();
        assert_eq!((v["title"].as_str(), v["url"].as_str()), (Some("T"), Some(format!("http://{at}/go").as_str())));
        assert!(v["image"].as_str().unwrap().len() < 70_000 && v["w"].as_u64() > v["h"].as_u64(), "{}", v["w"]);
        assert!(get(&format!("http://{at}/none")).await.is_none());
        assert!(make(&format!("http://{at}/inside")).await.unwrap_err().contains("public"));
    }
}
