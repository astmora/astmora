"""Zero-dependency pure Python stdlib Xiaomi Cloud / Mi Home (MIoT) API client.

Implements:
- Xiaomi Account QR code login & silent passToken refresh (`account.xiaomi.com`)
- Pure-Python RC4-drop1024 + SHA-256/SHA-1 encrypted request signing (`api.mijia.tech` / regional `*.api.io.mi.com`)
- Homes, rooms, devices, shared devices, manual scenes, and consumables queries
- Automatic MIoT-Spec resolution & disk caching (`miot-spec.org/miot-spec-v2/instance`)
- Batched property reads/writes, type coercion/validation, and action execution
"""

from __future__ import annotations

import base64
import gzip
import hashlib
import http.cookiejar
import json
import os
import random
import re
import socket
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from datetime import datetime, timedelta
from pathlib import Path
from typing import Any, Callable


REGION_API_BASES: dict[str, str] = {
    "cn": "https://api.mijia.tech/app",
    "sg": "https://sg.api.io.mi.com/app",
    "de": "https://de.api.io.mi.com/app",
    "us": "https://us.api.io.mi.com/app",
    "ru": "https://ru.api.io.mi.com/app",
    "i2": "https://i2.api.io.mi.com/app",
    "tw": "https://tw.api.io.mi.com/app",
}

MIOT_SPEC_INSTANCE_URL = "https://miot-spec.org/miot-spec-v2/instance"
MIOT_SPEC_INSTANCES_URL = "https://miot-spec.org/miot-spec-v2/instances?status=released"
SPEC_CACHE_VERSION = 5

AUXILIARY_POWER_SERVICES = {
    "indicator-light",
    "night-light",
    "alarm",
    "clock",
    "countdown",
    "physical-controls-locked",
    "screen",
    "backlight",
}

MIOT_ERROR_CODES: dict[str, str] = {
    "-10000": "未知错误",
    "-10001": "服务不可用",
    "-10002": "参数无效",
    "-10003": "资源不足",
    "-10004": "内部错误",
    "-10005": "权限不足",
    "-10006": "执行超时",
    "-10007": "设备离线或不存在",
    "-10020": "未授权",
    "-10030": "登录凭证已失效，请重新扫码登录",
    "-10040": "无效的消息格式",
    "-704000000": "未知错误",
    "-704010000": "未授权（设备可能已被移除）",
    "-704014006": "未找到设备规格描述",
    "-704030013": "属性不可读",
    "-704030023": "属性不可写",
    "-704030033": "属性不可订阅",
    "-704040002": "Service 不存在",
    "-704040003": "Property 不存在",
    "-704040004": "Event 不存在",
    "-704040005": "Action 不存在",
    "-704040999": "功能未上线",
    "-704042001": "设备不存在",
    "-704042011": "设备离线",
    "-704053036": "设备响应超时",
    "-704053100": "设备在当前状态下无法执行此操作",
    "-704083036": "设备响应超时",
    "-704090001": "设备不存在",
    "-704220008": "无效的 ID",
    "-704220025": "动作参数个数不匹配",
    "-704220035": "动作参数错误",
    "-704220043": "属性值无效或超出范围",
    "-705201013": "属性不可读",
    "-705201015": "动作执行失败",
    "-705201023": "属性不可写",
    "-706012013": "属性不可读",
    "-706012015": "动作执行失败",
    "-706012023": "属性不可写",
    "-706012043": "属性值错误",
}

SENSITIVE_CATEGORIES = {"lock", "camera"}

PROP_ZH_LABELS: dict[str, str] = {
    "on": "开关",
    "brightness": "亮度",
    "color-temperature": "色温",
    "color": "颜色",
    "mode": "模式",
    "temperature": "当前温度",
    "target-temperature": "目标温度",
    "relative-humidity": "湿度",
    "target-humidity": "目标湿度",
    "fan-level": "风速档位",
    "horizontal-swing": "左右摆风",
    "vertical-swing": "上下摆风",
    "status": "运行状态",
    "fault": "故障码",
    "battery-level": "电池电量",
    "charging-state": "充电状态",
    "electric-power": "当前功率",
    "power-consumption": "累计耗电",
    "electric-current": "电流",
    "voltage": "电压",
    "pm2.5-density": "PM2.5",
    "co2-density": "CO2 浓度",
    "tvoc-density": "TVOC",
    "air-quality": "空气质量",
    "current-position": "当前开合度",
    "target-position": "目标开合度",
    "motor-control": "电机控制",
    "volume": "音量",
    "mute": "静音",
    "filter-life-level": "滤芯剩余寿命",
    "filter-left-time": "滤芯剩余天数",
    "water-level": "水位",
    "sleep-mode": "睡眠模式",
    "eco": "节能模式",
    "heater": "辅热",
    "anion": "负离子",
    "child-lock": "童锁",
    "physical-controls-locked": "童锁",
    "alarm": "提示音",
    "indicator-light": "指示灯",
    "illumination": "光照度",
    "motion-state": "人体移动",
    "contact-state": "门窗状态",
    "submersion-state": "浸水状态",
    "smoke-concentration": "烟雾浓度",
    "gas-concentration": "燃气浓度",
}

ACTION_ZH_LABELS: dict[str, str] = {
    "toggle": "切换开关",
    "start-sweep": "开始清扫",
    "stop-sweeping": "停止清扫",
    "pause-sweeping": "暂停清扫",
    "start-charge": "返回充电",
    "play": "播放",
    "pause": "暂停",
    "stop": "停止",
    "play-text": "语音播报",
    "execute-text-directive": "执行小爱指令",
    "pet-food-out": "出粮",
    "reset-filter-life": "重置滤芯寿命",
    "identify": "定位提示",
}

CATEGORY_ZH_LABELS: dict[str, str] = {
    "light": "照明灯具",
    "air-conditioner": "空调",
    "fan": "风扇",
    "outlet": "智能插座",
    "switch": "墙壁开关",
    "curtain": "智能窗帘",
    "air-purifier": "空气净化器",
    "humidifier": "加湿器",
    "dehumidifier": "除湿机",
    "heater": "取暖器",
    "vacuum": "扫地机器人",
    "speaker": "智能音箱",
    "camera": "摄像机",
    "lock": "智能门锁",
    "gateway": "网关/中枢",
    "sensor": "传感器",
    "television": "电视",
    "washer": "洗衣机",
    "water-purifier": "净水器",
    "fridge": "冰箱",
    "cooker": "厨电",
    "feeder": "宠物喂食器",
    "kettle": "水壶/饮水机",
    "router": "路由器",
    "other": "智能设备",
}

QUICK_METRIC_PROPS = (
    "temperature",
    "target-temperature",
    "relative-humidity",
    "brightness",
    "color-temperature",
    "pm2.5-density",
    "electric-power",
    "battery-level",
    "current-position",
    "fan-level",
    "volume",
    "mute",
    "desiccant-left-time",
    "mode",
    "status",
    "contact-state",
    "motion-state",
)

SERVICE_PROP_ZH_OVERRIDES: dict[tuple[str, str], str] = {
    ("speaker", "mute"): "扬声器静音",
    ("speaker", "volume"): "音量",
    ("microphone", "mute"): "麦克风静音",
    ("clock", "on"): "闹钟开关",
    ("clock", "ringtone"): "闹钟铃声",
    ("alarm", "on"): "提示音开关",
    ("indicator-light", "on"): "指示灯",
    ("night-mode", "on"): "夜间模式",
    ("fan", "on"): "风扇开关",
    ("light", "on"): "灯光开关",
}

ENUM_ZH_LABELS: dict[str, str] = {
    "single cycle": "单曲循环",
    "list cycle": "列表循环",
    "random": "随机播放",
    "straight wind": "直吹风",
    "natural wind": "自然风",
    "smart": "智能风",
    "sleep": "睡眠风",
    "none": "停止",
    "up": "向上",
    "down": "向下",
    "left": "向左",
    "right": "向右",
}


class MijiaError(RuntimeError):
    """Base error for Mi Home operations."""

    def __init__(self, message: str, code: int | str | None = None) -> None:
        super().__init__(message)
        self.code = code


class MijiaAuthError(MijiaError):
    """Authentication required or expired."""


class MijiaApiError(MijiaError):
    """Xiaomi Cloud API returned a non-zero error code."""


def rc4_crypt(key: bytes, data: bytes, drop: int = 1024) -> bytes:
    """Pure-Python RC4 stream cipher with configurable initial keystream drop."""
    if not key:
        raise ValueError("RC4 key must not be empty")
    s = list(range(256))
    j = 0
    key_len = len(key)
    for i in range(256):
        j = (j + s[i] + key[i % key_len]) & 0xFF
        s[i], s[j] = s[j], s[i]

    i = 0
    j = 0
    for _ in range(drop):
        i = (i + 1) & 0xFF
        j = (j + s[i]) & 0xFF
        s[i], s[j] = s[j], s[i]

    out = bytearray(len(data))
    for idx, b in enumerate(data):
        i = (i + 1) & 0xFF
        j = (j + s[i]) & 0xFF
        s[i], s[j] = s[j], s[i]
        out[idx] = b ^ s[(s[i] + s[j]) & 0xFF]
    return bytes(out)


