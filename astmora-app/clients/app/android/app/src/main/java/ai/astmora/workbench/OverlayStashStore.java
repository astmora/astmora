package ai.astmora.workbench;

import android.content.Context;
import android.content.SharedPreferences;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.text.TextUtils;

import java.io.File;
import java.io.FileOutputStream;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.UUID;
import java.util.concurrent.CopyOnWriteArrayList;

/**
 * 悬浮副驾驶本地与跨端中转站（Stash）存储。
 * 支持保存文本、链接、屏幕摘录、截屏图片与电脑传来的剪贴板内容。
 */
public final class OverlayStashStore {
    public static final String KIND_TEXT = "text";
    public static final String KIND_URL = "url";
    public static final String KIND_IMAGE = "image";

    public static final String SOURCE_CLIPBOARD = "剪贴板";
    public static final String SOURCE_CROP = "截屏";
    public static final String SOURCE_EXTRACT = "摘录";
    public static final String SOURCE_DESKTOP = "电脑";
    public static final String SOURCE_AI = "AI";

    private static final String PREFS = "astmora_overlay_stash_v1";
    private static final String KEY_ITEMS = "items_json";
    private static final int MAX_ITEMS = 16;

    public static final class StashItem {
        public final String id;
        public final String kind;
        public final String source;
        public final String text;
        public final String imagePath;
        public final long createdAt;

        public StashItem(
            String id,
            String kind,
            String source,
            String text,
            String imagePath,
            long createdAt
        ) {
            this.id = id == null ? "" : id;
            this.kind = kind == null ? KIND_TEXT : kind;
            this.source = source == null ? SOURCE_CLIPBOARD : source;
            this.text = text == null ? "" : text;
            this.imagePath = imagePath == null ? "" : imagePath;
            this.createdAt = createdAt;
        }

        public boolean isImage() {
            return KIND_IMAGE.equals(kind) && !TextUtils.isEmpty(imagePath);
        }

        public String previewLabel() {
            if (isImage()) {
                return TextUtils.isEmpty(text) ? "[截屏图片]" : "[图片] " + singleLine(text, 34);
            }
            return singleLine(text, 48);
        }

        private static String singleLine(String raw, int limit) {
            if (raw == null) return "";
            String clean = raw.replace('\n', ' ').replace('\r', ' ').replaceAll("\\s+", " ").trim();
            if (clean.length() <= limit) return clean;
            return clean.substring(0, limit) + "…";
        }
    }

    public interface Listener {
        void onStashChanged();
    }

    private static final Object LOCK = new Object();
    private static final CopyOnWriteArrayList<Listener> LISTENERS = new CopyOnWriteArrayList<>();
    private static List<StashItem> cached;

    private OverlayStashStore() {}

    public static void addListener(Listener listener) {
        if (listener != null) LISTENERS.addIfAbsent(listener);
    }

    public static void removeListener(Listener listener) {
        if (listener != null) LISTENERS.remove(listener);
    }

    public static List<StashItem> list(Context context) {
        synchronized (LOCK) {
            ensureLoaded(context);
            return new ArrayList<>(cached);
        }
    }

    public static int count(Context context) {
        synchronized (LOCK) {
            ensureLoaded(context);
            return cached.size();
        }
    }

    public static StashItem addText(Context context, String text, String source) {
        if (context == null || text == null) return null;
        String trimmed = text.trim();
        if (trimmed.isEmpty()) return null;
        String kind = looksLikeUrl(trimmed) ? KIND_URL : KIND_TEXT;
        String safeSource = TextUtils.isEmpty(source) ? SOURCE_CLIPBOARD : source;
        StashItem item = new StashItem(
            UUID.randomUUID().toString(),
            kind,
            safeSource,
            trimmed,
            "",
            System.currentTimeMillis()
        );
        synchronized (LOCK) {
            ensureLoaded(context);
            // Deduplicate identical text entries and bump to top
            for (int i = cached.size() - 1; i >= 0; i--) {
                StashItem existing = cached.get(i);
                if (!existing.isImage() && trimmed.equals(existing.text)) {
                    cached.remove(i);
                }
            }
            cached.add(0, item);
            trimAndPersistLocked(context);
        }
        notifyListeners();
        return item;
    }

