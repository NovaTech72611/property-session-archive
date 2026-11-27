use std::fmt;
use std::process::Command;
use std::thread;
use std::time::Duration;

pub const BASE_URL: &str = "https://api.infrai.cc";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceRequest {
    pub request_id: String,
    pub property_id: String,
    pub tenant_id: String,
    pub summary: String,
    pub inspection_due: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPlan {
    pub room: String,
    pub object_key: String,
    pub reminder: String,
}

impl SessionPlan {
    pub fn from_request(request: &MaintenanceRequest) -> Self {
        let room = format!("maintenance-{}", safe_segment(&request.request_id));
        let object_key = format!(
            "properties/{}/tenants/{}/maintenance/{}/inspection.webm",
            safe_segment(&request.property_id),
            safe_segment(&request.tenant_id),
            safe_segment(&request.request_id)
        );
        Self {
            room,
            object_key,
            reminder: format!(
                "Inspection due {}: {}",
                request.inspection_due, request.summary
            ),
        }
    }
}

fn safe_segment(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceError {
    Configuration(String),
    InvalidRequest(String),
    Infrai {
        code: String,
        message: String,
        status: u16,
    },
    Transport(String),
}

impl ServiceError {
    pub fn client_status(&self) -> u16 {
        match self {
            Self::InvalidRequest(_) => 400,
            Self::Infrai { status, .. } if *status >= 400 && *status < 500 => *status,
            Self::Configuration(_) | Self::Infrai { .. } | Self::Transport(_) => 502,
        }
    }
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Configuration(message)
            | Self::InvalidRequest(message)
            | Self::Transport(message) => f.write_str(message),
            Self::Infrai { code, message, .. } => write!(f, "{code}: {message}"),
        }
    }
}

impl std::error::Error for ServiceError {}

pub struct InfraiClient {
    api_key: String,
    base_url: String,
}

impl InfraiClient {
    pub fn from_env() -> Result<Self, ServiceError> {
        let api_key = std::env::var("INFRAI_API_KEY")
            .map_err(|_| ServiceError::Configuration("INFRAI_API_KEY is required".into()))?;
        Ok(Self {
            api_key,
            base_url: BASE_URL.into(),
        })
    }

