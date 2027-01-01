#!/usr/bin/env python3
"""Astmora L2 HTTP service for caiyun-weather."""
from __future__ import annotations

import sys
from pathlib import Path
from typing import Any

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from _astmora_sdk import HttpPluginContext, PluginRuntimeEnv, serve_http_plugin  # noqa: E402
from weather_client import WeatherClient, list_cities  # noqa: E402

_LOC = {"type": "object", "properties": {
    "city": {"type": "string"}, "lat": {"type": "number"}, "lng": {"type": "number"},
}}


def _client(ctx: HttpPluginContext) -> WeatherClient:
    env = ctx.env
    return WeatherClient(config_getter=env.get_config, secret_getter=env.get_secret)


def _slice_hours(hourly: list, n: int) -> list:
    return [
        {"time": h.get("time"), "temperature": h.get("temperature"), "skycon": h.get("skycon")}
        for h in (hourly or [])[:n]
    ]


def _slice_days(daily: list, n: int) -> list:
    return [
        {"date": d.get("date"), "min": d.get("min"), "max": d.get("max"),
         "day_skycon": d.get("day_skycon"), "night_skycon": d.get("night_skycon")}
        for d in (daily or [])[:n]
    ]


def _full_hours(hourly: list, n: int) -> list:
    return [
        {"time": h.get("time"), "temperature": h.get("temperature"), "skycon": h.get("skycon"),
         "skycon_code": h.get("skycon_code"), "precipitation": h.get("precipitation"),
         "precipitation_probability": h.get("precipitation_probability"), "humidity": h.get("humidity")}
        for h in (hourly or [])[:n]
    ]


def _full_days(daily: list, n: int) -> list:
    return [
        {"date": d.get("date"), "min": d.get("min"), "max": d.get("max"),
         "day_skycon": d.get("day_skycon"), "day_skycon_code": d.get("day_skycon_code"),
         "night_skycon": d.get("night_skycon"), "night_skycon_code": d.get("night_skycon_code"),
         "precipitation": d.get("precipitation"), "precipitation_probability": d.get("precipitation_probability"),
         "wind_speed": d.get("wind_speed"), "wind_direction": d.get("wind_direction"),
         "sunrise": d.get("sunrise"), "sunset": d.get("sunset")}
        for d in (daily or [])[:n]
    ]


def build_handlers(factory):
    def status(params, ctx):
        return factory(ctx).status(params)

    def current(params, ctx):
        data = factory(ctx).weather(params)
        if not data.get("ok"):
            return data
        return {"ok": True, "cached": data["cached"], "city": data["city"], "coords": data["coords"],
                "source": data["source"], "realtime": data["realtime"]}

    def minutely(params, ctx):
        data = factory(ctx).weather(params)
        if not data.get("ok"):
            return data
        return {"ok": True, "cached": data["cached"], "city": data["city"], "coords": data["coords"],
                "minutely": data["minutely"]}

    def hourly(params, ctx):
        data = factory(ctx).weather(params)
        if not data.get("ok"):
            return data
        return {"ok": True, "cached": data["cached"], "city": data["city"], "hourly": data["hourly"]}

    def daily(params, ctx):
        data = factory(ctx).weather(params)
        if not data.get("ok"):
            return data
        return {"ok": True, "cached": data["cached"], "city": data["city"], "daily": data["daily"]}

    def alerts(params, ctx):
        data = factory(ctx).weather(params)
        if not data.get("ok"):
            return data
        return {"ok": True, "cached": data["cached"], "city": data["city"], "alerts": data["alerts"]}

    def overview(params, ctx):
        data = factory(ctx).weather(params)
        if not data.get("ok"):
            return data
        minute = data["minutely"]["summary"]
        return {
            "ok": True, "cached": data["cached"], "city": data["city"], "coords": data["coords"],
            "source": data["source"], "realtime": data["realtime"],
            "minutely": minute, "hourly_12h": _slice_hours(data["hourly"], 12),
            "daily_3d": _slice_days(data["daily"], 3), "alerts": data["alerts"],
            "forecast_keypoint": data["forecast_keypoint"],
            "minutely_intensity": data["minutely"]["intensity"],
            "minutely_probability": data["minutely"]["probability"],
            "minutely_description": data["minutely"]["description"],
            "hourly_24h": _full_hours(data["hourly"], 24),
            "daily_7d": _full_days(data["daily"], 7),
            "air_quality": data["air_quality"],
            "life_indices": data["life_indices"],
        }

    def life_indices(params, ctx):
        data = factory(ctx).weather(params)
        if not data.get("ok"):
            return data
        return {"ok": True, "cached": data["cached"], "city": data["city"],
                "life_indices": data["life_indices"]}

    def air_quality(params, ctx):
        data = factory(ctx).weather(params)
        if not data.get("ok"):
            return data
        return {"ok": True, "cached": data["cached"], "city": data["city"],
                "air_quality": data["air_quality"]}

    def cities(_params, _ctx):
        names = list_cities()
        return {"ok": True, "cities": names, "count": len(names)}

    def locate(params, ctx):
        return factory(ctx).locate(params if isinstance(params, dict) else {})

    rpc = {
        "weather.status": status, "weather.current": current, "weather.minutely": minutely,
        "weather.hourly": hourly, "weather.daily": daily, "weather.alerts": alerts,
        "weather.overview": overview, "weather.cities": cities,
        "weather.life_indices": life_indices, "weather.air_quality": air_quality,
        "weather.locate": locate,
    }
    schemas = {name: {"description": name, "inputSchema": _LOC} for name in rpc}
    return rpc, schemas

_SINGLE: WeatherClient | None = None


def get_client(ctx: HttpPluginContext) -> WeatherClient:
    global _SINGLE
    if _SINGLE is None:
        _SINGLE = _client(ctx)
    return _SINGLE


def main() -> None:
    env = PluginRuntimeEnv.from_env()

    def factory(_ctx: HttpPluginContext) -> WeatherClient:
        return get_client(_ctx)

    # Bind config from the process env (managed runtime injects token/city).
    global _SINGLE
    _SINGLE = WeatherClient(config_getter=env.get_config, secret_getter=env.get_secret)
    rpc, schemas = build_handlers(lambda ctx: _SINGLE or get_client(ctx))

    def on_health(_ctx: HttpPluginContext) -> dict[str, Any]:
        st = _SINGLE.status({}) if _SINGLE else {"configured": False, "city": None, "coords": None}
        return {"ok": True, "configured": bool(st.get("configured")), "city": st.get("city"), "coords": st.get("coords")}

    serve_http_plugin(
        name="caiyun-weather", version="1.0.0", rpc=rpc, rpc_schemas=schemas,
        mcp_tools=[], on_health=on_health, env=env,
    )


if __name__ == "__main__":
    main()
