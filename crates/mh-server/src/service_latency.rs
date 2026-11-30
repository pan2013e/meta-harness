use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Json;
use serde::Serialize;
use tokio::sync::Mutex;
use tokio::time::Instant;

const MAX_AGE: Duration = Duration::from_secs(5);
const PROBE_TIMEOUT: Duration = Duration::from_secs(6);
static CACHE: Mutex<Option<(Instant, LatencyReport)>> = Mutex::const_new(None);

#[derive(Clone, Copy, Serialize)]
pub enum Service {
    #[serde(rename = "chatgpt")]
    ChatGpt,
    #[serde(rename = "gemini")]
    Gemini,
    #[serde(rename = "claude")]
    Claude,
}

#[derive(Clone, Serialize)]
struct Measurement {
    service: Service,
    ttfb_ms: Option<u64>,
    http_status: Option<u16>,
    timed_out: bool,
}

#[derive(Clone, Serialize)]
pub struct LatencyReport {
    measured_at: u64,
    generation: u64,
    measurements: [Measurement; 3],
}

pub async fn measure() -> crate::routes::ApiResult<LatencyReport> {
    let mut cache = CACHE.lock().await;
    let generation = mh_core::outbound_proxy::generation();
    if let Some((measured, report)) = cache.as_ref()
        && report.generation == generation
        && measured.elapsed() < MAX_AGE
    {
        return Ok(Json(report.clone()));
    }
    let client = mh_acp::outbound_http_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(PROBE_TIMEOUT)
        .build()
        .map_err(|_| {
            crate::routes::err_resp(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "Could not initialize latency probes.",
            )
        })?;
    let (chatgpt, gemini, claude) = tokio::join!(
        probe(&client, Service::ChatGpt, "https://chatgpt.com/"),
        probe(&client, Service::Gemini, "https://gemini.google.com/"),
        probe(&client, Service::Claude, "https://claude.ai/"),
    );
    let report = LatencyReport {
        measured_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        generation,
        measurements: [chatgpt, gemini, claude],
    };
    *cache = Some((Instant::now(), report.clone()));
    Ok(Json(report))
}

async fn probe(client: &reqwest::Client, service: Service, url: &str) -> Measurement {
    let start = Instant::now();
    match client.get(url).send().await {
        Ok(response) => Measurement {
            service,
            ttfb_ms: Some(start.elapsed().as_millis() as u64),
            http_status: Some(response.status().as_u16()),
            timed_out: false,
        },
        Err(error) => Measurement {
            service,
            ttfb_ms: None,
            http_status: None,
            timed_out: error.is_timeout(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_http_error_status_still_has_a_measurable_ttfb() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new().route(
                    "/",
                    axum::routing::get(|| async { axum::http::StatusCode::FORBIDDEN }),
                ),
            )
            .await
            .unwrap();
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(PROBE_TIMEOUT)
            .build()
            .unwrap();
        let result = probe(&client, Service::ChatGpt, &url).await;
        assert!(result.ttfb_ms.is_some());
        assert_eq!(result.http_status, Some(403));
        server.abort();
    }
}
