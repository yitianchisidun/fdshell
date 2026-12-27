import javax.net.ssl.*;
import java.security.*;
import java.security.cert.*;
import java.net.*;
import java.nio.channels.SocketChannel;
import java.io.*;
import java.util.*;

final class DmSocket extends SocketImpl {
    private Socket socket;
    private InputStream input;
    @Override protected void create(boolean stream) throws IOException {
        if (!stream) throw new IOException();
        socket = SocketChannel.open().socket();
    }
    @Override protected void connect(String host, int p) throws IOException { connect(new InetSocketAddress(host,p),6000); }
    @Override protected void connect(InetAddress host, int p) throws IOException { connect(new InetSocketAddress(host,p),6000); }
    @Override protected void connect(SocketAddress addr, int timeout) throws IOException {
        socket.connect(addr, timeout);
        address=socket.getInetAddress(); port=socket.getPort(); localport=socket.getLocalPort();
    }
    @Override protected void bind(InetAddress addr,int p) throws IOException { socket.bind(new InetSocketAddress(addr,p)); }
    @Override protected InputStream getInputStream() throws IOException {
        if(input==null) input=new DmGreeting(socket.getInputStream());
        return input;
    }
    @Override protected OutputStream getOutputStream() throws IOException { return socket.getOutputStream(); }
    @Override protected int available() throws IOException { return getInputStream().available(); }
    @Override protected void close() throws IOException { if(socket!=null) socket.close(); }
    @Override protected void listen(int n) throws IOException { throw new IOException(); }
    @Override protected void accept(SocketImpl s) throws IOException { throw new IOException(); }
    @Override protected void sendUrgentData(int n) throws IOException { throw new IOException(); }
    @Override public Object getOption(int opt) throws SocketException {
        return switch(opt) {
        case SO_TIMEOUT -> socket.getSoTimeout();
        case SO_KEEPALIVE -> socket.getKeepAlive();
        case TCP_NODELAY -> socket.getTcpNoDelay();
        case SO_RCVBUF -> socket.getReceiveBufferSize();
        case SO_SNDBUF -> socket.getSendBufferSize();
        case SO_BINDADDR -> socket.getLocalAddress();
        case SO_LINGER -> socket.getSoLinger();
        default -> throw new SocketException();
        };
    }
    @Override public void setOption(int opt,Object value) throws SocketException {
        switch(opt) {
        case SO_TIMEOUT -> socket.setSoTimeout((int)value);
        case SO_KEEPALIVE -> socket.setKeepAlive((boolean)value);
        case TCP_NODELAY -> socket.setTcpNoDelay((boolean)value);
        case SO_RCVBUF -> socket.setReceiveBufferSize((int)value);
        case SO_SNDBUF -> socket.setSendBufferSize((int)value);
        case SO_LINGER -> socket.setSoLinger(value instanceof Integer, value instanceof Integer i ? i : 0);
        default -> throw new SocketException();
        }
    }
}
final class DmGreeting extends BufferedInputStream {
    private boolean checked;
    DmGreeting(InputStream input) { super(input); }
    private void check() throws IOException {
        if(checked) return;
        mark(64);
        byte[] greeting=new byte[24];
        for(int n=0;n<greeting.length;) {
            int r=super.read(greeting,n,greeting.length-n);
            if(r<0) throw new EOFException();
            n+=r;
        }
        reset();
        // DM8 JDBC 8.1.5.45 negotiates transport before authenticating.
        // Require the DM hello response (228) and full TLS (1 or 5).
        // Do not deliver a plaintext or authentication-only offer to JDBC.
        if ((greeting[4]&255)!=228 || greeting[5]!=0 ||
                (greeting[20]!=1 && greeting[20]!=5) ||
                greeting[21]!=0 || greeting[22]!=0 || greeting[23]!=0)
            throw new SSLHandshakeException("DM TLS required");
        checked=true;
    }
    @Override public int read() throws IOException { check(); return super.read(); }
    @Override public int read(byte[] b,int off,int len) throws IOException { check(); return super.read(b,off,len); }
}
// Runs only in this connection's private JVM. Keep JDBC's own checks, and
// additionally require a PKIX chain to the supplied CA and an exact SAN.
final class DmProvider extends java.security.Provider {
    DmProvider() {
        super("FdshellDM","1","DM session verification");
        for(String name : List.of("TLS", "TLSv1.2", "TLSv1.3", "SSL"))
            put("SSLContext."+name, DmTls.class.getName());
    }
}
public final class DmTls extends SSLContextSpi implements X509TrustManager {
    private static String expectedHost;
    private static X509TrustManager pkix;
    private static volatile boolean verified;
    private X509TrustManager driver;
    private final SSLContext context;
    public DmTls() throws GeneralSecurityException {
        context=SSLContext.getInstance("TLSv1.2","SunJSSE");
    }
    @SuppressWarnings("deprecation")
    static void install(String host, java.nio.file.Path file, String password) throws Exception {
        KeyStore keys=KeyStore.getInstance(file.toFile(),password.toCharArray());
        X509Certificate ca=(X509Certificate)keys.getCertificate("ca");
        if(ca==null || ca.getBasicConstraints()<0) throw new CertificateException();
        ca.checkValidity();
        KeyStore roots=KeyStore.getInstance(KeyStore.getDefaultType());
        roots.load(null,null);
        roots.setCertificateEntry("ca",ca);
        TrustManagerFactory tm=TrustManagerFactory.getInstance("PKIX");
        tm.init(roots);
        pkix=(X509TrustManager)tm.getTrustManagers()[0];
        expectedHost=host;
        if(Security.insertProviderAt(new DmProvider(),1)!=1) throw new GeneralSecurityException();
        Socket.setSocketImplFactory(DmSocket::new);
    }
    static void requireVerified() throws CertificateException {
        if(!verified) throw new CertificateException();
    }
    @Override protected void engineInit(KeyManager[] keys, TrustManager[] managers, SecureRandom random)
            throws KeyManagementException {
        if(managers!=null) for(TrustManager m:managers) if(m instanceof X509TrustManager x) driver=x;
        context.init(keys,new TrustManager[]{this},random);
    }
    @Override public void checkServerTrusted(X509Certificate[] chain,String type) throws CertificateException {
        if (chain==null || chain.length==0) throw new CertificateException();
        if(driver!=null) driver.checkServerTrusted(chain,type);
        pkix.checkServerTrusted(chain,type);
        chain[0].checkValidity();
        if(!matches(chain[0],expectedHost)) throw new CertificateException();
        verified=true;
    }
    static boolean matches(X509Certificate cert,String host) throws CertificateException {
        var names=cert.getSubjectAlternativeNames();
        if(names==null) return false;
        boolean ip=host.indexOf(':')>=0 || host.matches("[0-9.]+");
        for(var name:names) {
            if(!(name.get(1) instanceof String san)) continue;
            if(ip && name.get(0).equals(7)) {
                try {
                    if(InetAddress.getByName(host).equals(InetAddress.getByName(san))) return true;
                } catch(UnknownHostException e){throw new CertificateException();}
            } else if(!ip && name.get(0).equals(2) && host.equalsIgnoreCase(san)) return true;
        }
        return false;
    }
    @Override public X509Certificate[] getAcceptedIssuers(){return pkix.getAcceptedIssuers();}
    @Override public void checkClientTrusted(X509Certificate[] chain,String auth)throws CertificateException{throw new CertificateException();}
    @Override protected SSLSocketFactory engineGetSocketFactory(){return context.getSocketFactory();}
    @Override protected SSLServerSocketFactory engineGetServerSocketFactory(){throw new UnsupportedOperationException();}
    @Override protected SSLEngine engineCreateSSLEngine(){throw new UnsupportedOperationException();}
    @Override protected SSLEngine engineCreateSSLEngine(String h,int p){throw new UnsupportedOperationException();}
    @Override protected SSLSessionContext engineGetClientSessionContext(){return context.getClientSessionContext();}
    @Override protected SSLSessionContext engineGetServerSessionContext(){throw new UnsupportedOperationException();}
}
