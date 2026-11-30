//! Weather for a chosen city, refreshed every 15 minutes.
//!
//! Two sources: Open-Meteo (free, no key, the default) and Apple WeatherKit through its
//! web API, which needs an Apple Developer key (Team ID, Key ID, Service ID and the .p8
//! private key, kept in the Keychain). The WeatherKit framework itself only works for
//! apps signed with a paid developer certificate, so the web API is used instead.

use crate::mac;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const REFRESH_EVERY: Duration = Duration::from_secs(15 * 60);
pub const KC_WEATHERKIT_KEY: &str = "weatherkit-private-key";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sky {
    Clear,
    PartlyCloudy,
    Cloudy,
    Fog,
    Rain,
    Snow,
    Storm,
}

#[derive(Clone, Debug)]
pub struct Day {
    pub date: chrono::NaiveDate,
    pub max: f32,
    pub min: f32,
    pub sky: Sky,
}

#[derive(Clone, Debug, Default)]
pub struct Config {
    pub provider: usize,
    pub city: String,
    pub fahrenheit: bool,
    pub team_id: String,
    pub key_id: String,
    pub service_id: String,
}

#[derive(Default)]
pub struct WeatherState {
    pub city: String,
    pub temp: Option<f32>,
    pub sky: Option<Sky>,
    pub days: Vec<Day>,
    pub error: Option<String>,
    pub source: String,
    pub updated: Option<Instant>,
    pub loading: bool,
}

pub struct Weather {
    pub state: Arc<Mutex<WeatherState>>,
    config: Arc<Mutex<(Config, bool)>>,
}

impl Weather {
    /// New settings: fetch again now.
    pub fn configure(&self, c: Config) {
        *self.config.lock().unwrap() = (c, true);
    }
    pub fn refresh(&self) {
        self.config.lock().unwrap().1 = true;
    }
}

fn wmo_sky(code: i64) -> Sky {
    match code {
        0 | 1 => Sky::Clear,
        2 => Sky::PartlyCloudy,
        3 => Sky::Cloudy,
        45 | 48 => Sky::Fog,
        71..=77 | 85 | 86 => Sky::Snow,
        95..=99 => Sky::Storm,
        51..=67 | 80..=82 => Sky::Rain,
        _ => Sky::Cloudy,
    }
}

fn wk_sky(code: &str) -> Sky {
    let c = code.to_ascii_lowercase();
    if c.contains("thunder") || c.contains("tropical") || c.contains("hurricane") {
        Sky::Storm
    } else if c.contains("snow") || c.contains("sleet") || c.contains("flurr") || c.contains("blizzard") || c.contains("hail") {
        Sky::Snow
    } else if c.contains("rain") || c.contains("drizzle") || c.contains("shower") {
        Sky::Rain
    } else if c.contains("fog") || c.contains("haze") || c.contains("smok") {
        Sky::Fog
    } else if c == "clear" || c == "mostlyclear" || c == "hot" {
        Sky::Clear
    } else if c.contains("partly") {
        Sky::PartlyCloudy
    } else {
        Sky::Cloudy
    }
}

