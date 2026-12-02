package sqltree.bridge;

import java.io.BufferedReader;
import java.io.BufferedWriter;
import java.io.File;
import java.io.InputStreamReader;
import java.io.OutputStreamWriter;
import java.io.Writer;
import java.net.URI;
import java.net.URL;
import java.net.URLClassLoader;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.sql.Blob;
import java.sql.Connection;
import java.sql.DatabaseMetaData;
import java.sql.Driver;
import java.sql.PreparedStatement;
import java.sql.ResultSet;
import java.sql.ResultSetMetaData;
import java.sql.SQLException;
import java.sql.SQLWarning;
import java.sql.Statement;
import java.sql.Types;
import java.time.Duration;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Properties;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;

/**
 * sqltree JDBC bridge. Reads one JSON request per line on stdin and writes one JSON response per
 * line on stdout: {"id":n,"ok":true,"result":...} or {"id":n,"ok":false,"error":"..."}.
 * Each connection runs its statements on its own thread; metadata uses a second, lazily opened
 * physical connection so browsing the tree never waits behind a long query.
 * Passwords are never written to stderr or into error messages.
 */
public final class Main {
    private static final Writer OUT = new BufferedWriter(new OutputStreamWriter(System.out, StandardCharsets.UTF_8));
    private static final ExecutorService POOL = Executors.newCachedThreadPool(r -> {
        Thread t = new Thread(r, "bridge-pool");
        t.setDaemon(true);
        return t;
    });
    private static final Map<String, Holder> CONNS = new ConcurrentHashMap<>();
    private static final Map<String, ClassLoader> LOADERS = new ConcurrentHashMap<>();
    private static final int CELL_MAX = 100_000;

