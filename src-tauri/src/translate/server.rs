use crate::jobs::{configure_command_for_tree_kill, terminate_process_tree, JobContext};
use crate::runtime::devices::GpuEnv;
use crate::translate::chunker::DEFAULT_N_CTX;
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::TcpListener;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;
use uuid::Uuid;

const HEALTH_POLL_INTERVAL: Duration = Duration::from_millis(150);
const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(180);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(600);
const STDERR_CAP_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerCallError {
    Cancelled,
    BackendFailure {
        exit_code: Option<i32>,
        stderr: String,
    },
    InvalidResponse(String),
}

/// `llama-server` 로컬 사이드카 실행 인자를 구성한다.
/// `127.0.0.1` 동적 포트 + 일회성 세션 토큰 + `n_ctx=8192` + thinking 비활성화를 강제한다.
pub fn build_llama_server_args(
    model_path: &Path,
    port: u16,
    session_token: &str,
    n_ctx: u32,
    force_cpu: bool,
) -> Vec<String> {
    vec![
        "-m".to_string(),
        model_path.to_string_lossy().into_owned(),
        "--host".to_string(),
        "127.0.0.1".to_string(),
        "--port".to_string(),
        port.to_string(),
        "--api-key".to_string(),
        session_token.to_string(),
        "-c".to_string(),
        n_ctx.to_string(),
        "-np".to_string(),
        "1".to_string(),
        "--jinja".to_string(),
        "--chat-template-kwargs".to_string(),
        r#"{"enable_thinking":false}"#.to_string(),
        "--no-webui".to_string(),
        "-ngl".to_string(),
        if force_cpu { "0" } else { "99" }.to_string(),
    ]
}

pub fn generate_session_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub fn allocate_loopback_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|err| format!("로컬 루프백 포트 할당 실패: {err}"))?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("할당 포트 조회 실패: {err}"))?
        .port();
    drop(listener);
    Ok(port)
}

/// `llama-server` 프로세스 수명 주기 가드.
/// 정상 종료, 오류, 취소, 패닉 어느 경로에서도 프로세스 트리를 즉시 종료해 VRAM을 완전 회수한다.
pub struct LlamaServerGuard {
    child: Option<Child>,
    pid: Option<u32>,
    ctx: JobContext,
    base_url: String,
    session_token: String,
    client: reqwest::Client,
    stderr_buf: Arc<Mutex<Vec<u8>>>,
    stderr_task: Option<JoinHandle<()>>,
}

impl LlamaServerGuard {
    pub async fn start(
        ctx: &JobContext,
        server_bin: &Path,
        model_path: &Path,
        force_cpu: bool,
        gpu_env: Option<GpuEnv>,
    ) -> Result<Self, ServerCallError> {
        Self::start_with_timeout(
            ctx,
            server_bin,
            model_path,
            DEFAULT_N_CTX,
            force_cpu,
            gpu_env,
            DEFAULT_STARTUP_TIMEOUT,
        )
        .await
    }

