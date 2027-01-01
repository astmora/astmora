#!/usr/bin/env python3
"""Offline unittest for caiyun-weather client. No network, no real token."""
from __future__ import annotations

import io
import json
import socket
import unittest
import urllib.error
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import weather_client as wc  # noqa: E402

TOKEN = "tok_secret_should_not_leak"
SAMPLE = {
    "status": "ok",
    "result": {
        "realtime": {
            "temperature": 26.5, "apparent_temperature": 28, "humidity": 0.72,
            "skycon": "LIGHT_RAIN", "visibility": 12.4, "pressure": 100820,
            "wind": {"direction": 90, "speed": 12},
            "precipitation": {"local": {"status": "rain", "intensity": 0.2}},
            "air_quality": {"aqi": {"chn": 42, "usa": 28}, "description": "优",
                            "pm25": 20, "pm10": 38, "o3": 90, "no2": 22, "so2": 6, "co": 0.6},
        },
        "minutely": {"precipitation_2h": [0.0] * 121, "probability": [0], "description": "不会下雨"},
        "hourly": {
            "temperature": [{"datetime": "2026-01-01T00:00+08:00", "value": 25},
                            {"datetime": "2026-01-01T01:00+08:00", "value": 24}],
            "skycon": [{"datetime": "2026-01-01T00:00+08:00", "value": "CLOUDY"},
                       {"datetime": "2026-01-01T01:00+08:00", "value": "LIGHT_RAIN"}],
            "precipitation": [{"value": 0.1}, {"value": 0.4}],
            "precipitation_probability": [{"value": 30}, {"value": 0.8}],
            "humidity": [{"value": 0.7}, {"value": 0.8}],
        },
        "daily": {
            "temperature": [{"date": "2026-01-01", "min": 18, "max": 27}],
            "skycon_08h_20h": [{"date": "2026-01-01", "value": "CLEAR_DAY"}],
            "skycon_20h_08h": [{"date": "2026-01-01", "value": "CLEAR_NIGHT"}],
            "precipitation": [{"avg": 0.0}],
            "precipitation_probability": [{"value": 20}],
            "astro": [{"date": "2026-01-01", "sunrise": {"time": "06:12"}, "sunset": {"time": "17:50"}}],
            "wind": [{"date": "2026-01-01", "avg": {"speed": 14.5, "direction": 180}}],
        },
        "life_index": {
            "ultraviolet": [{"index": "2", "desc": "弱"}],
            "dressing": [{"index": "5", "desc": "短袖"}],
            "car_washing": [{"index": "1", "desc": "不宜"}],
        },
        "alert": {"content": [{"title": "暴雨黄色", "description": "注意防范"}]},
        "forecast_keypoint": "未来两小时不会下雨",
    },
}


class _Resp:
    def __init__(self, body, status=200):
        self.status = status
        self._body = body if isinstance(body, bytes) else json.dumps(body).encode()

    def read(self):
        return self._body

    def __enter__(self):
        return self

    def __exit__(self, *a):
        return False


def _http_error(status, token=TOKEN):
    def _open(req, timeout=12):
        err = urllib.error.HTTPError(req.full_url, status, f"bad {token}", {}, io.BytesIO(b"{}"))
        err.close()
        raise err
    return _open


