//! The JDBC bridge child process (`java -jar jdbc-bridge.jar`): started on first use, one JSON
//! request per line on its stdin, one response per line on its stdout. If it dies every
//! pending request fails and the app is told (`bridge-exit`), so the UI can mark its
//! connections closed. The next request starts a fresh process.

use std::collections::{HashMap, VecDeque};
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
        if let Some(v) = java_major(&java)
            && v < 11
        {
            return Err(AppError::new(
                format!("Java {v}은(는) 지원하지 않습니다 (11 이상 필요): {}. Java 11 이상을 설치하거나 설정 > 일반 > Java 경로를 지정하세요.", java.display()),
                "java too old",
            ));
        }
        let jar = plain_path(&self.jar());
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
        // The last lines the JVM wrote to stderr: why it died, when it does.
        let tail: Arc<Mutex<VecDeque<String>>> = Arc::default();
        let err_task = stderr.map(|err| {
            let tail = tail.clone();
            tauri::async_runtime::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::info!(target: "bridge", "{line}");
                    let mut t = tail.lock().unwrap();
                    if t.len() == 30 {
                        t.pop_front();
                    }
                    t.push_back(line);
                }
            })
        });
        let java_shown = java.display().to_string();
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
                if let Some(t) = err_task {
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), t).await;
                }
                let lines: Vec<String> = tail.lock().unwrap().iter().cloned().collect();
                let msg = exit_message(&lines, &java_shown);
                tracing::warn!(%msg, "jdbc bridge exited");
                for (_, tx) in pending.lock().unwrap().drain() {
                    let _ = tx.send(Err(msg.clone()));
                }
                if let Some(app) = app {
                    let _ = app.emit("bridge-exit", ());
                }
            }
        });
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

/// What to tell the user when the bridge process ends: the JVM's own error, when it left one.
fn exit_message(stderr: &[String], java: &str) -> String {
    let all = stderr.join("\n");
    let base = "JDBC 브리지가 종료되었습니다.";
    if all.contains("UnsupportedClassVersionError") {
        return format!("{base} Java 버전이 너무 낮습니다 (11 이상 필요, 사용한 Java: {java}). Java 11 이상을 설치하거나 설정 > 일반 > Java 경로를 지정하세요.");
    }
    if all.contains("Unable to access jarfile") || all.contains("Invalid or corrupt jarfile") {
        return format!("{base} 브리지 파일(jdbc-bridge.jar)을 열지 못했습니다. 앱을 다시 설치하세요.");
    }
    if all.contains("OutOfMemoryError") || all.contains("Could not reserve enough space") {
        return format!("{base} Java 메모리가 부족합니다 (사용한 Java: {java}). 64비트 Java 11 이상을 쓰세요.");
    }
    // The JVM's last words, minus the bridge's own log lines.
    let reason = stderr.iter().rev().map(|l| l.trim()).find(|l| !l.is_empty() && !l.starts_with("[bridge]") && !l.starts_with("at "));
    match reason {
        Some(r) => format!("{base} 원인: {} (Java: {java}). 다시 연결하세요.", r.chars().take(300).collect::<String>()),
        None => format!("{base} 다시 연결하세요."),
    }
}

/// Major version of the Java runtime that `exe` belongs to, from the `release` file of its
/// home (`<home>/bin/java` → `<home>/release`). Links (Windows `javapath`, /usr/bin) are followed.
pub fn java_major(exe: &Path) -> Option<u32> {
    let real = std::fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    let home = real.parent()?.parent()?;
    let text = std::fs::read_to_string(home.join("release")).ok()?;
    let line = text.lines().find_map(|l| l.strip_prefix("JAVA_VERSION="))?;
    parse_major(line.trim().trim_matches('"'))
}

/// "1.8.0_401" → 8, "17.0.2" → 17, "21" → 21.
fn parse_major(v: &str) -> Option<u32> {
    let mut parts = v.split(|c: char| !c.is_ascii_digit());
    let first: u32 = parts.next()?.parse().ok()?;
    if first == 1 { parts.next()?.parse().ok() } else { Some(first) }
}

