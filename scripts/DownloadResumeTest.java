package io.github.dengjiajun.codexreach;

import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.net.InetSocketAddress;
import java.net.URI;
import java.net.URL;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.util.Arrays;
import java.util.HexFormat;
import java.util.List;
import java.util.Random;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.zip.GZIPOutputStream;

/** Exercise the same HTTP and cache code as the APK against a deliberately interrupted origin. */
public final class DownloadResumeTest {
    private static final int CUT = 73123;
    private static final byte[] original = new byte[256 * 1024];
    private static final byte[] replacement = new byte[original.length];
    private static final List<String> ranges = new CopyOnWriteArrayList<>();
    private static volatile byte[] content;
    private static volatile String mode;
    private static String origin;
    private static File cache;

    private static void check(boolean ok, String reason) {
        if (!ok) throw new AssertionError(reason + ", requests: " + ranges);
    }

    private static String hash(byte[] bytes) throws Exception {
        return HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(bytes));
    }

    private static void handle(HttpExchange exchange) throws Exception {
        byte[] bytes = content;
        if (exchange.getRequestMethod().equals("HEAD")) {
            check("download=1".equals(exchange.getRequestURI().getQuery()), "missing save flag");
            exchange.getResponseHeaders().set("Content-Length", Integer.toString(bytes.length));
            exchange.getResponseHeaders().set("X-Reach-Sha256", hash(bytes));
            exchange.sendResponseHeaders(200, -1);
            return;
        }
        String range = exchange.getRequestHeaders().getFirst("Range");
        ranges.add(range == null ? "full" : range);
        boolean apk = exchange.getRequestURI().getPath().endsWith(".apk");
        check(apk == (exchange.getRequestHeaders().getFirst("Authorization") != null), "wrong authorization scope");
        if ("denied".equals(mode)) {
            exchange.sendResponseHeaders(403, -1);
            return;
        }
        boolean gzip = mode.equals("gzip") && range == null;
        if (gzip) {
            check("gzip".equals(exchange.getRequestHeaders().getFirst("Accept-Encoding")), "gzip not requested");
            ByteArrayOutputStream encoded = new ByteArrayOutputStream();
            try (GZIPOutputStream out = new GZIPOutputStream(encoded)) { out.write(bytes); }
            bytes = encoded.toByteArray();
            exchange.getResponseHeaders().set("Content-Encoding", "gzip");
        }
        int start = 0;
        if (range != null && !mode.equals("full")) {
            check("identity".equals(exchange.getRequestHeaders().getFirst("Accept-Encoding")), "compressed range request");
            start = Integer.parseInt(range.substring(6, range.length() - 1));
            int claimed = mode.equals("wrong-range") ? start + 1 : start;
            exchange.getResponseHeaders().set("Content-Range", "bytes " + claimed + "-" + (bytes.length - 1) + "/" + bytes.length);
        }
        exchange.getResponseHeaders().set("Connection", "close");
        int length = bytes.length - start;
        exchange.sendResponseHeaders(start > 0 ? 206 : 200, length == 0 ? -1 : length);
        boolean cut = mode.equals("cut") || gzip || (mode.equals("auto") && ranges.size() == 1);
        if (mode.equals("corrupt")) bytes = replacement;
        exchange.getResponseBody().write(bytes, start, cut ? CUT : length);
        if (cut) exchange.getResponseBody().flush();
    }

    private static File run(ResumableDownload job, boolean apk, String grant) throws Exception {
        URL url = URI.create(origin + (apk ? "/update.apk" : "/reader/" + grant + "/example.bin")).toURL();
        return apk ? job.apk(cache, url, "fixture", original.length, hash(original)) : job.document(cache, url.toString());
    }

    private static void verify(File file, byte[] expected) throws IOException {
        check(Arrays.equals(Files.readAllBytes(file.toPath()), expected), "wrong output bytes");
        Files.delete(file.toPath());
    }

    private static void interrupt(boolean apk) throws Exception {
        mode = "cut";
        ranges.clear();
        ResumableDownload[] ref = new ResumableDownload[1];
        try (ResumableDownload job = new ResumableDownload((received, total, waiting) -> {
            if (waiting) {
                check(received == CUT && total == original.length, "incorrect retained progress");
                ref[0].pause();
            }
        })) {
            ref[0] = job;
            run(job, apk, "first");
            throw new AssertionError("interrupted transfer reported success");
        } catch (ResumableDownload.Failure expected) {
            check(expected.getMessage().contains("暂停"), "unexpected pause error");
        }
        check(ranges.equals(List.of("full")), "unexpected first request");
    }

    private static void automated(boolean apk, String scenario) throws Exception {
        mode = scenario;
        ranges.clear();
        long[] offset = {0};
        try (ResumableDownload job = new ResumableDownload((received, total, waiting) -> {
            if (waiting) {
                check(offset[0] == 0 && received > 0 && received < total, "expected exactly one interruption");
                offset[0] = received;
            }
        })) {
            verify(run(job, apk, "first"), original);
        }
        check(ranges.equals(List.of("full", "bytes=" + offset[0] + "-")), "automatic resume did not use retained bytes");
        System.out.println((apk ? "APK" : "Document") + " " + scenario + " " + ranges);
    }

    private static void manual(boolean apk) throws Exception {
        interrupt(apk);
        mode = "normal";
        try (ResumableDownload job = new ResumableDownload((received, total, waiting) -> {
            check(!waiting && received >= CUT, "lost manual resume progress");
        })) {
            verify(run(job, apk, "reopened"), original);
        }
        check(ranges.equals(List.of("full", "bytes=" + CUT + "-")), "fresh job restarted from zero");
        System.out.println((apk ? "APK" : "Document") + " manual " + ranges);
    }

    private static void retryWhileWaiting() throws Exception {
        ranges.clear();
        mode = "cut";
        ResumableDownload[] ref = new ResumableDownload[1];
        try (ResumableDownload job = new ResumableDownload((received, total, waiting) -> {
            if (!waiting) return;
            check(ranges.size() <= 2 && received == (long) CUT * ranges.size(), "wrong retry offset");
            if (ranges.size() == 2) mode = "normal";
            ref[0].retry();
            ref[0].retry();
        })) {
            ref[0] = job;
            File result = run(job, false, "first");
            reject("normal", "正在下载");
            verify(result, original);
        }
        check(ranges.equals(List.of("full", "bytes=" + CUT + "-", "bytes=" + (2 * CUT) + "-")), "duplicate retry");
        System.out.println("Manual retry during automatic backoff and concurrent save exclusion " + ranges);
    }

    private static ResumableDownload immediate() {
        return new ResumableDownload((received, total, waiting) -> check(!waiting, "unexpected automatic retry"));
    }

    private static void reject(String scenario, String reason) throws Exception {
        mode = scenario;
        try (ResumableDownload job = immediate()) {
            run(job, false, "reopened");
            throw new AssertionError("accepted " + scenario);
        } catch (ResumableDownload.Failure expected) {
            check(expected.getMessage().contains(reason), expected.getMessage());
        }
    }

    private static void exercise() throws Exception {
        content = original;
        automated(true, "auto");
        automated(false, "gzip");
        manual(true);
        manual(false);
        retryWhileWaiting();

        interrupt(false);
        reject("wrong-range", "范围");
        mode = "full";
        try (ResumableDownload job = immediate()) { verify(run(job, false, "reopened"), original); }
        check(ranges.equals(List.of("full", "bytes=" + CUT + "-", "bytes=" + CUT + "-")), "invalid range damaged cache");

        interrupt(false);
        content = replacement;
        mode = "normal";
        try (ResumableDownload job = immediate()) { verify(run(job, false, "reopened"), replacement); }
        check(ranges.equals(List.of("full", "full")), "same-size replacement reused stale bytes");

        content = original;
        reject("denied", "403");
        reject("corrupt", "校验");
        mode = "normal";
        try (ResumableDownload job = immediate()) { verify(run(job, false, "fresh"), original); }
        check(ranges.getLast().equals("full"), "corrupt cache was reused");
        content = new byte[0];
        try (ResumableDownload job = immediate()) { verify(run(job, false, "empty"), content); }
        System.out.println("Range validation, full response, replacement, HTTP failure, hash rejection and empty file passed");
    }

    public static void main(String[] args) throws Exception {
        new Random(101).nextBytes(original);
        new Random(102).nextBytes(replacement);
        cache = Files.createTempDirectory("reach-resume-").toFile();
        HttpServer server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        server.createContext("/", exchange -> {
            try (exchange) { handle(exchange); }
            catch (Exception error) { throw new AssertionError(error); }
        });
        origin = "http://127.0.0.1:" + server.getAddress().getPort();
        server.start();
        try { exercise(); }
        finally {
            server.stop(0);
            Path directory = cache.toPath().resolve("reach-downloads");
            if (Files.isDirectory(directory)) {
                try (var entries = Files.list(directory)) {
                    for (Path file : entries.toList()) Files.delete(file);
                }
            }
            Files.deleteIfExists(directory);
            Files.delete(cache.toPath());
        }
    }
}
