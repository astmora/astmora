package ai.astmora.control;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

/**
 * fb_dfc14c7373a6 单测：手机 Chrome 网页输入框 type 三缺陷（点按聚焦缺失 / 树序选错节点 /
 * 无落字回读）的纯静态语义钉子。不依赖设备（不跑 instrumentation），只验证可独立判定的
 * 纯函数语义：
 *   1) rectContains——「bounds 包含坐标」命中测试判定（路径1 的数学基础）；
 *   2) expectedFilledText——期望落字文本语义（clear 拼接语义 + 回读校验口径）；
 *   3) clip64——filled_text 摘要裁剪（≤64 字符）。
 */
public class ControlTypeFocusSemanticsTest {

    // ===== 1) rectContains：命中测试 =====

    @Test
    public void rectContains_hits_inside_bounds() {
        // 搜索框 bounds (100, 900)-(1400, 1100)，坐标 (423, 961) 应命中
        assertTrue(ControlAccessibilityEngine.rectContains(100, 900, 1400, 1100, 423, 961));
        // 边界含端点（Rect.contains 语义）
        assertTrue(ControlAccessibilityEngine.rectContains(100, 900, 1400, 1100, 100, 900));
        assertTrue(ControlAccessibilityEngine.rectContains(100, 900, 1400, 1100, 1400, 1100));
    }

    @Test
    public void rectContains_misses_outside_bounds() {
        // 坐标在地址栏区域 (423, 258)（bounds 之外）——不得命中搜索框
        assertFalse(ControlAccessibilityEngine.rectContains(100, 900, 1400, 1100, 423, 258));
        // 完全不相交
        assertFalse(ControlAccessibilityEngine.rectContains(0, 0, 10, 10, 500, 500));
        // 地址栏自身 bounds 不应命中网页内容框坐标
        assertFalse(ControlAccessibilityEngine.rectContains(50, 230, 1390, 286, 423, 961));
    }

    @Test
    public void rectContains_deep_webview_editable_outranks_omnibox_by_geometry() {
        // 复现场景几何：Chrome 地址栏 EditText bounds ≈ (50, 230)-(1390, 286)（树浅层），
        // WebView 内搜索框 bounds ≈ (100, 900)-(1400, 1100)（树深层）。
        // 调用方坐标 (423, 961) 指向搜索框：
        assertTrue("网页搜索框应命中", ControlAccessibilityEngine.rectContains(100, 900, 1400, 1100, 423, 961));
        assertFalse("地址栏不应命中", ControlAccessibilityEngine.rectContains(50, 230, 1390, 286, 423, 961));
        // 反向：调用方坐标 (423, 258) 指向地址栏：
        assertTrue("地址栏应命中自身", ControlAccessibilityEngine.rectContains(50, 230, 1390, 286, 423, 258));
        assertFalse("网页搜索框不应命中", ControlAccessibilityEngine.rectContains(100, 900, 1400, 1100, 423, 258));
    }

    // ===== 2) expectedFilledText：落字期望语义 =====

    @Test
    public void expectedFilledText_append_semantics_when_clear_false() {
        // clear=false 拼接语义：期望回读包含新输入 value（旧语义 cur + value）
        String expect = ControlAccessibilityEngine.expectedFilledText("baidu.com", "天气预报", false);
        assertTrue("拼接场景只需包含新值", expect.contains("天气预报"));
        assertEquals("拼接场景期望值即新值本身", "天气预报", expect);
    }

    @Test
    public void expectedFilledText_replace_semantics_when_clear_true() {
        // clear=true：期望回读 == value（全替换）
        assertEquals("天气预报", ControlAccessibilityEngine.expectedFilledText("baidu.com", "天气预报", true));
        // value 为空（cleartext）：期望为空串（无从断言落字，交由上层清空语义）
        assertEquals("", ControlAccessibilityEngine.expectedFilledText("baidu.com", "", true));
    }

    @Test
    public void expectedFilledText_null_and_empty_inputs() {
        // value 为空（cleartext op）：期望为空串
        assertEquals("", ControlAccessibilityEngine.expectedFilledText("旧文本", "", false));
        assertEquals("", ControlAccessibilityEngine.expectedFilledText(null, "", true));
        // null before 不炸
        assertEquals("新值", ControlAccessibilityEngine.expectedFilledText(null, "新值", false));
    }

    @Test
    public void fill_verify_check_catches_omnibox_concatenation() {
        // 钉死事故判别口径：旧缺陷里文字落进地址栏并与原文本拼接。
        // 场景：期望填网页搜索框「天气预报」，实际回读＝地址栏文本「baidu.com天气预报」。
        // 该回读 contains("天气预报") 为真但目标错误无法由纯文本判定——因此校验函数只负责
        // 「落字存在性」；目标正确性由 focus_hit 路径（坐标命中测试）保证。
        String readBack = "baidu.com天气预报";
        String expect = ControlAccessibilityEngine.expectedFilledText("baidu.com", "天气预报", false);
        assertTrue("落字存在性校验应通过（落了字，只是落错控件）",
                readBack.contains(expect));
        // 而「完全没落字」场景（旧 shell 兜底静默失败）：回读不含期望值 → 校验失败
        String readBackEmpty = "";
        assertFalse("零落字必须判失败", readBackEmpty.contains(expect));
    }

    // ===== 3) clip64：摘要裁剪 =====

    @Test
    public void clip64_truncates_long_text() {
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < 40; i++) sb.append("天气"); // 80 字符 > 64，触发裁剪
        String clipped = ControlAccessibilityEngine.clip64(sb.toString());
        assertTrue(clipped.length() <= 64);
        assertTrue(clipped.endsWith("…"));
        assertEquals(62, clipped.length()); // 61 前缀字符 + 1 省略号
    }

    @Test
    public void clip64_passes_short_text_and_null() {
        assertEquals("天气预报", ControlAccessibilityEngine.clip64("天气预报"));
        assertEquals("", ControlAccessibilityEngine.clip64(null));
        assertEquals("", ControlAccessibilityEngine.clip64(""));
    }
}