/// `\\?\C:\x` → `C:\x`, `\\?\UNC\srv\share` → `\\srv\share`. Tauri's Windows paths carry
/// the verbatim prefix, and Java fails to open a jar given that way. Other paths are unchanged.
pub fn plain_path(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match s.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => p.to_path_buf(),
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
            r"C:\Program Files\Semeru",
            r"C:\Program Files\RedHat",
            r"C:\Program Files (x86)\Java",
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
    let found: Vec<PathBuf> = candidates
        .into_iter()
        .filter(|c| {
            c.is_file()
                && (!cfg!(target_os = "macos") || c != Path::new("/usr/bin/java") || std::process::Command::new(c).arg("-version").output().is_ok_and(|o| o.status.success()))
        })
        .collect();
    pick_java(found.into_iter().map(|c| {
        let v = java_major(&c);
        (c, v)
    }))
}

/// In search order: the first Java 11+, else the first of unknown version (it may still be
/// new enough), else the first found (start() then explains it is too old).
fn pick_java(found: impl IntoIterator<Item = (PathBuf, Option<u32>)>) -> Option<PathBuf> {
    let found: Vec<_> = found.into_iter().collect();
    found
        .iter()
        .find(|(_, v)| v.is_some_and(|v| v >= 11))
        .or_else(|| found.iter().find(|(_, v)| v.is_none()))
        .or(found.first())
        .map(|(c, _)| c.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbatim_prefix_removed() {
        let f = |s: &str| plain_path(Path::new(s)).to_string_lossy().into_owned();
        assert_eq!(f(r"\\?\C:\Users\a\AppData\Local\sqltree\bridge\jdbc-bridge.jar"), r"C:\Users\a\AppData\Local\sqltree\bridge\jdbc-bridge.jar");
        assert_eq!(f(r"\\?\UNC\srv\share\x.jar"), r"\\srv\share\x.jar");
        assert_eq!(f(r"\\?\Volume{abc}\x"), r"\\?\Volume{abc}\x");
        assert_eq!(f("/Applications/sqltree.app/Contents/Resources"), "/Applications/sqltree.app/Contents/Resources");
    }

    #[test]
    fn java_versions() {
        assert_eq!(parse_major("1.8.0_401"), Some(8));
        assert_eq!(parse_major("17.0.2"), Some(17));
        assert_eq!(parse_major("21"), Some(21));
        assert_eq!(parse_major("11.0.24+8"), Some(11));
        assert_eq!(parse_major(""), None);
    }

    #[test]
    fn prefers_java_11_or_newer() {
        let p = |s: &str| PathBuf::from(s);
        // C:\Program Files\Java sorted newest name first: jre1.8 comes before jdk-17.
        let got = pick_java([(p("jre1.8/bin/java"), Some(8)), (p("javapath/java"), None), (p("jdk-17/bin/java"), Some(17))]);
        assert_eq!(got, Some(p("jdk-17/bin/java")));
        assert_eq!(pick_java([(p("jre1.8"), Some(8)), (p("javapath"), None)]), Some(p("javapath")));
        assert_eq!(pick_java([(p("jre1.8"), Some(8))]), Some(p("jre1.8")));
        assert_eq!(pick_java([]), None);
    }

    #[test]
    fn java_home_release_file() {
        let d = std::env::temp_dir().join(format!("sqltree-jre-{}", std::process::id()));
        std::fs::create_dir_all(d.join("bin")).unwrap();
        std::fs::write(d.join("release"), "IMPLEMENTOR=\"x\"\nJAVA_VERSION=\"1.8.0_401\"\n").unwrap();
        std::fs::write(d.join("bin").join("java"), "").unwrap();
        assert_eq!(java_major(&d.join("bin").join("java")), Some(8));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn exit_reasons() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let old = s(&[
            "Error: LinkageError occurred while loading main class sqltree.bridge.Main",
            "\tjava.lang.UnsupportedClassVersionError: sqltree/bridge/Main has been compiled by a more recent version of the Java Runtime (class file version 55.0), this version of the Java Runtime only recognizes class file versions up to 52.0",
        ]);
        assert!(exit_message(&old, "C:\\java.exe").contains("11 이상 필요"));
        let other = s(&["[bridge] sqltree bridge started (java 17)", "Error occurred during initialization of VM", "Too small maximum heap"]);
        assert!(exit_message(&other, "j").contains("원인: Too small maximum heap"));
        assert_eq!(exit_message(&[], "j"), "JDBC 브리지가 종료되었습니다. 다시 연결하세요.");
    }
}
