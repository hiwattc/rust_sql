//! The JDBC bridge child process (`java -jar jdbc-bridge.jar`): started on first use, one JSON
//! request per line on its stdin, one response per line on its stdout. If it dies every
//! pending request fails and the app is told (`bridge-exit`), so the UI can mark its
//! connections closed. The next request starts a fresh process.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::oneshot;

use crate::error::AppError;

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

struct Proc {
    stdin: ChildStdin,
    child: Child,
    generation: u64,
}

pub struct Bridge {
    proc: tokio::sync::Mutex<Option<Proc>>,
    pending: Pending,
    next: AtomicU64,
    generation: Arc<AtomicU64>,
    jar: Mutex<PathBuf>,
    java: Mutex<String>,
    app: Mutex<Option<AppHandle>>,
}

impl Bridge {
    pub fn new(jar: PathBuf) -> Self {
        Self {
            proc: tokio::sync::Mutex::new(None),
            pending: Arc::default(),
            next: AtomicU64::new(1),
            generation: Arc::new(AtomicU64::new(0)),
            jar: Mutex::new(jar),
            java: Mutex::new(String::new()),
            app: Mutex::new(None),
        }
    }

    pub fn set_app(&self, app: AppHandle) {
        *self.app.lock().unwrap() = Some(app);
    }

    /// Java executable chosen in Settings (empty: auto-detect). Applies to the next start.
    pub fn set_java(&self, path: &str) {
        *self.java.lock().unwrap() = path.to_string();
    }

    pub fn java_path(&self) -> Option<PathBuf> {
        find_java(&self.java.lock().unwrap())
    }

    pub fn jar(&self) -> PathBuf {
        self.jar.lock().unwrap().clone()
    }

    pub async fn running(&self) -> bool {
        self.proc.lock().await.is_some()
    }

    async fn start(&self) -> Result<Proc, AppError> {
        let java = self.java_path().ok_or_else(|| {
            AppError::new(
                "Java(11 이상)를 찾지 못했습니다. JDK/JRE를 설치하거나 설정 > 일반 > Java 경로를 지정하세요.",
                "java not found",
            )
        })?;
        let jar = self.jar();
        if !jar.is_file() {
            return Err(AppError::new("JDBC 브리지 파일(jdbc-bridge.jar)이 없습니다. 앱을 다시 설치하세요.", jar.display()));
        }
        let mut cmd = Command::new(&java);
        cmd.args([
            "-Dfile.encoding=UTF-8",
            "-Dstdout.encoding=UTF-8",
            "-Djava.awt.headless=true",
            "-Doracle.jdbc.timezoneAsRegion=false",
            "-XX:+UseSerialGC",
            "-Xss4m",
            "-jar",
        ])
        .arg(&jar)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = cmd.spawn().map_err(|e| AppError::new(format!("Java를 실행하지 못했습니다: {}", java.display()), e))?;
        tracing::info!(java = %java.display(), "jdbc bridge started");
        let stdin = child.stdin.take().ok_or_else(|| AppError::new("JDBC 브리지를 시작하지 못했습니다.", "no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| AppError::new("JDBC 브리지를 시작하지 못했습니다.", "no stdout"))?;
        let stderr = child.stderr.take();
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let pending = self.pending.clone();
        let app = self.app.lock().unwrap().clone();
        let gen_now = self.generation.clone();
        tauri::async_runtime::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    tracing::warn!(line = %line.chars().take(200).collect::<String>(), "bridge: bad line");
                    continue;
                };
                let Some(id) = v.get("id").and_then(Value::as_u64) else { continue };
                let tx = pending.lock().unwrap().remove(&id);
                if let Some(tx) = tx {
                    let r = if v.get("ok").and_then(Value::as_bool) == Some(true) {
                        Ok(v.get("result").cloned().unwrap_or(Value::Null))
                    } else {
                        Err(v.get("error").and_then(Value::as_str).unwrap_or("알 수 없는 오류").to_string())
                    };
                    let _ = tx.send(r);
                }
            }
            tracing::warn!("jdbc bridge stdout closed");
            // Only the current process clears the pending calls (a restart may have happened).
            if gen_now.load(Ordering::SeqCst) == generation {
                for (_, tx) in pending.lock().unwrap().drain() {
                    let _ = tx.send(Err("JDBC 브리지가 종료되었습니다. 다시 연결하세요.".into()));
                }
                if let Some(app) = app {
                    let _ = app.emit("bridge-exit", ());
                }
            }
        });
        if let Some(err) = stderr {
            tauri::async_runtime::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::info!(target: "bridge", "{line}");
                }
            });
        }
        Ok(Proc { stdin, child, generation })
    }

    /// Sends `op` with `params` (an object) and waits for the answer.
    pub async fn call(&self, op: &str, params: Value) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let mut req = match params {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        req.insert("id".into(), json!(id));
        req.insert("op".into(), json!(op));
        let line = serde_json::to_string(&Value::Object(req)).map_err(|e| e.to_string())? + "\n";
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        {
            let mut guard = self.proc.lock().await;
            // A process that exited is replaced.
            if let Some(p) = guard.as_mut()
                && (p.child.try_wait().ok().flatten().is_some() || p.generation != self.generation.load(Ordering::SeqCst))
            {
                *guard = None;
            }
            if guard.is_none() {
                match self.start().await {
                    Ok(p) => *guard = Some(p),
                    Err(e) => {
                        self.pending.lock().unwrap().remove(&id);
                        return Err(e.user_message);
                    }
                }
            }
            let p = guard.as_mut().unwrap();
            if let Err(e) = p.stdin.write_all(line.as_bytes()).await.and(p.stdin.flush().await) {
                *guard = None;
                self.pending.lock().unwrap().remove(&id);
                return Err(format!("JDBC 브리지에 요청을 보내지 못했습니다: {e}"));
            }
        }
        rx.await.unwrap_or_else(|_| Err("JDBC 브리지가 응답하지 않았습니다.".into()))
    }

    /// Stops the process (all connections close).
    pub async fn stop(&self) {
        if let Some(mut p) = self.proc.lock().await.take() {
            self.generation.fetch_add(1, Ordering::SeqCst);
            let _ = p.child.kill().await;
        }
        for (_, tx) in self.pending.lock().unwrap().drain() {
            let _ = tx.send(Err("JDBC 브리지를 다시 시작했습니다.".into()));
        }
    }
}