class ClientTests(unittest.TestCase):
    def _client(self, opener, token=TOKEN, **cfg):
        def config(key, default=""):
            table = {"city": "深圳", "refresh_ttl_secs": "300", "alert_enabled": "true"}
            table.update(cfg)
            return table.get(key, default)
        return wc.WeatherClient(config_getter=config, secret_getter=lambda k: token, urlopen=opener)

    def test_not_configured(self):
        c = self._client(lambda *a, **k: None, token="")
        res = c.weather({})
        self.assertFalse(res["ok"])
        self.assertEqual(res["error_code"], "not_configured")
        st = c.status({})
        self.assertFalse(st["configured"])
        self.assertNotIn("token", json.dumps(st))

    def test_city_table_shenzhen(self):
        loc = wc.resolve_location("深圳市")
        self.assertTrue(loc["ok"])
        self.assertEqual(loc["city"], "深圳")
        self.assertEqual(loc["lng"], 114.0579)
        self.assertGreaterEqual(len(wc.CITIES), 40)

    def test_unknown_city(self):
        loc = wc.resolve_location("不存在市")
        self.assertEqual(loc["error_code"], "invalid_argument")

    def test_lat_lng_override(self):
        loc = wc.resolve_location("火星", lat=22.5, lng=114.1)
        self.assertTrue(loc["ok"])
        self.assertEqual(loc["lng"], 114.1)

    def test_token_redacted(self):
        c = self._client(_http_error(401))
        res = c.weather({})
        blob = json.dumps(res, ensure_ascii=False)
        self.assertNotIn(TOKEN, blob)
        self.assertEqual(res["error_code"], "auth_failed")

    def test_http_403(self):
        self.assertEqual(self._client(_http_error(403)).weather({})["error_code"], "auth_failed")

    def test_http_429(self):
        self.assertEqual(self._client(_http_error(429)).weather({})["error_code"], "rate_limited")

    def test_timeout(self):
        def _open(req, timeout=12):
            raise socket.timeout("timed out")
        res = self._client(_open).weather({})
        self.assertEqual(res["error_code"], "upstream_unreachable")
        self.assertNotIn(TOKEN, json.dumps(res))

    def test_parse_ok(self):
        calls = {"n": 0}
        def _open(req, timeout=12):
            calls["n"] += 1
            self.assertNotIn("log", req.full_url)
            return _Resp(SAMPLE)
        res = self._client(_open).weather({})
        self.assertTrue(res["ok"])
        self.assertEqual(res["realtime"]["skycon"], "小雨")
        self.assertEqual(res["realtime"]["wind_direction"], "东")
        self.assertEqual(res["realtime"]["aqi_zh"], "优")
        self.assertEqual(res["alerts"][0][:4], "暴雨黄色")
        self.assertEqual(res["hourly"][0]["skycon"], "阴")
        self.assertEqual(res["daily"][0]["day_skycon"], "晴")
        self.assertEqual(res["daily"][0]["night_skycon"], "晴")
        self.assertEqual(calls["n"], 1)

    def test_pressure_pa_to_hpa(self):
        parsed = wc.parse_weather(SAMPLE)
        self.assertEqual(parsed["realtime"]["pressure"], 1008.2)
        self.assertEqual(parsed["realtime"]["pressure_unit"], "hPa")

    def test_pressure_already_hpa(self):
        payload = {"result": {"realtime": {"pressure": 1006.4}}}
        self.assertEqual(wc.parse_weather(payload)["realtime"]["pressure"], 1006.4)
        self.assertIsNone(wc.parse_weather({"result": {"realtime": {}}})["realtime"]["pressure"])

    def test_wind_speed_unit(self):
        rt = wc.parse_weather(SAMPLE)["realtime"]
        self.assertEqual(rt["wind_speed"], 12.0)
        self.assertEqual(rt["wind_speed_unit"], "km/h")

    def test_air_quality_detail(self):
        aq = wc.parse_weather(SAMPLE)["air_quality"]
        self.assertEqual(aq["aqi"], 42)
        self.assertEqual(aq["aqi_usa"], 28)
        self.assertEqual(aq["level"], "优")
        keys = [p["key"] for p in aq["pollutants"]]
        self.assertEqual(keys, ["pm25", "pm10", "o3", "no2", "so2", "co"])
        pm25 = aq["pollutants"][0]
        self.assertEqual(pm25["unit"], "μg/m³")
        self.assertEqual(pm25["level"], "优")
        self.assertEqual(aq["pollutants"][5]["unit"], "mg/m³")

    def test_air_quality_missing(self):
        aq = wc.parse_weather({"result": {"realtime": {}}})["air_quality"]
        self.assertIsNone(aq["aqi"])
        self.assertEqual(aq["pollutants"], [])
        self.assertEqual(aq["level"], "")

    def test_life_indices(self):
        li = wc.parse_weather(SAMPLE)["life_indices"]
        self.assertEqual([x["key"] for x in li], ["ultraviolet", "dressing", "car_washing"])
        self.assertEqual(li[0]["name"], "紫外线")
        self.assertEqual(li[0]["desc"], "弱")
        self.assertEqual(wc.parse_weather({"result": {}})["life_indices"], [])

    def test_daily_astro_wind(self):
        d = wc.parse_weather(SAMPLE)["daily"][0]
        self.assertEqual(d["sunrise"], "06:12")
        self.assertEqual(d["sunset"], "17:50")
        self.assertEqual(d["wind_speed"], 14.5)
        self.assertEqual(d["wind_direction"], "南")
        self.assertEqual(d["precipitation_probability"], 20)
        self.assertEqual(d["day_skycon_code"], "CLEAR_DAY")

    def test_hourly_probability(self):
        hours = wc.parse_weather(SAMPLE)["hourly"]
        self.assertEqual(hours[0]["precipitation_probability"], 30)
        self.assertEqual(hours[1]["precipitation_probability"], 80)
        self.assertEqual(hours[1]["skycon_code"], "LIGHT_RAIN")

    def test_server_overview_and_new_methods(self):
        import server as srv
        class _Fake:
            def weather(self, _params):
                return {"ok": True, "cached": False, "city": "深圳",
                        "coords": {"lng": 114.0579, "lat": 22.5431}, "source": "彩云天气",
                        **wc.parse_weather(SAMPLE)}
        rpc, schemas = srv.build_handlers(lambda _ctx: _Fake())
        ov = rpc["weather.overview"]({}, None)
        for key in ("realtime", "minutely", "hourly_12h", "daily_3d", "alerts",
                    "forecast_keypoint", "minutely_intensity", "hourly_24h", "daily_7d",
                    "air_quality", "life_indices"):
            self.assertIn(key, ov)
        self.assertEqual(len(ov["hourly_24h"]), 2)
        self.assertEqual(len(ov["daily_7d"]), 1)
        self.assertEqual(len(ov["minutely_intensity"]), 121)
        self.assertEqual(ov["daily_7d"][0]["sunrise"], "06:12")
        self.assertEqual(rpc["weather.life_indices"]({}, None)["life_indices"][0]["key"], "ultraviolet")
        self.assertEqual(rpc["weather.air_quality"]({}, None)["air_quality"]["aqi"], 42)
        self.assertIn("weather.air_quality", schemas)

    def test_missing_fields(self):
        def _open(req, timeout=12):
            return _Resp({"status": "ok", "result": {"realtime": {}}})
        res = self._client(_open).weather({})
        self.assertTrue(res["ok"])
        self.assertIsNone(res["realtime"]["temperature"])
        self.assertEqual(res["hourly"], [])
        self.assertEqual(res["alerts"], [])

    def test_minutely_dry(self):
        s = wc.minutely_summary([0.0] * 121)
        self.assertEqual(s["state"], "dry")
        self.assertIn("不会下雨", s["text"])

    def test_minutely_later(self):
        series = [0.0] * 15 + [0.3] * 20 + [0.0] * 86
        s = wc.minutely_summary(series)
        self.assertEqual(s["state"], "later")
        self.assertEqual(s["start_min"], 15)
        self.assertIn("中雨", s["text"])

    def test_minutely_raining_stop(self):
        series = [0.4] * 10 + [0.0] * 111
        s = wc.minutely_summary(series)
        self.assertEqual(s["state"], "raining")
        self.assertEqual(s["stop_min"], 10)
        self.assertIn("正在下", s["text"])

    def test_cache_hit(self):
        calls = {"n": 0}
        def _open(req, timeout=12):
            calls["n"] += 1
            return _Resp(SAMPLE)
        c = self._client(_open)
        a = c.weather({})
        b = c.weather({})
        self.assertFalse(a["cached"])
        self.assertTrue(b["cached"])
        self.assertEqual(calls["n"], 1)

    def test_hourly_daily_counts(self):
        parsed = wc.parse_weather(SAMPLE)
        self.assertEqual(len(parsed["hourly"]), 2)
        self.assertEqual(parsed["daily"][0]["max"], 27)
        self.assertEqual(parsed["forecast_keypoint"], "未来两小时不会下雨")

    def test_upstream_status_not_ok(self):
        def _open(req, timeout=12):
            return _Resp({"status": "failed", "error": f"nope {TOKEN}"})
        res = self._client(_open).weather({})
        self.assertEqual(res["error_code"], "upstream_error")
        self.assertNotIn(TOKEN, res["message"])

    def test_partial_coord(self):
        loc = wc.resolve_location("深圳", lat=22.5, lng=None)
        self.assertEqual(loc["error_code"], "invalid_argument")


