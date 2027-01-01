#!/usr/bin/env python3
"""Caiyun Weather API v2.6 client (stdlib only). Token never logged or returned."""
from __future__ import annotations

import json
import re
import threading
import time
import urllib.error
import urllib.request
from typing import Any, Callable

API_HOST = "https://api.caiyunapp.com"
UA = "AstmoraCaiyunWeather/1.0"
DEFAULT_CITY = "深圳"
DEFAULT_TTL = 300
LOCATE_TTL = 600
IPINFO_URL = "https://ipinfo.io/json"
IPAPI_URL = "http://ip-api.com/json/?lang=zh-CN"
EN_CITY_ZH = {
    "shenzhen": "深圳", "guangzhou": "广州", "beijing": "北京", "shanghai": "上海",
    "hangzhou": "杭州", "dongguan": "东莞", "foshan": "佛山", "chengdu": "成都",
    "nanjing": "南京", "wuhan": "武汉", "xiamen": "厦门", "zhuhai": "珠海",
    "hong kong": "香港", "macau": "澳门", "taipei": "台北",
}
RAIN_MM = 0.08

SKYCON_ZH = {
    "CLEAR_DAY": "晴", "CLEAR_NIGHT": "晴",
    "PARTLY_CLOUDY_DAY": "多云", "PARTLY_CLOUDY_NIGHT": "多云",
    "CLOUDY": "阴", "LIGHT_HAZE": "轻度雾霾", "MODERATE_HAZE": "中度雾霾",
    "HEAVY_HAZE": "重度雾霾", "LIGHT_RAIN": "小雨", "MODERATE_RAIN": "中雨",
    "HEAVY_RAIN": "大雨", "STORM_RAIN": "暴雨", "FOG": "雾",
    "LIGHT_SNOW": "小雪", "MODERATE_SNOW": "中雪", "HEAVY_SNOW": "大雪",
    "STORM_SNOW": "暴雪", "DUST": "浮尘", "SAND": "沙尘", "WIND": "大风",
}

CITIES: dict[str, tuple[float, float]] = {
    "北京": (116.4074, 39.9042), "上海": (121.4737, 31.2304),
    "广州": (113.2644, 23.1291), "深圳": (114.0579, 22.5431),
    "杭州": (120.1551, 30.2741), "成都": (104.0665, 30.5723),
    "重庆": (106.5516, 29.5630), "武汉": (114.3054, 30.5931),
    "西安": (108.9398, 34.3416), "南京": (118.7969, 32.0603),
    "苏州": (120.5853, 31.2989), "天津": (117.2010, 39.0842),
    "长沙": (112.9388, 28.2282), "郑州": (113.6254, 34.7466),
    "青岛": (120.3826, 36.0671), "厦门": (118.0894, 24.4798),
    "福州": (119.2965, 26.0745), "合肥": (117.2272, 31.8206),
    "济南": (117.1201, 36.6512), "沈阳": (123.4315, 41.8057),
    "大连": (121.6147, 38.9140), "哈尔滨": (126.5349, 45.8038),
    "长春": (125.3235, 43.8171), "昆明": (102.8329, 24.8801),
    "贵阳": (106.6302, 26.6477), "南宁": (108.3669, 22.8170),
    "海口": (110.3312, 20.0310), "三亚": (109.5120, 18.2528),
    "兰州": (103.8343, 36.0611), "西宁": (101.7782, 36.6171),
    "银川": (106.2309, 38.4872), "乌鲁木齐": (87.6168, 43.8256),
    "拉萨": (91.1409, 29.6456), "呼和浩特": (111.7519, 40.8414),
    "太原": (112.5489, 37.8706), "石家庄": (114.5149, 38.0428),
    "南昌": (115.8581, 28.6832), "宁波": (121.5503, 29.8746),
    "无锡": (120.3119, 31.4912), "佛山": (113.1214, 23.0215),
    "东莞": (113.7518, 23.0207), "珠海": (113.5767, 22.2707),
    "香港": (114.1694, 22.3193), "澳门": (113.5439, 22.1987),
    "台北": (121.5654, 25.0330),
}

