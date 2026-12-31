package io.github.dengjiajun.codexreach;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.math.BigInteger;
import java.net.HttpURLConnection;
import java.net.URI;
import java.net.URL;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.Locale;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.TimeUnit;
import java.util.zip.GZIPInputStream;
import java.util.zip.ZipException;

/** One transfer, including automatic reconnects. Keep the cache entry reserved until publication. */
final class ResumableDownload implements AutoCloseable {
    interface Progress {
        void update(long received, long total, boolean waiting);
    }

    static final class Failure extends IOException {
        Failure(String message) { super(message); }
    }

    private record Source(long size, String sha256) {}
    private static final Set<File> active = ConcurrentHashMap.newKeySet();
    private final Progress progress;
    private File partial;
    private volatile boolean paused;
    private boolean retryNow;
    private long received;
    private long total;

    ResumableDownload(Progress progress) { this.progress = progress; }

    synchronized void retry() {
        retryNow = true;
        notifyAll();
    }

    synchronized void pause() {
        paused = true;
        notifyAll();
    }

    private void checkPaused() throws Failure {
        if (paused || Thread.currentThread().isInterrupted()) throw new Failure("已暂停下载");
    }

    private synchronized void awaitRetry(int seconds) throws InterruptedException, Failure {
        checkPaused();
        progress.update(received, total, true);
        if (!retryNow && !paused) wait(seconds * 1000L);
        retryNow = false;
        checkPaused();
    }

    File apk(File cache, URL url, String key, long size, String sha256) throws Exception {
        return fetch(cache, url, key, new Source(size, sha256));
    }

    File document(File cache, String address) throws Exception {
        URL url = URI.create(address + "?download=1").toURL();
        if (!url.getProtocol().equals("http") && !url.getProtocol().equals("https")) {
            throw new Failure("文件地址协议不受支持");
        }
        return fetch(cache, url, null, null);
    }

    private void reserve(File file) throws Failure {
        close();
        if (!active.add(file)) throw new Failure("此文件正在下载中。");
        partial = file;
        // Only evict abandoned downloads. A retry of this exact file can still use its bytes.
        long cutoff = System.currentTimeMillis() - TimeUnit.DAYS.toMillis(7);
        File[] stale = file.getParentFile().listFiles(entry -> entry.lastModified() < cutoff);
        if (stale != null) for (File entry : stale) {
            if (active.add(entry)) {
                try { entry.delete(); }
                finally { active.remove(entry); }
            }
        }
    }

    private File fetch(File cache, URL url, String key, Source apk) throws Exception {
        File directory = new File(cache, "reach-downloads");
        if (!directory.mkdirs() && !directory.isDirectory()) throw new Failure("无法创建下载缓存，请检查手机剩余空间。");
        int delay = 1;
        while (true) {
            checkPaused();
            long before = received;
            try {
                Source source = apk != null ? apk : inspect(url);
                if (source.size < 0 || source.sha256 == null || !source.sha256.matches("[a-f0-9]{64}")) {
                    throw new Failure("无法确认下载文件的大小和校验值，请重新连接电脑。");
                }
                File file = new File(directory, source.sha256 + (apk != null ? ".apk" : ".part"));
                boolean opened = !file.equals(partial);
                if (opened) reserve(file);
                total = source.size;
                received = partial.length();
                if (received > total) {
                    partial.delete();
                    received = 0;
                }
                // Display a saved offset immediately. Keep the waiting state during failed reconnects.
                if (opened || received == total) progress.update(received, total, false);
                if (!partial.isFile() || received < total) transfer(url, key);
                checkPaused();
                String actual;
                try (InputStream input = new FileInputStream(partial)) { actual = sha256(input); }
                checkPaused();
                if (partial.length() != total || !source.sha256.equals(actual)) {
                    partial.delete();
                    throw new Failure(apk != null ? "安装包校验失败，未保存。" : "文件已变化或校验失败，请重新下载。");
                }
                return partial;
            } catch (Disconnected interrupted) {
                if (received > before) delay = 1;
                awaitRetry(delay);
                delay = Math.min(delay * 2, 15);
            }
        }
    }

    // Only network operations raise Disconnected. Never loop on a storage or validation error.
    private static final class Disconnected extends IOException {}

