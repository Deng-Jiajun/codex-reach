package io.github.dengjiajun.codexreach;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

import android.graphics.Bitmap;
import android.os.SystemClock;
import android.view.MotionEvent;
import android.view.KeyEvent;
import android.view.ViewConfiguration;
import android.view.WindowInsets;
import android.webkit.WebView;
import androidx.test.core.app.ActivityScenario;
import androidx.test.ext.junit.runners.AndroidJUnit4;
import androidx.test.platform.app.InstrumentationRegistry;
import java.io.File;
import java.io.FileOutputStream;
import java.net.HttpURLConnection;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;
import org.json.JSONArray;
import org.json.JSONObject;
import org.junit.Test;
import org.junit.runner.RunWith;

@RunWith(AndroidJUnit4.class)
public class OrganizationFlowTest {
    private static final String SOURCE_ID = "fixture-organization";
    private static final String QUOTED_DRAFT = "原有手机草稿";
    private static final String SYNTHETIC_PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGOQS9nyHwAEEAI26XT+MQAAAABJRU5ErkJggg==";

    @Test
    public void organizesThreadsAndRetainsAttachmentDrafts() throws Exception {
        String stage = InstrumentationRegistry.getArguments().getString("stage", "organization");
        if (stage.equals("organization")) control("organization-reset");
        try (ActivityScenario<MainActivity> scenario = ActivityScenario.launch(MainActivity.class)) {
            AtomicReference<WebView> view = new AtomicReference<>();
            scenario.onActivity(activity -> view.set(activity.getBridge().getWebView()));
            WebView webView = view.get();
            connectIfNeeded(webView);
            if (stage.equals("organization")) {
                verifyThreadNavigation(webView);
                openThread(webView, SOURCE_ID, "组织与附件验证");
                verifyProcessGroup(webView);
                verifyPin(webView);
                verifyQuoteAndAttachments(webView);
            } else {
                assertEquals("organization-persist", stage);
                verifyPersistedDraftAndSend(webView);
            }
            InstrumentationRegistry.getInstrumentation().getUiAutomation().waitForIdle(500, 10_000);
            captureScreenshot(stage);
        }
    }

    private void connectIfNeeded(WebView webView) throws Exception {
        await(webView, "document.querySelector('#connect-button')?.disabled===false || document.querySelector('.app-header [data-connection-status]').textContent==='已连接'");
        if (evaluate(webView, "!localStorage.getItem('codex-reach-connection')").equals("true")) {
            evaluate(webView, "document.querySelector('#server-url').value='http://10.0.2.2:4320'; document.querySelector('#server-key').value='fixture-access'; document.querySelector('#connection-form').requestSubmit(); null");
        }
        await(webView, "document.querySelector('.app-header [data-connection-status]').textContent==='已连接'");
    }

    private void openThread(WebView webView, String id, String title) throws Exception {
        if (evaluate(webView, "!document.querySelector('#chat-view').hidden").equals("true")) {
            evaluate(webView, "document.querySelector('#back-button').click(); null");
        }
        String row = "document.querySelector('[data-thread-id=\"" + id + "\"]')";
        await(webView, "!document.querySelector('#inbox-view').hidden && document.querySelector('#refresh-indicator').getAttribute('aria-busy')!=='true' && Boolean(" + row + ")");
        evaluate(webView, row + ".click(); null");
        await(webView, "!document.querySelector('#chat-view').hidden && document.querySelector('#chat-title').textContent===" + JSONObject.quote(title) + " && document.querySelector('#messages').textContent.includes('QUOTE_SOURCE_LINE') && document.querySelector('#chat-state').dataset.status==='idle' && document.querySelector('#chat-state').hidden");
    }

    private void verifyProcessGroup(WebView webView) throws Exception {
        assertEquals("true", evaluate(webView, "document.querySelectorAll('.turn-process').length===1 && !document.querySelector('.turn-process').open"));
        assertEquals("true", evaluate(webView, "!document.querySelector('[data-message-id=\"organization-answer\"]').closest('.turn-process')"));
        evaluate(webView, "document.querySelector('.turn-process > summary').click(); null");
        assertEquals("true", evaluate(webView, "document.querySelector('.turn-process').open && document.querySelector('.turn-process [data-message-id=\"organization-progress\"]')!==null"));
        assertEquals("true", evaluate(webView, "document.querySelectorAll('.process-records[data-kind=tool]').length===1 && document.querySelectorAll('.process-records[data-kind=reasoning]').length===1 && [...document.querySelectorAll('.process-records')].every(group=>!group.open && group.querySelector('summary').textContent.includes('（2）'))"));
        evaluate(webView, "document.querySelector('.process-records[data-kind=tool] > summary').click(); document.querySelector('.process-records[data-kind=reasoning] > summary').click(); null");
        SystemClock.sleep(700);
        assertEquals("true", evaluate(webView, "[...document.querySelectorAll('.process-records')].every(group=>group.open && group.querySelectorAll('.record-messages > .message').length===2 && !group.querySelector('.message details'))"));
        evaluate(webView, "document.querySelector('.turn-process > summary').click(); null");
    }