    public static StashItem addImage(Context context, Bitmap bitmap, String caption, String source) {
        if (context == null || bitmap == null || bitmap.isRecycled()) return null;
        File dir = new File(context.getApplicationContext().getCacheDir(), "overlay-stash");
        if (!dir.exists()) {
            //noinspection ResultOfMethodCallIgnored
            dir.mkdirs();
        }
        String id = UUID.randomUUID().toString();
        File file = new File(dir, "stash-" + id + ".png");
        try (FileOutputStream out = new FileOutputStream(file)) {
            bitmap.compress(Bitmap.CompressFormat.PNG, 100, out);
            out.flush();
        } catch (Exception error) {
            return null;
        }
        StashItem item = new StashItem(
            id,
            KIND_IMAGE,
            TextUtils.isEmpty(source) ? SOURCE_CROP : source,
            caption == null ? "" : caption.trim(),
            file.getAbsolutePath(),
            System.currentTimeMillis()
        );
        synchronized (LOCK) {
            ensureLoaded(context);
            cached.add(0, item);
            trimAndPersistLocked(context);
        }
        notifyListeners();
        return item;
    }

    public static Bitmap loadBitmap(StashItem item) {
        if (item == null || !item.isImage()) return null;
        File file = new File(item.imagePath);
        if (!file.exists()) return null;
        try {
            return BitmapFactory.decodeFile(file.getAbsolutePath());
        } catch (Throwable ignored) {
            return null;
        }
    }

    public static void remove(Context context, String id) {
        if (context == null || TextUtils.isEmpty(id)) return;
        synchronized (LOCK) {
            ensureLoaded(context);
            for (int i = cached.size() - 1; i >= 0; i--) {
                StashItem item = cached.get(i);
                if (id.equals(item.id)) {
                    deleteImageFile(item);
                    cached.remove(i);
                }
            }
            persistLocked(context);
        }
        notifyListeners();
    }

    public static void clear(Context context) {
        if (context == null) return;
        synchronized (LOCK) {
            ensureLoaded(context);
            for (StashItem item : cached) {
                deleteImageFile(item);
            }
            cached.clear();
            persistLocked(context);
        }
        notifyListeners();
    }

    public static boolean looksLikeUrl(String text) {
        if (TextUtils.isEmpty(text)) return false;
        String lower = text.trim().toLowerCase();
        return (lower.startsWith("http://") || lower.startsWith("https://"))
            && !lower.contains(" ")
            && !lower.contains("\n");
    }

    private static void ensureLoaded(Context context) {
        if (cached != null) return;
        cached = new ArrayList<>();
        if (context == null) return;
        SharedPreferences prefs = context.getApplicationContext()
            .getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        String raw = prefs.getString(KEY_ITEMS, "[]");
        try {
            JSONArray array = new JSONArray(raw);
            for (int i = 0; i < array.length(); i++) {
                JSONObject obj = array.optJSONObject(i);
                if (obj == null) continue;
                String kind = obj.optString("kind", KIND_TEXT);
                String path = obj.optString("imagePath", "");
                if (KIND_IMAGE.equals(kind) && (TextUtils.isEmpty(path) || !new File(path).exists())) {
                    continue;
                }
                cached.add(new StashItem(
                    obj.optString("id", UUID.randomUUID().toString()),
                    kind,
                    obj.optString("source", SOURCE_CLIPBOARD),
                    obj.optString("text", ""),
                    path,
                    obj.optLong("createdAt", System.currentTimeMillis())
                ));
            }
        } catch (Exception ignored) {
            cached = new ArrayList<>();
        }
    }

    private static void trimAndPersistLocked(Context context) {
        while (cached.size() > MAX_ITEMS) {
            StashItem dropped = cached.remove(cached.size() - 1);
            deleteImageFile(dropped);
        }
        persistLocked(context);
    }

    private static void persistLocked(Context context) {
        JSONArray array = new JSONArray();
        for (StashItem item : cached) {
            JSONObject obj = new JSONObject();
            obj.put("id", item.id);
            obj.put("kind", item.kind);
            obj.put("source", item.source);
            obj.put("text", item.text);
            obj.put("imagePath", item.imagePath);
            obj.put("createdAt", item.createdAt);
            array.put(obj);
        }
        context.getApplicationContext()
            .getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit()
            .putString(KEY_ITEMS, array.toString())
            .apply();
    }

    private static void deleteImageFile(StashItem item) {
        if (item == null || TextUtils.isEmpty(item.imagePath)) return;
        try {
            File f = new File(item.imagePath);
            if (f.exists()) {
                //noinspection ResultOfMethodCallIgnored
                f.delete();
            }
        } catch (Throwable ignored) {}
    }

    private static void notifyListeners() {
        for (Listener listener : LISTENERS) {
            try {
                listener.onStashChanged();
            } catch (Throwable ignored) {}
        }
    }
}
