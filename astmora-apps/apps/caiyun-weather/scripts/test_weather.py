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
            "skycon": "LIGHT_RAIN", "visibility": 12.4, "pressure": 1008.2,
            "wind": {"direction": 90, "speed": 12},
            "precipitation": {"local": {"status": "rain", "intensity": 0.2}},
            "air_quality": {"aqi": {"chn": 42}, "description": "优"},
        },
        "minutely": {"precipitation_2h": [0.0] * 121, "probability": [0], "description": "不会下雨"},
        "hourly": {
            "temperature": [{"datetime": "2026-01-01T00:00+08:00", "value": 25}],
            "skycon": [{"datetime": "2026-01-01T00:00+08:00", "value": "CLOUDY"}],
            "precipitation": [{"value": 0.1}],
        },
        "daily": {
            "temperature": [{"date": "2026-01-01", "min": 18, "max": 27}],
            "skycon_08h_20h": [{"date": "2026-01-01", "value": "CLEAR_DAY"}],
            "skycon_20h_08h": [{"date": "2026-01-01", "value": "CLEAR_NIGHT"}],
            "precipitation": [{"avg": 0.0}],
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
        self.assertEqual(len(parsed["hourly"]), 1)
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


if __name__ == "__main__":
    unittest.main()