    private void verifyThreadNavigation(WebView webView) throws Exception {
        String source = "11111111-1111-4111-8111-111111111111";
        String child = "22222222-2222-4222-8222-222222222222";
        String link = ".thread-link[data-thread-id='" + child + "']";
        openThread(webView, source, "新对话来源验证");
        setComposer(webView, "来源草稿");
        await(webView, "document.querySelector('.thread-link')?.textContent.includes('新建对话跳转验证') && document.querySelector('#history-status').hidden");
        InstrumentationRegistry.getInstrumentation().getUiAutomation().waitForIdle(500, 10_000);
        evaluate(webView, "document.querySelector('.thread-link').scrollIntoView({block:'center'}); null");
        await(webView, "document.hasFocus() && (()=>{const node=document.querySelector(" + JSONObject.quote(link) + ");"
            + "const r=node.getBoundingClientRect();return node.contains(document.elementFromPoint(r.left+r.width/2,r.top+r.height/2))})()");
        double previousTop = Double.parseDouble(evaluate(webView, "document.querySelector('#messages-scroll').scrollTop"));
        pressElement(webView, link, false);
        await(webView, "document.querySelector('#chat-title').textContent==='新建对话跳转验证' && !document.querySelector('#source-thread').hidden && document.querySelector('#history-status').hidden");
        assertEquals("true", evaluate(webView, "document.querySelector('#source-thread').textContent.includes('来自：新对话来源验证') && document.querySelector('#source-thread').getBoundingClientRect().height>=48"));
        setComposer(webView, "子对话草稿");
        InstrumentationRegistry.getInstrumentation().sendKeyDownUpSync(KeyEvent.KEYCODE_BACK);
        await(webView, "document.querySelector('#chat-title').textContent==='新对话来源验证' && document.querySelector('#history-status').hidden");
        assertComposer(webView, "来源草稿");
        double restoredTop = Double.parseDouble(evaluate(webView, "document.querySelector('#messages-scroll').scrollTop"));
        assertTrue("Cross-chat back restores reading position", Math.abs(previousTop - restoredTop) < 3);
        pressElement(webView, link, false);
        await(webView, "document.querySelector('#chat-title').textContent==='新建对话跳转验证' && !document.querySelector('#source-thread').hidden");
        assertComposer(webView, "子对话草稿");
        pressElement(webView, "#source-thread", false);
        await(webView, "document.querySelector('#chat-title').textContent==='新对话来源验证' && Boolean(document.querySelector('[data-message-id=navigation-create-tool].search-highlight'))");
        pressElement(webView, "#back-button", false);
        await(webView, "document.querySelector('#chat-title').textContent==='新建对话跳转验证'");
        assertComposer(webView, "子对话草稿");
        pressElement(webView, "#back-button", false);
        await(webView, "document.querySelector('#chat-title').textContent==='新对话来源验证'");
        pressElement(webView, "#back-button", false);
        await(webView, "!document.querySelector('#inbox-view').hidden && document.querySelector('#refresh-indicator').getAttribute('aria-busy')!=='true'");
        evaluate(webView, "document.querySelector('#inbox-view [data-thread-id=\"" + child + "\"]').click(); null");
        await(webView, "document.querySelector('#chat-title').textContent==='新建对话跳转验证' && !document.querySelector('#source-thread').hidden");
        assertComposer(webView, "子对话草稿");
        pressElement(webView, "#source-thread", false);
        await(webView, "Boolean(document.querySelector('[data-message-id=navigation-create-tool].search-highlight'))");
        assertEquals("Source creation is visible after loading older history", "true", evaluate(webView, "(()=>{const n=document.querySelector('[data-message-id=navigation-create-tool]');const r=n.getBoundingClientRect();const s=document.querySelector('#messages-scroll').getBoundingClientRect();return r.height>0&&r.top>=s.top&&r.bottom<=s.bottom})()"));
        captureScreenshot("thread-navigation");
        pressElement(webView, "#back-button", false);
        await(webView, "document.querySelector('#chat-title').textContent==='新建对话跳转验证'");
        assertComposer(webView, "子对话草稿");
    }