def gen_nonce(now_ms: int | None = None, rand_bytes: bytes | None = None) -> str:
    """Generates Xiaomi API nonce (8 random bytes + current minute epoch)."""
    millis = int(round(time.time() * 1000)) if now_ms is None else int(now_ms)
    prefix = os.urandom(8) if rand_bytes is None else bytes(rand_bytes[:8])
    part2 = int(millis // 60000)
    byte_len = max(1, (part2.bit_length() + 7) // 8)
    raw = prefix + part2.to_bytes(byte_len, "big")
    return base64.b64encode(raw).decode("ascii")


def get_signed_nonce(ssecurity: str, nonce: str) -> str:
    """Computes base64(SHA-256(b64decode(ssecurity) || b64decode(nonce)))."""
    digest = hashlib.sha256(
        base64.b64decode(ssecurity.encode("utf-8")) + base64.b64decode(nonce.encode("utf-8"))
    ).digest()
    return base64.b64encode(digest).decode("ascii")


def gen_enc_signature(uri: str, method: str, signed_nonce: str, params: dict[str, str]) -> str:
    """Computes Xiaomi RC4 SHA-1 request signature."""
    parts = [method.upper(), uri]
    for k, v in params.items():
        parts.append(f"{k}={v}")
    parts.append(signed_nonce)
    sig_str = "&".join(parts)
    return base64.b64encode(hashlib.sha1(sig_str.encode("utf-8")).digest()).decode("ascii")


def encrypt_rc4_b64(signed_nonce_b64: str, payload: str) -> str:
    key = base64.b64decode(signed_nonce_b64.encode("utf-8"))
    encrypted = rc4_crypt(key, payload.encode("utf-8"), drop=1024)
    return base64.b64encode(encrypted).decode("ascii")


def decrypt_rc4_bytes(signed_nonce_b64: str, payload_b64: str) -> bytes:
    key = base64.b64decode(signed_nonce_b64.encode("utf-8"))
    return rc4_crypt(key, base64.b64decode(payload_b64.encode("utf-8")), drop=1024)


def generate_enc_params(
    uri: str,
    method: str,
    signed_nonce: str,
    nonce: str,
    params: dict[str, str],
    ssecurity: str,
) -> dict[str, str]:
    """Builds Xiaomi encrypted form parameters with rc4_hash__ and signature."""
    work = dict(params)
    work["rc4_hash__"] = gen_enc_signature(uri, method, signed_nonce, work)
    for k, v in list(work.items()):
        work[k] = encrypt_rc4_b64(signed_nonce, str(v))
    work["signature"] = gen_enc_signature(uri, method, signed_nonce, work)
    work["ssecurity"] = ssecurity
    work["_nonce"] = nonce
    return work


def decrypt_response_payload(ssecurity: str, nonce: str, payload_b64: str) -> str:
    """Decrypts Xiaomi RC4-drop1024 (and optional GZIP) response payload."""
    decrypted = decrypt_rc4_bytes(get_signed_nonce(ssecurity, nonce), payload_b64)
    if decrypted[:2] == b"\x1f\x8b":
        return gzip.decompress(decrypted).decode("utf-8")
    try:
        return decrypted.decode("utf-8")
    except UnicodeDecodeError:
        return gzip.decompress(decrypted).decode("utf-8")


def _strip_xiaomi_prefix(text: str) -> str:
    cleaned = text.strip()
    if cleaned.startswith("&&&START&&&"):
        return cleaned[len("&&&START&&&") :].strip()
    return cleaned


def _detect_timezone_info() -> tuple[str, str, int, int]:
    now_local = datetime.now().astimezone()
    tz_offset = now_local.strftime("%z") or "+0800"
    tz_gmt = f"GMT{tz_offset[:3]}:{tz_offset[3:]}"
    tz_name = os.environ.get("TZ", "").strip()
    if not tz_name:
        tzinfo = now_local.tzinfo
        tz_name = getattr(tzinfo, "key", "") or ""
    if not tz_name or "/" not in tz_name:
        tz_name = "Asia/Shanghai"
    is_daylight = 1 if time.daylight else 0
    dst_offset = int(time.localtime().tm_isdst * 3600 * 1000)
    return tz_name, tz_gmt, is_daylight, dst_offset


def _atomic_write_json(path: Path, payload: Any, mode: int | None = None) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = path.with_suffix(path.suffix + f".tmp.{os.getpid()}.{threading.get_ident()}")
    raw = json.dumps(payload, ensure_ascii=False, indent=2)
    tmp_path.write_text(raw, encoding="utf-8")
    if mode is not None:
        try:
            os.chmod(tmp_path, mode)
        except OSError:
            pass
    os.replace(tmp_path, path)
    if mode is not None:
        try:
            os.chmod(path, mode)
        except OSError:
            pass


def infer_device_category(spec_type: str | None, model: str | None) -> str:
    """Infers canonical smart-home category from MIoT spec URN or device model."""
    urn = str(spec_type or "").lower()
    if ":device:" in urn:
        parts = urn.split(":")
        if len(parts) >= 4:
            dev_type = parts[3]
            if dev_type in CATEGORY_ZH_LABELS:
                return dev_type
            if "light" in dev_type or "lamp" in dev_type or "bulb" in dev_type:
                return "light"
            if "air-condition" in dev_type or "aircondition" in dev_type:
                return "air-conditioner"
            if "purifier" in dev_type and "water" in dev_type:
                return "water-purifier"
            if "purifier" in dev_type:
                return "air-purifier"
            if "dehumidifier" in dev_type:
                return "dehumidifier"
            if "humidifier" in dev_type:
                return "humidifier"
            if "vacuum" in dev_type or "sweeper" in dev_type:
                return "vacuum"
            if "curtain" in dev_type or "blind" in dev_type:
                return "curtain"
            if "switch" in dev_type:
                return "switch"
            if "outlet" in dev_type or "plug" in dev_type:
                return "outlet"
            if "fan" in dev_type:
                return "fan"
            if "heater" in dev_type:
                return "heater"
            if "speaker" in dev_type or "wifispeaker" in dev_type:
                return "speaker"
            if "camera" in dev_type:
                return "camera"
            if "lock" in dev_type:
                return "lock"
            if "gateway" in dev_type or "hub" in dev_type:
                return "gateway"
            if "sensor" in dev_type or "magnet" in dev_type or "motion" in dev_type or "thermo" in dev_type:
                return "sensor"
            if "television" in dev_type or dev_type == "tv":
                return "television"
            if "washer" in dev_type:
                return "washer"
            if "fridge" in dev_type or "refrigerator" in dev_type:
                return "fridge"
            if "feeder" in dev_type:
                return "feeder"
            if "kettle" in dev_type or "water-dispenser" in dev_type:
                return "kettle"
            if "router" in dev_type:
                return "router"
            if "cooker" in dev_type or "oven" in dev_type or "microwave" in dev_type:
                return "cooker"

    m = str(model or "").lower()
    checks = [
        ("light", ("light", "lamp", "bulb", "yeelink", "ceiling", "strip")),
        ("air-conditioner", ("aircondition", "acpartner", "kt.")),
        ("air-purifier", ("airpurifier", "airp")),
        ("water-purifier", ("waterpuri",)),
        ("dehumidifier", ("derh", "dehumid")),
        ("humidifier", ("humidifier", "jsq")),
        ("vacuum", ("vacuum", "dreame", "roborock", "viomi.vac")),
        ("curtain", ("curtain",)),
        ("outlet", ("plug", "powerstrip", "outlet")),
        ("switch", ("switch", "ctrl_neutral", "ctrl_ln")),
        ("fan", ("fan",)),
        ("heater", ("heater",)),
        ("speaker", ("wifispeaker", "speaker", "soundbox")),
        ("camera", ("camera", "chuangmi.cam")),
        ("lock", ("lock",)),
        ("gateway", ("gateway", "hub", "mesh")),
        ("sensor", ("sensor", "weather", "ht.", "magnet", "motion", "smoke", "natgas")),
        ("television", ("tv.", "mitv")),
        ("feeder", ("feeder",)),
        ("kettle", ("kettle",)),
        ("router", ("router",)),
    ]
    for cat, needles in checks:
        if any(needle in m for needle in needles):
            return cat
    return "other"


def _deduplicate_spec_items(items: list[dict[str, Any]], iid_key: str) -> None:
    counts: dict[str, int] = {}
    for item in items:
        counts[item["name"]] = counts.get(item["name"], 0) + 1
    for item in items:
        if counts[item["name"]] > 1:
            item["name"] = f"{item['name']}-{item['siid']}"

    counts2: dict[str, int] = {}
    for item in items:
        counts2[item["name"]] = counts2.get(item["name"], 0) + 1
    for item in items:
        if counts2[item["name"]] > 1:
            item["name"] = f"{item['name']}-{item[iid_key]}"


def parse_miot_spec_json(spec_type: str, content: dict[str, Any]) -> dict[str, Any]:
    """Converts raw miot-spec.org instance JSON into normalized properties & actions."""
    if not isinstance(content, dict) or "services" not in content:
        raise MijiaError(f"MIoT 规格内容无效: {spec_type}")

    properties: list[dict[str, Any]] = []
    actions: list[dict[str, Any]] = []
    device_info_props: list[dict[str, Any]] = []

    for svc in content.get("services") or []:
        svc_type = str(svc.get("type") or "")
        svc_parts = svc_type.split(":")
        svc_name = svc_parts[3] if len(svc_parts) >= 4 else svc_type
        svc_desc = str(svc.get("description") or svc_name)
        siid = int(svc["iid"])

        is_info_svc = svc_name == "device-information"

        prop_by_iid: dict[int, dict[str, Any]] = {}
        for prop in svc.get("properties") or []:
            piid = int(prop["iid"])
            prop_type_urn = str(prop.get("type") or "")
            p_parts = prop_type_urn.split(":")
            raw_name = p_parts[3] if len(p_parts) >= 4 else f"prop-{piid}"
            fmt = str(prop.get("format") or "string")
            if fmt.startswith("int"):
                norm_type = "int"
            elif fmt.startswith("uint"):
                norm_type = "uint"
            elif fmt in ("float", "bool", "string"):
                norm_type = fmt
            else:
                norm_type = "string"

            access = prop.get("access") or []
            rw = ("r" if "read" in access else "") + ("w" if "write" in access else "")
            desc_en = str(prop.get("description") or raw_name)
            comment = str(prop.get("comment") or "").strip()
            override_zh = SERVICE_PROP_ZH_OVERRIDES.get((svc_name, raw_name), "")
            label_zh = PROP_ZH_LABELS.get(raw_name, "")
            if override_zh:
                display_label = override_zh
            elif comment and any("\u4e00" <= ch <= "\u9fff" for ch in comment):
                display_label = comment
            elif label_zh:
                display_label = label_zh
            else:
                display_label = desc_en

            value_list = None
            if prop.get("value-list"):
                value_list = []
                for vl in prop["value-list"]:
                    vl_desc = str(vl.get("description") or vl["value"])
                    vl_comment = str(vl.get("comment") or "").strip()
                    vl_label = (
                        vl_comment
                        if (vl_comment and any("\u4e00" <= ch <= "\u9fff" for ch in vl_comment))
                        else ENUM_ZH_LABELS.get(vl_desc.strip().lower(), vl_desc)
                    )
                    value_list.append(
                        {
                            "value": vl["value"],
                            "description": vl_desc,
                            "label": vl_label,
                        }
                    )

            item: dict[str, Any] = {
                "name": raw_name,
                "label": display_label,
                "description": f"{desc_en} / {comment}".rstrip(" / "),
                "service_name": svc_name,
                "service_desc": svc_desc,
                "type": norm_type,
                "rw": rw,
                "unit": str(prop.get("unit") or ""),
                "range": prop.get("value-range"),
                "value_list": value_list,
                "siid": siid,
                "piid": piid,
            }
            prop_by_iid[piid] = item
            if is_info_svc:
                device_info_props.append(item)
            else:
                properties.append(item)

        if is_info_svc:
            continue

        for act in svc.get("actions") or []:
            aiid = int(act["iid"])
            act_type_urn = str(act.get("type") or "")
            a_parts = act_type_urn.split(":")
            raw_act_name = a_parts[3] if len(a_parts) >= 4 else f"action-{aiid}"
            desc_en = str(act.get("description") or raw_act_name)
            comment = str(act.get("comment") or "").strip()
            label_zh = ACTION_ZH_LABELS.get(raw_act_name, "")
            if comment and any("\u4e00" <= ch <= "\u9fff" for ch in comment):
                display_label = comment
            elif label_zh:
                display_label = label_zh
            else:
                display_label = desc_en

            in_params: list[dict[str, Any]] = []
            for in_piid in act.get("in") or []:
                ref = prop_by_iid.get(int(in_piid))
                if ref:
                    in_params.append(
                        {
                            "piid": ref["piid"],
                            "name": ref["name"],
                            "label": ref["label"],
                            "type": ref["type"],
                            "range": ref["range"],
                            "value_list": ref["value_list"],
                        }
                    )
                else:
                    in_params.append({"piid": int(in_piid), "name": f"param-{in_piid}", "type": "string"})

            actions.append(
                {
                    "name": raw_act_name,
                    "label": display_label,
                    "description": f"{desc_en} / {comment}".rstrip(" / "),
                    "service_name": svc_name,
                    "service_desc": svc_desc,
                    "in_params": in_params,
                    "siid": siid,
                    "aiid": aiid,
                }
            )

    _deduplicate_spec_items(properties, "piid")
    _deduplicate_spec_items(actions, "aiid")

    # Identify primary power switch property (skip auxiliary indicator/alarm/night-mode switches)
    power_prop = None
    for p in properties:
        if p["type"] != "bool" or "w" not in p["rw"]:
            continue
        if not (p["name"] == "on" or p["name"].startswith("on-")):
            continue
        svc = str(p.get("service_name") or "").lower()
        lbl = str(p.get("label") or "").lower()
        if svc in AUXILIARY_POWER_SERVICES or "夜间" in lbl or "指示灯" in lbl or "闹钟" in lbl:
            continue
        power_prop = {"name": p["name"], "siid": p["siid"], "piid": p["piid"], "rw": p["rw"]}
        break

    # Identify key quick-view metrics (readable)
    quick_props: list[dict[str, Any]] = []
    if power_prop and "r" in power_prop["rw"]:
        quick_props.append({"name": power_prop["name"], "siid": power_prop["siid"], "piid": power_prop["piid"]})
    seen_pairs = {(q["siid"], q["piid"]) for q in quick_props}
    for pref_name in QUICK_METRIC_PROPS:
        for p in properties:
            base_name = p["name"].split("-", 1)[0] if re.search(r"-\d+$", p["name"]) else p["name"]
            if "r" not in p["rw"]:
                continue
            if p["name"] == pref_name or base_name == pref_name:
                pair = (p["siid"], p["piid"])
                if pair not in seen_pairs:
                    quick_props.append({"name": p["name"], "siid": p["siid"], "piid": p["piid"]})
                    seen_pairs.add(pair)
                break
        if len(quick_props) >= 4:
            break

    return {
        "version": SPEC_CACHE_VERSION,
        "spec_type": spec_type,
        "name": str(content.get("description") or spec_type),
        "category": infer_device_category(spec_type, None),
        "power_prop": power_prop,
        "quick_props": quick_props,
        "properties": properties,
        "actions": actions,
        "device_info_props": device_info_props,
    }


def coerce_and_validate_prop_value(prop: dict[str, Any], value: Any) -> Any:
    """Validates and coerces a value against a normalized MIoT-Spec property schema."""
    if "w" not in str(prop.get("rw") or ""):
        raise MijiaError(f"属性 `{prop['name']}` ({prop.get('label', '')}) 仅可读，不可写入")

    ptype = prop.get("type", "string")
    value_list = prop.get("value_list")
    if isinstance(value_list, list) and value_list and isinstance(value, str):
        low_v = value.strip().lower()
        for item in value_list:
            if low_v in (
                str(item.get("description") or "").strip().lower(),
                str(item.get("label") or "").strip().lower(),
            ):
                value = item["value"]
                break

    coerced: Any = value
    if ptype == "bool":
        if isinstance(value, bool):
            coerced = value
        elif isinstance(value, (int, float)) and value in (0, 1):
            coerced = bool(int(value))
        elif isinstance(value, str):
            low = value.strip().lower()
            if low in ("true", "1", "on", "yes", "开", "开启"):
                coerced = True
            elif low in ("false", "0", "off", "no", "关", "关闭"):
                coerced = False
            else:
                raise MijiaError(f"属性 `{prop['name']}` 需要布尔值，收到无效值: {value!r}")
        else:
            raise MijiaError(f"属性 `{prop['name']}` 需要布尔值，收到无效值: {value!r}")
    elif ptype in ("int", "uint"):
        if isinstance(value, bool):
            raise MijiaError(f"属性 `{prop['name']}` 需要整数值，收到布尔值: {value!r}")
        try:
            coerced = int(round(float(value))) if isinstance(value, str) else int(value)
        except (TypeError, ValueError) as exc:
            raise MijiaError(f"属性 `{prop['name']}` 需要整数值，收到无效值: {value!r}") from exc
        if ptype == "uint" and coerced < 0:
            raise MijiaError(f"属性 `{prop['name']}` 不能为负数: {coerced}")
    elif ptype == "float":
        if isinstance(value, bool):
            raise MijiaError(f"属性 `{prop['name']}` 需要浮点数值，收到布尔值: {value!r}")
        try:
            coerced = float(value)
        except (TypeError, ValueError) as exc:
            raise MijiaError(f"属性 `{prop['name']}` 需要浮点数值，收到无效值: {value!r}") from exc
    elif ptype == "string":
        coerced = str(value)

    val_range = prop.get("range")
    if isinstance(val_range, list) and len(val_range) >= 2 and ptype in ("int", "uint", "float"):
        lo, hi = val_range[0], val_range[1]
        if coerced < lo or coerced > hi:
            raise MijiaError(f"属性 `{prop['name']}` 值 {coerced} 超出允许范围 [{lo}, {hi}]")
        if len(val_range) >= 3 and val_range[2] and ptype in ("int", "uint"):
            step = val_range[2]
            if isinstance(step, int) and step > 1 and (coerced - lo) % step != 0:
                coerced = lo + round((coerced - lo) / step) * step
                coerced = max(lo, min(hi, coerced))

    value_list = prop.get("value_list")
    if isinstance(value_list, list) and value_list:
        allowed = [item["value"] for item in value_list]
        if coerced not in allowed:
            # Allow matching by enum description/label string
            if isinstance(value, str):
                low_v = value.strip().lower()
                for item in value_list:
                    if low_v in (
                        str(item.get("description") or "").strip().lower(),
                        str(item.get("label") or "").strip().lower(),
                    ):
                        coerced = item["value"]
                        break
            if coerced not in allowed:
                choices_str = ", ".join(f"{it['value']}({it.get('label') or it.get('description')})" for it in value_list)
                raise MijiaError(f"属性 `{prop['name']}` 值 {value!r} 不在允许枚举内: {choices_str}")

    return coerced


def _http_read_response(resp: Any) -> tuple[int, dict[str, str], bytes]:
    status = getattr(resp, "status", None) or resp.getcode()
    headers = {k.lower(): v for k, v in resp.headers.items()}
    raw = resp.read()
    if headers.get("content-encoding", "").lower() == "gzip" and raw[:2] == b"\x1f\x8b":
        raw = gzip.decompress(raw)
    return int(status), headers, raw


class MijiaClient:
    """Thread-safe zero-dependency Mi Home cloud client."""

    def __init__(
        self,
        data_dir: str | Path,
        *,
        region: str = "cn",
        locale: str = "zh_CN",
        cache_ttl_secs: int = 30,
        include_shared: bool = True,
        on_auth_changed: Callable[[dict[str, Any]], None] | None = None,
    ) -> None:
        self.data_dir = Path(data_dir)
        self.data_dir.mkdir(parents=True, exist_ok=True)
        self.auth_path = self.data_dir / "auth.json"
        self.spec_cache_dir = self.data_dir / "specs"
        self.spec_index_path = self.data_dir / "miot_instances_index.json"

        clean_region = str(region or "cn").strip().lower()
        self.region = clean_region if clean_region in REGION_API_BASES else "cn"
        self.api_base_url = REGION_API_BASES[self.region]
        clean_locale = str(locale or "zh_CN").strip()
        self.locale = clean_locale if "_" in clean_locale else "zh_CN"
        self.cache_ttl_secs = max(5, min(600, int(cache_ttl_secs or 30)))
        self.include_shared = bool(include_shared)
        self.on_auth_changed = on_auth_changed

        self._lock = threading.RLock()
        self.auth_data: dict[str, Any] = {}
        self._available_cache: bool | None = None
        self._available_cache_time: float = 0.0

        self._homes_cache: tuple[float, list[dict[str, Any]]] | None = None
        self._devices_cache: tuple[float, list[dict[str, Any]]] | None = None
        self._scenes_cache: tuple[float, list[dict[str, Any]]] | None = None
        self._spec_mem_cache: dict[str, dict[str, Any]] = {}

        self._qr_session: dict[str, Any] | None = None
        self._load_auth_data()

    # ── Auth persistence & device identity ──────────────────────────────

    def _load_auth_data(self) -> None:
        if not self.auth_path.is_file():
            self.auth_data = {}
            return
        try:
            loaded = json.loads(self.auth_path.read_text(encoding="utf-8"))
            self.auth_data = loaded if isinstance(loaded, dict) else {}
        except Exception:
            self.auth_data = {}

    def _save_auth_data(self) -> None:
        self.auth_data["saveTime"] = int(time.time() * 1000)
        _atomic_write_json(self.auth_path, self.auth_data, mode=0o600)

    def _clear_data_caches(self) -> None:
        self._homes_cache = None
        self._devices_cache = None
        self._scenes_cache = None

    @property
    def pass_o(self) -> str:
        if not self.auth_data.get("pass_o"):
            self.auth_data["pass_o"] = "".join(random.choices("0123456789abcdef", k=16))
        return str(self.auth_data["pass_o"])

    @property
    def device_id(self) -> str:
        if not self.auth_data.get("deviceId"):
            alphabet = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ_-"
            self.auth_data["deviceId"] = "".join(random.choices(alphabet, k=16))
        return str(self.auth_data["deviceId"])

    @property
    def user_agent(self) -> str:
        if not self.auth_data.get("ua"):
            ua_id1 = "".join(random.choices("0123456789ABCDEF", k=40))
            ua_id2 = "".join(random.choices("0123456789ABCDEF", k=32))
            ua_id3 = "".join(random.choices("0123456789ABCDEF", k=32))
            ua_id4 = "".join(random.choices("0123456789ABCDEF", k=40))
            country = self.locale.split("_")[1] if "_" in self.locale else "CN"
            self.auth_data["ua"] = (
                f"Android-15-11.0.701-Xiaomi-23046RP50C-OS2.0.212.0.VMYCNXM-"
                f"{ua_id1}-{country}-{ua_id3}-{ua_id2}-SmartHome-MI_APP_STORE-"
                f"{ua_id1}|{ua_id4}|{self.pass_o}-64"
            )
        return str(self.auth_data["ua"])

    def _service_login_url(self) -> str:
        return f"https://account.xiaomi.com/pass/serviceLogin?_json=true&sid=mijia&_locale={urllib.parse.quote(self.locale)}"

    def _has_auth_tokens(self) -> bool:
        required = ("ua", "ssecurity", "userId", "cUserId", "serviceToken")
        return all(bool(self.auth_data.get(k)) for k in required)

    def _masked_user_id(self) -> str:
        uid = str(self.auth_data.get("userId") or "")
        if len(uid) <= 4:
            return uid
        return f"{uid[:2]}***{uid[-2:]}"

    def _build_api_headers(self) -> dict[str, str]:
        tz_name, tz_gmt, is_daylight, dst_offset = _detect_timezone_info()
        country = self.locale.split("_")[1] if "_" in self.locale else "CN"
        cookie = (
            f"cUserId={self.auth_data['cUserId']};"
            f"yetAnotherServiceToken={self.auth_data['serviceToken']};"
            f"serviceToken={self.auth_data['serviceToken']};"
            f"timezone_id={tz_name};"
            f"timezone={tz_gmt};"
            f"is_daylight={is_daylight};"
            f"dst_offset={dst_offset};"
            f"channel=MI_APP_STORE;"
            f"countryCode={country};"
            f"PassportDeviceId={self.device_id};"
            f"locale={self.locale}"
        )
        return {
            "User-Agent": self.user_agent,
            "Accept-Encoding": "identity",
            "Content-Type": "application/x-www-form-urlencoded",
            "miot-accept-encoding": "GZIP",
            "miot-encrypt-algorithm": "ENCRYPT-RC4",
            "x-xiaomi-protocal-flag-cli": "PROTOCAL-HTTP2",
            "Cookie": cookie,
        }

    # ── HTTP helpers (stdlib urllib) ────────────────────────────────────

    def _http_get(
        self,
        url: str,
        headers: dict[str, str] | None = None,
        timeout: int = 20,
        cookie_jar: http.cookiejar.CookieJar | None = None,
    ) -> tuple[int, dict[str, str], bytes]:
        req = urllib.request.Request(url, headers=headers or {}, method="GET")
        opener = (
            urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cookie_jar))
            if cookie_jar is not None
            else urllib.request.build_opener()
        )
        try:
            with opener.open(req, timeout=timeout) as resp:
                return _http_read_response(resp)
        except urllib.error.HTTPError as exc:
            raw = exc.read()
            if (exc.headers.get("Content-Encoding") or "").lower() == "gzip" and raw[:2] == b"\x1f\x8b":
                raw = gzip.decompress(raw)
            return int(exc.code), {k.lower(): v for k, v in exc.headers.items()}, raw

    def _http_post_form(
        self,
        url: str,
        form_data: dict[str, str],
        headers: dict[str, str],
        timeout: int = 20,
    ) -> tuple[int, dict[str, str], bytes]:
        encoded = urllib.parse.urlencode(form_data).encode("utf-8")
        req = urllib.request.Request(url, data=encoded, headers=headers, method="POST")
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                return _http_read_response(resp)
        except urllib.error.HTTPError as exc:
            raw = exc.read()
            if (exc.headers.get("Content-Encoding") or "").lower() == "gzip" and raw[:2] == b"\x1f\x8b":
                raw = gzip.decompress(raw)
            return int(exc.code), {k.lower(): v for k, v in exc.headers.items()}, raw

    def _parse_account_json(self, status: int, raw: bytes, verify_code: bool = True) -> dict[str, Any]:
        text = raw.decode("utf-8", errors="replace")
        if status != 200:
            raise MijiaAuthError(f"小米账号服务返回 HTTP {status}: {text[:240]}", code=status)
        try:
            parsed = json.loads(_strip_xiaomi_prefix(text))
        except json.JSONDecodeError as exc:
            raise MijiaAuthError(f"解析小米账号响应失败: {text[:200]}") from exc
        if verify_code and parsed.get("code", 0) != 0:
            raise MijiaAuthError(
                str(parsed.get("desc") or parsed.get("description") or "小米账号认证失败"),
                code=parsed.get("code"),
            )
        return parsed

    # ── Authentication & QR Login ───────────────────────────────────────

    def _get_location(self, *, ignore_pass_token: bool = False) -> dict[str, Any]:
        pass_token = "" if ignore_pass_token else self.auth_data.get("passToken", "")
        user_id = "" if ignore_pass_token else self.auth_data.get("userId", "")
        c_user_id = "" if ignore_pass_token else self.auth_data.get("cUserId", "")
        headers = {
            "User-Agent": self.user_agent,
            "Accept-Encoding": "gzip",
            "Content-Type": "application/x-www-form-urlencoded",
            "Cookie": (
                f"deviceId={self.device_id};"
                f"pass_o={self.pass_o};"
                f"passToken={pass_token};"
                f"userId={user_id};"
                f"cUserId={c_user_id};"
                f"uLocale={self.locale};"
            ),
        }
        status, _, raw = self._http_get(self._service_login_url(), headers=headers, timeout=15)
        service_data = self._parse_account_json(status, raw, verify_code=False)
        location = str(service_data.get("location") or "")
        if not location:
            raise MijiaAuthError("小米登录服务未返回跳转地址，请稍后重试", code=service_data.get("code"))

        if service_data.get("code") == 0:
            jar = http.cookiejar.CookieJar()
            cb_status, _, cb_raw = self._http_get(
                location,
                headers={"User-Agent": self.user_agent, "Accept-Encoding": "gzip"},
                timeout=15,
                cookie_jar=jar,
            )
            cb_text = cb_raw.decode("utf-8", errors="replace").strip()
            cookies = {c.name: c.value for c in jar}
            if cb_status == 200 and (cb_text == "ok" or cookies.get("serviceToken")):
                self.auth_data.update(cookies)
                if service_data.get("ssecurity"):
                    self.auth_data["ssecurity"] = service_data["ssecurity"]
                self.auth_data["expireTime"] = int((datetime.now() + timedelta(days=30)).timestamp() * 1000)
                self._save_auth_data()
                return {"code": 0, "refreshed": True}

        parsed_qs = urllib.parse.parse_qs(urllib.parse.urlparse(location).query)
        return {k: v[0] for k, v in parsed_qs.items()}

    def check_session_valid(self, force: bool = False) -> bool:
        with self._lock:
            if not self._has_auth_tokens():
                return False
            now = time.time()
            if not force and self._available_cache is not None and (now - self._available_cache_time) < 60:
                return self._available_cache

        try:
            self._request("/v2/message/v2/check_new_msg", {"begin_at": int(time.time()) - 3600}, refresh_token=False)
            with self._lock:
                self._available_cache = True
                self._available_cache_time = time.time()
            return True
        except Exception:
            with self._lock:
                self._available_cache = False
                self._available_cache_time = 0.0
            return False

    def ensure_authenticated(self) -> None:
        if self.check_session_valid():
            return
        with self._lock:
            has_pass = bool(self.auth_data.get("passToken") and self.auth_data.get("userId"))
        if has_pass:
            try:
                loc = self._get_location()
                if loc.get("refreshed"):
                    with self._lock:
                        self._available_cache = True
                        self._available_cache_time = time.time()
                    return
            except Exception:
                pass
        raise MijiaAuthError("尚未登录米家账号或登录已过期，请先扫码登录米家账号。")

    def get_auth_status(self, verify: bool = False) -> dict[str, Any]:
        with self._lock:
            logged_in = self._has_auth_tokens()
            qr = self._public_qr_snapshot(self._qr_session)
            device_count = len(self._devices_cache[1]) if self._devices_cache else None
            home_count = len(self._homes_cache[1]) if self._homes_cache else None
            expire_ms = self.auth_data.get("expireTime")
            save_ms = self.auth_data.get("saveTime")
            masked_uid = self._masked_user_id()

        if verify and logged_in:
            logged_in = self.check_session_valid(force=True)
            if not logged_in and self.auth_data.get("passToken"):
                try:
                    self.ensure_authenticated()
                    logged_in = True
                except MijiaAuthError:
                    logged_in = False

        return {
            "logged_in": logged_in,
            "user_id_masked": masked_uid if logged_in else "",
            "region": self.region,
            "locale": self.locale,
            "save_time_ms": save_ms if logged_in else None,
            "expire_time_ms": expire_ms if logged_in else None,
            "cached_home_count": home_count,
            "cached_device_count": device_count,
            "qr_session": None if logged_in else qr,
        }

    def _public_qr_snapshot(self, session: dict[str, Any] | None) -> dict[str, Any] | None:
        if not session:
            return None
        now = time.time()
        expires_at = float(session.get("expires_at") or 0)
        remaining = max(0, int(expires_at - now))
        status = session.get("status", "pending")
        if status == "pending" and remaining <= 0:
            status = "expired"
        return {
            "session_id": session.get("session_id"),
            "status": status,
            "message": session.get("message", ""),
            "login_url": session.get("login_url", ""),
            "qr_url": session.get("qr_url", ""),
            "qr_data_url": session.get("qr_data_url", ""),
            "expires_in_secs": remaining,
            "expires_at": int(expires_at),
        }

    def start_qr_login(self, force_new: bool = False) -> dict[str, Any]:
        """Starts non-blocking Xiaomi QR code login (or silently refreshes valid token)."""
        with self._lock:
            if not force_new and self._qr_session and self._qr_session.get("status") == "pending":
                if time.time() < float(self._qr_session.get("expires_at", 0)) - 10:
                    return self._public_qr_snapshot(self._qr_session) or {}

        # Try silent refresh first unless user explicitly forces a fresh login
        if not force_new and self.auth_data.get("passToken"):
            try:
                loc = self._get_location()
                if loc.get("refreshed"):
                    with self._lock:
                        self._available_cache = True
                        self._available_cache_time = time.time()
                        self._qr_session = None
                    return {
                        "status": "confirmed",
                        "refreshed": True,
                        "message": "米家会话已自动续期，无需重新扫码",
                        "user_id_masked": self._masked_user_id(),
                    }
            except Exception:
                pass

        # Fetch fresh loginUrl params
        location_data = self._get_location(ignore_pass_token=force_new)
        if location_data.get("refreshed"):
            with self._lock:
                self._available_cache = True
                self._available_cache_time = time.time()
                self._qr_session = None
            return {
                "status": "confirmed",
                "refreshed": True,
                "message": "米家会话已自动续期，无需重新扫码",
                "user_id_masked": self._masked_user_id(),
            }

        location_data.update(
            {
                "theme": "",
                "bizDeviceType": "",
                "_hasLogo": "false",
                "_qrsize": "240",
                "_dc": str(int(time.time() * 1000)),
            }
        )
        qr_req_url = "https://account.xiaomi.com/longPolling/loginUrl?" + urllib.parse.urlencode(location_data)
        headers = {
            "User-Agent": self.user_agent,
            "Accept-Encoding": "gzip",
            "Content-Type": "application/x-www-form-urlencoded",
        }
        status, _, raw = self._http_get(qr_req_url, headers=headers, timeout=15)
        login_data = self._parse_account_json(status, raw, verify_code=True)

        qr_url = str(login_data.get("qr") or "")
        login_url = str(login_data.get("loginUrl") or "")
        lp_url = str(login_data.get("lp") or "")
        timeout_secs = int(login_data.get("timeout") or 300)
        if not lp_url or not (qr_url or login_url):
            raise MijiaAuthError("小米登录接口未返回有效二维码数据")

        qr_data_url = ""
        if qr_url:
            try:
                img_status, img_headers, img_bytes = self._http_get(
                    qr_url,
                    headers={"User-Agent": self.user_agent},
                    timeout=15,
                )
                if img_status == 200 and img_bytes:
                    ct = (img_headers.get("content-type") or "image/png").split(";")[0].strip()
                    qr_data_url = f"data:{ct};base64,{base64.b64encode(img_bytes).decode('ascii')}"
            except Exception:
                qr_data_url = ""

        session_id = f"qr_{int(time.time() * 1000)}_{random.randint(1000, 9999)}"
        cancel_event = threading.Event()
        session = {
            "session_id": session_id,
            "status": "pending",
            "message": "请打开手机「米家 App」扫码确认登录",
            "login_url": login_url,
            "qr_url": qr_url,
            "qr_data_url": qr_data_url,
            "lp_url": lp_url,
            "created_at": time.time(),
            "expires_at": time.time() + max(60, min(600, timeout_secs)),
            "cancel_event": cancel_event,
        }

        with self._lock:
            if self._qr_session and isinstance(self._qr_session.get("cancel_event"), threading.Event):
                self._qr_session["cancel_event"].set()
            self._qr_session = session

        worker = threading.Thread(
            target=self._poll_qr_login_worker,
            args=(session,),
            name=f"mijia-qr-{session_id}",
            daemon=True,
        )
        worker.start()
        return self._public_qr_snapshot(session) or {}

    def _poll_qr_login_worker(self, session: dict[str, Any]) -> None:
        cancel_event: threading.Event = session["cancel_event"]
        lp_url = str(session["lp_url"])
        headers = {
            "User-Agent": self.user_agent,
            "Accept-Encoding": "gzip",
            "Content-Type": "application/x-www-form-urlencoded",
        }
        while not cancel_event.is_set() and time.time() < float(session["expires_at"]):
            remaining = max(5, int(min(60, float(session["expires_at"]) - time.time())))
            try:
                status, _, raw = self._http_get(lp_url, headers=headers, timeout=remaining)
            except (urllib.error.URLError, TimeoutError, socket.timeout):
                continue
            except Exception as exc:
                with self._lock:
                    if not cancel_event.is_set():
                        session["status"] = "error"
                        session["message"] = f"轮询登录状态异常: {exc}"
                return

            if cancel_event.is_set():
                return

            try:
                lp_data = self._parse_account_json(status, raw, verify_code=False)
            except Exception as exc:
                with self._lock:
                    session["status"] = "error"
                    session["message"] = str(exc)
                return

            code = lp_data.get("code")
            if code == 0 and lp_data.get("location"):
                try:
                    jar = http.cookiejar.CookieJar()
                    cb_status, _, _ = self._http_get(
                        str(lp_data["location"]),
                        headers={"User-Agent": self.user_agent, "Accept-Encoding": "gzip"},
                        timeout=20,
                        cookie_jar=jar,
                    )
                    cookies = {c.name: c.value for c in jar}
                    if cb_status != 200 or not cookies.get("serviceToken"):
                        raise MijiaAuthError(f"换取 serviceToken 失败 (HTTP {cb_status})")

                    with self._lock:
                        for key in ("psecurity", "nonce", "ssecurity", "passToken", "userId", "cUserId"):
                            if key in lp_data and lp_data[key] is not None:
                                self.auth_data[key] = lp_data[key]
                        self.auth_data.update(cookies)
                        self.auth_data["expireTime"] = int(
                            (datetime.now() + timedelta(days=30)).timestamp() * 1000
                        )
                        self._save_auth_data()
                        self._available_cache = True
                        self._available_cache_time = time.time()
                        self._clear_data_caches()
                        session["status"] = "confirmed"
                        session["message"] = "米家账号登录成功"

                    if self.on_auth_changed:
                        try:
                            self.on_auth_changed({"event": "logged_in", "user_id_masked": self._masked_user_id()})
                        except Exception:
                            pass
                    return
                except Exception as exc:
                    with self._lock:
                        session["status"] = "error"
                        session["message"] = f"完成登录回调失败: {exc}"
                    return

            if code in (70016, 70022, 87001):
                # Still waiting or QR scanned pending confirmation
                time.sleep(1.0)
                continue

            # Expired or explicit error from Xiaomi passport
            desc = str(lp_data.get("desc") or lp_data.get("description") or f"登录已过期 (code={code})")
            with self._lock:
                session["status"] = "expired" if "timeout" in desc.lower() or "expire" in desc.lower() else "error"
                session["message"] = desc
            return

        with self._lock:
            if not cancel_event.is_set() and session.get("status") == "pending":
                session["status"] = "expired"
                session["message"] = "二维码已过期，请重新生成"

    def get_qr_login_status(self, session_id: str | None = None) -> dict[str, Any]:
        with self._lock:
            if not self._qr_session:
                return {
                    "status": "idle",
                    "logged_in": self._has_auth_tokens(),
                    "user_id_masked": self._masked_user_id() if self._has_auth_tokens() else "",
                }
            if session_id and self._qr_session.get("session_id") != session_id:
                return {
                    "status": "superseded",
                    "logged_in": self._has_auth_tokens(),
                    "message": "该二维码会话已被新会话替代",
                }
            snap = self._public_qr_snapshot(self._qr_session) or {}
            snap["logged_in"] = self._has_auth_tokens()
            snap["user_id_masked"] = self._masked_user_id() if snap["logged_in"] else ""
            return snap

    def cancel_qr_login(self) -> dict[str, Any]:
        with self._lock:
            if self._qr_session and isinstance(self._qr_session.get("cancel_event"), threading.Event):
                self._qr_session["cancel_event"].set()
                self._qr_session["status"] = "cancelled"
                self._qr_session["message"] = "已取消扫码登录"
            self._qr_session = None
        return {"ok": True}

    def logout(self) -> dict[str, Any]:
        with self._lock:
            if self._qr_session and isinstance(self._qr_session.get("cancel_event"), threading.Event):
                self._qr_session["cancel_event"].set()
            self._qr_session = None
            self.auth_data = {}
            self._available_cache = False
            self._available_cache_time = 0.0
            self._clear_data_caches()
            if self.auth_path.exists():
                try:
                    self.auth_path.unlink()
                except OSError:
                    pass
        if self.on_auth_changed:
            try:
                self.on_auth_changed({"event": "logged_out"})
            except Exception:
                pass
        return {"logged_in": False, "message": "已退出米家账号并清除本地会话"}

    # ── Encrypted Xiaomi Cloud API transport ────────────────────────────

    def _request(self, uri: str, data: dict[str, Any], refresh_token: bool = True) -> Any:
        if refresh_token:
            self.ensure_authenticated()

        with self._lock:
            if not self._has_auth_tokens():
                raise MijiaAuthError("尚未登录米家账号")
            ssecurity = str(self.auth_data["ssecurity"])
            headers = self._build_api_headers()

        url = self.api_base_url + uri
        nonce = gen_nonce()
        signed_nonce = get_signed_nonce(ssecurity, nonce)
        payload = {"data": json.dumps(data, separators=(",", ":"), ensure_ascii=False)}
        enc_params = generate_enc_params(uri, "POST", signed_nonce, nonce, payload, ssecurity)

        status, _, raw = self._http_post_form(url, enc_params, headers=headers, timeout=20)
        text = raw.decode("utf-8", errors="replace").strip()

        if status == 401:
            with self._lock:
                self._available_cache = False
                self._available_cache_time = 0.0
            raise MijiaAuthError("米家登录令牌已失效 (HTTP 401)，请重新扫码登录", code=401)

        if status != 200:
            raise MijiaApiError(f"米家云端请求失败 (HTTP {status}): {text[:240]}", code=status)

        try:
            ret_data = json.loads(text)
        except json.JSONDecodeError:
            try:
                dec_text = decrypt_response_payload(ssecurity, nonce, text)
                ret_data = json.loads(dec_text)
            except Exception as exc:
                raise MijiaApiError(f"解密米家接口响应失败 ({uri}): {exc}") from exc

        code = ret_data.get("code", 0)
        if code != 0 or "result" not in ret_data:
            msg = str(ret_data.get("message") or ret_data.get("desc") or MIOT_ERROR_CODES.get(str(code), "未知错误"))
            raise MijiaApiError(f"米家接口 {uri} 返回错误 ({code}): {msg}", code=code)
        return ret_data["result"]

    # ── Homes, Rooms, Devices, Scenes, Consumables ──────────────────────

    def get_homes(self, force_refresh: bool = False) -> list[dict[str, Any]]:
        now = time.time()
        with self._lock:
            if not force_refresh and self._homes_cache and (now - self._homes_cache[0]) < self.cache_ttl_secs:
                return list(self._homes_cache[1])

        res = self._request(
            "/v2/homeroom/gethome_merged",
            {
                "fg": True,
                "fetch_share": True,
                "fetch_share_dev": True,
                "fetch_cariot": True,
                "limit": 300,
                "app_ver": 7,
                "plat_form": 0,
            },
        )
        raw_homes = res.get("homelist") or []
        homes: list[dict[str, Any]] = []
        for h in raw_homes:
            rooms: list[dict[str, Any]] = []
            for r in h.get("roomlist") or []:
                rooms.append(
                    {
                        "id": str(r.get("id") or ""),
                        "name": str(r.get("name") or "未命名房间"),
                        "dids": [str(d) for d in (r.get("dids") or [])],
                    }
                )
            homes.append(
                {
                    "id": str(h.get("id") or ""),
                    "name": str(h.get("name") or "我的家"),
                    "uid": int(h.get("uid") or 0),
                    "dids": [str(d) for d in (h.get("dids") or [])],
                    "rooms": rooms,
                }
            )
        with self._lock:
            self._homes_cache = (time.time(), homes)
        return list(homes)

    def _get_home_owner(self, home_id: str) -> int:
        homes = self.get_homes()
        for h in homes:
            if str(h["id"]) == str(home_id):
                return int(h["uid"])
        raise MijiaApiError(f"未找到家庭 ID: {home_id}")

    def _fetch_home_devices(self, home: dict[str, Any]) -> list[dict[str, Any]]:
        uri = "/home/home_device_list"
        start_did = ""
        has_more = True
        raw_devices: list[dict[str, Any]] = []
        home_id = str(home["id"])
        owner_uid = int(home["uid"])

        room_by_did: dict[str, tuple[str, str]] = {}
        for room in home.get("rooms") or []:
            for did in room.get("dids") or []:
                room_by_did[str(did)] = (str(room["id"]), str(room["name"]))

        while has_more:
            ret = self._request(
                uri,
                {
                    "home_owner": owner_uid,
                    "home_id": int(home_id),
                    "limit": 200,
                    "start_did": start_did,
                    "get_split_device": True,
                    "support_smart_home": True,
                    "get_cariot_device": True,
                    "get_third_device": True,
                },
            )
            batch = ret.get("device_info") or [] if isinstance(ret, dict) else []
            raw_devices.extend(batch)
            start_did = str(ret.get("max_did") or "") if isinstance(ret, dict) else ""
            has_more = bool(isinstance(ret, dict) and ret.get("has_more") and start_did)

        normalized: list[dict[str, Any]] = []
        for dev in raw_devices:
            did = str(dev.get("did") or "")
            room_id, room_name = room_by_did.get(did, ("", "未分配房间"))
            spec_type = str(dev.get("spec_type") or "")
            model = str(dev.get("model") or "")
            category = infer_device_category(spec_type, model)
            normalized.append(
                {
                    "did": did,
                    "name": str(dev.get("name") or model or did),
                    "model": model,
                    "spec_type": spec_type,
                    "home_id": home_id,
                    "home_name": str(home.get("name") or ""),
                    "room_id": room_id,
                    "room_name": room_name,
                    "online": bool(dev.get("isOnline")),
                    "category": category,
                    "category_label": CATEGORY_ZH_LABELS.get(category, "智能设备"),
                    "sensitive": category in SENSITIVE_CATEGORIES,
                    "parent_id": str(dev.get("parent_id") or ""),
                    "mac": str(dev.get("mac") or ""),
                    "localip": str(dev.get("localip") or ""),
                    "uid": dev.get("uid"),
                    "shared": False,
                }
            )
        return normalized

    def _fetch_shared_devices(self) -> list[dict[str, Any]]:
        try:
            ret = self._request(
                "/v2/home/device_list_page",
                {
                    "ssid": "<unknown ssid>",
                    "bssid": "02:00:00:00:00:00",
                    "getVirtualModel": True,
                    "getHuamiDevices": 1,
                    "get_split_device": True,
                    "support_smart_home": True,
                    "get_cariot_device": True,
                    "get_third_device": True,
                    "get_phone_device": True,
                    "get_miwear_device": True,
                },
            )
        except Exception:
            return []

        items = ret.get("list") or [] if isinstance(ret, dict) else []
        out: list[dict[str, Any]] = []
        for dev in items:
            if not dev.get("owner"):
                continue
            spec_type = str(dev.get("spec_type") or "")
            model = str(dev.get("model") or "")
            category = infer_device_category(spec_type, model)
            out.append(
                {
                    "did": str(dev.get("did") or ""),
                    "name": str(dev.get("name") or model or dev.get("did") or ""),
                    "model": model,
                    "spec_type": spec_type,
                    "home_id": "shared",
                    "home_name": "他人共享",
                    "room_id": "",
                    "room_name": "共享设备",
                    "online": bool(dev.get("isOnline")),
                    "category": category,
                    "category_label": CATEGORY_ZH_LABELS.get(category, "智能设备"),
                    "sensitive": category in SENSITIVE_CATEGORIES,
                    "parent_id": str(dev.get("parent_id") or ""),
                    "mac": str(dev.get("mac") or ""),
                    "localip": str(dev.get("localip") or ""),
                    "uid": dev.get("uid"),
                    "shared": True,
                }
            )
        return out

    def get_devices(
        self,
        *,
        home_id: str | None = None,
        room_name: str | None = None,
        keyword: str | None = None,
        category: str | None = None,
        online_only: bool = False,
        force_refresh: bool = False,
    ) -> list[dict[str, Any]]:
        now = time.time()
        with self._lock:
            cached = (
                list(self._devices_cache[1])
                if (not force_refresh and self._devices_cache and (now - self._devices_cache[0]) < self.cache_ttl_secs)
                else None
            )

        if cached is None:
            homes = self.get_homes(force_refresh=force_refresh)
            all_devs: list[dict[str, Any]] = []
            seen_dids: set[str] = set()
            for h in homes:
                for d in self._fetch_home_devices(h):
                    if d["did"] and d["did"] not in seen_dids:
                        seen_dids.add(d["did"])
                        all_devs.append(d)
            if self.include_shared:
                for d in self._fetch_shared_devices():
                    if d["did"] and d["did"] not in seen_dids:
                        seen_dids.add(d["did"])
                        all_devs.append(d)
            with self._lock:
                self._devices_cache = (time.time(), all_devs)
            cached = list(all_devs)

        result = cached
        if home_id:
            result = [d for d in result if str(d.get("home_id")) == str(home_id)]
        if room_name:
            rn = room_name.strip().lower()
            result = [d for d in result if rn in str(d.get("room_name") or "").lower()]
        if category:
            cat = category.strip().lower()
            result = [d for d in result if str(d.get("category") or "").lower() == cat]
        if online_only:
            result = [d for d in result if d.get("online")]
        if keyword:
            kw = keyword.strip().lower()
            result = [
                d
                for d in result
                if kw in str(d.get("name") or "").lower()
                or kw in str(d.get("model") or "").lower()
                or kw in str(d.get("room_name") or "").lower()
                or kw in str(d.get("did") or "").lower()
                or kw in str(d.get("category_label") or "").lower()
            ]
        return result

    def resolve_device(self, *, did: str | None = None, device_name: str | None = None) -> dict[str, Any]:
        devices = self.get_devices()
        if did:
            clean_did = str(did).strip()
            for d in devices:
                if d["did"] == clean_did:
                    return d
            raise MijiaError(f"未找到 did={clean_did} 的设备，请先刷新设备列表")

        if not device_name or not str(device_name).strip():
            raise MijiaError("必须提供 did 或 device_name 参数之一")

        target = str(device_name).strip()
        exact = [d for d in devices if d["name"] == target]
        if len(exact) == 1:
            return exact[0]
        if len(exact) > 1:
            choices = ", ".join(f"{d['name']}({d['room_name']}, did={d['did']})" for d in exact)
            raise MijiaError(f"找到多个同名设备 `{target}`，请通过 did 指定: {choices}")

        low = target.lower()
        partial = [d for d in devices if low in d["name"].lower() or low in f"{d['room_name']}{d['name']}".lower()]
        if len(partial) == 1:
            return partial[0]
        if len(partial) > 1:
            choices = ", ".join(f"{d['name']}({d['room_name']}, did={d['did']})" for d in partial[:8])
            raise MijiaError(f"匹配到多个设备，请明确名称或提供 did: {choices}")
        raise MijiaError(f"未找到名称匹配 `{target}` 的米家设备")

    # ── MIoT-Spec resolution & disk caching ─────────────────────────────

    def _lookup_spec_type_by_model(self, model: str) -> str:
        clean_model = str(model or "").strip()
        if not clean_model:
            return ""
        index_data: dict[str, str] = {}
        try:
            if self.spec_index_path.is_file():
                age = time.time() - self.spec_index_path.stat().st_mtime
                if age < 86400:
                    loaded = json.loads(self.spec_index_path.read_text(encoding="utf-8"))
                    if isinstance(loaded, dict):
                        index_data = loaded
        except Exception:
            index_data = {}

        if not index_data:
            try:
                status, _, raw = self._http_get(
                    MIOT_SPEC_INSTANCES_URL,
                    headers={"User-Agent": "AstmoraMijiaPlugin/1.0", "Accept-Encoding": "gzip"},
                    timeout=20,
                )
                if status == 200:
                    payload = json.loads(raw.decode("utf-8"))
                    mapping: dict[str, str] = {}
                    for inst in payload.get("instances") or []:
                        m = str(inst.get("model") or "")
                        t = str(inst.get("type") or "")
                        if m and t:
                            mapping[m] = t
                    index_data = mapping
                    _atomic_write_json(self.spec_index_path, mapping)
            except Exception:
                return ""
        return index_data.get(clean_model, "")

    def get_device_spec(
        self,
        *,
        spec_type: str | None = None,
        model: str | None = None,
        did: str | None = None,
        device_name: str | None = None,
        force_refresh: bool = False,
    ) -> dict[str, Any]:
        dev: dict[str, Any] | None = None
        if not spec_type and (did or device_name):
            dev = self.resolve_device(did=did, device_name=device_name)
            spec_type = dev.get("spec_type") or ""
            model = model or dev.get("model") or ""

        if not spec_type and model:
            spec_type = self._lookup_spec_type_by_model(model)

        clean_spec = str(spec_type or "").strip()
        if not clean_spec:
            raise MijiaError("该设备未提供 MIoT spec_type 且无法从型号目录匹配规格")

        with self._lock:
            if not force_refresh and clean_spec in self._spec_mem_cache:
                return self._spec_mem_cache[clean_spec]

        safe_name = re.sub(r"[^A-Za-z0-9_.-]+", "_", clean_spec)
        cache_file = self.spec_cache_dir / f"{safe_name}.json"
        if not force_refresh and cache_file.is_file():
            try:
                cached = json.loads(cache_file.read_text(encoding="utf-8"))
                if isinstance(cached, dict) and cached.get("version") == SPEC_CACHE_VERSION:
                    with self._lock:
                        self._spec_mem_cache[clean_spec] = cached
                    return cached
            except Exception:
                pass

        url = f"{MIOT_SPEC_INSTANCE_URL}?{urllib.parse.urlencode({'type': clean_spec})}"
        status, _, raw = self._http_get(
            url,
            headers={"User-Agent": "AstmoraMijiaPlugin/1.0", "Accept-Encoding": "gzip"},
            timeout=15,
        )
        if status != 200:
            raise MijiaError(f"拉取 MIoT-Spec 规格失败 (HTTP {status}): {clean_spec}")
        try:
            content = json.loads(raw.decode("utf-8"))
        except json.JSONDecodeError as exc:
            raise MijiaError(f"解析 MIoT-Spec JSON 失败: {clean_spec}") from exc

        parsed = parse_miot_spec_json(clean_spec, content)
        _atomic_write_json(cache_file, parsed)
        with self._lock:
            self._spec_mem_cache[clean_spec] = parsed
        return parsed

    # ── Property Read / Write & Action Execution ────────────────────────

    def get_raw_properties(self, items: list[dict[str, Any]]) -> list[dict[str, Any]]:
        if not items:
            return []
        results: list[dict[str, Any]] = []
        chunk_size = 15
        for idx in range(0, len(items), chunk_size):
            batch = [
                {"did": str(it["did"]), "siid": int(it["siid"]), "piid": int(it["piid"])}
                for it in items[idx : idx + chunk_size]
            ]
            res = self._request("/miotspec/prop/get", {"params": batch, "datasource": 1})
            if isinstance(res, list):
                results.extend(res)
            elif isinstance(res, dict):
                results.append(res)
        return results

    def set_raw_properties(self, items: list[dict[str, Any]]) -> list[dict[str, Any]]:
        if not items:
            return []
        batch = [
            {
                "did": str(it["did"]),
                "siid": int(it["siid"]),
                "piid": int(it["piid"]),
                "value": it["value"],
            }
            for it in items
        ]
        res = self._request("/miotspec/prop/set", {"params": batch})
        rows = res if isinstance(res, list) else [res]
        for row in rows:
            code = row.get("code", 0)
            if code in (0, 1):
                row["ok"] = True
                row["message"] = "成功" if code == 0 else "指令已下发到网关"
            else:
                row["ok"] = False
                row["message"] = MIOT_ERROR_CODES.get(str(code), f"错误码 {code}")
        return rows

    def get_device_state(
        self,
        *,
        did: str | None = None,
        device_name: str | None = None,
        prop_names: list[str] | None = None,
        include_spec: bool = True,
    ) -> dict[str, Any]:
        dev = self.resolve_device(did=did, device_name=device_name)
        spec = self.get_device_spec(spec_type=dev.get("spec_type"), model=dev.get("model"))
        readable = [p for p in spec["properties"] if "r" in str(p.get("rw") or "")]
        if prop_names:
            wanted = {str(n).strip().replace("_", "-") for n in prop_names if str(n).strip()}
            selected = [
                p
                for p in readable
                if p["name"] in wanted or p["name"].replace("_", "-") in wanted
            ]
        else:
            selected = readable

        req_items = [{"did": dev["did"], "siid": p["siid"], "piid": p["piid"]} for p in selected]
        raw_values = self.get_raw_properties(req_items) if req_items else []
        by_iid = {(int(r.get("siid", -1)), int(r.get("piid", -1))): r for r in raw_values}

        values_out: list[dict[str, Any]] = []
        values_map: dict[str, Any] = {}
        for p in selected:
            row = by_iid.get((p["siid"], p["piid"]), {})
            code = row.get("code", -1)
            val = row.get("value") if code == 0 else None
            display_val = val
            if code == 0 and isinstance(p.get("value_list"), list):
                for vl in p["value_list"]:
                    if vl["value"] == val:
                        display_val = vl.get("label") or vl.get("description") or val
                        break
            entry = {
                "name": p["name"],
                "label": p["label"],
                "siid": p["siid"],
                "piid": p["piid"],
                "type": p["type"],
                "rw": p["rw"],
                "unit": p["unit"],
                "code": code,
                "ok": code == 0,
                "value": val,
                "display_value": display_val,
                "update_time": row.get("updateTime"),
                "error": "" if code == 0 else MIOT_ERROR_CODES.get(str(code), f"错误码 {code}"),
            }
            values_out.append(entry)
            if code == 0:
                values_map[p["name"]] = val

        result: dict[str, Any] = {
            "device": dev,
            "values": values_out,
            "values_map": values_map,
        }
        if include_spec:
            result["spec"] = spec
        return result

    def get_quick_states(self, dids: list[str] | None = None, limit: int = 30) -> dict[str, Any]:
        """Batch-fetches power switch, key metrics, and card-level controls for online devices."""
        devices = self.get_devices()
        if dids:
            wanted = {str(d).strip() for d in dids}
            targets = [d for d in devices if d["did"] in wanted]
        else:
            targets = [d for d in devices if d.get("online")][:limit]

        card_priority_names = {
            "on",
            "brightness",
            "color-temperature",
            "fan-level",
            "speed-level",
            "mode",
            "horizontal-swing",
            "vertical-swing",
            "temperature",
            "target-temperature",
            "relative-humidity",
            "volume",
            "mute",
            "fault",
            "desiccant-left-time",
            "physical-controls-locked",
            "pm2.5-density",
            "battery-level",
            "electric-power",
            "current-position",
            "target-position",
        }

        query_items: list[dict[str, Any]] = []
        meta_lookup: dict[tuple[str, int, int], tuple[dict[str, Any], dict[str, Any]]] = {}
        spec_by_did: dict[str, dict[str, Any]] = {}

        for dev in targets:
            if not dev.get("online"):
                continue
            try:
                spec = self.get_device_spec(spec_type=dev.get("spec_type"), model=dev.get("model"))
            except Exception:
                continue
            spec_by_did[dev["did"]] = spec
            seen_iids: set[tuple[int, int]] = set()
            props_by_iid = {(p["siid"], p["piid"]): p for p in spec["properties"]}

            # Collect quick props + card-priority readable properties (up to 10 per device)
            selected_props: list[dict[str, Any]] = []
            for qp in spec.get("quick_props") or []:
                pair = (qp["siid"], qp["piid"])
                if pair in props_by_iid and pair not in seen_iids:
                    selected_props.append(props_by_iid[pair])
                    seen_iids.add(pair)
            for p in spec["properties"]:
                if "r" not in str(p.get("rw") or ""):
                    continue
                pair = (p["siid"], p["piid"])
                if pair in seen_iids:
                    continue
                base_name = p["name"].split("-", 1)[0] if re.search(r"-\d+$", p["name"]) else p["name"]
                if p["name"] in card_priority_names or base_name in card_priority_names:
                    selected_props.append(p)
                    seen_iids.add(pair)
                if len(selected_props) >= 10:
                    break

            for prop in selected_props:
                query_items.append({"did": dev["did"], "siid": prop["siid"], "piid": prop["piid"]})
                meta_lookup[(dev["did"], prop["siid"], prop["piid"])] = (dev, prop)

        raw_rows = self.get_raw_properties(query_items) if query_items else []
        states: dict[str, dict[str, Any]] = {}
        for dev in targets:
            spec = spec_by_did.get(dev["did"])
            states[dev["did"]] = {
                "did": dev["did"],
                "online": bool(dev.get("online")),
                "power_prop": spec.get("power_prop") if spec else None,
                "power_on": None,
                "metrics": [],
                "values_map": {},
                "properties": spec.get("properties", []) if spec else [],
                "actions": spec.get("actions", []) if spec else [],
            }

        quick_set_by_did = {
            did: {(qp["siid"], qp["piid"]) for qp in (sp.get("quick_props") or [])}
            for did, sp in spec_by_did.items()
        }

        for row in raw_rows:
            did = str(row.get("did") or "")
            siid = int(row.get("siid", -1))
            piid = int(row.get("piid", -1))
            code = row.get("code", -1)
            if code != 0 or did not in states:
                continue
            pair = meta_lookup.get((did, siid, piid))
            if not pair:
                continue
            _, prop = pair
            val = row.get("value")
            states[did]["values_map"][prop["name"]] = val
            pprop = states[did].get("power_prop")
            if pprop and pprop["siid"] == siid and pprop["piid"] == piid:
                states[did]["power_on"] = bool(val)
            elif (siid, piid) in quick_set_by_did.get(did, set()):
                display = val
                if isinstance(prop.get("value_list"), list):
                    for vl in prop["value_list"]:
                        if vl["value"] == val:
                            display = vl.get("label") or vl.get("description") or val
                            break
                states[did]["metrics"].append(
                    {
                        "name": prop["name"],
                        "label": prop["label"],
                        "value": val,
                        "display_value": display,
                        "unit": prop.get("unit") or "",
                    }
                )
        return {"states": states, "queried_count": len(query_items)}

    def set_device_property(
        self,
        *,
        did: str | None = None,
        device_name: str | None = None,
        prop_name: str | None = None,
        siid: int | None = None,
        piid: int | None = None,
        value: Any = None,
    ) -> dict[str, Any]:
        dev = self.resolve_device(did=did, device_name=device_name)
        spec_prop: dict[str, Any] | None = None

        if prop_name:
            spec = self.get_device_spec(spec_type=dev.get("spec_type"), model=dev.get("model"))
            target_name = str(prop_name).strip()
            norm_target = target_name.replace("_", "-")
            for p in spec["properties"]:
                if p["name"] == target_name or p["name"].replace("_", "-") == norm_target:
                    spec_prop = p
                    break
            if spec_prop is None:
                avail = ", ".join(p["name"] for p in spec["properties"] if "w" in str(p.get("rw") or ""))
                raise MijiaError(f"设备 `{dev['name']}` 不支持属性 `{prop_name}`。可写属性: {avail or '无'}")
            siid = int(spec_prop["siid"])
            piid = int(spec_prop["piid"])
            value = coerce_and_validate_prop_value(spec_prop, value)
        elif siid is not None and piid is not None:
            siid = int(siid)
            piid = int(piid)
            # Best-effort spec lookup for validation/coercion
            try:
                spec = self.get_device_spec(spec_type=dev.get("spec_type"), model=dev.get("model"))
                for p in spec["properties"]:
                    if p["siid"] == siid and p["piid"] == piid:
                        spec_prop = p
                        value = coerce_and_validate_prop_value(spec_prop, value)
                        break
            except MijiaError:
                raise
            except Exception:
                pass
        else:
            raise MijiaError("必须提供 prop_name 或 (siid + piid)")

        rows = self.set_raw_properties([{"did": dev["did"], "siid": siid, "piid": piid, "value": value}])
        first = rows[0] if rows else {"ok": False, "code": -1, "message": "无返回结果"}
        return {
            "device": {"did": dev["did"], "name": dev["name"], "room_name": dev["room_name"]},
            "property": spec_prop["name"] if spec_prop else f"{siid}.{piid}",
            "label": spec_prop["label"] if spec_prop else f"{siid}.{piid}",
            "siid": siid,
            "piid": piid,
            "value": value,
            "result": first,
            "ok": bool(first.get("ok")),
        }

    def run_device_action(
        self,
        *,
        did: str | None = None,
        device_name: str | None = None,
        action_name: str | None = None,
        siid: int | None = None,
        aiid: int | None = None,
        in_values: list[Any] | None = None,
    ) -> dict[str, Any]:
        dev = self.resolve_device(did=did, device_name=device_name)
        spec_act: dict[str, Any] | None = None
        if action_name:
            spec = self.get_device_spec(spec_type=dev.get("spec_type"), model=dev.get("model"))
            target = str(action_name).strip()
            norm = target.replace("_", "-")
            for a in spec["actions"]:
                if a["name"] == target or a["name"].replace("_", "-") == norm:
                    spec_act = a
                    break
            if spec_act is None:
                avail = ", ".join(a["name"] for a in spec["actions"])
                raise MijiaError(f"设备 `{dev['name']}` 不支持动作 `{action_name}`。可用动作: {avail or '无'}")
            siid = int(spec_act["siid"])
            aiid = int(spec_act["aiid"])
        elif siid is not None and aiid is not None:
            siid = int(siid)
            aiid = int(aiid)
        else:
            raise MijiaError("必须提供 action_name 或 (siid + aiid)")

        param: dict[str, Any] = {
            "did": dev["did"],
            "siid": siid,
            "aiid": aiid,
            "in": list(in_values) if in_values else [],
        }

        ret = self._request("/miotspec/action", {"params": param})
        code = ret.get("code", 0) if isinstance(ret, dict) else 0
        ok = code in (0, 1)
        msg = "成功" if code == 0 else ("指令已下发到网关" if code == 1 else MIOT_ERROR_CODES.get(str(code), f"错误码 {code}"))
        return {
            "device": {"did": dev["did"], "name": dev["name"], "room_name": dev["room_name"]},
            "action": spec_act["name"] if spec_act else f"{siid}.{aiid}",
            "label": spec_act["label"] if spec_act else f"{siid}.{aiid}",
            "siid": siid,
            "aiid": aiid,
            "in": in_values or [],
            "ok": ok,
            "code": code,
            "message": msg,
            "raw": ret,
        }

    # ── Manual Scenes & Consumables ─────────────────────────────────────

    def get_scenes(
        self,
        *,
        home_id: str | None = None,
        keyword: str | None = None,
        force_refresh: bool = False,
    ) -> list[dict[str, Any]]:
        now = time.time()
        with self._lock:
            cached = (
                list(self._scenes_cache[1])
                if (not force_refresh and self._scenes_cache and (now - self._scenes_cache[0]) < self.cache_ttl_secs)
                else None
            )

        if cached is None:
            homes = self.get_homes(force_refresh=force_refresh)
            scenes: list[dict[str, Any]] = []
            for h in homes:
                ret = self._request(
                    "/appgateway/miot/appsceneservice/AppSceneService/GetSimpleSceneList",
                    {
                        "app_version": 12,
                        "get_type": 2,
                        "home_id": str(h["id"]),
                        "owner_uid": int(h["uid"]),
                    },
                )
                for sc in (ret.get("manual_scene_info_list") or []) if isinstance(ret, dict) else []:
                    scenes.append(
                        {
                            "scene_id": str(sc.get("scene_id") or ""),
                            "name": str(sc.get("name") or "未命名场景"),
                            "home_id": str(h["id"]),
                            "home_name": str(h["name"]),
                            "enable": bool(sc.get("enable", True)),
                            "icon": str(sc.get("icon") or ""),
                        }
                    )
            with self._lock:
                self._scenes_cache = (time.time(), scenes)
            cached = list(scenes)

        result = cached
        if home_id:
            result = [s for s in result if str(s.get("home_id")) == str(home_id)]
        if keyword:
            kw = keyword.strip().lower()
            result = [s for s in result if kw in str(s.get("name") or "").lower()]
        return result

    def run_scene(
        self,
        *,
        scene_id: str | None = None,
        scene_name: str | None = None,
        home_id: str | None = None,
    ) -> dict[str, Any]:
        scenes = self.get_scenes(home_id=home_id)
        target: dict[str, Any] | None = None
        if scene_id:
            sid = str(scene_id).strip()
            for s in scenes:
                if s["scene_id"] == sid:
                    target = s
                    break
            if target is None and home_id:
                target = {"scene_id": sid, "name": sid, "home_id": str(home_id), "home_name": ""}
            elif target is None:
                raise MijiaError(f"未找到 scene_id={sid} 的手动场景")
        elif scene_name:
            name_q = str(scene_name).strip()
            exact = [s for s in scenes if s["name"] == name_q]
            if len(exact) == 1:
                target = exact[0]
            elif len(exact) > 1:
                raise MijiaError(f"存在多个同名场景 `{name_q}`，请指定 scene_id 或 home_id")
            else:
                partial = [s for s in scenes if name_q.lower() in s["name"].lower()]
                if len(partial) == 1:
                    target = partial[0]
                elif len(partial) > 1:
                    names = ", ".join(f"{s['name']}({s['scene_id']})" for s in partial[:6])
                    raise MijiaError(f"匹配到多个场景，请明确指定: {names}")
                else:
                    raise MijiaError(f"未找到名称匹配 `{name_q}` 的手动场景")
        else:
            raise MijiaError("必须提供 scene_id 或 scene_name")

        owner_uid = self._get_home_owner(target["home_id"])
        ret = self._request(
            "/appgateway/miot/appsceneservice/AppSceneService/NewRunScene",
            {
                "scene_id": target["scene_id"],
                "scene_type": 2,
                "phone_id": "null",
                "home_id": str(target["home_id"]),
                "owner_uid": owner_uid,
            },
        )
        return {
            "ok": bool(ret) if isinstance(ret, bool) else True,
            "scene": target,
            "result": ret,
            "message": f"已执行场景「{target['name']}」",
        }

    def get_consumables(self, *, home_id: str | None = None) -> list[dict[str, Any]]:
        homes = self.get_homes()
        target_homes = [h for h in homes if not home_id or str(h["id"]) == str(home_id)]
        items_out: list[dict[str, Any]] = []
        for h in target_homes:
            try:
                ret = self._request(
                    "/v2/home/standard_consumable_items",
                    {"home_id": int(h["id"]), "owner_id": int(h["uid"]), "filter_ignore": True},
                )
            except Exception:
                continue
            raw_groups = (ret.get("items") or []) if isinstance(ret, dict) else []
            for group in raw_groups:
                for item in group.get("consumes_data") or []:
                    details = item.get("details")
                    if isinstance(details, list):
                        detail_list = details
                    elif isinstance(details, dict):
                        detail_list = [details]
                    else:
                        detail_list = []
                    for d in detail_list:
                        val_raw = d.get("value")
                        pct: float | None = None
                        try:
                            pct = float(val_raw)
                        except (TypeError, ValueError):
                            pct = None
                        items_out.append(
                            {
                                "home_id": str(h["id"]),
                                "home_name": str(h["name"]),
                                "did": str(item.get("did") or ""),
                                "device_name": str(item.get("name") or item.get("did") or ""),
                                "consumable_id": str(d.get("id") or ""),
                                "description": str(d.get("description") or "耗材"),
                                "consumable_type": str(d.get("consumable_type") or ""),
                                "value": val_raw,
                                "percent": pct,
                            }
                        )
        items_out.sort(key=lambda x: (x["percent"] is None, x["percent"] if x["percent"] is not None else 999))
        return items_out
