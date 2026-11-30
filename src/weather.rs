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

/// Where the weather services live (tests point them at a local server).
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub geocoding: String,
    pub forecast: String,
    pub weatherkit: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Endpoints {
            geocoding: "https://geocoding-api.open-meteo.com".into(),
            forecast: "https://api.open-meteo.com".into(),
            weatherkit: "https://weatherkit.apple.com".into(),
        }
    }
}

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
fn geocode(ep: &Endpoints, city: &str) -> Result<(String, f64, f64, String), String> {
    let v = get_json(&format!("{}/v1/search?name={}&count=1&language=it&format=json", ep.geocoding, enc(city)))?;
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

fn open_meteo(ep: &Endpoints, lat: f64, lon: f64, f: bool) -> Result<(f32, Sky, Vec<Day>), String> {
    let v = get_json(&format!(
        "{}/v1/forecast?latitude={lat}&longitude={lon}&current=temperature_2m,weather_code&daily=weather_code,temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=6",
        ep.forecast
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

fn weatherkit(ep: &Endpoints, c: &Config, lat: f64, lon: f64, tz: &str) -> Result<(f32, Sky, Vec<Day>), String> {
    if c.team_id.trim().is_empty() || c.key_id.trim().is_empty() || c.service_id.trim().is_empty() {
        return Err("Add your WeatherKit Team ID, Key ID and Service ID in Settings".into());
    }
    let token = weatherkit_token(c)?;
    let url = format!("{}/api/v1/weather/it/{lat:.4}/{lon:.4}?dataSets=currentWeather,forecastDaily&timezone={}", ep.weatherkit, enc(tz));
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
    start_with(ctx, screenshot, config, Endpoints::default())
}

/// How often the worker checks for new settings (faster in tests).
const TICK: Duration = Duration::from_millis(if cfg!(test) { 5 } else { 500 });

fn start_with(ctx: egui::Context, screenshot: bool, config: Config, ep: Endpoints) -> Weather {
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
                            let (n, la, lo, tz) = geocode(&ep, &city)?;
                            place = Some((city.clone(), n, la, lo, tz));
                        }
                        let p = place.clone().unwrap();
                        let (t, s, d, src) = if c.provider == 1 {
                            let (t, s, d) = weatherkit(&ep, &c, p.2, p.3, &p.4)?;
                            (t, s, d, "Apple Weather")
                        } else {
                            let (t, s, d) = open_meteo(&ep, p.2, p.3, c.fahrenheit)?;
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
                std::thread::sleep(TICK);
            }
        });
    }
    Weather { state, config: cfg }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::mac::fake;

    /// A tiny HTTP/1.1 server on 127.0.0.1 for tests: `answer(method, path_and_query, body)`
    /// gives (status, JSON body). Every request is recorded as "METHOD path".
    /// (method, path, authorization header, body) of one request.
    pub(crate) type Request = (String, String, String, String);

    pub(crate) struct Server {
        pub base: String,
        pub seen: Arc<Mutex<Vec<Request>>>,
    }

    impl Server {
        /// (method, path, authorization header, body) of each request so far.
        pub fn requests(&self) -> Vec<Request> {
            self.seen.lock().unwrap().clone()
        }
        pub fn paths(&self) -> Vec<String> {
            self.requests().into_iter().map(|r| format!("{} {}", r.0, r.1)).collect()
        }
    }

    pub(crate) fn serve(answer: impl Fn(&str, &str, &str) -> (u16, String) + Send + Sync + 'static) -> Server {
        use std::io::{BufRead, BufReader, Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let seen: Arc<Mutex<Vec<Request>>> = Arc::default();
        let s2 = seen.clone();
        let answer = Arc::new(answer);
        std::thread::spawn(move || {
            for stream in l.incoming().flatten() {
                let seen = s2.clone();
                let answer = answer.clone();
                std::thread::spawn(move || {
                    let mut r = BufReader::new(stream.try_clone().unwrap());
                    let mut first = String::new();
                    if r.read_line(&mut first).is_err() || first.is_empty() {
                        return;
                    }
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or("").to_string();
                    let path = parts.next().unwrap_or("").to_string();
                    let (mut len, mut auth) = (0usize, String::new());
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).is_err() || h == "\r\n" || h.is_empty() {
                            break;
                        }
                        let lower = h.to_ascii_lowercase();
                        if let Some(v) = lower.strip_prefix("content-length:") {
                            len = v.trim().parse().unwrap_or(0);
                        }
                        if lower.starts_with("authorization:") {
                            auth = h["authorization:".len()..].trim().to_string();
                        }
                    }
                    let mut body = vec![0u8; len];
                    let _ = r.read_exact(&mut body);
                    let body = String::from_utf8_lossy(&body).to_string();
                    seen.lock().unwrap().push((method.clone(), path.clone(), auth, body.clone()));
                    let (status, text) = answer(&method, &path, &body);
                    let mut w = stream;
                    let _ = write!(w, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
                });
            }
        });
        Server { base, seen }
    }

    fn endpoints(base: &str) -> Endpoints {
        Endpoints { geocoding: base.into(), forecast: base.into(), weatherkit: base.into() }
    }

    const FORECAST: &str = r#"{"current":{"temperature_2m":20.0,"weather_code":61},
        "daily":{"time":["2026-11-30","2026-12-01"],"temperature_2m_max":[21.0,10.0],"temperature_2m_min":[11.0,0.0],"weather_code":[0,95]}}"#;

    #[test]
    fn sky_codes() {
        for (c, s) in [(0, Sky::Clear), (1, Sky::Clear), (2, Sky::PartlyCloudy), (3, Sky::Cloudy), (45, Sky::Fog), (48, Sky::Fog), (61, Sky::Rain), (81, Sky::Rain), (73, Sky::Snow), (86, Sky::Snow), (95, Sky::Storm), (99, Sky::Storm), (42, Sky::Cloudy)] {
            assert_eq!(wmo_sky(c), s, "{c}");
        }
        for (c, s) in [
            ("Thunderstorms", Sky::Storm),
            ("TropicalStorm", Sky::Storm),
            ("Hurricane", Sky::Storm),
            ("HeavySnow", Sky::Snow),
            ("Sleet", Sky::Snow),
            ("Flurries", Sky::Snow),
            ("Blizzard", Sky::Snow),
            ("Hail", Sky::Snow),
            ("Drizzle", Sky::Rain),
            ("ScatteredShowers", Sky::Rain),
            ("Rain", Sky::Rain),
            ("Foggy", Sky::Fog),
            ("Haze", Sky::Fog),
            ("Smoky", Sky::Fog),
            ("Clear", Sky::Clear),
            ("MostlyClear", Sky::Clear),
            ("Hot", Sky::Clear),
            ("PartlyCloudy", Sky::PartlyCloudy),
            ("MostlyCloudy", Sky::Cloudy),
            ("Windy", Sky::Cloudy),
        ] {
            assert_eq!(wk_sky(c), s, "{c}");
        }
    }

    #[test]
    fn units_and_encoding() {
        assert_eq!(c_to(false, 21.5), 21.5);
        assert_eq!(c_to(true, 100.0), 212.0);
        assert_eq!(enc("Reggio nell'Emilia"), "Reggio%20nell%27Emilia");
        assert_eq!(enc("Europe/Rome"), "Europe%2FRome");
        assert_eq!(enc("São-Paulo.x"), "S%C3%A3o-Paulo.x");
        assert_eq!(b64url(&[0xfb, 0xff]), "-_8");
        let s = sample();
        assert_eq!((s.days.len(), s.city.as_str(), s.error.is_none()), (6, "Milano", true));
    }

    #[test]
    fn open_meteo_city_and_forecast() {
        let srv = serve(|_, path, _| {
            if path.starts_with("/v1/search?name=Reggio%20Emilia") {
                (200, r#"{"results":[{"name":"Reggio Emilia","latitude":44.7,"longitude":10.6,"timezone":"Europe/Rome"}]}"#.into())
            } else if path.starts_with("/v1/search") {
                (200, r#"{"results":[]}"#.into())
            } else if path.starts_with("/v1/forecast?latitude=44.7&longitude=10.6") {
                (200, FORECAST.into())
            } else if path.contains("latitude=1&") {
                (200, r#"{"current":{}}"#.into())
            } else if path.contains("latitude=2&") {
                (200, r#"{"current":{"temperature_2m":1},"daily":{"time":["30/11/2026"]}}"#.into())
            } else {
                (500, "{}".into())
            }
        });
        let ep = endpoints(&srv.base);
        assert_eq!(geocode(&ep, "Reggio Emilia").unwrap(), ("Reggio Emilia".into(), 44.7, 10.6, "Europe/Rome".into()));
        assert_eq!(geocode(&ep, "Atlantis").unwrap_err(), "Couldn't find \"Atlantis\"");
        let (t, sky, days) = open_meteo(&ep, 44.7, 10.6, false).unwrap();
        assert_eq!((t, sky), (20.0, Sky::Rain));
        assert_eq!(days.len(), 2);
        assert_eq!((days[0].max, days[0].min, days[0].sky, days[1].sky), (21.0, 11.0, Sky::Clear, Sky::Storm));
        assert_eq!(days[1].date, chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        let (t, _, days) = open_meteo(&ep, 44.7, 10.6, true).unwrap();
        assert_eq!((t, days[0].max), (68.0, 69.8));
        assert_eq!(open_meteo(&ep, 1.0, 1.0, false).unwrap_err(), "No current temperature");
        assert!(open_meteo(&ep, 2.0, 2.0, false).is_err(), "a date in another format");
        assert!(open_meteo(&ep, 3.0, 3.0, false).unwrap_err().contains("500"));
        assert!(get_json("http://127.0.0.1:1/nothing").is_err(), "nothing listening");
    }

    fn pem_key() -> (String, p256::ecdsa::VerifyingKey) {
        use p256::pkcs8::EncodePrivateKey;
        let sk = p256::SecretKey::from_slice(&[7u8; 32]).unwrap();
        let pem = sk.to_pkcs8_pem(p256::pkcs8::LineEnding::LF).unwrap().to_string();
        (pem, p256::ecdsa::VerifyingKey::from(sk.public_key()))
    }

    fn wk_config() -> Config {
        Config { provider: 1, city: "Milano".into(), fahrenheit: false, team_id: " TEAM ".into(), key_id: "KEY".into(), service_id: "com.example.weather".into() }
    }

    #[test]
    fn weatherkit_token_is_a_signed_es256_jwt() {
        use base64::Engine;
        use p256::ecdsa::signature::Verifier;
        let _g = fake::serial();
        fake::reset();
        assert_eq!(weatherkit_token(&wk_config()).unwrap_err(), "Add the WeatherKit private key in Settings");
        crate::mac::keychain_set(KC_WEATHERKIT_KEY, "not a key");
        assert_eq!(weatherkit_token(&wk_config()).unwrap_err(), "The WeatherKit private key isn't a valid .p8 key");
        let (pem, vk) = pem_key();
        crate::mac::keychain_set(KC_WEATHERKIT_KEY, &format!("\n{pem}\n"));
        let tok = weatherkit_token(&wk_config()).unwrap();
        let parts: Vec<&str> = tok.split('.').collect();
        assert_eq!(parts.len(), 3);
        let dec = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s).unwrap();
        let header: Value = serde_json::from_slice(&dec(parts[0])).unwrap();
        let claims: Value = serde_json::from_slice(&dec(parts[1])).unwrap();
        assert_eq!((header["alg"].as_str(), header["kid"].as_str(), header["id"].as_str()), (Some("ES256"), Some("KEY"), Some("TEAM.com.example.weather")));
        assert_eq!((claims["iss"].as_str(), claims["sub"].as_str()), (Some("TEAM"), Some("com.example.weather")));
        assert_eq!(claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap(), 3600);
        let sig = p256::ecdsa::Signature::from_slice(&dec(parts[2])).unwrap();
        vk.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &sig).expect("valid signature");
        fake::reset();
    }

    #[test]
    fn weatherkit_forecast() {
        let _g = fake::serial();
        fake::reset();
        let (pem, _) = pem_key();
        crate::mac::keychain_set(KC_WEATHERKIT_KEY, &pem);
        let srv = serve(|_, path, _| {
            if path.starts_with("/api/v1/weather/it/45.4642/9.1900?dataSets=currentWeather,forecastDaily&timezone=Europe%2FRome") {
                (200, r#"{"currentWeather":{"temperature":10.0,"conditionCode":"MostlyClear"},"forecastDaily":{"days":[
                    {"forecastStart":"2026-11-30T06:00:00Z","temperatureMax":12,"temperatureMin":3,"conditionCode":"Rain"},
                    {"forecastStart":"2026-12-01T06:00:00Z","temperatureMax":9,"temperatureMin":1}]}}"#
                    .into())
            } else if path.contains("/1.0000/") {
                (200, r#"{"currentWeather":{}}"#.into())
            } else if path.contains("/2.0000/") {
                (200, r#"{"currentWeather":{"temperature":1},"forecastDaily":{"days":[{"forecastStart":"yesterday"}]}}"#.into())
            } else if path.contains("/3.0000/") {
                (200, "not json".into())
            } else {
                (401, "{}".into())
            }
        });
        let ep = endpoints(&srv.base);
        let (t, sky, days) = weatherkit(&ep, &wk_config(), 45.4642, 9.19, "Europe/Rome").unwrap();
        assert_eq!((t, sky, days.len()), (10.0, Sky::Clear, 2));
        assert_eq!((days[0].max, days[0].sky, days[1].sky), (12.0, Sky::Rain, Sky::Cloudy));
        assert!(srv.requests()[0].2.starts_with("Bearer ey"), "developer token in the header");
        assert_eq!(weatherkit(&ep, &wk_config(), 1.0, 1.0, "UTC").unwrap_err(), "WeatherKit gave no temperature");
        assert!(weatherkit(&ep, &wk_config(), 2.0, 2.0, "UTC").is_err());
        assert!(weatherkit(&ep, &wk_config(), 3.0, 3.0, "UTC").is_err());
        assert!(weatherkit(&ep, &wk_config(), 4.0, 4.0, "UTC").unwrap_err().starts_with("WeatherKit: "));
        let mut c = wk_config();
        c.service_id = "  ".into();
        assert_eq!(weatherkit(&ep, &c, 0.0, 0.0, "UTC").unwrap_err(), "Add your WeatherKit Team ID, Key ID and Service ID in Settings");
        fake::reset();
    }

    fn wait(w: &Weather, f: impl Fn(&WeatherState) -> bool) -> bool {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(5) {
            if f(&w.state.lock().unwrap()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn background_refresh() {
        let _g = fake::serial();
        fake::reset();
        let srv = serve(|_, path, _| {
            if path.starts_with("/v1/search?name=Milano") {
                (200, r#"{"results":[{"name":"Milano","latitude":45.46,"longitude":9.19,"timezone":"Europe/Rome"}]}"#.into())
            } else if path.starts_with("/v1/search") {
                (200, r#"{"results":[{}]}"#.into())
            } else if path.starts_with("/v1/forecast") {
                (200, FORECAST.into())
            } else {
                (404, "{}".into())
            }
        });
        let shot = start(egui::Context::default(), true, Config::default());
        assert_eq!(shot.state.lock().unwrap().city, "Milano");
        let w = start_with(egui::Context::default(), false, Config::default(), endpoints(&srv.base));
        assert!(wait(&w, |s| s.error.as_deref() == Some("Set your city in Settings › Integrations") && !s.loading));
        w.configure(Config { city: "Milano".into(), ..Default::default() });
        assert!(wait(&w, |s| s.temp == Some(20.0) && s.source == "Open-Meteo" && s.error.is_none()));
        assert_eq!(w.state.lock().unwrap().days.len(), 2);
        // Asking again for the same city doesn't look it up again.
        let n = srv.paths().iter().filter(|p| p.contains("/v1/search")).count();
        w.refresh();
        assert!(wait(&w, |_| srv.paths().iter().filter(|p| p.contains("/v1/forecast")).count() >= 2));
        assert_eq!(srv.paths().iter().filter(|p| p.contains("/v1/search")).count(), n);
        // A place without details falls back to the name typed and Milan's coordinates.
        w.configure(Config { city: "Somewhere".into(), ..Default::default() });
        assert!(wait(&w, |s| s.city == "Somewhere"));
        // WeatherKit without its key: the error is shown, the last forecast stays.
        w.configure(Config { city: "Milano".into(), ..wk_config() });
        assert!(wait(&w, |s| s.error.as_deref() == Some("Add the WeatherKit private key in Settings")));
        assert_eq!(w.state.lock().unwrap().temp, Some(20.0));
        fake::reset();
    }
}