    private void verifyPin(WebView webView) throws Exception {
        assertEquals("true", evaluate(webView, "document.querySelector('#chat-pinned').hidden"));
        evaluate(webView, "document.querySelector('#chat-menu-button').click(); null");
        clickNamedButton(webView, "document.querySelector('.menu-dialog[open] .menu-actions')", "置顶");
        await(webView, "!document.querySelector('#chat-pinned').hidden && !document.querySelector('.menu-dialog')");
        evaluate(webView, "document.querySelector('#back-button').click(); null");
        await(webView, "document.querySelector('#refresh-indicator').getAttribute('aria-busy')!=='true' && document.querySelector('#refresh-indicator').getBoundingClientRect().height<1 && Boolean(document.querySelector('[data-thread-id=fixture-organization] .static-pin'))");
        evaluate(webView, "document.querySelector('[data-thread-id=fixture-organization]').scrollIntoView({block:'center'}); null");
        assertEquals("Long-press target must be visible", "true", evaluate(webView, "(()=>{const row=document.querySelector('[data-thread-id=fixture-organization]');const r=row.getBoundingClientRect();return row.contains(document.elementFromPoint(r.left+24,r.top+12))})()"));
        pressElement(webView, "[data-thread-id=fixture-organization]", true);
        await(webView, "Boolean(document.querySelector('.menu-dialog'))");
        clickNamedButton(webView, "document.querySelector('.menu-dialog[open] .menu-actions')", "取消置顶");
        await(webView, "!document.querySelector('.menu-dialog') && !document.querySelector('[data-thread-id=fixture-organization] .static-pin')");
        assertEquals("false", evaluate(webView, "document.querySelector('#inbox-view').hidden"));
        JSONArray pins = stats().getJSONArray("pinRequests");
        assertEquals(2, pins.length());
        assertTrue(pins.getJSONObject(0).getBoolean("pinned"));
        assertEquals(false, pins.getJSONObject(1).getBoolean("pinned"));
        openThread(webView, SOURCE_ID, "组织与附件验证");
        assertEquals("true", evaluate(webView, "document.querySelector('#chat-pinned').hidden"));
        assertEquals("true", evaluate(webView, "!document.querySelector('#chat-actions-button') && !document.body.textContent.includes('创建完整历史分支')"));
    }