    pub async fn start_with_timeout(
        ctx: &JobContext,
        server_bin: &Path,
        model_path: &Path,
        n_ctx: u32,
        force_cpu: bool,
        gpu_env: Option<GpuEnv>,
        startup_timeout: Duration,
    ) -> Result<Self, ServerCallError> {
        if ctx.is_cancelled() {
            return Err(ServerCallError::Cancelled);
        }

        let port = allocate_loopback_port().map_err(|msg| ServerCallError::BackendFailure {
            exit_code: None,
            stderr: msg,
        })?;
        let session_token = generate_session_token();
        let args = build_llama_server_args(model_path, port, &session_token, n_ctx, force_cpu);

        let mut cmd = Command::new(server_bin);
        configure_command_for_tree_kill(&mut cmd);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .args(&args)
            .envs(gpu_env);

        if let Some(bin_dir) = server_bin.parent() {
            cmd.current_dir(bin_dir);
            #[cfg(target_os = "linux")]
            {
                let mut ld_paths = vec![bin_dir.to_string_lossy().into_owned()];
                if let Some(install_dir) = bin_dir.parent() {
                    ld_paths.push(install_dir.to_string_lossy().into_owned());
                    // 함께 내려받은 CUDA 라이브러리는 실행 파일과 나란한 다른 폴더에 풀린다.
                    ld_paths.extend(
                        std::fs::read_dir(install_dir)
                            .into_iter()
                            .flatten()
                            .flatten()
                            .map(|entry| entry.path())
                            .filter(|path| path.is_dir())
                            .map(|path| path.to_string_lossy().into_owned()),
                    );
                }
                if let Ok(existing) = std::env::var("LD_LIBRARY_PATH") {
                    if !existing.is_empty() {
                        ld_paths.push(existing);
                    }
                }
                cmd.env("LD_LIBRARY_PATH", ld_paths.join(":"));
            }
        }

        let mut child = cmd.spawn().map_err(|err| ServerCallError::BackendFailure {
            exit_code: None,
            stderr: format!("llama-server 기동 실패: {err}"),
        })?;
        let pid = child.id();
        if let Some(p) = pid {
            ctx.track_pid(p);
        }

        let stderr_buf = Arc::new(Mutex::new(Vec::new()));
        let stderr_buf_clone = stderr_buf.clone();
        let stderr_stream = child.stderr.take();
        let stderr_task = tokio::spawn(async move {
            if let Some(mut stream) = stderr_stream {
                let mut tmp = [0u8; 2048];
                while let Ok(n) = stream.read(&mut tmp).await {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut guard) = stderr_buf_clone.lock() {
                        guard.extend_from_slice(&tmp[..n]);
                        if guard.len() > STDERR_CAP_BYTES {
                            let excess = guard.len() - STDERR_CAP_BYTES;
                            guard.drain(..excess);
                        }
                    }
                }
            }
        });

        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|err| ServerCallError::BackendFailure {
                exit_code: None,
                stderr: format!("로컬 HTTP 클라이언트 생성 실패: {err}"),
            })?;

        let mut guard = Self {
            child: Some(child),
            pid,
            ctx: ctx.clone(),
            base_url: format!("http://127.0.0.1:{port}"),
            session_token,
            client,
            stderr_buf,
            stderr_task: Some(stderr_task),
        };

        if let Err(err) = guard.wait_until_ready(startup_timeout).await {
            guard.shutdown().await;
            return Err(err);
        }

        Ok(guard)
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn session_token(&self) -> &str {
        &self.session_token
    }

    pub fn stderr_tail(&self) -> String {
        self.stderr_buf
            .lock()
            .map(|buf| String::from_utf8_lossy(&buf).trim().to_string())
            .unwrap_or_default()
    }

    async fn wait_until_ready(&mut self, timeout: Duration) -> Result<(), ServerCallError> {
        let deadline = Instant::now() + timeout;
        let health_url = format!("{}/health", self.base_url);

        loop {
            if self.ctx.is_cancelled() {
                return Err(ServerCallError::Cancelled);
            }

            if let Some(child) = self.child.as_mut() {
                if let Ok(Some(status)) = child.try_wait() {
                    // stderr 파이프 잔여 로그를 짧게 회수한다.
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let stderr = self.stderr_tail();
                    return Err(ServerCallError::BackendFailure {
                        exit_code: status.code(),
                        stderr: if stderr.is_empty() {
                            format!("llama-server가 준비 전 종료되었습니다 ({status}).")
                        } else {
                            stderr
                        },
                    });
                }
            }

            let req = self
                .client
                .get(&health_url)
                .bearer_auth(&self.session_token)
                .timeout(Duration::from_secs(2))
                .send();

            let response = tokio::select! {
                _ = self.ctx.cancel_token().cancelled() => return Err(ServerCallError::Cancelled),
                res = req => res,
            };

            if let Ok(resp) = response {
                if resp.status().is_success() {
                    return Ok(());
                }
            }

            if Instant::now() >= deadline {
                let stderr = self.stderr_tail();
                return Err(ServerCallError::BackendFailure {
                    exit_code: None,
                    stderr: if stderr.is_empty() {
                        format!(
                            "llama-server 준비 대기 시간이 초과되었습니다 ({}초).",
                            timeout.as_secs()
                        )
                    } else {
                        format!("llama-server 준비 시간 초과: {stderr}")
                    },
                });
            }

            tokio::select! {
                _ = self.ctx.cancel_token().cancelled() => return Err(ServerCallError::Cancelled),
                _ = tokio::time::sleep(HEALTH_POLL_INTERVAL) => {}
            }
        }
    }

    pub async fn chat_completion(
        &mut self,
        system_prompt: &str,
        user_prompt: &str,
        json_schema: Value,
        temperature: f64,
    ) -> Result<String, ServerCallError> {
        let call_res = send_chat_completion_request(
            &self.client,
            &self.base_url,
            &self.session_token,
            &self.ctx,
            system_prompt,
            user_prompt,
            json_schema,
            temperature,
        )
        .await;

        match call_res {
            Ok(content) => Ok(content),
            Err(ServerCallError::Cancelled) => Err(ServerCallError::Cancelled),
            Err(ServerCallError::InvalidResponse(msg)) => {
                Err(ServerCallError::InvalidResponse(msg))
            }
            Err(ServerCallError::BackendFailure {
                exit_code,
                mut stderr,
            }) => {
                // 서버 프로세스가 실제 종료/OOM되었는지 확인해 stderr 원인을 보강한다.
                let mut proc_exit = exit_code;
                if let Some(child) = self.child.as_mut() {
                    if let Ok(Some(status)) = child.try_wait() {
                        proc_exit = status.code();
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }
                let server_stderr = self.stderr_tail();
                if !server_stderr.is_empty() {
                    if stderr.is_empty() {
                        stderr = server_stderr;
                    } else {
                        stderr = format!("{stderr}\n{server_stderr}");
                    }
                }
                Err(ServerCallError::BackendFailure {
                    exit_code: proc_exit,
                    stderr,
                })
            }
        }
    }

    /// `llama-server` 프로세스를 즉시 종료·회수하여 점유 VRAM과 포트를 해제한다.
    pub async fn shutdown(&mut self) {
        if let Some(pid) = self.pid.take() {
            let _ = terminate_process_tree(pid);
            self.ctx.untrack_pid(pid);
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        if let Some(task) = self.stderr_task.take() {
            task.abort();
        }
    }
}

impl Drop for LlamaServerGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.pid.take() {
            let _ = terminate_process_tree(pid);
            self.ctx.untrack_pid(pid);
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
        }
        if let Some(task) = self.stderr_task.take() {
            task.abort();
        }
    }
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatMessage,
}

