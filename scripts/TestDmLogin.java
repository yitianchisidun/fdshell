import java.io.EOFException;
import java.net.ConnectException;
import java.net.SocketTimeoutException;
import java.sql.SQLException;
import javax.net.ssl.SSLHandshakeException;

/** Exercise login error classification without a password or running server. */
final class TestDmLogin {
    static void check(int expected, Exception error) {
        int actual = DmBridge.loginStatus(error);
        if (actual != expected) throw new AssertionError(actual + " != " + expected);
    }
    public static void main(String[] args) {
        check(4, new SQLException("fixture", "28000", -2501));
        check(3, new SQLException("fixture", "28000", new SSLHandshakeException("fixture")));
        check(2, new SQLException("fixture", "08001", new ConnectException()));
        check(5, new SQLException("fixture", "28000", new SocketTimeoutException()));
        check(6, new SQLException("fixture", "08S01", 6001));
        check(6, new SQLException("fixture", "08006", new EOFException()));
        check(1, new SQLException("Invalid username or password"));
        System.out.println("DM8 login classification: 7 checks passed");
    }
}