    private void verifyQuoteAndAttachments(WebView webView) throws Exception {
        setComposer(webView, "原有手机草稿");
        assertEquals("true", evaluate(webView, "document.querySelectorAll('.quote-message').length===0 && document.querySelector('#selection-toolbar').hidden"));
        String source = "[data-message-id=\"organization-answer\"] .message-content";
        evaluate(webView, "document.querySelector(" + JSONObject.quote(source) + ").scrollIntoView({block:'center'}); null");
        pressElement(webView, source, true);
        await(webView, "!document.querySelector('#selection-toolbar').hidden");
        captureScreenshot("selection-popover");
        pressElement(webView, "#selection-toolbar button", false);
        await(webView, "document.querySelector('#annotation-dialog')?.open");
        assertEquals("true", evaluate(webView, "Boolean(document.querySelector('#annotation-dialog [data-excerpt]').textContent.trim()) && !document.querySelector('#annotation-dialog .annotation-source').open"));
        evaluate(webView, "document.querySelector('#annotation-dialog [data-back]').click(); null");
        evaluate(webView, "(()=>{const content=document.querySelector(" + JSONObject.quote(source) + "); const range=document.createRange(); range.setStart(content.firstChild.firstChild,0); range.setEnd(content.firstChild.firstChild,17); const selected=window.getSelection(); selected.removeAllRanges(); selected.addRange(range)})(); null");
        await(webView, "!document.querySelector('#selection-toolbar').hidden");
        evaluate(webView, "document.querySelector('#selection-toolbar button').click(); null");
        await(webView, "document.querySelector('#annotation-dialog')?.open");
        assertEquals("true", evaluate(webView, "document.querySelector('#annotation-dialog [data-excerpt]').textContent==='QUOTE_SOURCE_LINE' && !document.querySelector('#annotation-dialog [data-add]').disabled && document.querySelector('#message-input').value==='原有手机草稿'"));
        evaluate(webView, "document.querySelector('#annotation-dialog [data-comment]').value='只针对这一段核查'; document.querySelector('#annotation-dialog [data-add]').click(); null");
        await(webView, "!document.querySelector('#annotation-dialog') && document.querySelectorAll('#selected-annotations .annotation-card').length===1");
        assertEquals("true", evaluate(webView, "document.querySelector('#selected-annotations').textContent.includes('QUOTE_SOURCE_LINE') && document.querySelector('#selected-annotations').textContent.includes('只针对这一段核查')"));
        assertComposer(webView, QUOTED_DRAFT);
        assertEquals("true", evaluate(webView, "document.querySelectorAll('#selected-annotations .annotation-card').length===1"));
        assertEquals(0, stats().getInt("sendPosts"));

        evaluate(webView, "document.querySelector('[data-message-id=\"organization-user\"] .attachment-image-button').click(); null");
        verifyPreview(webView, "history.png");

        openPicker(webView);
        clickNamedButton(webView, "document.querySelector('.files-dialog .files-navigation')", "盘符");
        await(webView, "Boolean(document.querySelector('.files-entry[aria-label=\"打开文件夹 C:/\"]'))");
        evaluate(webView, "document.querySelector('.files-entry[aria-label=\"打开文件夹 C:/\"]').click(); null");
        await(webView, "Boolean(document.querySelector('.files-entry[aria-label=\"打开文件夹 Example\"]'))");
        evaluate(webView, "document.querySelector('.files-entry[aria-label=\"打开文件夹 Example\"]').click(); null");
        await(webView, "Boolean(document.querySelector('.files-entry[aria-label=\"选择文件 desktop.txt\"]'))");
        evaluate(webView, "document.querySelector('.files-entry[aria-label=\"选择文件 desktop.txt\"]').click(); null");
        awaitSelectedFiles(webView, 1);

        openPicker(webView);
        evaluate(webView, "document.querySelector('.files-entry[aria-label=\"打开文件夹 docs\"]').click(); null");
        await(webView, "document.querySelector('.files-path-form input').value==='C:/Example/docs' && document.querySelector('.files-dialog').getAttribute('aria-busy')==='false'");
        clickNamedButton(webView, "document.querySelector('.files-dialog .files-navigation')", "选用当前文件夹");
        awaitSelectedFiles(webView, 2);

        openPicker(webView);
        evaluate(webView, "document.querySelector('.files-path-form input').value='C:/Example/photo.png'; null");
        clickNamedButton(webView, "document.querySelector('.files-dialog .files-path-actions')", "添加路径");
        awaitSelectedFiles(webView, 3);
        evaluate(webView, "document.querySelector('#selected-files [aria-label=\"预览图片 photo.png\"]').click(); null");
        verifyPreview(webView, "photo.png");

        openPicker(webView);
        // This synthesizes a FileList. The Android system file picker needs separate device acceptance.
        long uploadStarted = SystemClock.elapsedRealtime();
        long initialPss = android.os.Debug.getPss();
        java.util.concurrent.atomic.AtomicLong peakPss = new java.util.concurrent.atomic.AtomicLong(initialPss);
        java.util.concurrent.ScheduledExecutorService memorySample = java.util.concurrent.Executors.newSingleThreadScheduledExecutor();
        memorySample.scheduleWithFixedDelay(() -> peakPss.accumulateAndGet(android.os.Debug.getPss(), Math::max), 0, 100, TimeUnit.MILLISECONDS);
        evaluate(webView, "(()=>{const bytes=Uint8Array.from(atob(" + JSONObject.quote(SYNTHETIC_PNG) + "),char=>char.charCodeAt(0)); const selection=new DataTransfer(); selection.items.add(new File([bytes],'mobile.png',{type:'image/png'})); selection.items.add(new File([new Uint8Array(20*1024*1024+1)],'large.bin',{type:'application/octet-stream'})); const input=document.querySelector('.files-upload input[type=file]'); input.files=selection.files; input.dispatchEvent(new Event('change',{bubbles:true})); return null})()");
        await(webView, "document.querySelectorAll('#selected-files .attachment-chip').length===5 && JSON.parse(localStorage.getItem('codex-reach-uploads:android-fixture')||'[]').length===0");
        memorySample.shutdownNow();
        android.util.Log.i("CodexReachMobilePerf", new JSONObject().put("sample", "70-byte PNG and 20-MiB-plus-one zero-filled file")
            .put("uploadMs", SystemClock.elapsedRealtime() - uploadStarted).put("appProcessPssBeforeKiB", initialPss)
            .put("appProcessPeakPssKiB", peakPss.get()).toString());
        JSONArray uploads = stats().getJSONArray("uploadRequests");
        assertEquals(2, uploads.length());
        assertEquals("mobile.png", uploads.getJSONObject(0).getString("name"));
        assertEquals(70, uploads.getJSONObject(0).getInt("size"));
        assertEquals(20 * 1024 * 1024 + 1, uploads.getJSONObject(1).getInt("size"));
        assertComposer(webView, QUOTED_DRAFT);
        await(webView, "!document.querySelector('.files-dialog')");
        evaluate(webView, "document.querySelector('#manage-files').click(); null");
        await(webView, "document.querySelector('.attachment-manager')?.open");
        evaluate(webView, "document.querySelector('.attachment-manager [aria-label=\"移除附件 large.bin\"]').click(); document.querySelector('.attachment-manager .dialog-close').click(); null");
        await(webView, "document.querySelectorAll('#selected-files .attachment-chip').length===4");
        evaluate(webView, "document.querySelector('#selected-files [aria-label=\"预览图片 mobile.png\"]').click(); null");
        verifyPreview(webView, "mobile.png");
        assertTrue(stats().getJSONArray("previewRequests").length() >= 3);
        assertEquals(3, stats().getJSONArray("resolveRequests").length());
        assertComposer(webView, QUOTED_DRAFT);
        verifyKeyboardComposer(webView);
        SystemClock.sleep(800);
    }