#[derive(Debug, Deserialize)]
struct ChatMessage {
    #[serde(default)]
    content: Option<String>,
}

/// OpenAI 호환 `/v1/chat/completions` 엔드포인트에 JSON Schema 제약 디코딩 요청을 전송한다.
pub async fn send_chat_completion_request(
    client: &reqwest::Client,
    base_url: &str,
    session_token: &str,
    ctx: &JobContext,
    system_prompt: &str,
    user_prompt: &str,
    json_schema: Value,
    temperature: f64,
) -> Result<String, ServerCallError> {
    if ctx.is_cancelled() {
        return Err(ServerCallError::Cancelled);
    }

    let url = format!("{}/v1/chat/completions", base_url.trim_end_matches('/'));
    let body = json!({
        "model": "local-llm",
        "temperature": temperature,
        "stream": false,
        "chat_template_kwargs": {
            "enable_thinking": false
        },
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": "subtitle_translation_batch",
                "strict": true,
                "schema": json_schema
            }
        },
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": user_prompt }
        ]
    });

    let req = client
        .post(&url)
        .bearer_auth(session_token)
        .json(&body)
        .send();

    let response = tokio::select! {
        _ = ctx.cancel_token().cancelled() => return Err(ServerCallError::Cancelled),
        res = req => res.map_err(|err| ServerCallError::BackendFailure {
            exit_code: None,
            stderr: format!("llama-server 통신 실패: {err}"),
        })?,
    };

    let status = response.status();
    let text = tokio::select! {
        _ = ctx.cancel_token().cancelled() => return Err(ServerCallError::Cancelled),
        res = response.text() => res.map_err(|err| ServerCallError::BackendFailure {
            exit_code: None,
            stderr: format!("llama-server 응답 수신 실패: {err}"),
        })?,
    };

    if status.is_server_error() {
        return Err(ServerCallError::BackendFailure {
            exit_code: None,
            stderr: format!("llama-server HTTP 오류 ({status}): {text}"),
        });
    }
    if !status.is_success() {
        return Err(ServerCallError::InvalidResponse(format!(
            "llama-server 요청 거부 ({status}): {text}"
        )));
    }

    let parsed: ChatCompletionResponse = serde_json::from_str(&text)
        .map_err(|err| ServerCallError::InvalidResponse(format!("응답 JSON 파싱 실패: {err}")))?;
    let content = parsed
        .choices
        .into_iter()
        .next()
        .and_then(|c| c.message.content)
        .unwrap_or_default();

    if content.trim().is_empty() {
        return Err(ServerCallError::InvalidResponse(
            "llama-server 응답 content가 비어 있습니다.".to_string(),
        ));
    }

    Ok(content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn builds_llama_server_args_with_loopback_token_n_ctx_and_gpu_toggle() {
        let gpu_args = build_llama_server_args(
            &PathBuf::from("models/Qwen3.5-9B-Q4_K_M.gguf"),
            18080,
            "secret-session-token",
            8192,
            false,
        );
        assert!(gpu_args.windows(2).any(|w| w == ["--host", "127.0.0.1"]));
        assert!(gpu_args.windows(2).any(|w| w == ["--port", "18080"]));
        assert!(gpu_args
            .windows(2)
            .any(|w| w == ["--api-key", "secret-session-token"]));
        assert!(gpu_args.windows(2).any(|w| w == ["-c", "8192"]));
        assert!(gpu_args.windows(2).any(|w| w == ["-np", "1"]));
        assert!(gpu_args.contains(&"--jinja".to_string()));
        assert!(gpu_args.contains(&"--no-webui".to_string()));
        assert!(gpu_args
            .windows(2)
            .any(|w| w == ["--chat-template-kwargs", r#"{"enable_thinking":false}"#]));
        assert!(gpu_args.windows(2).any(|w| w == ["-ngl", "99"]));

        let cpu_args = build_llama_server_args(
            &PathBuf::from("models/Qwen3.5-9B-Q4_K_M.gguf"),
            18081,
            "tok",
            8192,
            true,
        );
        assert!(cpu_args.windows(2).any(|w| w == ["-ngl", "0"]));
    }

    #[test]
    fn generates_unique_session_tokens_and_ephemeral_ports() {
        let t1 = generate_session_token();
        let t2 = generate_session_token();
        assert_eq!(t1.len(), 64);
        assert_ne!(t1, t2);

        let port = allocate_loopback_port().expect("ephemeral port");
        assert!(port > 0);
    }
}
