package ai.astmora.workbench;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Path;
import android.view.View;

/**
 * 触控板模式下的原生矢量鼠标叠加层（白色实心 + 深色描边，高对比无锯齿）。
 */
public final class RemoteCursorOverlayView extends View {
    private final Paint fillPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint strokePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Path arrowPath = new Path();

    private int mode = RemoteTouchController.MODE_DIRECT;
    private int normX = 32768;
    private int normY = 32768;
    private int videoW = 1920;
    private int videoH = 1080;
    private int fitMode = RemoteViewportMath.FIT_CONTAIN;
    private float scale = 1.0f;
    private float panX = 0f;
    private float panY = 0f;

    public RemoteCursorOverlayView(Context context) {
        super(context);
        fillPaint.setStyle(Paint.Style.FILL);
        fillPaint.setColor(Color.WHITE);

        strokePaint.setStyle(Paint.Style.STROKE);
        strokePaint.setColor(0xFF0F172A);
        strokePaint.setStrokeWidth(dp(2.0f));
        strokePaint.setStrokeJoin(Paint.Join.ROUND);
        strokePaint.setStrokeCap(Paint.Cap.ROUND);
    }

    public void updateState(
            int mode,
            int normX,
            int normY,
            int videoW,
            int videoH,
            float scale,
            float panX,
            float panY,
            int fitMode) {
        this.mode = mode;
        this.normX = normX;
        this.normY = normY;
        this.videoW = Math.max(1, videoW);
        this.videoH = Math.max(1, videoH);
        this.fitMode = fitMode;
        this.scale = scale;
        this.panX = panX;
        this.panY = panY;
        invalidate();
    }

    @Override
    protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        if (mode != RemoteTouchController.MODE_TRACKPAD) {
            return;
        }
        float[] pos = RemoteViewportMath.normalizedToContainer(
                normX, normY, getWidth(), getHeight(), videoW, videoH, scale, panX, panY, fitMode);
        drawArrow(canvas, pos[0], pos[1]);
    }

    private void drawArrow(Canvas canvas, float x, float y) {
        float s = dp(1f);
        arrowPath.reset();
        arrowPath.moveTo(x, y);
        arrowPath.lineTo(x, y + 18f * s);
        arrowPath.lineTo(x + 4.5f * s, y + 14f * s);
        arrowPath.lineTo(x + 8.5f * s, y + 21f * s);
        arrowPath.lineTo(x + 11.5f * s, y + 19.5f * s);
        arrowPath.lineTo(x + 7.5f * s, y + 12.5f * s);
        arrowPath.lineTo(x + 13f * s, y + 12.5f * s);
        arrowPath.close();

        canvas.drawPath(arrowPath, fillPaint);
        canvas.drawPath(arrowPath, strokePaint);
    }

    private float dp(float v) {
        return v * getResources().getDisplayMetrics().density;
    }
}