    private void verifyKeyboardComposer(WebView webView) throws Exception {
        pressElement(webView, "#message-input", false);
        awaitKeyboard(webView, true);
        setComposer(webView, "长输入与多附件键盘验证\n".repeat(40));
        assertEquals("true", evaluate(webView, "document.querySelector('#message-input').getBoundingClientRect().height<=161 && document.querySelectorAll('#selected-files .attachment-chip').length===4"));
        evaluate(webView, "document.querySelector('#expand-input').click();document.querySelector('.composer-area').scrollTop=100000;null");
        await(webView, "document.querySelector('#expand-input').getAttribute('aria-expanded')==='true' && document.querySelector('#message-input').getBoundingClientRect().height>160");
        assertEquals("true", evaluate(webView, "(()=>{const rect=document.querySelector('#send-button').getBoundingClientRect();return rect.top>=visualViewport.offsetTop && rect.bottom<=visualViewport.offsetTop+visualViewport.height+1 && document.documentElement.scrollWidth<=innerWidth})()"));
        captureScreenshot("keyboard-composer");
        evaluate(webView, "document.querySelector('#expand-input').click();null");
        setComposer(webView, QUOTED_DRAFT);
        InstrumentationRegistry.getInstrumentation().sendKeyDownUpSync(KeyEvent.KEYCODE_BACK);
        awaitKeyboard(webView, false);
        assertComposer(webView, QUOTED_DRAFT);
        evaluate(webView, "document.querySelector('.composer-area').scrollTop=0;null");
    }

    private void awaitKeyboard(WebView webView, boolean visible) throws InterruptedException {
        long deadline = SystemClock.elapsedRealtime() + 15000;
        AtomicReference<Boolean> shown = new AtomicReference<>(!visible);
        while (shown.get() != visible) {
            InstrumentationRegistry.getInstrumentation().runOnMainSync(() -> {
                WindowInsets insets = webView.getRootWindowInsets();
                shown.set(insets != null && insets.isVisible(WindowInsets.Type.ime()));
            });
            assertTrue("Timed out waiting for keyboard visibility " + visible, SystemClock.elapsedRealtime() < deadline);
            SystemClock.sleep(150);
        }
    }

