//! DBeaver connection settings: import from / export to a workspace's `.dbeaver` folder.
//!
//! - import: `data-sources*.json` (or a `.dbp` project export archive), plus user names and saved passwords from the
//!   `credentials-config.json` beside it. That file is encrypted with DBeaver's fixed built-in
//!   key (AES-128-CBC, IV in the first 16 bytes) — obfuscation, not protection — so passwords
//!   go straight into sqltree's vault (master password) and never to the UI.
//! - export: one `data-sources-sqltree.json` with user names in the configuration and no
//!   passwords. DBeaver loads every `data-sources*.json` in the folder, so it can be dropped
//!   in without touching DBeaver's own files (its single credentials-config.json included).

use std::collections::BTreeMap;
use std::path::Path;

use cbc::cipher::block_padding::Pkcs7;
#[cfg(test)]
use cbc::cipher::BlockEncryptMut;
use cbc::cipher::{BlockDecryptMut, KeyIvInit};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::error::AppError;
use crate::store::ConnConfig;

/// DBeaver's default key for credentials-config.json (public, same in every install).
const DBEAVER_KEY: [u8; 16] = [0xba, 0xbb, 0x4a, 0x9f, 0x77, 0x4a, 0xb8, 0x53, 0xc9, 0x6c, 0x2d, 0x65, 0x3d, 0xfe, 0x54, 0x4a];

/// One connection found in a DBeaver file (the password stays in the backend).
#[derive(Debug, Clone)]
pub struct Found {
    pub source_id: String,
    pub config: ConnConfig,
    pub password: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewItem {
    pub source_id: String,
    pub name: String,
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub url: String,
    pub env: String,
    pub folder: String,
    pub has_password: bool,
    /// Same kind/host/port/database/user (or URL) as an existing sqltree connection.
    pub duplicate: bool,
}

pub fn decrypt_credentials(data: &[u8]) -> Option<Value> {
    if data.len() < 32 {
        return None;
    }
    let (iv, ct) = data.split_at(16);
    let mut buf = ct.to_vec();
    let plain = cbc::Decryptor::<aes::Aes128>::new(&DBEAVER_KEY.into(), iv.into()).decrypt_padded_mut::<Pkcs7>(&mut buf).ok()?;
    serde_json::from_slice(plain).ok()
}

#[cfg(test)]
pub fn encrypt_credentials(v: &Value) -> Result<Vec<u8>, AppError> {
    use ring::rand::SecureRandom;
    let mut iv = [0u8; 16];
    ring::rand::SystemRandom::new().fill(&mut iv).map_err(|_| AppError::new("난수를 만들지 못했습니다.", "rng"))?;
    let plain = serde_json::to_vec(v).map_err(|e| AppError::new("DBeaver 계정 정보를 만들지 못했습니다.", e))?;
    let n = plain.len();
    let mut buf = plain;
    buf.resize(n + 16, 0);
    let ct = cbc::Encryptor::<aes::Aes128>::new(&DBEAVER_KEY.into(), &iv.into())
        .encrypt_padded_mut::<Pkcs7>(&mut buf, n)
        .map_err(|_| AppError::new("DBeaver 계정 정보를 암호화하지 못했습니다.", "pad"))?
        .to_vec();
    let mut out = iv.to_vec();
    out.extend(ct);
    Ok(out)
}

fn kind_of(provider: &str, driver: &str, url: &str) -> Option<&'static str> {
    let (p, d, u) = (provider.to_lowercase(), driver.to_lowercase(), url.to_lowercase());
    if d.contains("maria") || u.starts_with("jdbc:mariadb:") {
        Some("mariadb")
    } else if p == "mysql" || u.starts_with("jdbc:mysql:") {
        Some("mysql")
    } else if p == "postgresql" || u.starts_with("jdbc:postgresql:") {
        Some("postgresql")
    } else if p == "sqlserver" || p == "mssql" || u.starts_with("jdbc:sqlserver:") {
        Some("mssql")
    } else if p == "oracle" || u.starts_with("jdbc:oracle:") {
        Some("oracle")
    } else if d.contains("tibero") || u.starts_with("jdbc:tibero:") {
        Some("tibero")
    } else {
        None
    }
}

fn env_from(t: &str) -> &'static str {
    match t.to_lowercase().as_str() {
        "prod" | "production" => "prd",
        "test" | "qa" => "qa",
        _ => "dev",
    }
}