fn exe(dir: &Path) -> PathBuf {
    dir.join(if cfg!(windows) { "java.exe" } else { "java" })
}

/// Bundled jre/ (set by lib.rs through SQLTREE_JRE), the configured path, JAVA_HOME, common
/// install folders, then PATH.
pub fn find_java(configured: &str) -> Option<PathBuf> {
    let configured = configured.trim();
    if !configured.is_empty() {
        let p = PathBuf::from(configured);
        if p.is_dir() {
            for c in [exe(&p.join("bin")), exe(&p)] {
                if c.is_file() {
                    return Some(c);
                }
            }
        }
        return Some(p);
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(j) = std::env::var("SQLTREE_JRE") {
        candidates.push(exe(&PathBuf::from(j).join("bin")));
    }
    if let Ok(h) = std::env::var("JAVA_HOME") {
        candidates.push(exe(&PathBuf::from(h).join("bin")));
    }
    if cfg!(target_os = "macos") {
        candidates.push("/opt/homebrew/opt/openjdk/bin/java".into());
        candidates.push("/usr/local/opt/openjdk/bin/java".into());
        if let Ok(o) = std::process::Command::new("/usr/libexec/java_home").output()
            && o.status.success()
        {
            let home = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if !home.is_empty() {
                candidates.push(exe(&PathBuf::from(home).join("bin")));
            }
        }
        if let Ok(rd) = std::fs::read_dir("/Library/Java/JavaVirtualMachines") {
            let mut v: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path().join("Contents/Home/bin/java"))).collect();
            v.sort();
            candidates.extend(v.into_iter().rev());
        }
    }
    if cfg!(windows) {
        for base in [
            r"C:\Program Files\Java",
            r"C:\Program Files\Eclipse Adoptium",
            r"C:\Program Files\Microsoft",
            r"C:\Program Files\Zulu",
            r"C:\Program Files\Amazon Corretto",
            r"C:\Program Files\BellSoft",
        ] {
            if let Ok(rd) = std::fs::read_dir(base) {
                let mut v: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| exe(&e.path().join("bin")))).collect();
                v.sort();
                candidates.extend(v.into_iter().rev());
            }
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for d in std::env::split_paths(&path) {
            candidates.push(exe(&d));
        }
    }
    // /usr/bin/java on macOS is a stub that fails without a registered JDK: the checks above
    // come first, and it is only used when it reports a version.
    candidates.into_iter().find(|c| {
        c.is_file()
            && (!cfg!(target_os = "macos") || c != Path::new("/usr/bin/java") || std::process::Command::new(c).arg("-version").output().is_ok_and(|o| o.status.success()))
    })
}