def fail(code: str, message: str) -> dict[str, Any]:
    return {"ok": False, "error_code": code, "message": message}

def skycon_zh(code: Any) -> str:
    key = str(code or "").strip()
    return SKYCON_ZH.get(key, key or "未知")

def aqi_zh(value: Any) -> str:
    try:
        n = float(value)
    except (TypeError, ValueError):
        return ""
    if n <= 50: return "优"
    if n <= 100: return "良"
    if n <= 150: return "轻度污染"
    if n <= 200: return "中度污染"
    if n <= 300: return "重度污染"
    return "严重污染"

def wind_dir_zh(deg: Any) -> str:
    try:
        n = float(deg) % 360
    except (TypeError, ValueError):
        return ""
    names = ["北", "东北", "东", "东南", "南", "西南", "西", "西北"]
    return names[int((n + 22.5) // 45) % 8]

def rain_level(intensity: float) -> str:
    if intensity < 0.25: return "小雨"
    if intensity < 1.0: return "中雨"
    if intensity < 4.0: return "大雨"
    return "暴雨"

GRADES = ("优", "良", "轻度污染", "中度污染", "重度污染", "严重污染")
POLLUTANT_META: tuple[tuple[str, str, str, tuple[float, ...]], ...] = (
    ("pm25", "PM2.5", "μg/m³", (35, 75, 115, 150, 250)),
    ("pm10", "PM10", "μg/m³", (50, 150, 250, 350, 420)),
    ("o3", "臭氧 O₃", "μg/m³", (100, 160, 215, 265, 800)),
    ("no2", "二氧化氮 NO₂", "μg/m³", (40, 80, 180, 280, 565)),
    ("so2", "二氧化硫 SO₂", "μg/m³", (50, 150, 475, 800, 1600)),
    ("co", "一氧化碳 CO", "mg/m³", (2, 4, 14, 24, 36)),
)
LIFE_NAMES: tuple[tuple[str, str], ...] = (
    ("ultraviolet", "紫外线"), ("dressing", "穿衣"), ("comfort", "舒适度"),
    ("car_washing", "洗车"), ("sport", "运动"), ("flu", "感冒"),
    ("umbrella", "雨伞"), ("air_traffic", "交通"), ("ac", "空调"),
    ("air", "空气"), ("shopping", "购物"), ("beer", "啤酒"),
    ("night_life", "夜生活"),
)

def grade_zh(value: Any, breaks: tuple[float, ...]) -> str:
    n = _num(value)
    if n is None:
        return ""
    for i, b in enumerate(breaks):
        if n <= b:
            return GRADES[i]
    return GRADES[-1]

def pressure_hpa(value: Any) -> float | None:
    """彩云 realtime.pressure 原始单位是 Pa；>2000 视为 Pa 换算成 hPa。"""
    n = _num(value)
    if n is None:
        return None
    if n > 2000:
        return round(n / 100.0, 1)
    return round(n, 1)

def _prob(value: Any) -> float | None:
    """降水概率归一化为 0-100百分比；0..1 的小数视为比例。"""
    n = _num(value)
    if n is None:
        return None
    if isinstance(value, float) and 0.0 <= n <= 1.0:
        return round(n * 100)
    return round(n)

def _air_quality(aq: Any) -> dict[str, Any]:
    block = aq if isinstance(aq, dict) else {}
    aqi = block.get("aqi") if isinstance(block.get("aqi"), dict) else {}
    chn = _num(aqi.get("chn"))
    pollutants = []
    for key, label, unit, breaks in POLLUTANT_META:
        val = _num(block.get(key))
        if val is None:
            continue
        pollutants.append({"key": key, "label": label, "value": val, "unit": unit,
                           "level": grade_zh(val, breaks)})
    return {
        "aqi": chn, "aqi_usa": _num(aqi.get("usa")), "level": aqi_zh(chn),
        "description": str(block.get("description") or ""),
        "pollutants": pollutants,
    }

def _life_indices(block: Any) -> list[dict[str, Any]]:
    if not isinstance(block, dict):
        return []
    order = {key: i for i, (key, _name) in enumerate(LIFE_NAMES)}
    names = dict(LIFE_NAMES)
    out = []
    for key, items in block.items():
        if not isinstance(items, list):
            continue
        picked = None
        for item in items:
            if isinstance(item, dict) and (item.get("desc") or item.get("index") is not None):
                picked = item
                break
        if picked is None:
            continue
        out.append({"key": key, "name": names.get(key, key),
                    "index": str(picked.get("index") or ""),
                    "desc": str(picked.get("desc") or "")})
    out.sort(key=lambda x: order.get(x["key"], 99))
    return out

def redact(text: Any, token: str = "") -> str:
    out = "" if text is None else str(text)
    if token:
        out = out.replace(token, "***")
    out = re.sub(r"(v2\.6/)[^/\s\"']+", r"\1***", out)
    out = re.sub(r"https://api\.caiyunapp\.com/\S+", "https://api.caiyunapp.com/***", out)
    return out

def _num(value: Any) -> float | None:
    try:
        if value is None or value == "":
            return None
        return float(value)
    except (TypeError, ValueError):
        return None

def normalize_city(name: Any) -> str:
    text = str(name or "").strip()
    if text.endswith("市") and len(text) > 1:
        text = text[:-1]
    return text

def list_cities() -> list[str]:
    return list(CITIES.keys())

def _fetch_json(url: str, timeout: float, opener: Callable[..., Any]) -> dict[str, Any]:
    req = urllib.request.Request(url, headers={"User-Agent": UA, "Accept": "application/json"}, method="GET")
    with opener(req, timeout=timeout) as resp:
        status = int(getattr(resp, "status", 200) or 200)
        body = resp.read()
    if status != 200:
        raise OSError(f"HTTP {status}")
    raw = body.decode("utf-8", "replace") if isinstance(body, (bytes, bytearray)) else (body or "{}")
    data = json.loads(raw)
    if not isinstance(data, dict):
        raise ValueError("upstream payload is not an object")
    return data

def _coords_ok(lat: float | None, lng: float | None) -> bool:
    return lat is not None and lng is not None and -90 <= lat <= 90 and -180 <= lng <= 180

def parse_ipinfo(data: Any) -> dict[str, Any] | None:
    """ipinfo.io/json -> 统一定位结构（不保留 IP 明文）。"""
    if not isinstance(data, dict):
        return None
    lat = lng = None
    loc = str(data.get("loc") or "").strip()
    if "," in loc:
        head, tail = loc.split(",", 1)
        lat, lng = _num(head), _num(tail)
    if lat is None or lng is None:
        lat, lng = _num(data.get("latitude")), _num(data.get("longitude"))
    if not _coords_ok(lat, lng):
        return None
    raw_city = str(data.get("city") or "").strip()
    city = normalize_city(EN_CITY_ZH.get(raw_city.lower(), raw_city))
    return {"lat": round(lat, 4), "lng": round(lng, 4), "city": city,
            "region": str(data.get("region") or "").strip(),
            "country": str(data.get("country") or "").strip(), "source": "ipinfo.io"}

def parse_ipapi(data: Any) -> dict[str, Any] | None:
    """ip-api.com/json/?lang=zh-CN -> 统一定位结构（不保留 IP 明文）。"""
    if not isinstance(data, dict):
        return None
    if str(data.get("status") or "success").strip().lower() != "success":
        return None
    lat, lng = _num(data.get("lat")), _num(data.get("lon"))
    if not _coords_ok(lat, lng):
        return None
    return {"lat": round(lat, 4), "lng": round(lng, 4),
            "city": normalize_city(str(data.get("city") or "")),
            "region": str(data.get("regionName") or "").strip(),
            "country": str(data.get("country") or "").strip(), "source": "ip-api.com"}

def locate_by_ip(timeout: float = 5, urlopen: Callable[..., Any] | None = None) -> dict[str, Any]:
    """基于出口 IP 粗定位：ipinfo.io 优先，降级 ip-api.com；永不抛异常。"""
    opener = urlopen or urllib.request.urlopen
    notes: list[str] = []
    reached = False
    for url, parser, label in ((IPINFO_URL, parse_ipinfo, "ipinfo.io"), (IPAPI_URL, parse_ipapi, "ip-api.com")):
        try:
            data = _fetch_json(url, timeout, opener)
        except Exception as exc:  # 超时/HTTP/JSON 错误统一降级到下一家
            notes.append(f"{label}:{type(exc).__name__}")
            continue
        reached = True
        parsed = parser(data)
        if parsed:
            return {"ok": True, **parsed}
        notes.append(f"{label}:bad_payload")
    code = "location_failed" if reached else "upstream_unavailable"
    hint = "IP 定位服务返回异常" if reached else "无法连接 IP 定位服务"
    return fail(code, f"{hint}（{'; '.join(notes) or 'unknown'}），请手动搜索城市或输入经纬度")

def resolve_location(city: Any = None, lat: Any = None, lng: Any = None,
                     default_city: str = DEFAULT_CITY) -> dict[str, Any]:
    lat_n, lng_n = _num(lat), _num(lng)
    if (lat is not None and str(lat).strip() != "") or (lng is not None and str(lng).strip() != ""):
        if lat_n is None or lng_n is None:
            return fail("invalid_argument", "lat 与 lng 必须同时为数字")
        if not (-90 <= lat_n <= 90 and -180 <= lng_n <= 180):
            return fail("invalid_argument", "坐标超出范围")
        label = normalize_city(city) or "自定义坐标"
        return {"ok": True, "city": label, "lng": round(lng_n, 4), "lat": round(lat_n, 4)}
    name = normalize_city(city) or normalize_city(default_city) or DEFAULT_CITY
    coords = CITIES.get(name)
    if not coords:
        sample = "、".join(list(CITIES)[:8])
        return fail("invalid_argument", f"未知城市「{name}」，可用城市如 {sample}，或直接传 lat/lng")
    return {"ok": True, "city": name, "lng": coords[0], "lat": coords[1]}

def minutely_summary(series: Any) -> dict[str, Any]:
    vals: list[float] = []
    if isinstance(series, list):
        for item in series[:121]:
            n = _num(item)
            vals.append(0.0 if n is None else n)
    window = vals[:60] if vals else []
    wet = [i for i, v in enumerate(window) if v >= RAIN_MM]
    if not wet:
        text = "未来两小时不会下雨"
        return {"text": text, "state": "dry", "start_min": None, "stop_min": None, "level": ""}
    start = wet[0]
    level = rain_level(max(window[i] for i in wet))
    after = [i for i in range(start, len(window)) if window[i] < RAIN_MM]
    stop = after[0] if after else None
    if start == 0:
        if stop is None:
            text = f"正在下{level}，预计持续超过 60 分钟"
        else:
            text = f"正在下{level}，预计约 {stop} 分钟后停"
        return {"text": text, "state": "raining", "start_min": 0, "stop_min": stop, "level": level}
    dur = (stop - start) if stop is not None else max(1, len(window) - start)
    text = f"约 {start} 分钟后开始下{level}，持续约 {dur} 分钟"
    return {"text": text, "state": "later", "start_min": start, "stop_min": stop, "level": level}

def _hourly(block: Any) -> list[dict[str, Any]]:
    if not isinstance(block, dict):
        return []
    temps = block.get("temperature") or []
    skies = block.get("skycon") or []
    prec = block.get("precipitation") or []
    hums = block.get("humidity") or []
    probs = block.get("precipitation_probability") or block.get("probability") or []
    out = []
    n = max(len(temps), len(skies), len(prec))
    for i in range(min(n, 24)):
        t = temps[i] if i < len(temps) and isinstance(temps[i], dict) else {}
        s = skies[i] if i < len(skies) and isinstance(skies[i], dict) else {}
        p = prec[i] if i < len(prec) and isinstance(prec[i], dict) else {}
        h = hums[i] if i < len(hums) and isinstance(hums[i], dict) else {}
        pr = probs[i] if isinstance(probs, list) and i < len(probs) else None
        raw_prob = pr.get("value") if isinstance(pr, dict) else pr
        out.append({
            "time": t.get("datetime") or s.get("datetime") or "",
            "temperature": _num(t.get("value")),
            "skycon": skycon_zh(s.get("value")),
            "skycon_code": str(s.get("value") or ""),
            "precipitation": _num(p.get("value") if "value" in p else p.get("probability")),
            "precipitation_probability": _prob(raw_prob),
            "humidity": _num(h.get("value")),
        })
    return out

def _daily(block: Any) -> list[dict[str, Any]]:
    if not isinstance(block, dict):
        return []
    temps = block.get("temperature") or []
    day = block.get("skycon_08h_20h") or block.get("skycon") or []
    night = block.get("skycon_20h_08h") or []
    prec = block.get("precipitation") or []
    probs = block.get("precipitation_probability") or []
    astro = block.get("astro") or []
    winds = block.get("wind") or []
    out = []
    for i in range(min(len(temps) if isinstance(temps, list) else 0, 7)):
        t = temps[i] if isinstance(temps[i], dict) else {}
        d = day[i] if isinstance(day, list) and i < len(day) and isinstance(day[i], dict) else {}
        n = night[i] if isinstance(night, list) and i < len(night) and isinstance(night[i], dict) else {}
        p = prec[i] if isinstance(prec, list) and i < len(prec) and isinstance(prec[i], dict) else {}
        pr = probs[i] if isinstance(probs, list) and i < len(probs) else None
        raw_prob = pr.get("value") if isinstance(pr, dict) else pr
        a = astro[i] if isinstance(astro, list) and i < len(astro) and isinstance(astro[i], dict) else {}
        w = winds[i] if isinstance(winds, list) and i < len(winds) and isinstance(winds[i], dict) else {}
        wavg = w.get("avg") if isinstance(w.get("avg"), dict) else {}
        sunrise = a.get("sunrise") if isinstance(a.get("sunrise"), dict) else {}
        sunset = a.get("sunset") if isinstance(a.get("sunset"), dict) else {}
        out.append({
            "date": str(t.get("date") or d.get("date") or "")[:10],
            "min": _num(t.get("min")), "max": _num(t.get("max")),
            "day_skycon": skycon_zh(d.get("value")),
            "day_skycon_code": str(d.get("value") or ""),
            "night_skycon": skycon_zh(n.get("value")) if n else skycon_zh(d.get("value")),
            "night_skycon_code": str(n.get("value") or d.get("value") or ""),
            "precipitation": _num(p.get("avg") if "avg" in p else p.get("probability")),
            "precipitation_probability": _prob(raw_prob),
            "wind_speed": _num(wavg.get("speed")),
            "wind_direction": wind_dir_zh(wavg.get("direction")),
            "sunrise": str(sunrise.get("time") or ""),
            "sunset": str(sunset.get("time") or ""),
        })
    return out

def _alerts(alert: Any) -> list[str]:
    if not isinstance(alert, dict):
        return []
    content = alert.get("content")
    if content is None:
        content = alert.get("alert_content")
    if isinstance(content, dict):
        content = [content]
    lines = []
    if isinstance(content, list):
        for item in content:
            if isinstance(item, str) and item.strip():
                lines.append(item.strip())
            elif isinstance(item, dict):
                title = str(item.get("title") or item.get("alert_title") or item.get("code") or "").strip()
                desc = str(item.get("description") or item.get("alert") or item.get("content") or "").strip()
                line = " ".join(x for x in (title, desc) if x)
                if line:
                    lines.append(line)
    return lines

def parse_weather(payload: Any) -> dict[str, Any]:
    data = payload if isinstance(payload, dict) else {}
    result = data.get("result") if isinstance(data.get("result"), dict) else data
    rt = result.get("realtime") if isinstance(result.get("realtime"), dict) else {}
    wind = rt.get("wind") if isinstance(rt.get("wind"), dict) else {}
    precip = rt.get("precipitation") if isinstance(rt.get("precipitation"), dict) else {}
    local = precip.get("local") if isinstance(precip.get("local"), dict) else {}
    aq = rt.get("air_quality") if isinstance(rt.get("air_quality"), dict) else {}
    aqi = aq.get("aqi") if isinstance(aq.get("aqi"), dict) else {}
    minute = result.get("minutely") if isinstance(result.get("minutely"), dict) else {}
    series = minute.get("precipitation_2h") or minute.get("precipitation") or []
    summary = minutely_summary(series)
    if isinstance(minute.get("description"), str) and minute.get("description") and summary["state"] == "dry":
        pass
    chn = _num(aqi.get("chn"))
    return {
        "realtime": {
            "temperature": _num(rt.get("temperature")),
            "apparent_temperature": _num(rt.get("apparent_temperature")),
            "humidity": _num(rt.get("humidity")),
            "skycon": skycon_zh(rt.get("skycon")),
            "skycon_code": rt.get("skycon") or "",
            "wind_direction": wind_dir_zh(wind.get("direction")),
            "wind_speed": _num(wind.get("speed")),
            "wind_speed_unit": "km/h",
            "visibility": _num(rt.get("visibility")),
            "pressure": pressure_hpa(rt.get("pressure")),
            "pressure_unit": "hPa",
            "precipitation": _num(local.get("intensity")),
            "aqi": chn, "aqi_zh": aqi_zh(chn),
            "aqi_desc": str(aq.get("description") or ""),
        },
        "minutely": {
            "intensity": [(_num(x) or 0.0) for x in series[:121]] if isinstance(series, list) else [],
            "probability": minute.get("probability"),
            "description": minute.get("description") or "",
            "summary": summary,
        },
        "hourly": _hourly(result.get("hourly")),
        "daily": _daily(result.get("daily")),
        "alerts": _alerts(result.get("alert")),
        "air_quality": _air_quality(aq),
        "life_indices": _life_indices(result.get("life_index")),
        "forecast_keypoint": str(result.get("forecast_keypoint") or ""),
    }

class WeatherClient:
    def __init__(self, config_getter: Callable[..., Any] | None = None,
                 secret_getter: Callable[[str], str] | None = None,
                 urlopen: Callable[..., Any] | None = None,
                 now: Callable[[], float] | None = None) -> None:
        self._config = config_getter or (lambda key, default="": default)
        self._secret = secret_getter or (lambda key: "")
        self._urlopen = urlopen or urllib.request.urlopen
        self._now = now or time.time
        self._lock = threading.Lock()
        self._cache: dict[str, tuple[float, dict[str, Any]]] = {}

    def _cfg(self, key: str, default: str = "") -> str:
        try:
            val = self._config(key, default)
        except TypeError:
            val = self._config(key)
        return default if val is None else str(val)

    def token(self) -> str:
        secret = ""
        try:
            secret = str(self._secret("token") or "")
        except Exception:
            secret = ""
        return secret or self._cfg("token", "")

    def ttl(self) -> int:
        try:
            return max(0, int(float(self._cfg("refresh_ttl_secs", str(DEFAULT_TTL)) or DEFAULT_TTL)))
        except (TypeError, ValueError):
            return DEFAULT_TTL

    def alerts_enabled(self) -> bool:
        raw = self._cfg("alert_enabled", "true").strip().lower()
        return raw not in ("0", "false", "no", "off")

    def location(self, params: dict[str, Any] | None = None) -> dict[str, Any]:
        p = params or {}
        city = p.get("city") if p.get("city") not in (None, "") else self._cfg("city", DEFAULT_CITY)
        lat = p.get("lat", p.get("latitude"))
        lng = p.get("lng", p.get("longitude"))
        if lat in (None, ""):
            lat = self._cfg("latitude", "") or None
        if lng in (None, ""):
            lng = self._cfg("longitude", "") or None
        return resolve_location(city, lat, lng, self._cfg("city", DEFAULT_CITY) or DEFAULT_CITY)

    def status(self, params: dict[str, Any] | None = None) -> dict[str, Any]:
        loc = self.location(params)
        base = {"configured": bool(self.token()), "city": loc.get("city"),
                "coords": {"lng": loc.get("lng"), "lat": loc.get("lat")} if loc.get("ok") else None}
        if not loc.get("ok"):
            return {**base, **loc}
        return {"ok": True, **base}

    def _cache_get(self, key: str, ttl: int | None = None) -> dict[str, Any] | None:
        with self._lock:
            hit = self._cache.get(key)
            if not hit:
                return None
            ts, payload = hit
            if self._now() - ts > (self.ttl() if ttl is None else ttl):
                self._cache.pop(key, None)
                return None
            return payload

    def _cache_put(self, key: str, payload: dict[str, Any]) -> None:
        with self._lock:
            self._cache[key] = (self._now(), payload)

    def fetch_raw(self, params: dict[str, Any] | None = None, use_cache: bool = True) -> dict[str, Any]:
        token = self.token()
        loc = self.location(params)
        if not loc.get("ok"):
            return loc
        if not token:
            return fail("not_configured", "未配置彩云天气 Token，请到 dashboard.caiyunapp.com 创建应用后填入应用配置")
        key = f"{loc['lng']},{loc['lat']}"
        if use_cache:
            cached = self._cache_get(key)
            if cached is not None:
                return {"ok": True, "cached": True, "location": loc, "payload": cached}
        alert = "true" if self.alerts_enabled() else "false"
        url = (f"{API_HOST}/v2.6/{token}/{loc['lng']},{loc['lat']}/weather.json"
               f"?alert={alert}&dailysteps=7&hourlysteps=24")
        req = urllib.request.Request(url, headers={"User-Agent": UA, "Accept": "application/json"}, method="GET")
        try:
            with self._urlopen(req, timeout=12) as resp:
                status = getattr(resp, "status", 200) or 200
                body = resp.read()
        except urllib.error.HTTPError as exc:
            code = {401: "auth_failed", 403: "auth_failed", 429: "rate_limited"}.get(exc.code, "upstream_error")
            return fail(code, redact(getattr(exc, "reason", "") or exc, token))
        except (urllib.error.URLError, TimeoutError, OSError) as exc:
            return fail("upstream_unreachable", redact(exc, token))
        except Exception as exc:
            return fail("upstream_error", redact(exc, token))
        if int(status) != 200:
            code = {401: "auth_failed", 403: "auth_failed", 429: "rate_limited"}.get(int(status), "upstream_error")
            return fail(code, redact(f"HTTP {status}", token))
        try:
            payload = json.loads(body.decode("utf-8") if isinstance(body, (bytes, bytearray)) else body or "{}")
        except Exception:
            return fail("upstream_error", "上游返回的不是合法 JSON")
        if not isinstance(payload, dict):
            return fail("upstream_error", "上游返回结构异常")
        status_text = str(payload.get("status") or "ok").lower()
        if status_text != "ok":
            msg = payload.get("error") or payload.get("message") or payload.get("status")
            return fail("upstream_error", redact(msg, token))
        self._cache_put(key, payload)
        return {"ok": True, "cached": False, "location": loc, "payload": payload}

    def locate(self, params: dict[str, Any] | None = None) -> dict[str, Any]:
        """出口 IP 定位（结果短缓存 LOCATE_TTL 秒）。"""
        use_cache = not bool((params or {}).get("refresh"))
        if use_cache:
            cached = self._cache_get("__locate__", ttl=LOCATE_TTL)
            if cached is not None:
                return {"ok": True, "cached": True, **cached}
        res = locate_by_ip(timeout=5, urlopen=self._urlopen)
        if not res.get("ok"):
            return res
        payload = {k: v for k, v in res.items() if k != "ok"}
        self._cache_put("__locate__", payload)
        return {"ok": True, "cached": False, **payload}

    def weather(self, params: dict[str, Any] | None = None) -> dict[str, Any]:
        raw = self.fetch_raw(params)
        if not raw.get("ok"):
            return raw
        parsed = parse_weather(raw.get("payload"))
        if not self.alerts_enabled():
            parsed["alerts"] = []
        return {"ok": True, "cached": bool(raw.get("cached")), "city": raw["location"]["city"],
                "coords": {"lng": raw["location"]["lng"], "lat": raw["location"]["lat"]},
                "source": "彩云天气", **parsed}
