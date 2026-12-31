package io.github.dengjiajun.codexreach;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertTrue;

import android.app.UiAutomation;
import android.content.Context;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.graphics.Bitmap;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.os.SystemClock;
import android.view.accessibility.AccessibilityNodeInfo;
import android.webkit.WebView;
import androidx.test.core.app.ActivityScenario;
import androidx.test.ext.junit.runners.AndroidJUnit4;
import androidx.test.platform.app.InstrumentationRegistry;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.math.BigInteger;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.Locale;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;
import org.json.JSONObject;
import org.junit.Test;
import org.junit.runner.RunWith;

@RunWith(AndroidJUnit4.class)
public class UpdateFlowTest {
    private static final String SERVER = "http://10.0.2.2:4321";

    @Test public void checksUpdateProgressAndPackageIdentity() throws Exception {
        Context context = InstrumentationRegistry.getInstrumentation().getTargetContext();
        try (ActivityScenario<MainActivity> scenario = ActivityScenario.launch(MainActivity.class)) {
            AtomicReference<WebView> view = new AtomicReference<>();
            scenario.onActivity(activity -> view.set(activity.getBridge().getWebView()));
            WebView web = view.get();
            await(web, "document.querySelector('#connect-button')?.disabled===false && !document.querySelector('#connection-view').hidden");
            evaluate(web, "document.querySelector('#server-url').value='" + SERVER + "';"
                + "document.querySelector('#server-key').value='fixture';document.querySelector('#connection-form').requestSubmit();null");
            await(web, "!document.querySelector('#version-panel').hidden && !document.querySelector('#apk-button').hidden");
            assertEquals("true", evaluate(web, "document.querySelector('#server-details').hidden && document.querySelector('#notice').hidden"
                + " && !document.body.innerText.includes('VERSION_MISMATCH') && document.querySelector('#apk-button').textContent==='下载 APK'"));
            evaluate(web, "(() => { const button=document.querySelector('#apk-button');"
                + "const watch=new MutationObserver(()=>{"
                + "if(button.hidden || button.disabled || !document.querySelector('#version-title').textContent.includes('自动续传'))return;"
                + "watch.disconnect();window.retryProgress=document.querySelector('#apk-bar').position;"
                + "button.click();button.click();});"
                + "watch.observe(document.querySelector('#version-panel'),{childList:true,subtree:true});"
                + "button.click();button.click();})();null");
            // The fixture pauses halfway. Wait for visible progress and a painted frame, not the first few bytes.
            await(web, "!document.querySelector('#apk-progress').hidden && document.querySelector('#apk-bar').position>=0.4"
                + " && document.querySelector('#apk-bar').position<1 && document.querySelector('#apk-percent').textContent.includes('%')"
                + " && parseInt(document.querySelector('#apk-percent').textContent,10)>=40"
                + " && parseFloat(document.querySelector('#apk-bytes').textContent)>0");
            evaluate(web, "requestAnimationFrame(()=>requestAnimationFrame(()=>window.progressPainted=true));null");
            await(web, "window.progressPainted && document.querySelector('#apk-bar').position<1");
            screenshot(context, "update");
            await(web, "document.querySelector('#apk-result').textContent.includes('版本或签名不匹配')"
                + " && document.querySelector('#apk-button').textContent==='重新下载'");
            assertEquals("true", evaluate(web, "window.retryProgress>=0.49 && window.retryProgress<=0.5"));
            assertEquals("true", evaluate(web, "!localStorage.getItem('codex-reach-connection')"));
            if ("true".equals(InstrumentationRegistry.getArguments().getString("previous"))) {
                AtomicReference<UpdatesPlugin> plugin = new AtomicReference<>();
                scenario.onActivity(activity -> plugin.set((UpdatesPlugin) activity.getBridge().getPlugin("ReachUpdates").getInstance()));
                verifyPairedDownload(context, plugin.get(), web);
            }
        }
    }

