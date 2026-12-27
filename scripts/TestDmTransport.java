import java.io.*;
import java.util.Arrays;
import javax.net.ssl.SSLHandshakeException;

/** Regression for the DM8 pre-login guard. Uses no database or credentials. */
class TestDmTransport {
    static void check(int type, int mode, int length, boolean allowed) throws Exception {
        byte[] data = new byte[length];
        data[4] = (byte)type;
        data[20] = (byte)mode;
        if (length > 21) data[21] = (byte)(mode >>> 8);
        InputStream chunks = new ByteArrayInputStream(data) {
            public int read(byte[] target, int off, int len) {
                return super.read(target, off, Math.min(len, 3));
            }
        };
        try (var in = new DmGreeting(chunks)) {
            byte[] actual = in.readAllBytes();
            if (!allowed || !Arrays.equals(data, actual)) throw new AssertionError(mode);
        } catch (SSLHandshakeException | EOFException refused) {
            if (allowed) throw refused;
        }
    }
    public static void main(String[] args) throws Exception {
        for (int mode : new int[]{0, 1, 2, 3, 4, 5, 6, 257}) {
            check(228, mode, 100, mode == 1 || mode == 5);
            check(228, mode, 21, false);
            check(229, mode, 100, false);
        }
        System.out.println("DM pre-login guard: 24 checks passed");
    }
}
