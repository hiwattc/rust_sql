//! JDBC driver catalog: per database kind, the driver class, the default port, how the JDBC URL
//! is built and where the jar can be downloaded (Maven Central). Jars live in
//! `<config>/drivers/<kind>/` (downloaded or imported by the user) and in the app's bundled
//! `resources/drivers/<kind>/` (staged at build time by scripts/fetch-drivers.sh); the user's win.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::store::ConnConfig;

pub const MAVEN: &str = "https://repo1.maven.org/maven2/";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverDef {
    pub kind: &'static str,
    pub label: &'static str,
    pub class_name: &'static str,
    pub default_port: u16,
    /// "catalog": databases are JDBC catalogs (MySQL/MariaDB); "schema": JDBC schemas.
    pub schema_mode: &'static str,
    /// Maven Central paths of the jars to download (empty: manual install only).
    pub maven: &'static [&'static str],
    /// Shown in the driver manager.
    pub note: &'static str,
    pub database_label: &'static str,
}

pub const DRIVERS: [DriverDef; 6] = [
    DriverDef {
        kind: "mysql",
        label: "MySQL",
        class_name: "com.mysql.cj.jdbc.Driver",
        default_port: 3306,
        schema_mode: "catalog",
        maven: &["com/mysql/mysql-connector-j/9.4.0/mysql-connector-j-9.4.0.jar"],
        note: "MySQL Connector/J 9.4 (GPL + FOSS 예외)",
        database_label: "데이터베이스",
    },
    DriverDef {
        kind: "mariadb",
        label: "MariaDB",
        class_name: "org.mariadb.jdbc.Driver",
        default_port: 3306,
        schema_mode: "catalog",
        maven: &["org/mariadb/jdbc/mariadb-java-client/3.5.11/mariadb-java-client-3.5.11.jar"],
        note: "MariaDB Connector/J 3.5 (LGPL)",
        database_label: "데이터베이스",
    },
    DriverDef {
        kind: "postgresql",
        label: "PostgreSQL",
        class_name: "org.postgresql.Driver",
        default_port: 5432,
        schema_mode: "schema",
        maven: &["org/postgresql/postgresql/42.7.15/postgresql-42.7.15.jar"],
        note: "PostgreSQL JDBC 42.7 (BSD)",
        database_label: "데이터베이스",
    },
    DriverDef {
        kind: "mssql",
        label: "SQL Server",
        class_name: "com.microsoft.sqlserver.jdbc.SQLServerDriver",
        default_port: 1433,
        schema_mode: "schema",
        maven: &["com/microsoft/sqlserver/mssql-jdbc/13.6.2.jre11/mssql-jdbc-13.6.2.jre11.jar"],
        note: "Microsoft JDBC Driver 13.6 (MIT)",
        database_label: "데이터베이스",
    },
    DriverDef {
        kind: "oracle",
        label: "Oracle",
        class_name: "oracle.jdbc.OracleDriver",
        default_port: 1521,
        schema_mode: "schema",
        maven: &[
            "com/oracle/database/jdbc/ojdbc11/23.26.4.0.0/ojdbc11-23.26.4.0.0.jar",
            "com/oracle/database/nls/orai18n/23.26.4.0.0/orai18n-23.26.4.0.0.jar",
        ],
        note: "Oracle ojdbc11 23ai + orai18n (KO16MSWIN949 등 문자셋) — Oracle FDHUT 라이선스",
        database_label: "서비스 이름 / SID",
    },
    DriverDef {
        kind: "tibero",
        label: "Tibero",
        class_name: "com.tmax.tibero.jdbc.TbDriver",
        default_port: 8629,
        schema_mode: "schema",
        maven: &[],
        note: "Tibero 설치 경로의 client/lib/jar/tibero6-jdbc.jar (또는 tibero7-jdbc.jar)를 'jar 추가'로 넣으세요.",
        database_label: "DB 이름 (SID)",
    },
];

pub fn def(kind: &str) -> Option<&'static DriverDef> {
    DRIVERS.iter().find(|d| d.kind == kind)
}

/// Jars found for `kind` in the user folder and the bundled resource folder.
/// The jars of `kind` from the first folder that has any: the user's own (downloaded or added)
/// before the ones bundled with the app, never a mix — two versions of a driver on one class
/// path load unpredictably.
pub fn jars(dirs: &[PathBuf], kind: &str) -> Vec<PathBuf> {
    for d in dirs {
        if let Ok(rd) = std::fs::read_dir(d.join(kind)) {
            let mut v: Vec<PathBuf> = rd
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("jar")))
                .collect();
            if !v.is_empty() {
                v.sort();
                return v;
            }
        }
    }
    Vec::new()
}

pub fn file_name(maven_path: &str) -> &str {
    maven_path.rsplit('/').next().unwrap_or(maven_path)
}

