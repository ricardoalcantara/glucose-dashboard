//! Polls the dashboard and raises the alerts on its own thread, so they keep working
//! even if the window stops drawing (on a locked screen, for example).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use std::{env, fs, io};

use chrono::{SecondsFormat, TimeDelta, Utc};

use crate::glucose::{self, Alerts, Reading};
use crate::notify;

pub const HISTORY_HOURS: i64 = 12;
/// A single failure does not blank the window; going this long without an answer does.
const OFFLINE_AFTER: Duration = Duration::from_secs(90);

const CONFIG_TEMPLATE: &str = "\
# Endereço do glucose-dashboard, sem caminho no final.
SERVER_URL=http://127.0.0.1:8080
# A mesma API_KEY do .env do servidor.
API_KEY=
# Intervalo entre consultas, em segundos.
POLL_SECONDS=30
";

/// What the UI needs to draw; freshness is evaluated on every frame.
#[derive(Clone)]
pub struct Feed {
    pub readings: Vec<Reading>,
    pub problem: Option<String>,
}

#[derive(Clone)]
pub struct Shared(Arc<Mutex<Feed>>);

impl Shared {
    pub fn get(&self) -> Feed {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn set(&self, feed: Feed) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = feed;
    }
}

struct Config {
    server_url: String,
    api_key: String,
    poll: Duration,
}

fn config_path() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        PathBuf::from(env::var_os("APPDATA")?)
    } else {
        match env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => PathBuf::from(env::var_os("HOME")?).join(".config"),
        }
    };
    Some(base.join("glucose-overlay").join("config.env"))
}

/// Creates the template readable only by the user, because the file will hold the key.
fn create_template(path: &Path) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    io::Write::write_all(&mut options.open(path)?, CONFIG_TEMPLATE.as_bytes())
}

fn load_config() -> Result<Config, String> {
    let path = config_path().ok_or("pasta de configuração não encontrada")?;
    if !path.exists() {
        create_template(&path).map_err(|e| format!("não criou {}: {e}", path.display()))?;
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("não leu {}: {e}", path.display()))?;
    parse_config(&text).map_err(|missing| format!("preencha {missing} em {}", path.display()))
}

fn parse_config(text: &str) -> Result<Config, &'static str> {
    let value = |name: &str| {
        text.lines()
            .filter_map(|line| line.trim().split_once('='))
            .find(|(key, _)| key.trim() == name)
            .map(|(_, v)| v.trim().trim_matches('"').to_owned())
            .filter(|v| !v.is_empty())
    };
    let seconds = value("POLL_SECONDS").and_then(|v| v.parse().ok()).unwrap_or(30);
    Ok(Config {
        server_url: value("SERVER_URL").ok_or("SERVER_URL")?.trim_end_matches('/').to_owned(),
        api_key: value("API_KEY").ok_or("API_KEY")?,
        poll: Duration::from_secs(u64::clamp(seconds, 1, 120)),
    })
}

enum FetchError {
    /// May pass: waits for `OFFLINE_AFTER` before showing it.
    Temporary(String),
    /// Will not fix itself: shown at once.
    Permanent(String),
}

fn fetch(agent: &ureq::Agent, config: &Config) -> Result<Vec<Reading>, FetchError> {
    let now = Utc::now();
    let stamp = |t: chrono::DateTime<Utc>| t.to_rfc3339_opts(SecondsFormat::Secs, true);
    let url = format!(
        "{}/api/v1/readings?from={}&to={}",
        config.server_url,
        stamp(now - TimeDelta::hours(HISTORY_HOURS)),
        // Allows for small clock differences between the PC and the sensor.
        stamp(now + TimeDelta::minutes(15)),
    );
    let mut response = agent
        .get(&url)
        .header("Authorization", format!("Bearer {}", config.api_key))
        .call()
        .map_err(|_| FetchError::Temporary("servidor fora do ar".into()))?;
    match response.status().as_u16() {
        200 => {}
        401 => return Err(FetchError::Permanent("API_KEY recusada pelo servidor".into())),
        code @ 500.. => return Err(FetchError::Temporary(format!("erro {code} no servidor"))),
        code => return Err(FetchError::Permanent(format!("resposta {code} do servidor"))),
    }
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|_| FetchError::Temporary("conexão interrompida".into()))?;
    let mut readings: Vec<Reading> = serde_json::from_str(&body)
        .map_err(|_| FetchError::Permanent("resposta inesperada do servidor".into()))?;
    readings.sort_by_key(|r| r.ts);
    Ok(readings)
}

pub fn start(repaint: impl Fn() + Send + 'static) -> Shared {
    let shared = Shared(Arc::new(Mutex::new(Feed {
        readings: Vec::new(),
        problem: Some("conectando…".into()),
    })));
    let output = shared.clone();
    thread::spawn(move || run(&output, repaint));
    shared
}

fn run(output: &Shared, repaint: impl Fn()) {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut alerts = Alerts::default();
    let mut notifier = notify::Notifier::default();
    let mut last_success: Option<Instant> = None;

    loop {
        // Read again on every cycle: filling in the key needs no restart.
        let config = match load_config() {
            Ok(config) => config,
            Err(problem) => {
                output.set(Feed { readings: Vec::new(), problem: Some(problem) });
                repaint();
                thread::sleep(Duration::from_secs(3));
                continue;
            }
        };

        let mut feed = output.get();
        match fetch(&agent, &config) {
            Ok(readings) => {
                last_success = Some(Instant::now());
                feed = Feed { readings, problem: None };
            }
            Err(FetchError::Permanent(problem)) => feed.problem = Some(problem),
            Err(FetchError::Temporary(problem)) => {
                if last_success.is_none_or(|t| t.elapsed() > OFFLINE_AFTER) {
                    feed.problem = Some(problem);
                }
            }
        }

        let now = Utc::now();
        let view = glucose::evaluate(&feed.readings, feed.problem.as_deref(), now);
        output.set(feed);
        repaint();
        if let Some(alert) = alerts.update(&view, now) {
            notifier.send(&alert);
        }
        thread::sleep(config.poll);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_needs_url_and_key() {
        assert!(matches!(parse_config(CONFIG_TEMPLATE), Err("API_KEY")));
        assert!(matches!(parse_config("API_KEY=k"), Err("SERVER_URL")));
        let c = parse_config("# x\nSERVER_URL = http://h:1/\nAPI_KEY=\"a=b\"\n").ok().unwrap();
        assert_eq!((c.server_url.as_str(), c.api_key.as_str(), c.poll.as_secs()), ("http://h:1", "a=b", 30));
    }
}
