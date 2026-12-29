package io.github.dengjiajun.codexreach;

import android.app.DownloadManager;
import android.content.ActivityNotFoundException;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.provider.MediaStore;
import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.math.BigInteger;
import java.net.HttpURLConnection;
import java.net.URL;
import java.security.MessageDigest;
import java.util.Arrays;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.function.LongConsumer;
import org.json.JSONObject;

@CapacitorPlugin(name = "ReachUpdates")
public class UpdatesPlugin extends Plugin {
    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private static final PackageManager.PackageInfoFlags SIGNING =
        PackageManager.PackageInfoFlags.of(PackageManager.GET_SIGNING_CERTIFICATES);

    private static class UpdateError extends IOException {
        UpdateError(String message) { super(message); }
    }

    @PluginMethod public void download(PluginCall call) {
        worker.execute(() -> {
            try {
                Context context = getContext();
                PackageInfo installed = context.getPackageManager().getPackageInfo(context.getPackageName(), SIGNING);
                downloadApk(context, installed, call.getData(), received ->
                    notifyListeners("progress", new JSObject().put("received", received)));
                call.resolve();
            } catch (UpdateError error) {
                call.reject(error.getMessage());
            } catch (Exception error) {
                call.reject("下载未完成，请检查电脑连接和手机剩余空间。");
            }
        });
    }

    static Uri downloadApk(Context context, PackageInfo installed, JSONObject target, LongConsumer progress) throws Exception {
        String version = target.getString("version");
        long versionCode = target.getLong("versionCode");
        long size = target.getLong("bytes");
        URL origin = new URL(target.getString("url"));
        if (!version.matches("\\d+\\.\\d+\\.\\d+(?:-preview)?") || size <= 0 || versionCode <= installed.getLongVersionCode()
            || !(origin.getProtocol().equals("http") || origin.getProtocol().equals("https")) || origin.getUserInfo() != null) {
            throw new UpdateError("更新信息无效，请重新连接电脑。");
        }
        URL url = new URL(origin, "/api/" + version + "/android.apk");
        File temporary = File.createTempFile("reach-update-", ".apk", context.getCacheDir());
        try {
            fetch(url, target.getString("key"), size, target.getString("sha256"), temporary, progress);
            PackageInfo candidate = context.getPackageManager().getPackageArchiveInfo(temporary.getPath(), SIGNING);
            if (candidate == null || !installed.packageName.equals(candidate.packageName)
                || !version.equals(candidate.versionName) || versionCode != candidate.getLongVersionCode()
                || candidate.signingInfo == null || installed.signingInfo == null
                || !Arrays.equals(installed.signingInfo.getApkContentsSigners(), candidate.signingInfo.getApkContentsSigners())) {
                throw new UpdateError("安装包版本或签名不匹配，未保存。请检查电脑端安装包。");
            }
            return save(context.getContentResolver(), temporary, "Codex-Reach-" + version + ".apk");
        } finally {
            temporary.delete();
        }
    }

    private static void fetch(URL url, String key, long size, String expected, File file, LongConsumer progress) throws Exception {
        HttpURLConnection connection = (HttpURLConnection) url.openConnection();
        connection.setInstanceFollowRedirects(false);
        connection.setConnectTimeout(8000);
        connection.setReadTimeout(25000);
        connection.setRequestProperty("Authorization", "Bearer " + key);
        connection.setRequestProperty("Accept-Encoding", "identity");
        try {
            if (connection.getResponseCode() != HttpURLConnection.HTTP_OK) {
                throw new UpdateError("无法获取配套安装包，请重新连接电脑。");
            }
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            long received = 0;
            long lastPercent = -1;
            try (InputStream input = connection.getInputStream(); OutputStream output = new FileOutputStream(file)) {
                byte[] buffer = new byte[65536];
                int count;
                while ((count = input.read(buffer)) != -1) {
                    received += count;
                    if (received > size) throw new UpdateError("安装包大小不匹配，未保存。");
                    output.write(buffer, 0, count);
                    digest.update(buffer, 0, count);
                    long percent = received * 100 / size;
                    if (percent != lastPercent) {
                        progress.accept(received);
                        lastPercent = percent;
                    }
                }
            }
            String actual = String.format(Locale.ROOT, "%064x", new BigInteger(1, digest.digest()));
            if (received != size || !expected.equals(actual)) throw new UpdateError("安装包校验失败，未保存。");
        } finally {
            connection.disconnect();
        }
    }

    private static Uri save(ContentResolver resolver, File file, String name) throws IOException {
        ContentValues values = new ContentValues();
        values.put(MediaStore.Downloads.DISPLAY_NAME, name);
        values.put(MediaStore.Downloads.MIME_TYPE, "application/vnd.android.package-archive");
        values.put(MediaStore.Downloads.IS_PENDING, 1);
        Uri uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
        if (uri == null) throw new UpdateError("无法创建下载文件。");
        try {
            try (InputStream input = new FileInputStream(file); OutputStream output = resolver.openOutputStream(uri)) {
                if (output == null) throw new UpdateError("无法写入下载目录。");
                input.transferTo(output);
            }
            values.clear();
            values.put(MediaStore.Downloads.IS_PENDING, 0);
            if (resolver.update(uri, values, null, null) != 1) throw new UpdateError("无法保存安装包。");
            return uri;
        } catch (IOException | RuntimeException error) {
            resolver.delete(uri, null, null);
            throw error;
        }
    }

    @PluginMethod public void openDownloads(PluginCall call) {
        try {
            getActivity().startActivity(new Intent(DownloadManager.ACTION_VIEW_DOWNLOADS));
            call.resolve();
        } catch (ActivityNotFoundException error) {
            call.reject("请从文件管理器打开下载目录。");
        }
    }

    @Override protected void handleOnDestroy() { worker.shutdown(); }
}
