//! Opt-in keyless weather via Open-Meteo over native Windows `winhttp.dll` (zero crates, zero API key).
//! Never sends a request when `show_weather == false` or when no city/coordinates are configured.
use crate::config::{atomic_write, wide_null};
use crate::json::{parse_json, Json};
use std::ffi::c_void;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const CACHE_FILE: &str = "weather-cache.tsv";
const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const INTERNET_DEFAULT_HTTPS_PORT: u16 = 443;

#[link(name = "winhttp")]
extern "system" {
    fn WinHttpOpen(
        agent: *const u16,
        access_type: u32,
        proxy: *const u16,
        proxy_bypass: *const u16,
        flags: u32,
    ) -> *mut c_void;
    fn WinHttpConnect(
        session: *mut c_void,
        server_name: *const u16,
        port: u16,
        reserved: u32,
    ) -> *mut c_void;
    fn WinHttpOpenRequest(
        connect: *mut c_void,
        verb: *const u16,
        object_name: *const u16,
        version: *const u16,
        referrer: *const u16,
        accept_types: *const *const u16,
        flags: u32,
    ) -> *mut c_void;
    fn WinHttpSendRequest(
        request: *mut c_void,
        headers: *const u16,
        headers_len: u32,
        optional: *mut c_void,
        optional_len: u32,
        total_len: u32,
        context: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(request: *mut c_void, reserved: *mut c_void) -> i32;
    fn WinHttpQueryDataAvailable(request: *mut c_void, bytes_avail: *mut u32) -> i32;
    fn WinHttpReadData(
        request: *mut c_void,
        buffer: *mut c_void,
        to_read: u32,
        read: *mut u32,
    ) -> i32;
    fn WinHttpSetTimeouts(
        handle: *mut c_void,
        resolve_ms: i32,
        connect_ms: i32,
        send_ms: i32,
        recv_ms: i32,
    ) -> i32;
    fn WinHttpCloseHandle(handle: *mut c_void) -> i32;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WeatherIcon {
    #[default]
    Unknown,
    ClearDay,
    ClearNight,
    Cloudy,
    Fog,
    Rain,
    Snow,
    Storm,
}

#[derive(Clone, Debug, Default)]
pub struct WeatherData {
    pub temp: f64,
    pub is_fahrenheit: bool,
    pub code: i32,
    pub is_day: bool,
    pub city: String,
    pub lat: f64,
    pub lon: f64,
    pub wind_kmh: f64,
    pub humidity: i32,
    pub fetched_at: i64,
    pub error: String,
}

impl WeatherData {
    pub fn has_temp(&self) -> bool {
        self.fetched_at > 0 && self.error.is_empty()
    }

    pub fn icon(&self) -> WeatherIcon {
        match self.code {
            0 | 1 => {
                if self.is_day {
                    WeatherIcon::ClearDay
                } else {
                    WeatherIcon::ClearNight
                }
            }
            2 | 3 => WeatherIcon::Cloudy,
            45 | 48 => WeatherIcon::Fog,
            51..=67 | 80..=82 => WeatherIcon::Rain,
            71..=77 | 85 | 86 => WeatherIcon::Snow,
            95..=99 => WeatherIcon::Storm,
            _ => WeatherIcon::Cloudy,
        }
    }

    pub fn label(&self) -> &'static str {
        match self.code {
            0 => "Clear",
            1 => "Mostly Clear",
            2 => "Partly Cloudy",
            3 => "Cloudy",
            45 | 48 => "Fog",
            51..=57 => "Drizzle",
            61..=67 | 80..=82 => "Rain",
            71..=77 | 85 | 86 => "Snow",
            95..=99 => "Storm",
            _ => "Cloudy",
        }
    }

    pub fn temp_short(&self) -> String {
        let unit = if self.is_fahrenheit { "F" } else { "C" };
        format!("{}°{unit}", self.temp.round() as i32)
    }

    pub fn is_fresh_for(&self, city: &str, lat: f64, lon: f64, fahrenheit: bool, max_age_mins: u32) -> bool {
        if !self.has_temp() || self.is_fahrenheit != fahrenheit {
            return false;
        }
        let city_trim = city.trim();
        let same_loc = if lat != 0.0 || lon != 0.0 {
            (self.lat - lat).abs() < 0.01 && (self.lon - lon).abs() < 0.01
        } else {
            !city_trim.is_empty() && self.city.eq_ignore_ascii_case(city_trim)
        };
        same_loc && now_secs().saturating_sub(self.fetched_at) < (max_age_mins as i64) * 60
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(crate) fn https_get(host: &str, path: &str) -> Result<String, String> {
    let agent = wide_null("LaunchDeck/1.2");
    let whost = wide_null(host);
    let verb = wide_null("GET");
    let wpath = wide_null(path);

    unsafe {
        let sess = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        if sess.is_null() {
            return Err("WinHttpOpen failed".into());
        }
        WinHttpSetTimeouts(sess, 4000, 4000, 4000, 6000);
        let conn = WinHttpConnect(sess, whost.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0);
        if conn.is_null() {
            WinHttpCloseHandle(sess);
            return Err("WinHttpConnect failed".into());
        }
        let req = WinHttpOpenRequest(
            conn,
            verb.as_ptr(),
            wpath.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if req.is_null() {
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(sess);
            return Err("WinHttpOpenRequest failed".into());
        }
        let ok = WinHttpSendRequest(req, std::ptr::null(), 0, std::ptr::null_mut(), 0, 0, 0) != 0
            && WinHttpReceiveResponse(req, std::ptr::null_mut()) != 0;
        let mut body = Vec::new();
        if ok {
            loop {
                let mut avail = 0u32;
                if WinHttpQueryDataAvailable(req, &mut avail) == 0 || avail == 0 {
                    break;
                }
                let chunk_len = avail.min(16 * 1024) as usize;
                let mut buf = vec![0u8; chunk_len];
                let mut read = 0u32;
                if WinHttpReadData(req, buf.as_mut_ptr() as *mut c_void, chunk_len as u32, &mut read) == 0
                    || read == 0
                {
                    break;
                }
                body.extend_from_slice(&buf[..read as usize]);
                if body.len() > 256 * 1024 {
                    break;
                }
            }
        }
        WinHttpCloseHandle(req);
        WinHttpCloseHandle(conn);
        WinHttpCloseHandle(sess);
        if !ok || body.is_empty() {
            return Err("weather request failed".into());
        }
        String::from_utf8(body).map_err(|_| "invalid UTF-8".into())
    }
}

fn urlencode(s: &str) -> String {
    s.trim()
        .bytes()
        .flat_map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => vec![b as char],
            b' ' => vec!['+'],
            other => format!("%{other:02X}").chars().collect(),
        })
        .collect()
}

pub fn load_weather_cache(dir: &Path) -> Option<WeatherData> {
    let raw = std::fs::read_to_string(dir.join(CACHE_FILE)).ok()?;
    let f: Vec<&str> = raw.trim().split('\t').collect();
    if f.len() < 9 {
        return None;
    }
    Some(WeatherData {
        temp: f[0].parse().ok()?,
        is_fahrenheit: f[1] == "F",
        code: f[2].parse().ok()?,
        is_day: f[3] == "1",
        city: f[4].to_string(),
        lat: f[5].parse().ok()?,
        lon: f[6].parse().ok()?,
        wind_kmh: f[7].parse().ok()?,
        humidity: f[8].parse().ok()?,
        fetched_at: f.get(9).and_then(|s| s.parse().ok()).unwrap_or(0),
        error: String::new(),
    })
}

fn save_weather_cache(dir: &Path, w: &WeatherData) {
    let line = format!(
        "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
        w.temp,
        if w.is_fahrenheit { "F" } else { "C" },
        w.code,
        if w.is_day { "1" } else { "0" },
        w.city.replace(['\t', '\n', '\r'], " "),
        w.lat,
        w.lon,
        w.wind_kmh,
        w.humidity,
        w.fetched_at
    );
    let _ = atomic_write(&dir.join(CACHE_FILE), line.as_bytes());
}

fn geocode(city: &str) -> Result<(f64, f64, String), String> {
    let path = format!("/v1/search?name={}&count=1&format=json", urlencode(city));
    let body = https_get("geocoding-api.open-meteo.com", &path)?;
    let root = parse_json(&body).ok_or("bad geocode JSON")?;
    let first = root
        .get("results")
        .and_then(Json::as_array)
        .and_then(|a| a.first())
        .ok_or_else(|| format!("city not found: {city}"))?;
    let lat = first.get("latitude").and_then(Json::as_f64).ok_or("missing lat")?;
    let lon = first.get("longitude").and_then(Json::as_f64).ok_or("missing lon")?;
    let name = first.get("name").and_then(Json::as_str).unwrap_or(city).to_string();
    Ok((lat, lon, name))
}

pub fn fetch_weather(
    dir: &Path,
    city: &str,
    lat: f64,
    lon: f64,
    fahrenheit: bool,
    force: bool,
    max_age_mins: u32,
) -> Option<WeatherData> {
    let now = now_secs();
    let cached = load_weather_cache(dir);
    let city_trim = city.trim();
    let has_coords = lat != 0.0 || lon != 0.0;
    if !has_coords && city_trim.is_empty() {
        return Some(WeatherData {
            error: "Set city (type: city London)".into(),
            ..Default::default()
        });
    }
    if !force {
        if let Some(ref c) = cached {
            if c.is_fresh_for(city_trim, lat, lon, fahrenheit, max_age_mins) {
                return Some(c.clone());
            }
        }
    }

    let (rlat, rlon, label) = if has_coords {
        (lat, lon, if city_trim.is_empty() { format!("{lat:.2},{lon:.2}") } else { city_trim.to_string() })
    } else if let Some(c) = cached.as_ref().filter(|c| c.city.eq_ignore_ascii_case(city_trim) && (c.lat != 0.0 || c.lon != 0.0)) {
        (c.lat, c.lon, c.city.clone())
    } else {
        match geocode(city_trim) {
            Ok(res) => res,
            Err(e) => {
                return Some(WeatherData {
                    city: city_trim.to_string(),
                    error: e,
                    ..Default::default()
                });
            }
        }
    };

    let unit = if fahrenheit { "fahrenheit" } else { "celsius" };
    let path = format!(
        "/v1/forecast?latitude={rlat:.4}&longitude={rlon:.4}&current=temperature_2m,weather_code,is_day,wind_speed_10m,relative_humidity_2m&temperature_unit={unit}&wind_speed_unit=kmh"
    );
    let body = match https_get("api.open-meteo.com", &path) {
        Ok(b) => b,
        Err(e) => {
            return Some(WeatherData {
                city: label,
                error: e,
                ..cached.unwrap_or_default()
            });
        }
    };
    let Some(cur) = parse_json(&body).and_then(|r| {
        let c = r.get("current")?;
        Some((
            c.get("temperature_2m")?.as_f64()?,
            c.get("weather_code")?.as_f64()? as i32,
            c.get("is_day").and_then(Json::as_f64).unwrap_or(1.0) >= 0.5,
            c.get("wind_speed_10m").and_then(Json::as_f64).unwrap_or(0.0),
            c.get("relative_humidity_2m").and_then(Json::as_f64).unwrap_or(0.0) as i32,
        ))
    }) else {
        return Some(WeatherData {
            city: label,
            error: "bad weather JSON".into(),
            ..Default::default()
        });
    };

    let data = WeatherData {
        temp: cur.0,
        is_fahrenheit: fahrenheit,
        code: cur.1,
        is_day: cur.2,
        city: label,
        lat: rlat,
        lon: rlon,
        wind_kmh: cur.3,
        humidity: cur.4,
        fetched_at: now,
        error: String::new(),
    };
    save_weather_cache(dir, &data);
    Some(data)
}

#[repr(C)]
struct WinSystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    _ms: u16,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(st: *mut WinSystemTime);
}

fn read_local_time() -> WinSystemTime {
    unsafe {
        let mut s = std::mem::zeroed::<WinSystemTime>();
        GetLocalTime(&mut s);
        s
    }
}

pub fn local_second() -> u32 {
    read_local_time().second as u32
}

pub fn local_hm(epoch: i64, offset_secs: i64, use_24h: bool) -> String {
    let rem = (epoch + offset_secs).rem_euclid(86_400);
    let h = rem / 3600;
    let m = (rem % 3600) / 60;
    if use_24h {
        format!("{h:02}:{m:02}")
    } else {
        let pm = h >= 12;
        let h12 = match h % 12 {
            0 => 12,
            v => v,
        };
        format!("{h12}:{m:02} {}", if pm { "PM" } else { "AM" })
    }
}

/// Returns `(hour:minute[:sec], short_date)` using Windows local system time (zero crates).
pub fn local_clock_strings(use_24h: bool, show_seconds: bool) -> (String, String) {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let st = read_local_time();
    let time_s = if use_24h {
        if show_seconds {
            format!("{:02}:{:02}:{:02}", st.hour, st.minute, st.second)
        } else {
            format!("{:02}:{:02}", st.hour, st.minute)
        }
    } else {
        let pm = st.hour >= 12;
        let h12 = match st.hour % 12 {
            0 => 12,
            h => h,
        };
        let suffix = if pm { "PM" } else { "AM" };
        if show_seconds {
            format!("{h12}:{:02}:{:02} {suffix}", st.minute, st.second)
        } else {
            format!("{h12}:{:02} {suffix}", st.minute)
        }
    };
    let dow = DAYS.get(st.day_of_week as usize).copied().unwrap_or("");
    let mon = MONTHS
        .get(st.month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("");
    let date_s = format!("{dow}, {mon} {}", st.day);
    (time_s, date_s)
}