fn env_to(e: &str) -> &'static str {
    match e {
        "prd" => "prod",
        "qa" => "test",
        _ => "dev",
    }
}

fn str_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

fn same(a: &ConnConfig, b: &ConnConfig) -> bool {
    if !a.url.is_empty() || !b.url.is_empty() {
        return a.url == b.url && a.user == b.user;
    }
    a.kind == b.kind && a.host.eq_ignore_ascii_case(&b.host) && a.port == b.port && a.database == b.database && a.user == b.user
}

/// Reads a DBeaver `data-sources*.json` (and the `credentials-config.json` beside it), or a
/// DBeaver project export archive (`.dbp`, a zip: File > Export > DBeaver > Project).
/// Returns the connections of supported kinds and how many were skipped (other DBs).
pub fn read(path: &Path) -> Result<(Vec<Found>, usize), AppError> {
    let bytes = std::fs::read(path).map_err(|e| AppError::new("DBeaver 설정 파일을 읽지 못했습니다.", e))?;
    if bytes.starts_with(b"PK\x03\x04") {
        return read_archive(&bytes);
    }
    let root: Value = serde_json::from_slice(&bytes).map_err(|e| AppError::new("DBeaver 설정 파일(data-sources.json 또는 .dbp) 형식이 아닙니다.", e))?;
    let creds = path
        .parent()
        .map(|d| d.join("credentials-config.json"))
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| decrypt_credentials(&b))
        .unwrap_or(Value::Null);
    let mut out = Vec::new();
    let skipped = parse(&root, &creds, "", "", &mut out)?;
    out.sort_by(|a, b| (&a.config.folder, &a.config.name).cmp(&(&b.config.folder, &b.config.name)));
    Ok((out, skipped))
}

/// A `.dbp` project archive: every `data-sources*.json` inside (one `.dbeaver` folder per
/// project), with the `credentials-config.json` next to it when the export has one.
/// With several projects, connection ids are prefixed by the file and folders by the project name.
fn read_archive(bytes: &[u8]) -> Result<(Vec<Found>, usize), AppError> {
    use std::io::Read;
    let bad = |e: &dyn std::fmt::Display| AppError::new("DBeaver 프로젝트 파일(.dbp)을 읽지 못했습니다.", e.to_string());
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| bad(&e))?;
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(|e| bad(&e))?;
        let name = f.name().map_err(|e| bad(&e))?.replace('\\', "/");
        let base = name.rsplit('/').next().unwrap_or("");
        let wanted = base == "credentials-config.json" || (base.starts_with("data-sources") && base.ends_with(".json"));
        if f.is_dir() || !wanted || f.size() > 64 << 20 {
            continue;
        }
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).map_err(|e| bad(&e))?;
        files.insert(name, buf);
    }
    let dir_of = |n: &str| n.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default();
    let sources: Vec<&String> = files.keys().filter(|n| !n.ends_with("credentials-config.json")).collect();
    if sources.is_empty() {
        return Err(AppError::new("DBeaver 프로젝트 파일에 연결 설정(data-sources.json)이 없습니다.", "no data-sources in archive"));
    }
    // Project name: the folder above `.dbeaver` (e.g. projects/General/.dbeaver/data-sources.json).
    let project = |n: &str| {
        let d = dir_of(n);
        let d = d.strip_suffix("/.dbeaver").or_else(|| d.strip_suffix(".dbeaver")).unwrap_or(&d).trim_end_matches('/').to_string();
        d.rsplit('/').next().unwrap_or("").to_string()
    };
    let projects: std::collections::BTreeSet<String> = sources.iter().map(|n| project(n)).collect();
    let multi = sources.len() > 1;
    let mut out = Vec::new();
    let mut skipped = 0;
    for name in &sources {
        let root: Value = serde_json::from_slice(&files[*name]).map_err(|e| AppError::new("DBeaver 프로젝트 파일의 연결 설정 형식이 올바르지 않습니다.", format!("{name}: {e}")))?;
        let cred_path = format!("{}/credentials-config.json", dir_of(name));
        let creds = files.get(cred_path.trim_start_matches('/')).and_then(|b| decrypt_credentials(b)).unwrap_or(Value::Null);
        let id_prefix = if multi { format!("{name}|") } else { String::new() };
        let folder_prefix = if projects.len() > 1 { project(name) } else { String::new() };
        skipped += parse(&root, &creds, &id_prefix, &folder_prefix, &mut out)?;
    }
    out.sort_by(|a, b| (&a.config.folder, &a.config.name).cmp(&(&b.config.folder, &b.config.name)));
    Ok((out, skipped))
}