fn get_json(url: &str) -> Result<Value, String> {
    ureq::get(url).timeout(Duration::from_secs(15)).call().map_err(|e| e.to_string())?.into_json::<Value>().map_err(|e| e.to_string())
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b == b'-' || b == b'.' { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// City name → (display name, latitude, longitude, time zone)
fn geocode(city: &str) -> Result<(String, f64, f64, String), String> {
    let v = get_json(&format!("https://geocoding-api.open-meteo.com/v1/search?name={}&count=1&language=it&format=json", enc(city)))?;
    let r = v["results"].get(0).ok_or_else(|| format!("Couldn't find \"{city}\""))?;
    Ok((
        r["name"].as_str().unwrap_or(city).to_string(),
        r["latitude"].as_f64().unwrap_or(45.46),
        r["longitude"].as_f64().unwrap_or(9.19),
        r["timezone"].as_str().unwrap_or("Europe/Rome").to_string(),
    ))
}

fn c_to(f: bool, c: f64) -> f32 {
    if f {
        (c * 9.0 / 5.0 + 32.0) as f32
    } else {
        c as f32
    }
}

fn open_meteo(lat: f64, lon: f64, f: bool) -> Result<(f32, Sky, Vec<Day>), String> {
    let v = get_json(&format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}&current=temperature_2m,weather_code&daily=weather_code,temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=6"
    ))?;
    let temp = c_to(f, v["current"]["temperature_2m"].as_f64().ok_or("No current temperature")?);
    let sky = wmo_sky(v["current"]["weather_code"].as_i64().unwrap_or(3));
    let d = &v["daily"];
    let mut days = Vec::new();
    for i in 0..d["time"].as_array().map(|a| a.len()).unwrap_or(0) {
        let date = chrono::NaiveDate::parse_from_str(d["time"][i].as_str().unwrap_or(""), "%Y-%m-%d").map_err(|e| e.to_string())?;
        days.push(Day {
            date,
            max: c_to(f, d["temperature_2m_max"][i].as_f64().unwrap_or(0.0)),
            min: c_to(f, d["temperature_2m_min"][i].as_f64().unwrap_or(0.0)),
            sky: wmo_sky(d["weather_code"][i].as_i64().unwrap_or(3)),
        });
    }
    Ok((temp, sky, days))
}