    private static void verifyPairedDownload(Context context, UpdatesPlugin plugin, WebView web) throws Exception {
        PackageManager manager = context.getPackageManager();
        PackageManager.PackageInfoFlags flags = PackageManager.PackageInfoFlags.of(PackageManager.GET_SIGNING_CERTIFICATES);
        File previous = new File(context.getExternalFilesDir(null), "update-baseline.apk");
        PackageInfo installed = manager.getPackageArchiveInfo(previous.getPath(), flags);
        assertNotNull(installed);
        PackageInfo current = manager.getPackageInfo(context.getPackageName(), flags);
        assertTrue(installed.getLongVersionCode() < current.getLongVersionCode());
        File apk = new File(context.getPackageCodePath());
        String expected = sha256(new FileInputStream(apk));
        JSONObject target = new JSONObject().put("url", SERVER).put("key", "fixture")
            .put("version", current.versionName).put("versionCode", current.getLongVersionCode())
            .put("bytes", apk.length()).put("sha256", expected);
        ArrayList<Long> progress = new ArrayList<>();
        Uri uri = plugin.downloadApk(context, installed, target, (received, total, waiting) -> {
            assertEquals(apk.length(), total);
            assertFalse(waiting);
            progress.add(received);
        });
        try {
            assertTrue(progress.size() > 1);
            for (int i = 1; i < progress.size(); i++) assertTrue(progress.get(i) > progress.get(i - 1));
            assertEquals(apk.length(), progress.get(progress.size() - 1).longValue());
            assertEquals(expected, sha256(context.getContentResolver().openInputStream(uri)));
            System.out.println("Verified paired APK in Downloads with previous signing identity and increasing progress");
            requestInstall(web, "0".repeat(64));
            await(web, "window.installResult==='APK_UNAVAILABLE'");
            assertFalse(manager.canRequestPackageInstalls());
            verifyInstaller(context, web, expected, "Settings", "install-permission");
            allowEmulatorInstallRequests(context);
            assertTrue(manager.canRequestPackageInstalls());
            verifyInstaller(context, web, expected, "Update", "install-confirm");
            // The downloaded file is public. Replacing it must invalidate the original action.
            try (OutputStream output = context.getContentResolver().openOutputStream(uri, "wt")) {
                assertNotNull(output);
                output.write(0);
            }
            requestInstall(web, expected);
            await(web, "window.installResult==='APK_UNAVAILABLE'");
        } finally {
            context.getContentResolver().delete(uri, null, null);
            previous.delete();
        }
    }

    private static void requestInstall(WebView web, String digest) throws Exception {
        evaluate(web, "window.installResult='pending';window.Capacitor.Plugins.ReachUpdates.install({sha256:'" + digest
            + "'}).then(()=>window.installResult='closed',e=>window.installResult=e.code||'error');null");
    }

    private static void verifyInstaller(Context context, WebView web, String digest, String action, String name) throws Exception {
        UiAutomation ui = InstrumentationRegistry.getInstrumentation().getUiAutomation();
        requestInstall(web, digest);
        long deadline = SystemClock.elapsedRealtime() + 20_000;
        while (SystemClock.elapsedRealtime() < deadline) {
            AccessibilityNodeInfo root = ui.getRootInActiveWindow();
            if (root != null && String.valueOf(root.getPackageName()).endsWith(".packageinstaller")
                && !root.findAccessibilityNodeInfosByText(action).isEmpty()) {
                for (AccessibilityNodeInfo cancel : root.findAccessibilityNodeInfosByText("Cancel")) {
                    if (!cancel.isClickable()) continue;
                    ui.waitForIdle(300, 5_000);
                    screenshot(context, name);
                    assertTrue(cancel.performAction(AccessibilityNodeInfo.ACTION_CLICK));
                    await(web, "window.installResult==='closed'");
                    return;
                }
            }
            SystemClock.sleep(150);
        }
        throw new AssertionError("Missing system installer action: " + action);
    }

    private static void allowEmulatorInstallRequests(Context context) throws Exception {
        UiAutomation ui = InstrumentationRegistry.getInstrumentation().getUiAutomation();
        String command = "appops set " + context.getPackageName() + " REQUEST_INSTALL_PACKAGES allow";
        try (InputStream input = new ParcelFileDescriptor.AutoCloseInputStream(ui.executeShellCommand(command))) {
            assertEquals(0, input.readAllBytes().length);
        }
    }

    private static void screenshot(Context context, String name) throws Exception {
        Bitmap bitmap = InstrumentationRegistry.getInstrumentation().getUiAutomation().takeScreenshot();
        assertNotNull(bitmap);
        File target = new File(context.getExternalFilesDir(null), "verification-" + name + ".png");
        try (FileOutputStream output = new FileOutputStream(target)) {
            assertTrue(bitmap.compress(Bitmap.CompressFormat.PNG, 100, output));
        } finally { bitmap.recycle(); }
    }

    private static String sha256(InputStream stream) throws Exception {
        MessageDigest digest = MessageDigest.getInstance("SHA-256");
        try (InputStream input = stream) {
            byte[] buffer = new byte[65536];
            int count;
            while ((count = input.read(buffer)) != -1) digest.update(buffer, 0, count);
        }
        return String.format(Locale.ROOT, "%064x", new BigInteger(1, digest.digest()));
    }

    private static void await(WebView web, String condition) throws Exception {
        long deadline = SystemClock.elapsedRealtime() + 30_000;
        while (!"true".equals(evaluate(web, "Boolean(" + condition + ")"))) {
            assertTrue("Timed out waiting for " + condition, SystemClock.elapsedRealtime() < deadline);
            SystemClock.sleep(100);
        }
    }

    private static String evaluate(WebView web, String script) throws Exception {
        CountDownLatch done = new CountDownLatch(1);
        AtomicReference<String> value = new AtomicReference<>();
        InstrumentationRegistry.getInstrumentation().runOnMainSync(() ->
            web.evaluateJavascript(script, result -> { value.set(result); done.countDown(); }));
        assertTrue("WebView evaluation timed out", done.await(10, TimeUnit.SECONDS));
        return value.get();
    }
}
