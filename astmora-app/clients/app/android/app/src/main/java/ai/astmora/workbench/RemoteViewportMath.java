package ai.astmora.workbench;

/**
 * 原生远控画面视口几何与坐标映射引擎：
 * 支持完整适应（CONTAIN）、裁边满屏（COVER）、拉伸铺满（STRETCH）三种无黑边填充模式，
 * 以及围绕双指焦点的平滑缩放/平移钳制与归一化 0..65535 坐标双向映射。
 */
public final class RemoteViewportMath {
    public static final float MIN_SCALE = 1.0f;
    public static final float MAX_SCALE = 4.0f;

    /** 完整适应（保留原始比例，不裁剪） */
    public static final int FIT_CONTAIN = 0;
    /** 裁边满屏（等比放大消除黑边，双指可平移查看边缘） */
    public static final int FIT_COVER = 1;
    /** 拉伸铺满（铺满全屏，无黑边无裁剪） */
    public static final int FIT_STRETCH = 2;

    private RemoteViewportMath() {}

    /**
     * 根据画面填充模式计算基础渲染矩形 `[left, top, width, height]`。
     */
    public static int[] computeBaseRect(
            int containerW, int containerH, int contentW, int contentH, int fitMode) {
        if (containerW <= 0 || containerH <= 0 || contentW <= 0 || contentH <= 0) {
            return new int[] {0, 0, Math.max(0, containerW), Math.max(0, containerH)};
        }
        if (fitMode == FIT_STRETCH) {
            return new int[] {0, 0, containerW, containerH};
        }
        long cwXh = (long) containerW * contentH;
        long chXw = (long) containerH * contentW;
        if (fitMode == FIT_COVER) {
            if (cwXh >= chXw) {
                int drawW = containerW;
                int drawH = (int) Math.max(containerH, ((long) containerW * contentH + contentW / 2L) / contentW);
                drawH = Math.max(1, drawH);
                int top = (containerH - drawH) / 2;
                return new int[] {0, top, drawW, drawH};
            } else {
                int drawH = containerH;
                int drawW = (int) Math.max(containerW, ((long) containerH * contentW + contentH / 2L) / contentH);
                drawW = Math.max(1, drawW);
                int left = (containerW - drawW) / 2;
                return new int[] {left, 0, drawW, drawH};
            }
        }
        // FIT_CONTAIN
        if (cwXh >= chXw) {
            int drawH = containerH;
            int drawW = (int) Math.min(containerW, ((long) containerH * contentW + contentH / 2L) / contentH);
            drawW = Math.max(1, drawW);
            int left = (containerW - drawW) / 2;
            return new int[] {left, 0, drawW, drawH};
        } else {
            int drawW = containerW;
            int drawH = (int) Math.min(containerH, ((long) containerW * contentH + contentW / 2L) / contentW);
            drawH = Math.max(1, drawH);
            int top = (containerH - drawH) / 2;
            return new int[] {0, top, drawW, drawH};
        }
    }

    /**
     * 钳制缩放和平移偏移，保证画布边缘不脱离视口；返回 `[scale, panX, panY]`。
     */
    public static float[] clampPan(
            float scale,
            float panX,
            float panY,
            int containerW,
            int containerH,
            int baseVideoW,
            int baseVideoH) {
        float s = Math.max(MIN_SCALE, Math.min(MAX_SCALE, Float.isFinite(scale) ? scale : 1.0f));
        if (containerW <= 0 || containerH <= 0 || baseVideoW <= 0 || baseVideoH <= 0) {
            return new float[] {s <= 1.001f ? 1.0f : s, 0f, 0f};
        }
        float maxPanX = Math.max(0f, (baseVideoW * s - containerW) * 0.5f);
        float maxPanY = Math.max(0f, (baseVideoH * s - containerH) * 0.5f);
        if (s <= 1.001f && maxPanX <= 0.5f && maxPanY <= 0.5f) {
            return new float[] {1.0f, 0f, 0f};
        }
        float finalScale = s <= 1.001f ? 1.0f : s;
        float cx = Math.max(-maxPanX, Math.min(maxPanX, Float.isFinite(panX) ? panX : 0f));
        float cy = Math.max(-maxPanY, Math.min(maxPanY, Float.isFinite(panY) ? panY : 0f));
        return new float[] {finalScale, cx, cy};
    }

