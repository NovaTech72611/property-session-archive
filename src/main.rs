use property_session_archive::property_session::{
    InfraiClient, MaintenanceRequest, ServiceError, SessionPlan,
};
use std::future::Future;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    block_on(run())
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let client = InfraiClient::from_env()?;
    let bucket = std::env::var("PROPERTY_ARCHIVE_BUCKET")
        .unwrap_or_else(|_| "property-session-archive".into());
    client.prepare_bucket(&bucket).await?;
    let listener = TcpListener::bind("127.0.0.1:8080")?;
    println!("property session service listening on http://127.0.0.1:8080");
    for stream in listener.incoming() {
        if let Err(error) = handle(stream?, &client, &bucket).await {
            eprintln!("request: {error}");
        }
    }
    Ok(())
}

async fn handle(
    mut stream: TcpStream,
    client: &InfraiClient,
    bucket: &str,
) -> Result<(), ServiceError> {
    let mut bytes = [0_u8; 16_384];
    let size = stream
        .read(&mut bytes)
        .map_err(|e| ServiceError::Transport(e.to_string()))?;
    let request = String::from_utf8_lossy(&bytes[..size]);
    if !request.starts_with("POST /maintenance/session ") {
        return respond(&mut stream, 404, r#"{"error":"route not found"}"#);
    }
    let body = request.split("\r\n\r\n").nth(1).unwrap_or("");
    let maintenance = parse_request(body)?;
    let plan = SessionPlan::from_request(&maintenance);
    let result = prepare_session(client, bucket, &maintenance, &plan).await;
    match result {
        Ok((token, upload_url)) => respond(
            &mut stream,
            201,
            &format!(
                r#"{{"room":"{}","room_token":"{}","recording_put_url":"{}","object_key":"{}","reminder":"{}"}}"#,
                plan.room, token, upload_url, plan.object_key, plan.reminder
            ),
        ),
        Err(error) => {
            let status = error.client_status();
            respond(&mut stream, status, &format!(r#"{{"error":"{}"}}"#, error))
        }
    }
}

async fn prepare_session(
    client: &InfraiClient,
    bucket: &str,
    request: &MaintenanceRequest,
    plan: &SessionPlan,
) -> Result<(String, String), ServiceError> {
    client.create_room(plan).await?;
    let token = client.issue_room_token(plan, &request.tenant_id).await?;
    let upload_url = client.presign_recording(bucket, plan).await?;
    Ok((token, upload_url))
}

fn parse_request(body: &str) -> Result<MaintenanceRequest, ServiceError> {
    fn field(body: &str, name: &str) -> Result<String, ServiceError> {
        let marker = format!(r#""{name}""#);
        let tail = body
            .split_once(&marker)
            .and_then(|(_, v)| v.split_once(':').map(|(_, x)| x.trim_start()))
            .ok_or_else(|| ServiceError::InvalidRequest(format!("missing {name}")))?;
        let value = tail
            .strip_prefix('"')
            .and_then(|v| v.split_once('"').map(|(x, _)| x))
            .ok_or_else(|| ServiceError::InvalidRequest(format!("invalid {name}")))?;
        if value.is_empty() {
            return Err(ServiceError::InvalidRequest(format!("empty {name}")));
        }
        Ok(value.into())
    }
    Ok(MaintenanceRequest {
        request_id: field(body, "request_id")?,
        property_id: field(body, "property_id")?,
        tenant_id: field(body, "tenant_id")?,
        summary: field(body, "summary")?,
        inspection_due: field(body, "inspection_due")?,
    })
}

fn respond(stream: &mut TcpStream, status: u16, body: &str) -> Result<(), ServiceError> {
    let reason = if status == 201 {
        "Created"
    } else if status == 400 {
        "Bad Request"
    } else if status == 404 {
        "Not Found"
    } else {
        "Upstream Error"
    };
    let response = format!("HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    stream
        .write_all(response.as_bytes())
        .map_err(|e| ServiceError::Transport(e.to_string()))
}

struct ThreadWake;
impl Wake for ThreadWake {
    fn wake(self: Arc<Self>) {
        std::thread::current().unpark();
    }
}
fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(ThreadWake));
    let mut context = Context::from_waker(&waker);
    let mut future = Box::pin(future);
    loop {
        if let Poll::Ready(value) = Pin::new(&mut future).poll(&mut context) {
            return value;
        }
        std::thread::park();
    }
}