/// The connections of one data-sources document; returns how many were skipped.
fn parse(root: &Value, creds: &Value, id_prefix: &str, folder_prefix: &str, out: &mut Vec<Found>) -> Result<usize, AppError> {
    let conns = root.get("connections").and_then(Value::as_object).ok_or_else(|| AppError::new("DBeaver 설정 파일에 연결(connections)이 없습니다.", "no connections"))?;
    let mut skipped = 0;
    for (id, c) in conns {
        let cfg = &c["configuration"];
        let url = str_of(&cfg["url"]);
        let Some(kind) = kind_of(&str_of(&c["provider"]), &str_of(&c["driver"]), &url) else {
            skipped += 1;
            continue;
        };
        let def_port = crate::drivers::def(kind).map(|d| d.default_port).unwrap_or(0);
        let cred = &creds[id]["#connection"];
        let user = [&cred["user"], &cfg["user"]].iter().map(|v| str_of(v)).find(|s| !s.is_empty()).unwrap_or_default();
        let password = [&cred["password"], &cfg["password"]].iter().map(|v| str_of(v)).find(|s| !s.is_empty());
        let manual_url = str_of(&cfg["configurationType"]).eq_ignore_ascii_case("URL");
        let host = str_of(&cfg["host"]);
        let props: BTreeMap<String, String> = cfg["properties"].as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), str_of(v))).collect()).unwrap_or_default();
        let boot = &cfg["bootstrap"];
        let init_sql = boot["initQueries"].as_array().map(|a| a.iter().map(str_of).filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join(";\n")).unwrap_or_default();
        let sid = str_of(&cfg["provider-properties"]["@dbeaver-sid-service@"]).eq_ignore_ascii_case("SID");
        let config = ConnConfig {
            id: String::new(),
            name: str_of(&c["name"]),
            kind: kind.into(),
            port: str_of(&cfg["port"]).parse().unwrap_or(def_port),
            database: str_of(&cfg["database"]),
            user,
            // Keep the URL only when DBeaver used one (or there is no host to build it from).
            url: if manual_url || host.is_empty() { url } else { String::new() },
            host,
            oracle_sid: kind == "oracle" && sid,
            props,
            env: env_from(&str_of(&cfg["type"])).into(),
            read_only: c["read-only"].as_bool().unwrap_or(false),
            auto_commit: boot["autocommit"].as_bool().unwrap_or(true),
            folder: match (folder_prefix, str_of(&c["folder"])) {
                ("", f) => f,
                (p, f) if f.is_empty() => p.to_string(),
                (p, f) => format!("{p}/{f}"),
            },
            color: String::new(),
            save_password: c["save-password"].as_bool().unwrap_or(false) && password.is_some(),
            init_sql,
            mcp_allowed: true,
            favorite: false,
        };
        out.push(Found { source_id: format!("{id_prefix}{id}"), config, password });
    }
    Ok(skipped)
}

pub fn preview(found: &[Found], existing: &[ConnConfig]) -> Vec<PreviewItem> {
    found
        .iter()
        .map(|f| {
            let c = &f.config;
            PreviewItem {
                source_id: f.source_id.clone(),
                name: c.name.clone(),
                kind: c.kind.clone(),
                host: c.host.clone(),
                port: c.port,
                database: c.database.clone(),
                user: c.user.clone(),
                url: c.url.clone(),
                env: c.env.clone(),
                folder: c.folder.clone(),
                has_password: f.password.is_some(),
                duplicate: existing.iter().any(|e| same(e, c)),
            }
        })
        .collect()
}

fn driver_ids(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "mysql" => ("mysql", "mysql8"),
        "mariadb" => ("mysql", "mariaDB"),
        "postgresql" => ("postgresql", "postgres-jdbc"),
        "mssql" => ("sqlserver", "microsoft"),
        "oracle" => ("oracle", "oracle_thin"),
        _ => ("generic", "tibero"),
    }
}