    private static HttpURLConnection connection(URL url) throws IOException {
        HttpURLConnection request = (HttpURLConnection) url.openConnection();
        request.setInstanceFollowRedirects(false);
        request.setUseCaches(false);
        request.setConnectTimeout(8000);
        request.setReadTimeout(25000);
        return request;
    }

    private static int status(HttpURLConnection connection) throws IOException {
        try {
            return connection.getResponseCode();
        } catch (javax.net.ssl.SSLHandshakeException | javax.net.ssl.SSLPeerUnverifiedException invalid) {
            throw new Failure("无法验证下载连接，请检查电脑连接。");
        } catch (IOException unavailable) {
            throw new Disconnected();
        }
    }

    private static Source inspect(URL url) throws IOException {
        HttpURLConnection head = connection(url);
        head.setRequestMethod("HEAD");
        head.setRequestProperty("Accept-Encoding", "identity");
        try {
            int code = status(head);
            if (code != 200) throw new Failure("无法读取文件信息，请重新打开文件。HTTP " + code);
            return new Source(head.getContentLengthLong(), head.getHeaderField("X-Reach-Sha256"));
        } finally { head.disconnect(); }
    }

    private void transfer(URL url, String key) throws IOException {
        HttpURLConnection request = connection(url);
        if (key != null) request.setRequestProperty("Authorization", "Bearer " + key);
        // The cache always contains original bytes, even after a partial gzip response.
        boolean allowGzip = key == null && received == 0;
        request.setRequestProperty("Accept-Encoding", allowGzip ? "gzip" : "identity");
        if (received > 0) request.setRequestProperty("Range", "bytes=" + received + "-");
        try {
            int code = status(request);
            String encoding = request.getContentEncoding();
            boolean gzip = allowGzip && "gzip".equalsIgnoreCase(encoding);
            if (encoding != null && !"identity".equalsIgnoreCase(encoding) && !gzip) {
                throw new Failure("下载编码与请求不匹配，未保存。");
            }
            if (code == 206) {
                String range = "bytes " + received + "-" + (total - 1) + "/" + total;
                if (received == 0 || gzip || !range.equals(request.getHeaderField("Content-Range"))) {
                    throw new Failure("服务器返回的文件范围不匹配，未追加数据。");
                }
            } else if (code == 200) {
                // A full response starts at byte zero and must never be appended.
                received = 0;
            } else {
                throw new Failure(key != null ? "无法获取配套安装包，请重新连接电脑。" : "文件读取失败，HTTP " + code);
            }
            if (!gzip && request.getContentLengthLong() >= 0 && request.getContentLengthLong() != total - received) {
                throw new Failure("下载大小不匹配，请重新打开文件。");
            }
            checkPaused();
            try (InputStream input = body(request, gzip);
                 FileOutputStream output = new FileOutputStream(partial, received > 0)) {
                byte[] buffer = new byte[65536];
                long lastPercent = -1;
                while (true) {
                    checkPaused();
                    int count;
                    try { count = input.read(buffer); }
                    catch (ZipException invalid) { throw new Failure("文件解压失败，请重新下载。"); }
                    catch (IOException interrupted) { throw new Disconnected(); }
                    if (count == -1) break;
                    if (count > total - received) throw new Failure("下载内容超出文件大小，未保存。");
                    output.write(buffer, 0, count);
                    received += count;
                    long percent = received * 100 / total;
                    if (percent != lastPercent) {
                        progress.update(received, total, false);
                        lastPercent = percent;
                    }
                }
                if (received != total) throw new Disconnected();
            }
        } finally { request.disconnect(); }
    }

    private static InputStream body(HttpURLConnection request, boolean gzip) throws IOException {
        try {
            InputStream stream = request.getInputStream();
            return gzip ? new GZIPInputStream(stream) : stream;
        } catch (ZipException invalid) {
            throw new Failure("文件解压失败，请重新下载。");
        } catch (IOException interrupted) {
            throw new Disconnected();
        }
    }

    static String sha256(InputStream input) throws IOException, NoSuchAlgorithmException {
        MessageDigest digest = MessageDigest.getInstance("SHA-256");
        byte[] buffer = new byte[65536];
        int count;
        while ((count = input.read(buffer)) != -1) digest.update(buffer, 0, count);
        return String.format(Locale.ROOT, "%064x", new BigInteger(1, digest.digest()));
    }

    @Override public void close() {
        if (partial != null) active.remove(partial);
        partial = null;
    }
}
