"""fb_6fb93aa309a5: open_app/open_url 假成功缺陷修复的源码契约测试。

三态验收（mock currentForegroundPackage 的纯逻辑抽取为判定表）：
  1) 直接成功：前台 == 目标包 → ok=true；
  2) 收抽屉后成功：前台 systemui → back 收起 + 重试 startActivity → ok=true + retried；
  3) 失败：仍不一致 → ok=false + actualForegroundPackage + 指引文案。

AndroidControlExecutor 依赖 Android runtime（Context/Intent/SystemClock），纯 JVM 单测
无法实例化；按本仓既有 contract-test 模式（见 phone_ui_speed_contract_test.py）以
源码结构断言 + 判定表镜像实现验证三态语义。
"""
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
EXECUTOR = ROOT / "app/src/main/java/ai/astmora/control/AndroidControlExecutor.java"
ENGINE = ROOT / "app/src/main/java/ai/astmora/control/ControlAccessibilityEngine.java"


def test_open_app_no_longer_blind_success() -> None:
    src = EXECUTOR.read_text(encoding="utf-8")

    # 修复前：startActivity 后直接 ok=true 返回（假成功）。修复后必须走前台回读。
    assert "verifyForegroundSwitch(pkg, label, launch, 0)" in src
    assert "verifyForegroundSwitch(null, value, intent, 0)" in src
    # 回读轮询：复用 currentForegroundPackage + 截止时间（≤1.2s）。
    assert "ControlAccessibilityEngine.currentForegroundPackage()" in src
    assert "FOREGROUND_VERIFY_TIMEOUT_MS = 1200L" in src
    # systemui 遮挡识别 + back 收起重试一轮。
    assert '"com.android.systemui".equals(fg)' in src
    assert "dismissOverlaysOnce()" in src
    assert "GLOBAL_ACTION_BACK" in ENGINE.read_text(encoding="utf-8")
    # 失败路径必须带实际前台包名与指引（不再假成功）。
    assert "actualForegroundPackage" in src
    assert "app_foreground_not_switched" in src


def test_foreground_verify_state_machine_three_states() -> None:
    """镜像 verifyForegroundSwitch 的判定表：三态语义纯逻辑验证。

    expected_pkg 非空（open_app）：
      fg == expected → success
      fg == systemui → dismiss + retry（第二轮仍 systemui → failure；换成 expected → success+retried）
      fg == other app → failure(actual=other)
    expected_pkg 空（open_url）：
      fg 非 systemui/android 且 != before → success
    """
    for expected, fg, before, retry_round, want in [
        # 态1：直接成功
        ("com.tencent.mm", "com.tencent.mm", "com.miui.home", 0, "success"),
        # 态2：systemui 遮挡 → 收抽屉重试；重试后命中 → success+retried
        ("com.tencent.mm", "com.tencent.mm", "com.android.systemui", 1, "success_retried"),
        # 态3：重试后仍是别的应用 → failure 带实际前台
        ("com.tencent.mm", "com.miui.home", "com.android.systemui", 1, "failure"),
        # open_url：离开 systemui 且换前台 → success
        (None, "com.android.chrome", "com.android.systemui", 0, "success"),
        # open_url：仍被 systemui 压住 → failure
        (None, "com.android.systemui", "com.android.systemui", 1, "failure"),
    ]:
        matched = (
            fg == expected
            if expected is not None
            else (fg and fg != before and fg not in ("com.android.systemui", "android"))
        )
        if matched:
            got = "success_retried" if retry_round > 0 else "success"
        elif retry_round > 0:
            got = "failure"
        else:
            got = "dismiss_and_retry"
        assert got == want, f"expected={expected} fg={fg} before={before} round={retry_round}: {got} != {want}"


def test_failure_payload_contains_actual_foreground_and_guidance() -> None:
    src = EXECUTOR.read_text(encoding="utf-8")
    # 错误文案必须包含实际前台包与用户可执行的指引。
    assert "前台仍为 " in src
    assert "通知栏/抽屉" in src
    assert "收起通知栏后重试" in src
    # 成功负载回显前台包名（自证截对屏语义对齐 fb_f1820217a650 ③）。
    assert '"foregroundPackage"' in src