    public static void main(String[] args) throws Exception {
        log("sqltree bridge started (java " + System.getProperty("java.version") + ")");
        BufferedReader in = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));
        String line;
        while ((line = in.readLine()) != null) {
            if (line.isBlank()) continue;
            Map<String, Object> req;
            try {
                @SuppressWarnings("unchecked")
                Map<String, Object> m = (Map<String, Object>) Json.parse(line);
                req = m;
            } catch (RuntimeException e) {
                log("bad request line: " + e.getMessage());
                continue;
            }
            dispatch(req);
        }
        for (Holder h : CONNS.values()) h.closeAll();
        System.exit(0);
    }

    static void log(String msg) {
        System.err.println("[bridge] " + msg);
        System.err.flush();
    }

    static void respond(Object id, boolean ok, Object result, String error) {
        Map<String, Object> r = new LinkedHashMap<>();
        r.put("id", id);
        r.put("ok", ok);
        if (ok) r.put("result", result);
        else r.put("error", error);
        String s = Json.write(r);
        synchronized (OUT) {
            try {
                OUT.write(s);
                OUT.write('\n');
                OUT.flush();
            } catch (Exception e) {
                System.exit(1);
            }
        }
    }

    interface Op {
        Object run() throws Exception;
    }

    static void submit(ExecutorService ex, Object id, Op op) {
        ex.submit(() -> {
            try {
                respond(id, true, op.run(), null);
            } catch (Throwable t) {
                respond(id, false, null, message(t));
            }
        });
    }

    static String message(Throwable t) {
        StringBuilder b = new StringBuilder();
        Throwable c = t;
        int depth = 0;
        while (c != null && depth < 4) {
            String m = c.getMessage();
            if (m == null || m.isBlank()) m = c.getClass().getSimpleName();
            if (b.indexOf(m) < 0) {
                if (b.length() > 0) b.append(" / ");
                b.append(m.trim());
                if (c instanceof SQLException) {
                    SQLException se = (SQLException) c;
                    if (se.getErrorCode() != 0 || se.getSQLState() != null) {
                        b.append(" [code=").append(se.getErrorCode());
                        if (se.getSQLState() != null) b.append(", state=").append(se.getSQLState());
                        b.append(']');
                    }
                }
            }
            c = c.getCause();
            depth++;
        }
        return b.toString();
    }

    static String str(Map<String, Object> m, String k) {
        Object v = m.get(k);
        return v == null ? null : v.toString();
    }

    static int num(Map<String, Object> m, String k, int def) {
        Object v = m.get(k);
        return v instanceof Number ? ((Number) v).intValue() : def;
    }

    static boolean bool(Map<String, Object> m, String k, boolean def) {
        Object v = m.get(k);
        return v instanceof Boolean ? (Boolean) v : def;
    }

    @SuppressWarnings("unchecked")
    static List<String> strList(Map<String, Object> m, String k) {
        List<String> r = new ArrayList<>();
        Object v = m.get(k);
        if (v instanceof List) for (Object o : (List<Object>) v) if (o != null) r.add(o.toString());
        return r;
    }

    static Holder holder(Map<String, Object> req) {
        String c = str(req, "conn");
        Holder h = c == null ? null : CONNS.get(c);
        if (h == null) throw new IllegalStateException("연결이 열려 있지 않습니다: " + c);
        return h;
    }

    static void dispatch(Map<String, Object> req) {
        Object id = req.get("id");
        String op = str(req, "op");
        if (op == null) { respond(id, false, null, "op missing"); return; }
        try {
            switch (op) {
                case "ping": respond(id, true, System.getProperty("java.version"), null); return;
                case "check_driver": submit(POOL, id, () -> checkDriver(req)); return;
                case "download": submit(POOL, id, () -> download(req)); return;
                case "connect": connect(id, req); return;
                case "disconnect": {
                    Holder h = CONNS.remove(str(req, "conn"));
                    if (h != null) POOL.submit(h::closeAll);
                    respond(id, true, true, null);
                    return;
                }
                case "cancel": {
                    Holder h = CONNS.get(str(req, "conn"));
                    submit(POOL, id, () -> h == null ? false : h.cancel());
                    return;
                }
                default:
                    break;
            }
            Holder h = holder(req);
            if (op.startsWith("meta_")) {
                submit(h.metaExec, id, () -> h.meta(op, req));
                return;
            }
            switch (op) {
                case "execute": submit(h.exec, id, () -> h.execute(req)); return;
                case "query": submit(h.exec, id, () -> h.query(req)); return;
                case "fetch": submit(h.exec, id, () -> h.fetch(num(req, "maxRows", 500))); return;
                case "close_cursor": submit(h.exec, id, () -> { h.closeCursor(); return true; }); return;
                case "commit": submit(h.exec, id, () -> { h.conn.commit(); return true; }); return;
                case "rollback": submit(h.exec, id, () -> { h.conn.rollback(); return true; }); return;
                case "set_autocommit": submit(h.exec, id, () -> { h.conn.setAutoCommit(bool(req, "value", true)); return h.conn.getAutoCommit(); }); return;
                case "info": submit(h.exec, id, h::info); return;
                default: respond(id, false, null, "unknown op: " + op);
            }
        } catch (Throwable t) {
            respond(id, false, null, message(t));
        }
    }

    // ---- drivers ----

    static Driver loadDriver(List<String> jars, String className) throws Exception {
        if (className == null || className.isBlank()) throw new IllegalArgumentException("드라이버 클래스가 지정되지 않았습니다.");
        List<String> sorted = new ArrayList<>(jars);
        java.util.Collections.sort(sorted);
        String key = String.join(File.pathSeparator, sorted);
        ClassLoader cl = LOADERS.computeIfAbsent(key, k -> {
            List<URL> urls = new ArrayList<>();
            for (String j : sorted) {
                try {
                    urls.add(new File(j).toURI().toURL());
                } catch (Exception e) {
                    log("bad jar path " + j);
                }
            }
            return new URLClassLoader(urls.toArray(new URL[0]), Main.class.getClassLoader());
        });
        for (String j : sorted) if (!new File(j).isFile()) throw new IllegalStateException("드라이버 파일이 없습니다: " + j);
        try {
            Class<?> c = Class.forName(className, true, cl);
            return (Driver) c.getDeclaredConstructor().newInstance();
        } catch (ClassNotFoundException e) {
            throw new IllegalStateException("드라이버 클래스 " + className + "를 찾을 수 없습니다. 드라이버 jar를 확인하세요.");
        }
    }

    static Object checkDriver(Map<String, Object> req) throws Exception {
        Driver d = loadDriver(strList(req, "jars"), str(req, "className"));
        return d.getMajorVersion() + "." + d.getMinorVersion();
    }

    static Object download(Map<String, Object> req) throws Exception {
        String url = str(req, "url");
        Path dest = Path.of(str(req, "dest"));
        Files.createDirectories(dest.getParent());
        HttpClient client = HttpClient.newBuilder().followRedirects(HttpClient.Redirect.NORMAL).connectTimeout(Duration.ofSeconds(20)).build();
        HttpRequest r = HttpRequest.newBuilder(URI.create(url)).timeout(Duration.ofMinutes(5)).header("User-Agent", "sqltree-bridge").GET().build();
        Path part = dest.resolveSibling(dest.getFileName() + ".part");
        HttpResponse<Path> resp = client.send(r, HttpResponse.BodyHandlers.ofFile(part));
        if (resp.statusCode() != 200) {
            Files.deleteIfExists(part);
            throw new IllegalStateException("다운로드 실패 (HTTP " + resp.statusCode() + "): " + url);
        }
        Files.move(part, dest, StandardCopyOption.REPLACE_EXISTING);
        return Files.size(dest);
    }

    // ---- connections ----

    @SuppressWarnings("unchecked")
    static void connect(Object id, Map<String, Object> req) {
        String name = str(req, "conn");
        POOL.submit(() -> {
            try {
                Driver d = loadDriver(strList(req, "jars"), str(req, "className"));
                Properties p = new Properties();
                Object props = req.get("props");
                if (props instanceof Map) for (Map.Entry<String, Object> e : ((Map<String, Object>) props).entrySet()) if (e.getValue() != null) p.setProperty(e.getKey(), e.getValue().toString());
                String user = str(req, "user");
                String pw = str(req, "password");
                if (user != null && !user.isEmpty()) p.setProperty("user", user);
                if (pw != null) p.setProperty("password", pw);
                String url = str(req, "url");
                Holder h = new Holder(name, d, url, p);
                Future<Connection> f = POOL.submit(() -> h.open());
                Connection c;
                try {
                    c = f.get(num(req, "timeoutSec", 30), TimeUnit.SECONDS);
                } catch (java.util.concurrent.TimeoutException te) {
                    f.cancel(true);
                    throw new IllegalStateException("접속 시간이 초과되었습니다 (" + num(req, "timeoutSec", 30) + "초). 호스트·포트·방화벽을 확인하세요.");
                } catch (java.util.concurrent.ExecutionException ee) {
                    throw ee.getCause() instanceof Exception ? (Exception) ee.getCause() : ee;
                }
                h.conn = c;
                try {
                    c.setAutoCommit(bool(req, "autoCommit", true));
                } catch (SQLException e) {
                    log("setAutoCommit failed: " + e.getMessage());
                }
                if (bool(req, "readOnly", false)) {
                    try { c.setReadOnly(true); } catch (SQLException e) { log("setReadOnly failed: " + e.getMessage()); }
                }
                String init = str(req, "initSql");
                if (init != null && !init.isBlank()) {
                    try (Statement st = c.createStatement()) { st.execute(init); }
                }
                Holder old = CONNS.put(name, h);
                if (old != null) old.closeAll();
                respond(id, true, h.info(), null);
            } catch (Throwable t) {
                respond(id, false, null, message(t));
            }
        });
    }

    static final class Cursor {
        Statement st;
        ResultSet rs;
        int[] types;
        boolean peeked;
    }

    static final class Holder {
        final String name;
        final Driver driver;
        final String url;
        final Properties props;
        volatile Connection conn;
        volatile Connection metaConn;
        volatile Statement current;
        Cursor cursor;
        final ExecutorService exec;
        final ExecutorService metaExec;

        Holder(String name, Driver driver, String url, Properties props) {
            this.name = name;
            this.driver = driver;
            this.url = url;
            this.props = props;
            this.exec = Executors.newSingleThreadExecutor(r -> { Thread t = new Thread(r, "conn-" + name); t.setDaemon(true); return t; });
            this.metaExec = Executors.newSingleThreadExecutor(r -> { Thread t = new Thread(r, "meta-" + name); t.setDaemon(true); return t; });
        }

        Connection open() throws SQLException {
            Connection c = driver.connect(url, props);
            if (c == null) throw new SQLException("드라이버가 이 JDBC URL을 받아들이지 않습니다: " + url);
            return c;
        }

        Connection meta() throws SQLException {
            Connection m = metaConn;
            if (m != null) {
                try {
                    if (!m.isClosed()) return m;
                } catch (SQLException ignored) {
                }
            }
            m = open();
            try { m.setAutoCommit(true); } catch (SQLException ignored) { }
            try { m.setReadOnly(true); } catch (SQLException ignored) { }
            metaConn = m;
            return m;
        }

        void closeAll() {
            try { closeCursor(); } catch (Exception ignored) { }
            try { if (conn != null) conn.close(); } catch (Exception ignored) { }
            try { if (metaConn != null) metaConn.close(); } catch (Exception ignored) { }
            exec.shutdownNow();
            metaExec.shutdownNow();
        }

        boolean cancel() throws SQLException {
            Statement s = current;
            if (s == null) return false;
            s.cancel();
            return true;
        }

        void closeCursor() {
            Cursor c = cursor;
            cursor = null;
            if (c == null) return;
            try { c.rs.close(); } catch (Exception ignored) { }
            try { c.st.close(); } catch (Exception ignored) { }
        }

        Map<String, Object> info() {
            Map<String, Object> r = new LinkedHashMap<>();
            try {
                DatabaseMetaData md = conn.getMetaData();
                r.put("product", md.getDatabaseProductName());
                r.put("version", md.getDatabaseProductVersion());
                r.put("driver", md.getDriverName() + " " + md.getDriverVersion());
                r.put("user", md.getUserName());
            } catch (Throwable t) {
                r.put("product", "?");
            }
            try { r.put("autoCommit", conn.getAutoCommit()); } catch (Throwable t) { r.put("autoCommit", true); }
            try { r.put("catalog", conn.getCatalog()); } catch (Throwable t) { r.put("catalog", null); }
            try { r.put("schema", conn.getSchema()); } catch (Throwable t) { r.put("schema", null); }
            return r;
        }

        Object execute(Map<String, Object> req) throws Exception {
            closeCursor();
            String sql = str(req, "sql");
            int maxRows = Math.max(1, num(req, "maxRows", 500));
            int timeout = num(req, "timeoutSec", 0);
            // drainRows: read past maxRows and drop the rest, then go on to the next result
            // sets (no cursor kept) — for plans that come after the query's own rows.
            boolean drain = bool(req, "drainRows", false);
            long t0 = System.nanoTime();
            long readNs = 0; // reading rows (the rest of elapsed is running the statement)
            Statement st = conn.createStatement();
            boolean keep = false;
            List<Object> results = new ArrayList<>();
            List<String> warnings = new ArrayList<>();
            try {
                st.setFetchSize(Math.min(maxRows, 1000));
                if (timeout > 0) st.setQueryTimeout(timeout);
                current = st;
                boolean isRs = st.execute(sql);
                int guard = 0;
                while (guard++ < 64) {
                    if (isRs) {
                        ResultSet rs = st.getResultSet();
                        Cursor c = new Cursor();
                        c.st = st;
                        c.rs = rs;
                        Map<String, Object> res = new LinkedHashMap<>();
                        res.put("type", "rows");
                        res.put("columns", columns(rs, c));
                        long r0 = System.nanoTime();
                        boolean more = page(c, maxRows, res);
                        results.add(res);
                        if (more && drain) {
                            while (rs.next()) { }
                            more = false;
                        }
                        readNs += System.nanoTime() - r0;
                        if (more) {
                            cursor = c;
                            keep = true;
                            break;
                        }
                        rs.close();
                    } else {
                        long n = st.getUpdateCount();
                        if (n == -1) break;
                        Map<String, Object> res = new LinkedHashMap<>();
                        res.put("type", "count");
                        res.put("count", n);
                        results.add(res);
                    }
                    isRs = st.getMoreResults();
                }
                SQLWarning w = st.getWarnings();
                while (w != null && warnings.size() < 50) {
                    warnings.add(w.getMessage());
                    w = w.getNextWarning();
                }
            } finally {
                current = null;
                if (!keep) st.close();
            }
            Map<String, Object> r = new LinkedHashMap<>();
            r.put("results", results);
            r.put("warnings", warnings);
            r.put("elapsedMs", (System.nanoTime() - t0) / 1_000_000);
            r.put("readMs", readNs / 1_000_000);
            try { r.put("autoCommit", conn.getAutoCommit()); } catch (Throwable t) { }
            return r;
        }

        /**
         * One read-only statement with typed bind values (reports): params = [{t, v}] where t is
         * text | number | date | datetime | bool | null. Reads up to maxRows; no cursor is kept.
         */
        @SuppressWarnings("unchecked")
        Object query(Map<String, Object> req) throws Exception {
            closeCursor();
            int maxRows = Math.max(1, num(req, "maxRows", 5000));
            int timeout = num(req, "timeoutSec", 0);
            long t0 = System.nanoTime();
            Map<String, Object> res = new LinkedHashMap<>();
            try (PreparedStatement ps = conn.prepareStatement(str(req, "sql"))) {
                current = ps;
                ps.setFetchSize(Math.min(maxRows, 1000));
                ps.setMaxRows(maxRows + 1);
                if (timeout > 0) ps.setQueryTimeout(timeout);
                Object list = req.get("params");
                int k = 1;
                if (list instanceof List) {
                    for (Object o : (List<Object>) list) bind(ps, k++, (Map<String, Object>) o);
                }
                long e0 = System.nanoTime();
                try (ResultSet rs = ps.executeQuery()) {
                    long r0 = System.nanoTime();
                    Cursor c = new Cursor();
                    c.st = ps;
                    c.rs = rs;
                    res.put("columns", columns(rs, c));
                    page(c, maxRows, res);
                    res.put("execMs", (r0 - e0) / 1_000_000);
                    res.put("readMs", (System.nanoTime() - r0) / 1_000_000);
                }
            } finally {
                current = null;
            }
            res.put("elapsedMs", (System.nanoTime() - t0) / 1_000_000);
            return res;
        }

        Object fetch(int maxRows) throws Exception {
            Cursor c = cursor;
            if (c == null) throw new IllegalStateException("더 가져올 결과가 없습니다.");
            long t0 = System.nanoTime();
            Map<String, Object> res = new LinkedHashMap<>();
            current = c.st;
            boolean more;
            try {
                more = page(c, Math.max(1, maxRows), res);
            } finally {
                current = null;
            }
            if (!more) closeCursor();
            res.put("elapsedMs", (System.nanoTime() - t0) / 1_000_000);
            return res;
        }

        Object meta(String op, Map<String, Object> req) throws Exception {
            Connection c = meta();
            DatabaseMetaData md = c.getMetaData();
            String cat = emptyNull(str(req, "catalog"));
            String sch = emptyNull(str(req, "schema"));
            String table = str(req, "table");
            switch (op) {
                case "meta_catalogs": {
                    List<Object> r = new ArrayList<>();
                    try (ResultSet rs = md.getCatalogs()) { while (rs.next()) r.add(rs.getString(1)); }
                    return r;
                }
                case "meta_schemas": {
                    List<Object> r = new ArrayList<>();
                    try (ResultSet rs = cat == null ? md.getSchemas() : md.getSchemas(cat, null)) { while (rs.next()) r.add(rs.getString("TABLE_SCHEM")); }
                    return r;
                }
                case "meta_tables": {
                    List<String> types = strList(req, "types");
                    List<Object> r = new ArrayList<>();
                    try (ResultSet rs = md.getTables(cat, sch, "%", types.isEmpty() ? null : types.toArray(new String[0]))) {
                        while (rs.next()) {
                            Map<String, Object> t = new LinkedHashMap<>();
                            t.put("name", rs.getString("TABLE_NAME"));
                            t.put("type", rs.getString("TABLE_TYPE"));
                            t.put("remarks", rs.getString("REMARKS"));
                            r.add(t);
                        }
                    }
                    return r;
                }
                case "meta_columns": {
                    Map<String, Integer> pk = new LinkedHashMap<>();
                    try (ResultSet rs = md.getPrimaryKeys(cat, sch, table)) { while (rs.next()) pk.put(rs.getString("COLUMN_NAME"), rs.getInt("KEY_SEQ")); } catch (SQLException e) { log("getPrimaryKeys: " + e.getMessage()); }
                    List<Object> r = new ArrayList<>();
                    try (ResultSet rs = md.getColumns(cat, sch, table, "%")) {
                        while (rs.next()) {
                            Map<String, Object> col = new LinkedHashMap<>();
                            String n = rs.getString("COLUMN_NAME");
                            col.put("name", n);
                            col.put("typeName", rs.getString("TYPE_NAME"));
                            col.put("dataType", rs.getInt("DATA_TYPE"));
                            col.put("size", rs.getObject("COLUMN_SIZE") == null ? null : rs.getInt("COLUMN_SIZE"));
                            col.put("decimals", rs.getObject("DECIMAL_DIGITS") == null ? null : rs.getInt("DECIMAL_DIGITS"));
                            col.put("nullable", rs.getInt("NULLABLE") != DatabaseMetaData.columnNoNulls);
                            col.put("default", safe(() -> rs.getString("COLUMN_DEF")));
                            col.put("remarks", rs.getString("REMARKS"));
                            col.put("position", rs.getInt("ORDINAL_POSITION"));
                            col.put("autoIncrement", "YES".equalsIgnoreCase(safe(() -> rs.getString("IS_AUTOINCREMENT"))));
                            col.put("pk", pk.get(n));
                            r.add(col);
                        }
                    }
                    return r;
                }
                case "meta_indexes": {
                    List<Object> r = new ArrayList<>();
                    try (ResultSet rs = md.getIndexInfo(cat, sch, table, false, true)) {
                        while (rs.next()) {
                            String n = rs.getString("INDEX_NAME");
                            if (n == null) continue;
                            Map<String, Object> ix = new LinkedHashMap<>();
                            ix.put("name", n);
                            ix.put("unique", !rs.getBoolean("NON_UNIQUE"));
                            ix.put("column", rs.getString("COLUMN_NAME"));
                            ix.put("position", rs.getInt("ORDINAL_POSITION"));
                            r.add(ix);
                        }
                    }
                    return r;
                }
                case "meta_query": {
                    try (Statement st = c.createStatement()) {
                        int max = Math.max(1, num(req, "maxRows", 1000));
                        st.setMaxRows(max);
                        int timeout = num(req, "timeoutSec", 60);
                        if (timeout > 0) st.setQueryTimeout(timeout);
                        try (ResultSet rs = st.executeQuery(str(req, "sql"))) {
                            Cursor cur = new Cursor();
                            cur.st = st;
                            cur.rs = rs;
                            Map<String, Object> res = new LinkedHashMap<>();
                            res.put("type", "rows");
                            res.put("columns", columns(rs, cur));
                            page(cur, max, res);
                            return res;
                        }
                    }
                }
                default:
                    throw new IllegalArgumentException("unknown op: " + op);
            }
        }
    }

    interface Get {
        String get() throws Exception;
    }

    static String safe(Get g) {
        try { return g.get(); } catch (Throwable t) { return null; }
    }

    static String emptyNull(String s) {
        return s == null || s.isEmpty() ? null : s;
    }

    static List<Object> columns(ResultSet rs, Cursor c) throws SQLException {
        ResultSetMetaData md = rs.getMetaData();
        int n = md.getColumnCount();
        c.types = new int[n];
        List<Object> cols = new ArrayList<>();
        for (int k = 1; k <= n; k++) {
            int t = md.getColumnType(k);
            c.types[k - 1] = t;
            Map<String, Object> col = new LinkedHashMap<>();
            String label = md.getColumnLabel(k);
            col.put("name", label == null || label.isEmpty() ? md.getColumnName(k) : label);
            col.put("typeName", md.getColumnTypeName(k));
            col.put("numeric", isNumeric(t));
            try { col.put("table", emptyNull(md.getTableName(k))); } catch (Throwable ignored) { }
            cols.add(col);
        }
        return cols;
    }

    static boolean isNumeric(int t) {
        switch (t) {
            case Types.TINYINT: case Types.SMALLINT: case Types.INTEGER: case Types.BIGINT:
            case Types.FLOAT: case Types.REAL: case Types.DOUBLE: case Types.NUMERIC: case Types.DECIMAL:
                return true;
            default:
                return false;
        }
    }

    /** Reads up to max rows into res.rows; returns whether more rows remain. */
    static boolean page(Cursor c, int max, Map<String, Object> res) throws SQLException {
        List<Object> rows = new ArrayList<>();
        ResultSet rs = c.rs;
        boolean has = c.peeked || rs.next();
        while (has && rows.size() < max) {
            Object[] row = new Object[c.types.length];
            for (int k = 0; k < row.length; k++) row[k] = cell(rs, k + 1, c.types[k]);
            rows.add(Arrays.asList(row));
            has = rs.next();
        }
        c.peeked = has;
        res.put("rows", rows);
        res.put("hasMore", has);
        return has;
    }

    static final char[] HEX = "0123456789ABCDEF".toCharArray();

    static String hex(byte[] b, long total) {
        int n = (int) Math.min(b.length, 32);
        StringBuilder s = new StringBuilder("0x");
        for (int k = 0; k < n; k++) s.append(HEX[(b[k] >> 4) & 15]).append(HEX[b[k] & 15]);
        if (total > n) s.append("… (").append(total).append(" bytes)");
        return s.toString();
    }

    static void bind(PreparedStatement ps, int k, Map<String, Object> p) throws SQLException {
        String t = String.valueOf(p.get("t"));
        Object v = p.get("v");
        if (v == null || "null".equals(t)) {
            ps.setNull(k, Types.VARCHAR);
            return;
        }
        String s = v.toString();
        switch (t) {
            case "number": ps.setBigDecimal(k, new java.math.BigDecimal(s.trim())); break;
            case "date": ps.setDate(k, java.sql.Date.valueOf(s.trim().substring(0, 10))); break;
            case "datetime": {
                String x = s.trim().replace('T', ' ');
                if (x.length() == 10) x += " 00:00:00";
                else if (x.length() == 16) x += ":00";
                ps.setTimestamp(k, java.sql.Timestamp.valueOf(x));
                break;
            }
            case "bool": ps.setBoolean(k, v instanceof Boolean ? (Boolean) v : Boolean.parseBoolean(s)); break;
            default: ps.setString(k, s);
        }
    }

    static Object cell(ResultSet rs, int k, int type) {
        try {
            switch (type) {
                case Types.BINARY: case Types.VARBINARY: case Types.LONGVARBINARY: {
                    byte[] b = rs.getBytes(k);
                    return b == null ? null : hex(b, b.length);
                }
                case Types.BLOB: {
                    Blob bl = rs.getBlob(k);
                    if (bl == null) return null;
                    long len = bl.length();
                    return hex(bl.getBytes(1, (int) Math.min(len, 32)), len);
                }
                default: {
                    String s = rs.getString(k);
                    if (s != null && s.length() > CELL_MAX) s = s.substring(0, CELL_MAX) + "…(잘림)";
                    return s;
                }
            }
        } catch (Throwable t) {
            return "[읽기 오류: " + message(t) + "]";
        }
    }
}