    /**
     * 围绕焦点 `(focus0 -> focus1)` 缩放，返回钳制后的 `[scale, panX, panY]`。
     */
    public static float[] zoomAroundPoint(
            float oldScale,
            float oldPanX,
            float oldPanY,
            float targetScale,
            float focusX0,
            float focusY0,
            float focusX1,
            float focusY1,
            int containerW,
            int containerH,
            int baseVideoW,
            int baseVideoH) {
        float s0 = Math.max(MIN_SCALE, Math.min(MAX_SCALE, oldScale));
        float s1 = Math.max(MIN_SCALE, Math.min(MAX_SCALE, targetScale));
        float cx = containerW * 0.5f;
        float cy = containerH * 0.5f;
        float ratio = s1 / s0;
        float nextPanX = focusX1 - cx - (focusX0 - cx - oldPanX) * ratio;
        float nextPanY = focusY1 - cy - (focusY0 - cy - oldPanY) * ratio;
        return clampPan(s1, nextPanX, nextPanY, containerW, containerH, baseVideoW, baseVideoH);
    }

    /**
     * 在缩放、平移与指定填充模式下，将容器坐标 `(tx, ty)` 反算为 `0..65535` 归一化坐标。
     * 落在黑边区域返回 `null`。
     */
    public static int[] zoomedTouchToNormalized(
            float tx,
            float ty,
            int containerW,
            int containerH,
            int videoW,
            int videoH,
            float scale,
            float panX,
            float panY,
            int fitMode) {
        if (Float.isNaN(tx) || Float.isNaN(ty) || Float.isInfinite(tx) || Float.isInfinite(ty)) {
            return null;
        }
        int[] rect = computeBaseRect(containerW, containerH, videoW, videoH, fitMode);
        int drawW = rect[2];
        int drawH = rect[3];
        if (drawW <= 0 || drawH <= 0) {
            return null;
        }
        float s = Math.max(MIN_SCALE, scale);
        float rx = drawW * 0.5f + (tx - containerW * 0.5f - panX) / s;
        float ry = drawH * 0.5f + (ty - containerH * 0.5f - panY) / s;
        if (rx < 0f || ry < 0f || rx >= drawW || ry >= drawH) {
            return null;
        }
        int nx = drawW <= 1 ? 0 : Math.round(clamp01(rx / (drawW - 1)) * 65535f);
        int ny = drawH <= 1 ? 0 : Math.round(clamp01(ry / (drawH - 1)) * 65535f);
        return new int[] {nx, ny};
    }

    /**
     * 将 `0..65535` 归一化虚拟光标坐标映射回当前容器坐标系 `[px, py]`。
     */
    public static float[] normalizedToContainer(
            int normX,
            int normY,
            int containerW,
            int containerH,
            int videoW,
            int videoH,
            float scale,
            float panX,
            float panY,
            int fitMode) {
        int[] rect = computeBaseRect(containerW, containerH, videoW, videoH, fitMode);
        int drawW = rect[2];
        int drawH = rect[3];
        float u = Math.max(0, Math.min(65535, normX)) / 65535f;
        float v = Math.max(0, Math.min(65535, normY)) / 65535f;
        float localX = u * Math.max(0, drawW - 1);
        float localY = v * Math.max(0, drawH - 1);
        float s = Math.max(MIN_SCALE, scale);
        float rx = containerW * 0.5f + panX + (localX - drawW * 0.5f) * s;
        float ry = containerH * 0.5f + panY + (localY - drawH * 0.5f) * s;
        return new float[] {rx, ry};
    }

    private static float clamp01(float v) {
        return Math.max(0f, Math.min(1f, v));
    }
}