    private void verifyPersistedDraftAndSend(WebView webView) throws Exception {
        await(webView, "document.querySelector('#chat-title').textContent==='组织与附件验证' && document.querySelectorAll('#selected-files .attachment-chip').length===4 && document.querySelector('#chat-state').dataset.status==='idle' && document.querySelector('#chat-state').hidden");
        assertComposer(webView, QUOTED_DRAFT);
        assertEquals("true", evaluate(webView, "document.querySelectorAll('#selected-annotations .annotation-card').length===1 && document.querySelector('#selected-annotations').textContent.includes('只针对这一段核查')"));
        for (String name : new String[] {"desktop.txt", "docs", "photo.png", "mobile.png"}) {
            assertEquals("true", evaluate(webView, "[...document.querySelectorAll('#selected-files .attachment-name,#selected-files .attachment-image-button')].some(node=>node.textContent===" + JSONObject.quote(name) + ")"));
        }
        evaluate(webView, "document.querySelector('#message-form').requestSubmit(); document.querySelector('#message-form').requestSubmit(); null");
        awaitCount("messageRequests", 1);
        await(webView, "!document.querySelector('#delivery-note').hidden && document.querySelectorAll('#selected-files .attachment-chip').length===4");
        JSONObject sent = stats().getJSONArray("messageRequests").getJSONObject(0);
        String prompt = sent.getString("prompt");
        assertTrue(prompt.endsWith("## My request:\n" + QUOTED_DRAFT));
        JSONObject annotation = new JSONArray(prompt.split("<response-annotations>\n", 2)[1].split("\n</response-annotations>", 2)[0]).getJSONObject(0);
        assertEquals("QUOTE_SOURCE_LINE", annotation.getString("text"));
        assertTrue(!annotation.getString("id").isEmpty());
        assertTrue(prompt.contains(":codex-annotation{index=\"1\" id=\"" + annotation.getString("id") + "\"}"));
        assertEquals("只针对这一段核查", annotation.getString("annotation"));
        assertEquals("organization-answer", annotation.getJSONObject("source").getString("messageId"));
        assertEquals(0, annotation.getJSONObject("source").getInt("startOffset"));
        assertEquals(17, annotation.getJSONObject("source").getInt("endOffset"));
        JSONArray attachments = sent.getJSONArray("attachments");
        assertEquals(4, attachments.length());
        assertAttachment(attachments.getJSONObject(0), "C:/Example/desktop.txt", false, false);
        assertAttachment(attachments.getJSONObject(1), "C:/Example/docs", true, false);
        assertAttachment(attachments.getJSONObject(2), "C:/Example/photo.png", false, true);
        assertAttachment(attachments.getJSONObject(3), "C:/Example/uploads/2026-11-13/mobile.png", false, true);
        setComposer(webView, "附件发送期间的新草稿");
        control("release-organization-message");
        await(webView, "document.querySelector('#delivery-note').hidden && document.querySelector('#selected-files').hidden && document.querySelector('#messages').textContent.includes('ORGANIZATION_ATTACHMENTS_OK')");
        assertComposer(webView, "附件发送期间的新草稿");
        assertEquals("true", evaluate(webView, "document.querySelector('#selected-annotations').hidden && document.querySelectorAll('#messages article.user .annotation-card').length===1 && !document.querySelector('#messages').textContent.includes('<response-annotations>')"));
        String reply = "[...document.querySelectorAll('#messages .assistant .message-content')].at(-1)";
        assertEquals("true", evaluate(webView, "!" + reply + ".textContent.includes(':codex-') && " + reply + ".querySelector('.annotation-marker').textContent==='引用 1' && " + reply + ".querySelector('.file-citation').textContent==='测试用例.xlsx · A434:E473'"));
        evaluate(webView, reply + ".querySelector('.annotation-marker').click(); null");
        await(webView, "document.querySelector('.annotation-detail[open]')?.textContent.includes('QUOTE_SOURCE_LINE') && document.querySelector('.annotation-detail').textContent.includes('只针对这一段核查')");
        evaluate(webView, "document.querySelector('.annotation-detail .dialog-close').click(); null");
        evaluate(webView, reply + ".querySelector('.file-citation').click(); null");
        await(webView, "document.querySelector('.reader-location')?.textContent==='主流程测试用例 · A434:E473' && document.querySelector('.reader-dialog').textContent.includes('此格式可保存到手机后打开')");
        evaluate(webView, "document.querySelector('.reader-dialog .dialog-close').click(); null");
        assertComposer(webView, "附件发送期间的新草稿");
        assertEquals("true", evaluate(webView, "[...document.querySelectorAll('#messages article.user')].at(-1).querySelectorAll('.attachment-chip').length===2 && Boolean(document.querySelector('#messages .attachment-more'))"));
        evaluate(webView, "document.querySelector('#messages .attachment-more').click();null");
        await(webView, "document.querySelectorAll('.attachment-manager .attachment-chip').length===4");
        evaluate(webView, "document.querySelector('.attachment-manager .dialog-close').click();null");
        assertEquals(1, stats().getInt("sendPosts"));
        assertEquals(1, stats().getInt("sendCount"));

        control("organization-no-live");
        await(webView, "document.querySelector('#chat-state').dataset.status===''");
        evaluate(webView, "document.querySelector('#parameters-button').click();null");
        await(webView, "document.querySelector('#permission-status').textContent.includes('最近已应用：完全访问')");
        evaluate(webView, "document.querySelector('#options-dialog').close();null");
        openPicker(webView);
        evaluate(webView, "document.querySelector('.files-entry[aria-label=\"选择文件 desktop.txt\"]').click(); null");
        awaitSelectedFiles(webView, 1);
        setComposer(webView, "");
        assertEquals("false", evaluate(webView, "document.querySelector('#send-button').disabled"));
        evaluate(webView, "document.querySelector('#message-form').requestSubmit(); document.querySelector('#message-form').requestSubmit(); null");
        awaitCount("messageRequests", 2);
        await(webView, "document.querySelector('#delivery-text').textContent.includes('已排队') && document.querySelectorAll('#selected-files .attachment-chip').length===1");
        JSONObject attachmentOnly = stats().getJSONArray("messageRequests").getJSONObject(1);
        assertEquals("", attachmentOnly.getString("prompt"));
        assertEquals(1, attachmentOnly.getJSONArray("attachments").length());
        setComposer(webView, "最终保留草稿");
        control("release-organization-message");
        await(webView, "document.querySelector('#delivery-note').hidden && document.querySelector('#selected-files').hidden");
        assertComposer(webView, "最终保留草稿");
        assertEquals(2, stats().getInt("sendPosts"));
        assertEquals(2, stats().getInt("sendCount"));
        assertEquals(2, stats().getJSONArray("uploadRequests").length());
    }

