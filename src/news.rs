//! Opt-in keyless RSS/Atom headlines via native Windows `winhttp.dll` (zero crates, zero API key).
//! Never sends a request when `show_news == false`.
use crate::config::atomic_write;
use crate::weather::https_get;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_NEWS_FEED: &str = "https://feeds.bbci.co.uk/news/world/rss.xml";
const CACHE_FILE: &str = "news-cache.tsv";
const MAX_HEADLINES: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewsItem {
    pub title: String,
    pub url: String,
}

#[derive(Clone, Debug, Default)]
pub struct NewsData {
    pub feed_url: String,
    pub items: Vec<NewsItem>,
    pub fetched_at: i64,
    pub error: String,
}

impl NewsData {
    pub fn has_items(&self) -> bool {
        !self.items.is_empty() && self.error.is_empty()
    }

    pub fn is_fresh_for(&self, feed_url: &str, max_age_mins: u32) -> bool {
        if !self.has_items() || self.fetched_at <= 0 {
            return false;
        }
        let target = effective_feed(feed_url);
        self.feed_url.eq_ignore_ascii_case(target)
            && now_secs().saturating_sub(self.fetched_at) < (max_age_mins as i64) * 60
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn effective_feed(feed_url: &str) -> &str {
    let t = feed_url.trim();
    if t.is_empty() { DEFAULT_NEWS_FEED } else { t }
}

fn split_https_url(url: &str) -> Result<(&str, String), String> {
    let rest = url
        .trim()
        .strip_prefix("https://")
        .ok_or_else(|| "news feed must use https://".to_string())?;
    let (host, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, "/".to_string()),
    };
    if host.is_empty() {
        return Err("invalid feed host".to_string());
    }
    Ok((host, path))
}

fn decode_xml_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let bytes = s.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(semi) = s[i..].find(';').filter(|&p| p <= 10) {
                let ent = &s[i + 1..i + semi];
                let rep = match ent {
                    "amp" => Some("&".to_string()),
                    "lt" => Some("<".to_string()),
                    "gt" => Some(">".to_string()),
                    "quot" => Some("\"".to_string()),
                    "apos" => Some("'".to_string()),
                    "nbsp" => Some(" ".to_string()),
                    _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                        u32::from_str_radix(&ent[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                            .map(|c| c.to_string())
                    }
                    _ if ent.starts_with('#') => ent[1..]
                        .parse::<u32>()
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string()),
                    _ => None,
                };
                if let Some(r) = rep {
                    out.push_str(&r);
                    i += semi + 1;
                    continue;
                }
            }
        }
        if let Some(ch) = s[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn strip_cdata_and_clean(raw: &str) -> String {
    let mut t = raw.trim();
    if let Some(inner) = t.strip_prefix("<![CDATA[").and_then(|x| x.strip_suffix("]]>")) {
        t = inner.trim();
    }
    decode_xml_entities(t)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_tag(block: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let start_pos = block.find(&open)?;
    let after_open = &block[start_pos + open.len()..];
    // Handle self-closing / attribute tags like <link href="..."/>
    let gt = after_open.find('>')?;
    let next_ch = after_open.as_bytes().first().copied();
    if next_ch.is_some_and(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    if tag == "link" {
        let attrs = &after_open[..gt];
        if let Some(hp) = attrs.find("href=\"") {
            let v = &attrs[hp + 6..];
            if let Some(endq) = v.find('"') {
                return Some(decode_xml_entities(&v[..endq]));
            }
        }
    }
    let inner = &after_open[gt + 1..];
    let close = format!("</{tag}>");
    let end_pos = inner.find(&close)?;
    Some(strip_cdata_and_clean(&inner[..end_pos]))
}

pub fn parse_feed_items(xml: &str) -> Vec<NewsItem> {
    let mut items = Vec::new();
    // RSS 2.0 `<item>...</item>`
    let mut cur = xml;
    while let Some(s) = cur.find("<item") {
        let rest = &cur[s..];
        let Some(gt) = rest.find('>') else { break };
        let after = &rest[gt + 1..];
        let Some(e) = after.find("</item>") else { break };
        let block = &after[..e];
        if let Some(title) = extract_tag(block, "title").filter(|t| !t.is_empty()) {
            let url = extract_tag(block, "link")
                .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
                .unwrap_or_default();
            items.push(NewsItem { title, url });
            if items.len() >= MAX_HEADLINES {
                return items;
            }
        }
        cur = &after[e + 7..];
    }
    // Atom `<entry>...</entry>` fallback
    if items.is_empty() {
        let mut cur = xml;
        while let Some(s) = cur.find("<entry") {
            let rest = &cur[s..];
            let Some(gt) = rest.find('>') else { break };
            let after = &rest[gt + 1..];
            let Some(e) = after.find("</entry>") else { break };
            let block = &after[..e];
            if let Some(title) = extract_tag(block, "title").filter(|t| !t.is_empty()) {
                let url = extract_tag(block, "link")
                    .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
                    .unwrap_or_default();
                items.push(NewsItem { title, url });
                if items.len() >= MAX_HEADLINES {
                    break;
                }
            }
            cur = &after[e + 8..];
        }
    }
    items
}

pub fn load_news_cache(dir: &Path) -> Option<NewsData> {
    let raw = std::fs::read_to_string(dir.join(CACHE_FILE)).ok()?;
    let mut lines = raw.lines();
    let header = lines.next()?;
    let mut hp = header.splitn(2, '\t');
    let fetched_at: i64 = hp.next()?.parse().ok()?;
    let feed_url = hp.next().unwrap_or(DEFAULT_NEWS_FEED).to_string();
    let mut items = Vec::new();
    for line in lines {
        let mut p = line.splitn(2, '\t');
        let Some(title) = p.next().filter(|s| !s.trim().is_empty()) else { continue };
        let url = p.next().unwrap_or("").to_string();
        items.push(NewsItem {
            title: title.to_string(),
            url,
        });
        if items.len() >= MAX_HEADLINES {
            break;
        }
    }
    if items.is_empty() {
        return None;
    }
    Some(NewsData {
        feed_url,
        items,
        fetched_at,
        error: String::new(),
    })
}

fn save_news_cache(dir: &Path, data: &NewsData) {
    let mut out = format!("{}\t{}\n", data.fetched_at, data.feed_url.replace(['\t', '\n', '\r'], ""));
    for it in &data.items {
        out.push_str(&format!(
            "{}\t{}\n",
            it.title.replace(['\t', '\n', '\r'], " "),
            it.url.replace(['\t', '\n', '\r'], "")
        ));
    }
    let _ = atomic_write(&dir.join(CACHE_FILE), out.as_bytes());
}

pub fn fetch_news(dir: &Path, feed_url: &str, force: bool, max_age_mins: u32) -> Option<NewsData> {
    let feed = effective_feed(feed_url).to_string();
    let cached = load_news_cache(dir);
    if !force {
        if let Some(ref c) = cached {
            if c.is_fresh_for(&feed, max_age_mins) {
                return Some(c.clone());
            }
        }
    }
    let (host, path) = match split_https_url(&feed) {
        Ok(v) => v,
        Err(e) => {
            return Some(NewsData {
                feed_url: feed,
                error: e,
                ..Default::default()
            });
        }
    };
    let body = match https_get(host, &path) {
        Ok(b) => b,
        Err(e) => {
            return Some(NewsData {
                feed_url: feed,
                error: e,
                ..cached.unwrap_or_default()
            });
        }
    };
    let items = parse_feed_items(&body);
    if items.is_empty() {
        return Some(NewsData {
            feed_url: feed,
            error: "no headlines found".to_string(),
            ..cached.unwrap_or_default()
        });
    }
    let data = NewsData {
        feed_url: feed,
        items,
        fetched_at: now_secs(),
        error: String::new(),
    };
    save_news_cache(dir, &data);
    Some(data)
}