/// Default JDBC properties per kind (timeouts, sane behaviour). User props override them.
pub fn default_props(kind: &str) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    let mut put = |k: &str, v: &str| {
        m.insert(k.to_string(), v.to_string());
    };
    match kind {
        "mysql" => {
            put("connectTimeout", "15000");
            put("allowPublicKeyRetrieval", "true");
            put("zeroDateTimeBehavior", "CONVERT_TO_NULL");
            put("characterEncoding", "UTF-8");
        }
        "mariadb" => {
            put("connectTimeout", "15000");
        }
        "postgresql" => {
            put("connectTimeout", "15");
            put("ApplicationName", "sqltree");
        }
        "mssql" => {
            put("loginTimeout", "15");
            put("applicationName", "sqltree");
        }
        "oracle" => {
            put("oracle.net.CONNECT_TIMEOUT", "15000");
            put("v$session.program", "sqltree");
            // Table/column comments in DatabaseMetaData (off by default in ojdbc).
            put("remarksReporting", "true");
        }
        "tibero" => {}
        _ => {}
    }
    m
}

/// The JDBC URL for a connection (its own `url` when set).
pub fn build_url(c: &ConnConfig) -> String {
    if !c.url.trim().is_empty() {
        return c.url.trim().to_string();
    }
    let host = if c.host.trim().is_empty() { "localhost" } else { c.host.trim() };
    let port = if c.port == 0 { def(&c.kind).map(|d| d.default_port).unwrap_or(0) } else { c.port };
    let db = c.database.trim();
    match c.kind.as_str() {
        "mysql" => format!("jdbc:mysql://{host}:{port}/{db}"),
        "mariadb" => format!("jdbc:mariadb://{host}:{port}/{db}"),
        "postgresql" => format!("jdbc:postgresql://{host}:{port}/{}", if db.is_empty() { "postgres" } else { db }),
        "mssql" => {
            let mut u = format!("jdbc:sqlserver://{host}:{port};encrypt=true;trustServerCertificate=true");
            if !db.is_empty() {
                u.push_str(&format!(";databaseName={db}"));
            }
            u
        }
        "oracle" => {
            if c.oracle_sid {
                format!("jdbc:oracle:thin:@{host}:{port}:{db}")
            } else {
                format!("jdbc:oracle:thin:@//{host}:{port}/{db}")
            }
        }
        "tibero" => format!("jdbc:tibero:thin:@{host}:{port}:{db}"),
        _ => String::new(),
    }
}

/// Copies a user-chosen jar into the user driver folder of `kind`.
pub fn import(user_dir: &Path, kind: &str, src: &Path) -> std::io::Result<PathBuf> {
    let dir = user_dir.join(kind);
    std::fs::create_dir_all(&dir)?;
    let name = src.file_name().ok_or_else(|| std::io::Error::other("파일 이름이 없습니다"))?;
    let dest = dir.join(name);
    std::fs::copy(src, &dest)?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_jars_shadow_bundled() {
        let base = std::env::temp_dir().join(format!("sqltree-jars-{}", crate::store::new_id()));
        let (user, bundled) = (base.join("user"), base.join("bundled"));
        for (dir, file) in [(&bundled, "pg-42.7.jar"), (&bundled, "NOTICE.txt"), (&user, "readme.txt")] {
            std::fs::create_dir_all(dir.join("postgresql")).unwrap();
            std::fs::write(dir.join("postgresql").join(file), b"x").unwrap();
        }
        let dirs = vec![user.clone(), bundled.clone()];
        assert_eq!(jars(&dirs, "postgresql"), vec![bundled.join("postgresql/pg-42.7.jar")], "no user jar: bundled");
        std::fs::write(user.join("postgresql/pg-42.8.jar"), b"x").unwrap();
        assert_eq!(jars(&dirs, "postgresql"), vec![user.join("postgresql/pg-42.8.jar")], "user jar wins, no mix");
        assert!(jars(&dirs, "tibero").is_empty());
        std::fs::remove_dir_all(&base).ok();
    }

    fn cfg(kind: &str, db: &str) -> ConnConfig {
        ConnConfig { kind: kind.into(), host: "db1".into(), database: db.into(), ..Default::default() }
    }

    #[test]
    fn urls() {
        assert_eq!(build_url(&cfg("mysql", "app")), "jdbc:mysql://db1:3306/app");
        assert_eq!(build_url(&cfg("oracle", "ORCLPDB")), "jdbc:oracle:thin:@//db1:1521/ORCLPDB");
        let mut c = cfg("oracle", "ORCL");
        c.oracle_sid = true;
        assert_eq!(build_url(&c), "jdbc:oracle:thin:@db1:1521:ORCL");
        assert_eq!(build_url(&cfg("tibero", "tibero")), "jdbc:tibero:thin:@db1:8629:tibero");
        assert!(build_url(&cfg("mssql", "master")).ends_with(";databaseName=master"));
        let mut c = cfg("postgresql", "");
        c.url = " jdbc:postgresql://x/y ".into();
        assert_eq!(build_url(&c), "jdbc:postgresql://x/y");
    }
}