    private void openPicker(WebView webView) throws Exception {
        evaluate(webView, "document.querySelector('#files-button').click(); document.querySelector('#add-files').click(); null");
        await(webView, "document.querySelector('.files-dialog')?.open && document.querySelector('.files-dialog').getAttribute('aria-busy')==='false' && Boolean(document.querySelector('.files-entry[aria-label=\"选择文件 desktop.txt\"]'))");
    }

    private void awaitSelectedFiles(WebView webView, int count) throws Exception {
        await(webView, "!document.querySelector('.files-dialog') && document.querySelectorAll('#selected-files .attachment-chip').length===" + count);
    }

    private void verifyPreview(WebView webView, String name) throws Exception {
        await(webView, "document.querySelector('.reader-dialog')?.open && document.querySelector('.reader-image')?.complete && document.querySelector('.reader-image').naturalWidth===1");
        assertEquals("true", evaluate(webView, "document.querySelector('.reader-image').alt===" + JSONObject.quote(name)));
        await(webView, "Boolean(document.querySelector('.reader-dialog.image-viewer')) && document.querySelector('.image-zoom output')?.textContent==='100%'");
        evaluate(webView, "document.querySelector('.image-zoom [aria-label=放大图片]').click(); null");
        assertEquals("true", evaluate(webView, "document.querySelector('.image-zoom output').textContent==='150%' && document.querySelector('.reader-image').getBoundingClientRect().width>1"));
        clickNamedButton(webView, "document.querySelector('.image-zoom')", "适应");
        assertEquals("true", evaluate(webView, "document.querySelector('.image-zoom output').textContent==='100%'"));
        evaluate(webView, "document.querySelector('.reader-dialog .dialog-close').click(); null");
        await(webView, "!document.querySelector('.reader-dialog')");
    }

    private void assertAttachment(JSONObject attachment, String path, boolean directory, boolean image) throws Exception {
        assertEquals(path, attachment.getString("path"));
        assertEquals(directory, attachment.getBoolean("directory"));
        assertEquals(image, attachment.getBoolean("image"));
    }

    private void assertComposer(WebView webView, String text) throws Exception {
        assertEquals("true", evaluate(webView, "document.querySelector('#message-input').value===" + JSONObject.quote(text)));
    }

    private void setComposer(WebView webView, String text) throws Exception {
        evaluate(webView, "document.querySelector('#message-input').value=" + JSONObject.quote(text) + "; document.querySelector('#message-input').dispatchEvent(new Event('input',{bubbles:true})); null");
    }