    pub async fn prepare_bucket(&self, bucket: &str) -> Result<(), ServiceError> {
        let body = format!(r#"{{"name":"{}"}}"#, json_escape(bucket));
        self.request("POST", "/v1/storage/bucket/create", &body)
            .map(|_| ())
    }

    pub async fn create_room(&self, plan: &SessionPlan) -> Result<(), ServiceError> {
        let body = format!(
            r#"{{"name":"{}","max_participants":4,"empty_timeout_s":300}}"#,
            json_escape(&plan.room)
        );
        self.request("POST", "/v1/rtc/room/create", &body)
            .map(|_| ())
    }

    pub async fn issue_room_token(
        &self,
        plan: &SessionPlan,
        identity: &str,
    ) -> Result<String, ServiceError> {
        let body = format!(
            r#"{{"room":"{}","identity":"{}","display_name":"Property maintenance","ttl_s":3600,"can_publish":true,"can_subscribe":true}}"#,
            json_escape(&plan.room),
            json_escape(identity)
        );
        let data = self.request("POST", "/v1/rtc/token/issue", &body)?;
        json_string(&data, "token")
            .ok_or_else(|| ServiceError::Transport("token missing from successful response".into()))
    }

    pub async fn presign_recording(
        &self,
        bucket: &str,
        plan: &SessionPlan,
    ) -> Result<String, ServiceError> {
        let path = format!(
            "/v1/storage/object/presign/{}/{}",
            url_path(bucket),
            plan.object_key
                .split('/')
                .map(url_path)
                .collect::<Vec<_>>()
                .join("/")
        );
        let body = format!(
            r#"{{"op":"put","expires_seconds":3600,"content_type":"video/webm","max_bytes":524288000,"idempotency_key":"{}"}}"#,
            json_escape(&format!("recording-{}", plan.room))
        );
        let data = self.request("POST", &path, &body)?;
        json_string(&data, "url").ok_or_else(|| {
            ServiceError::Transport("upload URL missing from successful response".into())
        })
    }

    fn request(&self, method: &str, path: &str, body: &str) -> Result<String, ServiceError> {
        let url = format!("{}{}", self.base_url, path);
        for attempt in 0..4 {
            let output = Command::new("curl")
                .args(["--silent", "--show-error", "--include", "--request", method])
                .arg("--header")
                .arg(format!("Authorization: Bearer {}", self.api_key))
                .args([
                    "--header",
                    "Content-Type: application/json",
                    "--data",
                    body,
                    &url,
                ])
                .output()
                .map_err(|error| ServiceError::Transport(error.to_string()))?;
            if !output.status.success() {
                return Err(ServiceError::Transport(
                    String::from_utf8_lossy(&output.stderr).into_owned(),
                ));
            }
            let raw = String::from_utf8(output.stdout)
                .map_err(|error| ServiceError::Transport(error.to_string()))?;
            let (headers, envelope) = split_response(&raw)?;
            let status = status_code(headers)?;
            if status == 429 && attempt < 3 {
                let seconds = header_value(headers, "retry-after")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(1_u64 << attempt);
                thread::sleep(Duration::from_secs(seconds.min(8)));
                continue;
            }
            if json_bool(envelope, "ok") == Some(false) {
                return Err(ServiceError::Infrai {
                    code: json_string(envelope, "code")
                        .unwrap_or_else(|| "REQUEST_REJECTED".into()),
                    message: json_string(envelope, "message")
                        .unwrap_or_else(|| "request rejected".into()),
                    status,
                });
            }
            if status >= 500 {
                return Err(ServiceError::Transport(format!("upstream status {status}")));
            }
            return json_object(envelope, "data").ok_or_else(|| {
                ServiceError::Transport("data missing from successful response".into())
            });
        }
        Err(ServiceError::Transport("retry budget exhausted".into()))
    }
}

fn split_response(raw: &str) -> Result<(&str, &str), ServiceError> {
    raw.rsplit_once("\r\n\r\n")
        .or_else(|| raw.rsplit_once("\n\n"))
        .ok_or_else(|| ServiceError::Transport("invalid HTTP response".into()))
}

fn status_code(headers: &str) -> Result<u16, ServiceError> {
    headers
        .lines()
        .rev()
        .find(|line| line.starts_with("HTTP/"))
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| ServiceError::Transport("HTTP status missing".into()))
}

fn header_value<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    headers.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

fn json_bool(input: &str, key: &str) -> Option<bool> {
    let tail = input.split_once(&format!(r#""{key}""#))?.1;
    let value = tail.split_once(':')?.1.trim_start();
    if value.starts_with("true") {
        Some(true)
    } else if value.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

fn json_string(input: &str, key: &str) -> Option<String> {
    let tail = input.split_once(&format!(r#""{key}""#))?.1;
    let mut chars = tail.split_once(':')?.1.trim_start().chars();
    if chars.next()? != '"' {
        return None;
    }
    let mut value = String::new();
    let mut escaped = false;
    for c in chars {
        if escaped {
            value.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '"' {
            return Some(value);
        } else {
            value.push(c);
        }
    }
    None
}

fn json_object(input: &str, key: &str) -> Option<String> {
    let tail = input.split_once(&format!(r#""{key}""#))?.1;
    let value = tail.split_once(':')?.1.trim_start();
    let start = value.find('{')?;
    let mut depth = 0;
    for (index, c) in value[start..].char_indices() {
        if c == '{' {
            depth += 1;
        }
        if c == '}' {
            depth -= 1;
            if depth == 0 {
                return Some(value[start..=start + index].into());
            }
        }
    }
    None
}

fn json_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

fn url_path(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maintenance_request_selects_tenant_scoped_recording_and_reminder() {
        let request = MaintenanceRequest {
            request_id: "MX-1042".into(),
            property_id: "cedar-court".into(),
            tenant_id: "tenant-28".into(),
            summary: "Check kitchen leak".into(),
            inspection_due: "2026-10-02".into(),
        };
        let plan = SessionPlan::from_request(&request);
        assert_eq!(plan.room, "maintenance-MX-1042");
        assert_eq!(
            plan.object_key,
            "properties/cedar-court/tenants/tenant-28/maintenance/MX-1042/inspection.webm"
        );
        assert_eq!(
            plan.reminder,
            "Inspection due 2026-10-02: Check kitchen leak"
        );
    }
}