/// Builds a DBeaver `data-sources*.json` for `conns` (user names, no passwords).
pub fn export(conns: &[ConnConfig]) -> Result<String, AppError> {
    let mut folders = Map::new();
    let mut connections = Map::new();
    for c in conns {
        // Folders and their parents ("a/b" needs "a").
        let mut acc = String::new();
        for part in c.folder.split('/').filter(|p| !p.is_empty()) {
            let parent = acc.clone();
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(part);
            folders.entry(acc.clone()).or_insert_with(|| if parent.is_empty() { json!({}) } else { json!({ "parent": parent }) });
        }
        let (provider, driver) = driver_ids(&c.kind);
        let id = format!("{driver}-sqltree-{}", c.id);
        let url = crate::drivers::build_url(c);
        let mut cfg = json!({
            "host": c.host,
            "port": c.port.to_string(),
            "database": c.database,
            "url": url,
            "configurationType": if c.url.trim().is_empty() { "MANUAL" } else { "URL" },
            "type": env_to(&c.env),
            "auth-model": "native",
            "user": c.user,
            "bootstrap": { "autocommit": c.auto_commit },
        });
        if !c.props.is_empty() {
            cfg["properties"] = json!(c.props);
        }
        if !c.init_sql.trim().is_empty() {
            cfg["bootstrap"]["initQueries"] = json!(c.init_sql.split(";\n").map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>());
        }
        if c.kind == "oracle" {
            cfg["provider-properties"] = json!({ "@dbeaver-sid-service@": if c.oracle_sid { "SID" } else { "SERVICE" } });
        }
        let mut entry = json!({
            "provider": provider,
            "driver": driver,
            "name": c.name,
            "save-password": false,
            "read-only": c.read_only,
            "configuration": cfg,
        });
        if !c.folder.is_empty() {
            entry["folder"] = json!(c.folder.trim_matches('/'));
        }
        connections.insert(id, entry);
    }
    serde_json::to_string_pretty(&json!({ "folders": folders, "connections": connections })).map_err(|e| AppError::new("DBeaver 설정 파일을 만들지 못했습니다.", e))
}