    private void clickNamedButton(WebView webView, String parent, String label) throws Exception {
        evaluate(webView, "[..." + parent + ".querySelectorAll('button')].find(button=>button.textContent===" + JSONObject.quote(label) + ").click(); null");
    }

    private void pressElement(WebView webView, String selector, boolean longPress) throws Exception {
        String horizontal = longPress ? "Math.min(24,r.width/2)" : "r.width/2";
        String vertical = longPress ? "Math.min(12,r.height/2)" : "r.height/2";
        JSONObject point = new JSONObject(evaluate(webView, "(()=>{const r=document.querySelector(" + JSONObject.quote(selector) + ").getBoundingClientRect();return {x:(r.left+" + horizontal + ")*devicePixelRatio,y:(r.top+" + vertical + ")*devicePixelRatio}})()"));
        int[] origin = new int[2];
        InstrumentationRegistry.getInstrumentation().runOnMainSync(() -> webView.getLocationOnScreen(origin));
        float x = (float) point.getDouble("x") + origin[0];
        float y = (float) point.getDouble("y") + origin[1];
        long downTime = SystemClock.uptimeMillis();
        MotionEvent down = MotionEvent.obtain(downTime, downTime, MotionEvent.ACTION_DOWN, x, y, 0);
        InstrumentationRegistry.getInstrumentation().sendPointerSync(down);
        down.recycle();
        SystemClock.sleep(longPress ? ViewConfiguration.getLongPressTimeout() + 300 : 60);
        MotionEvent up = MotionEvent.obtain(downTime, SystemClock.uptimeMillis(), MotionEvent.ACTION_UP, x, y, 0);
        InstrumentationRegistry.getInstrumentation().sendPointerSync(up);
        up.recycle();
    }

    private void captureScreenshot(String name) throws Exception {
        InstrumentationRegistry.getInstrumentation().waitForIdleSync();
        InstrumentationRegistry.getInstrumentation().getUiAutomation().waitForIdle(500, 10000);
        File screenshot = new File(InstrumentationRegistry.getInstrumentation().getTargetContext().getExternalFilesDir(null), "verification-" + name + ".png");
        try (FileOutputStream output = new FileOutputStream(screenshot)) {
            Bitmap bitmap = InstrumentationRegistry.getInstrumentation().getUiAutomation().takeScreenshot();
            assertTrue("Screenshot capture failed", bitmap != null);
            assertTrue(bitmap.compress(Bitmap.CompressFormat.PNG, 100, output));
            bitmap.recycle();
        }
    }

    private void control(String name) throws Exception {
        request("/control/" + name, "POST");
    }

    private JSONObject stats() throws Exception {
        return new JSONObject(request("/control/organization-stats", "GET"));
    }

    private String request(String path, String method) throws Exception {
        HttpURLConnection connection = (HttpURLConnection) URI.create("http://10.0.2.2:4320" + path).toURL().openConnection();
        try {
            connection.setRequestMethod(method);
            connection.setConnectTimeout(5000);
            connection.setReadTimeout(5000);
            assertEquals(200, connection.getResponseCode());
            return new String(connection.getInputStream().readAllBytes(), StandardCharsets.UTF_8);
        } finally {
            connection.disconnect();
        }
    }

    private void awaitCount(String name, int expected) throws Exception {
        long deadline = SystemClock.elapsedRealtime() + 20_000;
        while (stats().getJSONArray(name).length() != expected) {
            assertTrue("Timed out waiting for fixture list " + name, SystemClock.elapsedRealtime() < deadline);
            SystemClock.sleep(100);
        }
    }

    private void await(WebView webView, String condition) throws InterruptedException {
        long deadline = SystemClock.elapsedRealtime() + 30_000;
        while (!evaluate(webView, "Boolean(" + condition + ")").equals("true")) {
            assertTrue("Timed out waiting for " + condition, SystemClock.elapsedRealtime() < deadline);
            SystemClock.sleep(200);
        }
    }

    private String evaluate(WebView webView, String script) throws InterruptedException {
        CountDownLatch completed = new CountDownLatch(1);
        AtomicReference<String> value = new AtomicReference<>();
        InstrumentationRegistry.getInstrumentation().runOnMainSync(() ->
            webView.evaluateJavascript(script, result -> {
                value.set(result);
                completed.countDown();
            })
        );
        assertTrue("WebView evaluation timed out", completed.await(10, TimeUnit.SECONDS));
        return value.get();
    }
}