IPINFO_BODY = {"ip": "203.0.113.9", "city": "Gushu", "region": "Guangdong",
               "country": "CN", "loc": "22.5940,113.8391", "timezone": "Asia/Shanghai"}
IPAPI_BODY = {"status": "success", "country": "中国", "regionName": "广东省",
              "city": "深圳市", "lat": 22.594, "lon": 113.839, "query": "203.0.113.9"}


def _router(routes):
    """按 host 路由的假 urlopen；routes[host] 可为 body dict / 异常工厂 / callable(req, timeout)。"""
    calls = {"urls": []}

    def _open(req, timeout=5):
        calls["urls"].append(req.full_url)
        host = "ipinfo.io" if "ipinfo.io" in req.full_url else "ip-api.com"
        handler = routes.get(host)
        if handler is None:
            raise OSError("no route")
        if callable(handler):
            return handler(req, timeout)
        if isinstance(handler, Exception):
            raise handler
        return _Resp(handler, getattr(handler, "status", 200) if not isinstance(handler, dict) else 200)

    return _open, calls


class LocateTests(unittest.TestCase):
    def test_ipinfo_success(self):
        opener, calls = _router({"ipinfo.io": IPINFO_BODY})
        res = wc.locate_by_ip(timeout=5, urlopen=opener)
        self.assertTrue(res["ok"])
        self.assertEqual(res["lat"], 22.594)
        self.assertEqual(res["lng"], 113.8391)
        self.assertEqual(res["region"], "Guangdong")
        self.assertEqual(res["country"], "CN")
        self.assertEqual(res["source"], "ipinfo.io")
        self.assertEqual(len(calls["urls"]), 1)
        self.assertNotIn("203.0.113.9", json.dumps(res, ensure_ascii=False))

    def test_ipinfo_city_zh_mapping(self):
        body = dict(IPINFO_BODY, city="Shenzhen")
        opener, _ = _router({"ipinfo.io": body})
        self.assertEqual(wc.locate_by_ip(urlopen=opener)["city"], "深圳")

    def test_fallback_to_ipapi(self):
        opener, calls = _router({"ipinfo.io": urllib.error.HTTPError(
            "https://ipinfo.io/json", 503, "down", {}, io.BytesIO(b"{}")), "ip-api.com": IPAPI_BODY})
        res = wc.locate_by_ip(timeout=5, urlopen=opener)
        self.assertTrue(res["ok"])
        self.assertEqual(res["source"], "ip-api.com")
        self.assertEqual(res["city"], "深圳")
        self.assertEqual(res["region"], "广东省")
        self.assertEqual(res["lat"], 22.594)
        self.assertEqual(res["lng"], 113.839)
        self.assertEqual(len(calls["urls"]), 2)
        self.assertIn("ip-api.com", calls["urls"][1])

    def test_both_fail_structured(self):
        opener, _ = _router({})
        res = wc.locate_by_ip(timeout=5, urlopen=opener)
        self.assertFalse(res["ok"])
        self.assertEqual(res["error_code"], "upstream_unavailable")
        self.assertIn("手动搜索", res["message"])

    def test_bad_payload_location_failed(self):
        opener, _ = _router({"ipinfo.io": {"city": "X"}, "ip-api.com": {"status": "fail", "message": "private range"}})
        res = wc.locate_by_ip(timeout=5, urlopen=opener)
        self.assertFalse(res["ok"])
        self.assertEqual(res["error_code"], "location_failed")

    def test_timeout_does_not_raise(self):
        def _timeout(req, timeout=5):
            self.assertLessEqual(timeout, 5)
            raise socket.timeout("timed out")
        opener, _ = _router({"ipinfo.io": _timeout, "ip-api.com": _timeout})
        res = wc.locate_by_ip(timeout=5, urlopen=opener)
        self.assertFalse(res["ok"])
        self.assertEqual(res["error_code"], "upstream_unavailable")

    def test_client_locate_cache(self):
        opener, calls = _router({"ipinfo.io": IPINFO_BODY})
        c = wc.WeatherClient(urlopen=opener)
        first = c.locate({})
        second = c.locate({})
        self.assertTrue(first["ok"])
        self.assertFalse(first["cached"])
        self.assertTrue(second["cached"])
        self.assertEqual(second["city"], "Gushu")
        self.assertEqual(len(calls["urls"]), 1)
        third = c.locate({"refresh": True})
        self.assertFalse(third["cached"])
        self.assertEqual(len(calls["urls"]), 2)

    def test_server_rpc_locate(self):
        import server as srv
        class _Fake:
            def locate(self, _params):
                return {"ok": True, "cached": False, "lat": 22.594, "lng": 113.8391,
                        "city": "固戍", "region": "广东", "country": "CN", "source": "ipinfo.io"}
        rpc, schemas = srv.build_handlers(lambda _ctx: _Fake())
        self.assertIn("weather.locate", rpc)
        out = rpc["weather.locate"]({}, None)
        self.assertEqual(out["city"], "固戍")
        self.assertEqual(out["lat"], 22.594)
        self.assertIn("weather.locate", schemas)
        self.assertIn("weather.overview", rpc)


if __name__ == "__main__":
    unittest.main()