/// Writes the export to `path` (chosen in a save dialog, which already asked about overwriting).
pub fn write_export(path: &Path, conns: &[ConnConfig]) -> Result<(), AppError> {
    let ds = export(conns)?;
    std::fs::write(path, ds).map_err(|e| AppError::new("DBeaver 설정 파일을 저장하지 못했습니다.", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_roundtrip() {
        let v = json!({ "x": { "#connection": { "user": "app", "password": "p@ss" } } });
        let enc = encrypt_credentials(&v).unwrap();
        assert_eq!(decrypt_credentials(&enc).unwrap(), v);
        assert!(decrypt_credentials(b"short").is_none());
    }

    #[test]
    fn import_dbeaver_project_archive() {
        use std::io::Write;
        let ds = |id: &str, name: &str| json!({ "connections": { id: { "provider": "postgresql", "driver": "postgres-jdbc", "name": name, "save-password": true,
            "configuration": { "host": "h", "port": "5432", "database": "d", "type": "dev" } } } }).to_string();
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let o = zip::write::SimpleFileOptions::default();
            z.start_file("meta.xml", o).unwrap();
            z.write_all(b"<archive/>").unwrap();
            z.start_file("projects/General/.dbeaver/data-sources.json", o).unwrap();
            z.write_all(ds("pg-1", "일반 pg").as_bytes()).unwrap();
            z.start_file("projects/General/.dbeaver/credentials-config.json", o).unwrap();
            z.write_all(&encrypt_credentials(&json!({ "pg-1": { "#connection": { "user": "u", "password": "pw" } } })).unwrap()).unwrap();
            z.start_file("projects/팀/.dbeaver/data-sources.json", o).unwrap();
            z.write_all(ds("pg-1", "팀 pg").as_bytes()).unwrap();
            z.finish().unwrap();
        }
        let file = std::env::temp_dir().join(format!("sqltree-{}.dbp", crate::store::new_id()));
        std::fs::write(&file, buf.into_inner()).unwrap();
        let (found, skipped) = read(&file).unwrap();
        std::fs::remove_file(&file).ok();
        assert_eq!((found.len(), skipped), (2, 0));
        let g = found.iter().find(|f| f.config.name == "일반 pg").unwrap();
        assert_eq!((g.config.folder.as_str(), g.config.user.as_str(), g.password.as_deref()), ("General", "u", Some("pw")));
        let t = found.iter().find(|f| f.config.name == "팀 pg").unwrap();
        assert_eq!((t.config.folder.as_str(), t.password.as_deref()), ("팀", None));
        assert_ne!(g.source_id, t.source_id, "same DBeaver id in two projects stays distinct");
    }

    #[test]
    fn import_dbeaver_file() {
        let dir = std::env::temp_dir().join(format!("sqltree-dbeaver-{}", crate::store::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ds = json!({
            "folders": { "운영": {} },
            "connections": {
                "mysql8-1": { "provider": "mysql", "driver": "mysql8", "name": "주문 DB", "folder": "운영", "save-password": true, "read-only": true,
                    "configuration": { "host": "db1", "port": "3307", "database": "shop", "url": "jdbc:mysql://db1:3307/shop", "configurationType": "MANUAL", "type": "prod",
                        "properties": { "useSSL": "false" }, "bootstrap": { "autocommit": false, "initQueries": ["SET NAMES utf8mb4"] } } },
                "maria-1": { "provider": "mysql", "driver": "mariaDB", "name": "maria", "configuration": { "host": "m", "port": "3306", "database": "d", "type": "dev" } },
                "oracle-1": { "provider": "oracle", "driver": "oracle_thin", "name": "ora", "configuration": { "host": "o", "port": "1521", "database": "ORCL", "type": "test",
                    "provider-properties": { "@dbeaver-sid-service@": "SID" } } },
                "pg-url": { "provider": "postgresql", "driver": "postgres-jdbc", "name": "pg", "configuration": { "url": "jdbc:postgresql://p:5432/x", "configurationType": "URL", "user": "legacy" } },
                "sqlite-1": { "provider": "generic", "driver": "sqlite_jdbc", "name": "lite", "configuration": { "url": "jdbc:sqlite:/tmp/a.db" } }
            }
        });
        std::fs::write(dir.join("data-sources.json"), ds.to_string()).unwrap();
        let creds = json!({ "mysql8-1": { "#connection": { "user": "app", "password": "secret" } } });
        std::fs::write(dir.join("credentials-config.json"), encrypt_credentials(&creds).unwrap()).unwrap();

        let (found, skipped) = read(&dir.join("data-sources.json")).unwrap();
        assert_eq!(skipped, 1, "sqlite is not supported");
        let by = |n: &str| found.iter().find(|f| f.config.name == n).unwrap();
        let m = by("주문 DB");
        assert_eq!((m.config.kind.as_str(), m.config.host.as_str(), m.config.port), ("mysql", "db1", 3307));
        assert_eq!((m.config.user.as_str(), m.password.as_deref()), ("app", Some("secret")));
        assert_eq!((m.config.env.as_str(), m.config.read_only, m.config.auto_commit), ("prd", true, false));
        assert_eq!(m.config.init_sql, "SET NAMES utf8mb4");
        assert_eq!(m.config.props["useSSL"], "false");
        assert!(m.config.url.is_empty() && m.config.save_password);
        assert_eq!(by("maria").config.kind, "mariadb");
        assert!(by("ora").config.oracle_sid);
        assert_eq!(by("ora").config.env, "qa");
        let pg = by("pg");
        assert_eq!((pg.config.url.as_str(), pg.config.user.as_str()), ("jdbc:postgresql://p:5432/x", "legacy"));
        assert!(pg.password.is_none() && !pg.config.save_password);

        // Export what was imported, read it back: same settings, no password.
        let conns: Vec<ConnConfig> = found.iter().map(|f| ConnConfig { id: crate::store::new_id(), ..f.config.clone() }).collect();
        let out = dir.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let file = out.join("data-sources-sqltree.json");
        write_export(&file, &conns).unwrap();
        let (back, _) = read(&file).unwrap();
        assert_eq!(back.len(), 4);
        for f in &back {
            let orig = conns.iter().find(|c| c.name == f.config.name).unwrap();
            assert!(same(orig, &f.config), "{}", f.config.name);
            assert_eq!((f.config.env.as_str(), f.config.read_only, f.config.oracle_sid), (orig.env.as_str(), orig.read_only, orig.oracle_sid));
            assert!(f.password.is_none(), "passwords are never exported");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
