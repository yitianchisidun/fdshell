import java.io.*;
import java.nio.charset.StandardCharsets;
import java.sql.*;
import java.util.HexFormat;
import java.util.Properties;

/** Private length-prefixed pipe. No credentials in arguments, environment or logs. */
public final class DmBridge {
    private static final DataInputStream in = new DataInputStream(new BufferedInputStream(System.in));
    private static final DataOutputStream out = new DataOutputStream(new BufferedOutputStream(System.out));
    private static final int LIMIT = 16 << 20;

    static String read() throws IOException {
        int n = in.readInt();
        if (n == -1) return null;
        if (n < 0 || n > LIMIT) throw new IOException();
        byte[] data = new byte[n];
        in.readFully(data);
        return new String(data, StandardCharsets.UTF_8);
    }
    static void write(String value) throws IOException {
        if (value == null) { out.writeInt(-1); return; }
        byte[] data = value.getBytes(StandardCharsets.UTF_8);
        if (data.length > LIMIT) throw new IOException();
        out.writeInt(data.length);
        out.write(data);
    }
    static String value(ResultSet rs, int i, int type) throws SQLException, IOException {
        switch (type) {
            case Types.BINARY: case Types.VARBINARY: case Types.LONGVARBINARY: case Types.BLOB:
                try (InputStream stream = rs.getBinaryStream(i)) {
                    if (stream == null) return null;
                    byte[] bytes = stream.readNBytes(LIMIT / 2 + 1);
                    if (bytes.length > LIMIT / 2) throw new IOException();
                    return HexFormat.of().formatHex(bytes);
                }
            // The driver preserves the declared fractional precision and time
            // zone in the text value. java.sql.Timestamp loses that metadata.
            default: return rs.getString(i);
        }
    }
    static void process(Connection db, int op) throws SQLException, IOException {
        if (op == 2) db.setAutoCommit(false);
        else if (op == 3) { db.commit(); db.setAutoCommit(true); }
        else if (op == 4) { db.rollback(); db.setAutoCommit(true); }
        else {
            String sql = read();
            int count = in.readInt();
            int[] modes = new int[count];
            String[] params = new String[count];
            for (int i=0;i<count;i++) { modes[i] = in.readByte(); params[i] = read(); }
            try (PreparedStatement ps = db.prepareStatement(sql)) {
                for (int i=0;i<count;i++) {
                    if (params[i] == null) ps.setNull(i+1, Types.NULL);
                    else if (modes[i] == 1) ps.setBytes(i+1, HexFormat.of().parseHex(params[i]));
                    else ps.setString(i+1,params[i]);
                }
                if (op == 0) {
                    int n = ps.executeUpdate();
                    out.writeInt(0); out.writeInt(Math.max(n,0)); return;
                }
                // A rejected query has no result frame yet. Report the SQL error and
                // keep the link usable. After streaming starts a partial frame is fatal.
                ResultSet result = ps.executeQuery();
                try (ResultSet rs = result) {
                    ResultSetMetaData md = rs.getMetaData();
                    int n = md.getColumnCount();
                    if (op == 5) {
                        // Result metadata for a zero-row projection, never table data.
                        out.writeInt(0); out.writeInt(n);
                        for (int i=1;i<=n;i++) {
                            write(md.getColumnName(i));
                            out.writeInt(md.isAutoIncrement(i) ? 1 : 0);
                        }
                        return;
                    }
                    int[] types = new int[n];
                    out.writeInt(0); out.writeInt(n);
                    for (int i=0;i<n;i++) {
                        write(md.getColumnLabel(i+1)); write(md.getColumnTypeName(i+1));
                        types[i] = md.getColumnType(i+1);
                    }
                    while (rs.next()) {
                        out.writeByte(1);
                        for (int i=0;i<n;i++) write(value(rs,i+1,types[i]));
                    }
                    out.writeByte(0); return;
                } catch (SQLException e) { throw new IOException(); }
            }
        }
        out.writeInt(0);
    }
    // Only small protocol codes cross the pipe. JDBC messages can include
    // connection parameters. Do not parse localized messages or print them.
    static int loginStatus(Exception error) {
        int fallback = 1;
        Throwable cause = error;
        for (int i = 0; cause != null && i < 12; i++, cause = cause.getCause()) {
            if (cause instanceof javax.net.ssl.SSLException ||
                cause instanceof java.security.cert.CertificateException) return 3;
            if (cause instanceof java.net.ConnectException ||
                cause instanceof java.net.NoRouteToHostException ||
                cause instanceof java.net.UnknownHostException) return 2;
            if (cause instanceof java.net.SocketTimeoutException ||
                cause instanceof SQLTimeoutException) return 5;
            if (cause instanceof java.net.SocketException || cause instanceof EOFException)
                fallback = 6;
            if (cause instanceof SQLException sql) {
                String state = sql.getSQLState();
                // An outer authorization error may wrap an interrupted login.
                // Inspect the transport cause before suggesting a password change.
                if (state != null && state.startsWith("08")) fallback = 6;
                else if (fallback == 1 && ("28000".equals(state) || "28P01".equals(state) ||
                    sql.getErrorCode() == -2501)) fallback = 4;
            }
        }
        return fallback;
    }
    public static void main(String[] args) {
        boolean connecting = true;
        System.setOut(new PrintStream(OutputStream.nullOutputStream()));
        try {
            Class.forName("dm.jdbc.driver.DmDriver");
            out.writeInt(18); out.flush();
            String url = read();
            Properties auth = new Properties();
            auth.setProperty("user",read()); auth.setProperty("password",read());
            auth.setProperty("connectTimeout","6000"); auth.setProperty("socketTimeout","60000");
            String host=read();
            if (host!=null) {
                var store=java.nio.file.Path.of(read());
                String password=read();
                try { DmTls.install(host,store,password); }
                catch (Exception e) { out.writeInt(3); out.flush(); return; }
                auth.setProperty("sslFilesPath",store.getParent().toString());
                auth.setProperty("sslKeystorePass",password);
                auth.setProperty("sslProtocol","TLSv1.2");
            }
            try (Connection db = DriverManager.getConnection(url,auth)) {
                if (host!=null) DmTls.requireVerified();
                connecting = false;
                out.writeInt(0); out.flush();
                while (true) {
                    int op = in.read();
                    if (op < 0) return;
                    try { process(db,op); }
                    catch (SQLException e) { out.writeInt(e.getErrorCode()==0 ? -1 : e.getErrorCode()); }
                    out.flush();
                }
            }
        } catch (Exception e) {
            if (connecting) {
                try { out.writeInt(loginStatus(e)); out.flush(); }
                catch (IOException ignored) {}
            }
            System.exit(1);
        }
    }
}
