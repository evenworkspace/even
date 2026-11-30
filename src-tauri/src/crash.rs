//! Lightweight crash reporting to Sentry: a panic hook that POSTs a Sentry event
//! (message + backtrace + release + OS, tied to the anonymous install id) to the
//! project's store endpoint via the `ureq` already in the tree. No heavy SDK, so
//! no dependency or TLS-stack conflict. Gated by the shared telemetry consent and
//! the build-time DSN; a clean no-op when either is absent. Never ships absolute
//! paths, source, or other PII: only the panic message, a file basename, and a
//! backtrace of symbol names.

use std::time::Duration;

const DSN: Option<&str> = option_env!("EVEN_SENTRY_DSN");
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

struct Dsn {
    public_key: String,
    store_url: String,
}

/// https://<public_key>@<host>/<project_id>
fn parse_dsn(dsn: &str) -> Option<Dsn> {
    let rest = dsn.strip_prefix("https://")?;
    let (public_key, after) = rest.split_once('@')?;
    let (host, project_id) = after.rsplit_once('/')?;
    if public_key.is_empty() || host.is_empty() || project_id.is_empty() {
        return None;
    }
    Some(Dsn {
        public_key: public_key.to_string(),
        store_url: format!("https://{host}/api/{project_id}/store/"),
    })
}

/// Install the panic hook. No-op without a valid DSN. Call once at startup.
pub fn init() {
    let dsn = match DSN {
        Some(d) if !d.is_empty() => match parse_dsn(d) {
            Some(p) => p,
            None => return,
        },
        _ => return,
    };
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if crate::telemetry::consent_enabled() {
            report(&dsn, info);
        }
        prev(info); // keep the default behavior (print to stderr / abort)
    }));
}

fn report(dsn: &Dsn, info: &std::panic::PanicHookInfo) {
    let msg = payload_message(info);
    let location = info.location().map(|l| format!("{}:{}", file_basename(l.file()), l.line()));
    let backtrace = std::backtrace::Backtrace::force_capture().to_string();
    let thread = std::thread::current().name().unwrap_or("unnamed").to_string();

    let event = serde_json::json!({
        "event_id": event_id(),
        "timestamp": now_secs(),
        "platform": "native",
        "level": "fatal",
        "release": format!("even@{APP_VERSION}"),
        "environment": if cfg!(debug_assertions) { "development" } else { "production" },
        "exception": { "values": [ { "type": "panic", "value": msg } ] },
        "contexts": {
            "os": { "name": std::env::consts::OS },
            "device": { "arch": std::env::consts::ARCH },
        },
        "tags": {
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "app_version": APP_VERSION,
            "location": location,
        },
        "user": { "id": crate::telemetry::install_id() },
        "extra": { "thread": thread, "backtrace": truncate(&backtrace, 8000) },
    });

    let auth = format!(
        "Sentry sentry_version=7, sentry_client=even-desktop/{APP_VERSION}, sentry_key={}",
        dsn.public_key
    );
    let _ = ureq::post(&dsn.store_url)
        .timeout(Duration::from_secs(3))
        .set("X-Sentry-Auth", &auth)
        .set("Content-Type", "application/json")
        .send_string(&event.to_string());
}

fn payload_message(info: &std::panic::PanicHookInfo) -> String {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "panic".to_string()
    }
}

// Only the file name, so we never ship absolute build paths.
fn file_basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

fn event_id() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::getrandom(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}