fn b64url(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// Developer token for the WeatherKit web API (ES256 JWT, valid for an hour).
fn weatherkit_token(c: &Config) -> Result<String, String> {
    use p256::ecdsa::{signature::Signer, Signature, SigningKey};
    use p256::pkcs8::DecodePrivateKey;
    let pem = mac::keychain_get(KC_WEATHERKIT_KEY).ok_or("Add the WeatherKit private key in Settings")?;
    let key = SigningKey::from_pkcs8_pem(pem.trim()).map_err(|_| "The WeatherKit private key isn't a valid .p8 key".to_string())?;
    let now = chrono::Utc::now().timestamp();
    let header = serde_json::json!({ "alg": "ES256", "kid": c.key_id.trim(), "id": format!("{}.{}", c.team_id.trim(), c.service_id.trim()) });
    let claims = serde_json::json!({ "iss": c.team_id.trim(), "iat": now, "exp": now + 3600, "sub": c.service_id.trim() });
    let msg = format!("{}.{}", b64url(header.to_string().as_bytes()), b64url(claims.to_string().as_bytes()));
    let sig: Signature = key.sign(msg.as_bytes());
    Ok(format!("{msg}.{}", b64url(&sig.to_bytes())))
}

fn weatherkit(c: &Config, lat: f64, lon: f64, tz: &str) -> Result<(f32, Sky, Vec<Day>), String> {
    if c.team_id.trim().is_empty() || c.key_id.trim().is_empty() || c.service_id.trim().is_empty() {
        return Err("Add your WeatherKit Team ID, Key ID and Service ID in Settings".into());
    }
    let token = weatherkit_token(c)?;
    let url = format!("https://weatherkit.apple.com/api/v1/weather/it/{lat:.4}/{lon:.4}?dataSets=currentWeather,forecastDaily&timezone={}", enc(tz));
    let v: Value = ureq::get(&url)
        .timeout(Duration::from_secs(15))
        .set("Authorization", &format!("Bearer {token}"))
        .call()
        .map_err(|e| format!("WeatherKit: {e}"))?
        .into_json()
        .map_err(|e| e.to_string())?;
    let cur = &v["currentWeather"];
    let temp = c_to(c.fahrenheit, cur["temperature"].as_f64().ok_or("WeatherKit gave no temperature")?);
    let sky = wk_sky(cur["conditionCode"].as_str().unwrap_or("Cloudy"));
    let mut days = Vec::new();
    for d in v["forecastDaily"]["days"].as_array().cloned().unwrap_or_default().into_iter().take(6) {
        let start = d["forecastStart"].as_str().unwrap_or("");
        let date = chrono::DateTime::parse_from_rfc3339(start).map(|t| t.with_timezone(&chrono::Local).date_naive()).map_err(|e| e.to_string())?;
        days.push(Day {
            date,
            max: c_to(c.fahrenheit, d["temperatureMax"].as_f64().unwrap_or(0.0)),
            min: c_to(c.fahrenheit, d["temperatureMin"].as_f64().unwrap_or(0.0)),
            sky: wk_sky(d["conditionCode"].as_str().unwrap_or("Cloudy")),
        });
    }
    Ok((temp, sky, days))
}

pub fn sample() -> WeatherState {
    let today = chrono::Local::now().date_naive();
    let skies = [Sky::Clear, Sky::Clear, Sky::PartlyCloudy, Sky::PartlyCloudy, Sky::Clear, Sky::Rain];
    let maxes = [15.0, 16.0, 17.0, 15.0, 16.0, 12.0];
    WeatherState {
        city: "Milano".into(),
        temp: Some(14.0),
        sky: Some(Sky::Clear),
        days: (0..6).map(|i| Day { date: today + chrono::Duration::days(i as i64), max: maxes[i], min: maxes[i] - 7.0, sky: skies[i] }).collect(),
        error: None,
        source: "Open-Meteo".into(),
        updated: Some(Instant::now()),
        loading: false,
    }
}

pub fn start(ctx: egui::Context, screenshot: bool, config: Config) -> Weather {
    let state = Arc::new(Mutex::new(if screenshot { sample() } else { WeatherState::default() }));
    let cfg = Arc::new(Mutex::new((config, !screenshot)));
    if !screenshot {
        let st = state.clone();
        let cf = cfg.clone();
        std::thread::spawn(move || {
            let mut last = Instant::now() - REFRESH_EVERY;
            let mut place: Option<(String, String, f64, f64, String)> = None; // (query, name, lat, lon, tz)
            loop {
                let (c, now) = {
                    let mut g = cf.lock().unwrap();
                    let now = g.1 || last.elapsed() >= REFRESH_EVERY;
                    g.1 = false;
                    (g.0.clone(), now)
                };
                if now {
                    last = Instant::now();
                    st.lock().unwrap().loading = true;
                    ctx.request_repaint();
                    let city = c.city.trim().to_string();
                    let result = (|| {
                        if city.is_empty() {
                            return Err("Set your city in Settings › Integrations".to_string());
                        }
                        if place.as_ref().map(|p| p.0 != city).unwrap_or(true) {
                            let (n, la, lo, tz) = geocode(&city)?;
                            place = Some((city.clone(), n, la, lo, tz));
                        }
                        let p = place.clone().unwrap();
                        let (t, s, d, src) = if c.provider == 1 {
                            let (t, s, d) = weatherkit(&c, p.2, p.3, &p.4)?;
                            (t, s, d, "Apple Weather")
                        } else {
                            let (t, s, d) = open_meteo(p.2, p.3, c.fahrenheit)?;
                            (t, s, d, "Open-Meteo")
                        };
                        Ok::<_, String>((p.1, t, s, d, src))
                    })();
                    let mut s = st.lock().unwrap();
                    s.loading = false;
                    match result {
                        Ok((name, t, sky, days, src)) => {
                            s.city = name;
                            s.temp = Some(t);
                            s.sky = Some(sky);
                            s.days = days;
                            s.error = None;
                            s.source = src.into();
                            s.updated = Some(Instant::now());
                        }
                        Err(e) => s.error = Some(e),
                    }
                    drop(s);
                    ctx.request_repaint();
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
    }
    Weather { state, config: cfg }
}
