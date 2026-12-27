#!/usr/bin/env python3
"""Astmora L2 HTTP Service for Mi Home (`mijia-home`).

Serves:
- GET  /health  — plugin readiness & login summary
- POST /rpc     — JSON RPC methods consumed by native zero-iframe UI (`ui/entry.mjs`, `ui/panel.mjs`)
- POST /mcp     — Streamable HTTP MCP JSON-RPC 2.0 exposing 11 `mijia_home_*` tools for Agents
"""

from __future__ import annotations

import os
import sys
from pathlib import Path
from typing import Any

# Ensure sibling modules in scripts/ are importable regardless of cwd
SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from _astmora_sdk import (  # noqa: E402
    HostClient,
    HttpPluginContext,
    McpTool,
    PluginRuntimeEnv,
    create_http_plugin_server,
    serve_http_plugin,
)
from mijia_client import MijiaClient, MijiaError  # noqa: E402


def _parse_bool(raw: Any, default: bool = False) -> bool:
    if isinstance(raw, bool):
        return raw
    if raw is None or raw == "":
        return default
    s = str(raw).strip().lower()
    if s in ("true", "1", "yes", "on"):
        return True
    if s in ("false", "0", "no", "off"):
        return False
    return default


def _parse_int(raw: Any, default: int) -> int:
    try:
        return int(str(raw).strip())
    except (TypeError, ValueError):
        return default


def build_plugin_handlers(
    client: MijiaClient,
    host_client: HostClient | None = None,
) -> tuple[dict[str, Any], list[McpTool]]:
    """Builds RPC method map and MCP tool list backed by a MijiaClient instance."""

    def _emit_change(kind: str, extra: dict[str, Any] | None = None) -> None:
        if host_client is None:
            return
        try:
            host_client.emit_event("plugin.data_changed", {"kind": kind, **(extra or {})})
        except Exception:
            pass

    # ── Shared handlers ────────────────────────────────────────────────

    def op_auth_status(params: dict[str, Any], _ctx: HttpPluginContext) -> dict[str, Any]:
        verify = _parse_bool(params.get("verify"), False)
        return client.get_auth_status(verify=verify)

    def op_start_qr_login(params: dict[str, Any], _ctx: HttpPluginContext) -> dict[str, Any]:
        force_new = _parse_bool(params.get("force_new"), False)
        return client.start_qr_login(force_new=force_new)

    def op_qr_status(params: dict[str, Any], _ctx: HttpPluginContext) -> dict[str, Any]:
        return client.get_qr_login_status(session_id=params.get("session_id"))

    def op_cancel_qr(_params: dict[str, Any], _ctx: HttpPluginContext) -> dict[str, Any]:
        return client.cancel_qr_login()

    def op_logout(_params: dict[str, Any], _ctx: HttpPluginContext) -> dict[str, Any]:
        res = client.logout()
        _emit_change("auth_logout")
        return res

    def op_overview(params: dict[str, Any], _ctx: HttpPluginContext) -> dict[str, Any]:
        force_refresh = _parse_bool(params.get("force_refresh"), False)
        auth = client.get_auth_status(verify=False)
        if not auth["logged_in"]:
            return {"auth": auth, "homes": [], "devices": [], "scenes": []}
        homes = client.get_homes(force_refresh=force_refresh)
        devices = client.get_devices(force_refresh=force_refresh)
        try:
            scenes = client.get_scenes(force_refresh=force_refresh)
        except Exception:
            scenes = []
        return {
            "auth": client.get_auth_status(verify=False),
            "homes": homes,
            "devices": devices,
            "scenes": scenes,
        }

    def op_list_homes(params: dict[str, Any], _ctx: HttpPluginContext) -> dict[str, Any]:
        homes = client.get_homes(force_refresh=_parse_bool(params.get("force_refresh"), False))
        return {"homes": homes, "count": len(homes)}

    def op_list_devices(params: dict[str, Any], _ctx: HttpPluginContext) -> dict[str, Any]:
        devices = client.get_devices(
            home_id=params.get("home_id") or None,
            room_name=params.get("room_name") or None,
            keyword=params.get("keyword") or None,
            category=params.get("category") or None,
            online_only=_parse_bool(params.get("online_only"), False),
            force_refresh=_parse_bool(params.get("force_refresh"), False),
        )
        online_count = sum(1 for d in devices if d.get("online"))
        return {"devices": devices, "count": len(devices), "online_count": online_count}

    def op_get_device_spec(params: dict[str, Any], _ctx: HttpPluginContext) -> dict[str, Any]:
        return client.get_device_spec(
            spec_type=params.get("spec_type") or None,
            model=params.get("model") or None,
            did=params.get("did") or None,
            device_name=params.get("device_name") or None,
            force_refresh=_parse_bool(params.get("force_refresh"), False),
        )

    def op_get_device_state(params: dict[str, Any], _ctx: HttpPluginContext) -> dict[str, Any]:
        prop_names = params.get("prop_names")
        if isinstance(prop_names, str):
            prop_names = [s.strip() for s in prop_names.split(",") if s.strip()]
        return client.get_device_state(
            did=params.get("did") or None,
            device_name=params.get("device_name") or None,
            prop_names=prop_names if isinstance(prop_names, list) else None,
            include_spec=_parse_bool(params.get("include_spec"), True),
        )

    def op_get_quick_states(params: dict[str, Any], _ctx: HttpPluginContext) -> dict[str, Any]:
        dids = params.get("dids")
        limit = _parse_int(params.get("limit"), 30)
        return client.get_quick_states(dids=dids if isinstance(dids, list) else None, limit=limit)

    def op_set_property(params: dict[str, Any], _ctx: HttpPluginContext) -> dict[str, Any]:
        items = params.get("items")
        if isinstance(items, list) and items:
            results = []
            for it in items:
                res = client.set_device_property(
                    did=it.get("did") or params.get("did") or None,
                    device_name=it.get("device_name") or params.get("device_name") or None,
                    prop_name=it.get("prop_name") or None,
                    siid=it.get("siid"),
                    piid=it.get("piid"),
                    value=it.get("value"),
                )
                results.append(res)
            _emit_change("device_property_set", {"count": len(results)})
            return {"ok": all(r.get("ok") for r in results), "results": results}

        res = client.set_device_property(
            did=params.get("did") or None,
            device_name=params.get("device_name") or None,
            prop_name=params.get("prop_name") or None,
            siid=params.get("siid"),
            piid=params.get("piid"),
            value=params.get("value"),
        )
        _emit_change("device_property_set", {"did": res["device"]["did"]})
        return res

    def op_run_action(params: dict[str, Any], _ctx: HttpPluginContext) -> dict[str, Any]:
        in_values = params.get("in_values")
        if in_values is None and "value" in params:
            v = params.get("value")
            in_values = v if isinstance(v, list) else ([v] if v is not None else None)
        res = client.run_device_action(
            did=params.get("did") or None,
            device_name=params.get("device_name") or None,
            action_name=params.get("action_name") or None,
            siid=params.get("siid"),
            aiid=params.get("aiid"),
            in_values=in_values if isinstance(in_values, list) else None,
        )
        _emit_change("device_action_run", {"did": res["device"]["did"]})
        return res

    def op_list_scenes(params: dict[str, Any], _ctx: HttpPluginContext) -> dict[str, Any]:
        scenes = client.get_scenes(
            home_id=params.get("home_id") or None,
            keyword=params.get("keyword") or None,
            force_refresh=_parse_bool(params.get("force_refresh"), False),
        )
        return {"scenes": scenes, "count": len(scenes)}

    def op_run_scene(params: dict[str, Any], _ctx: HttpPluginContext) -> dict[str, Any]:
        res = client.run_scene(
            scene_id=params.get("scene_id") or None,
            scene_name=params.get("scene_name") or None,
            home_id=params.get("home_id") or None,
        )
        _emit_change("scene_run", {"scene_id": res["scene"]["scene_id"]})
        return res

    def op_list_consumables(params: dict[str, Any], _ctx: HttpPluginContext) -> dict[str, Any]:
        items = client.get_consumables(home_id=params.get("home_id") or None)
        return {"items": items, "count": len(items)}

    def _cli_start_qr(args: dict[str, Any], ctx: HttpPluginContext) -> dict[str, Any]:
        res = op_start_qr_login(args, ctx)
        if args.get("include_qr_data_url"):
            return res
        slim = {k: v for k, v in res.items() if k != "qr_data_url"}
        slim["tip"] = "请引导用户在 Astmora 左侧「米家家居」界面直接扫码，或打开 login_url / qr_url 扫码确认。"
        return slim

    def _cli_get_device_state(args: dict[str, Any], ctx: HttpPluginContext) -> dict[str, Any]:
        req = dict(args)
        if "include_spec" not in req:
            req["include_spec"] = False
        return op_get_device_state(req, ctx)

    rpc_methods = {
        "ping": lambda params, ctx: {
            "pong": True,
            "plugin_id": ctx.env.plugin_id or "mijia-home",
            "region": client.region,
            "logged_in": client.get_auth_status()["logged_in"],
        },
        "auth.status": op_auth_status,
        "auth.start_qr": op_start_qr_login,
        "auth.start_qr_slim": _cli_start_qr,
        "auth.qr_status": op_qr_status,
        "auth.cancel_qr": op_cancel_qr,
        "auth.logout": op_logout,
        "overview": op_overview,
        "homes.list": op_list_homes,
        "devices.list": op_list_devices,
        "devices.spec": op_get_device_spec,
        "devices.state": op_get_device_state,
        "devices.state_slim": _cli_get_device_state,
        "devices.quick_states": op_get_quick_states,
        "devices.set_property": op_set_property,
        "devices.run_action": op_run_action,
        "scenes.list": op_list_scenes,
        "scenes.run": op_run_scene,
        "consumables.list": op_list_consumables,
    }

    # ── MCP Tools (all prefixed with `mijia_home_`) ────────────────────

    def _mcp_start_qr(args: dict[str, Any], ctx: HttpPluginContext) -> dict[str, Any]:
        res = op_start_qr_login(args, ctx)
        # Strip base64 data URI from MCP output so it doesn't bloat LLM context
        slim = {k: v for k, v in res.items() if k != "qr_data_url"}
        slim["tip"] = "请引导用户在 Astmora 左侧「米家家居」插件界面直接扫码，或打开 login_url / qr_url 扫码确认。"
        return slim

    def _mcp_get_device_state(args: dict[str, Any], ctx: HttpPluginContext) -> dict[str, Any]:
        # Omit full verbose spec in MCP state responses unless explicitly requested
        req = dict(args)
        if "include_spec" not in req:
            req["include_spec"] = False
        return op_get_device_state(req, ctx)

    mcp_tools = [
        McpTool(
            name="mijia_home_auth_status",
            description="查询米家账号当前登录状态、服务器区域及缓存的家庭/设备数量。",
            input_schema={
                "type": "object",
                "properties": {
                    "verify": {
                        "type": "boolean",
                        "description": "是否主动向米家云端校验当前令牌有效性（默认 false）",
                    }
                },
            },
            handler=op_auth_status,
        ),
        McpTool(
            name="mijia_home_start_qr_login",
            description="发起米家 App 扫码登录（若本地 passToken 仍有效会自动静默续期）；返回扫码链接与轮询状态，不会阻塞。",
            input_schema={
                "type": "object",
                "properties": {
                    "force_new": {
                        "type": "boolean",
                        "description": "是否强制重新生成二维码（默认 false）",
                    }
                },
            },
            handler=_mcp_start_qr,
        ),
        McpTool(
            name="mijia_home_list_homes",
            description="列出当前米家账号下的所有家庭及房间结构。",
            input_schema={
                "type": "object",
                "properties": {
                    "force_refresh": {"type": "boolean", "description": "是否跳过缓存强制刷新"},
                },
            },
            handler=op_list_homes,
        ),
        McpTool(
            name="mijia_home_list_devices",
            description="列出米家智能设备，支持按家庭 ID、房间名、关键词、设备类别和在线状态过滤。",
            input_schema={
                "type": "object",
                "properties": {
                    "home_id": {"type": "string", "description": "可选，家庭 ID"},
                    "room_name": {"type": "string", "description": "可选，房间名关键词（如 客厅、卧室）"},
                    "keyword": {"type": "string", "description": "可选，设备名称/型号/类别关键词"},
                    "category": {
                        "type": "string",
                        "description": "可选，类别（如 light/air-conditioner/fan/outlet/switch/curtain/sensor/vacuum/speaker/lock）",
                    },
                    "online_only": {"type": "boolean", "description": "是否仅返回在线设备"},
                    "force_refresh": {"type": "boolean", "description": "是否跳过缓存强制从云端刷新"},
                },
            },
            handler=op_list_devices,
        ),
        McpTool(
            name="mijia_home_get_device_spec",
            description="获取指定米家设备的 MIoT-Spec 能力规格（所有可读/可写属性名、类型、取值范围、枚举值以及可执行动作）。控制陌生设备前应先调用此工具。",
            input_schema={
                "type": "object",
                "properties": {
                    "did": {"type": "string", "description": "设备 ID（推荐优先使用）"},
                    "device_name": {"type": "string", "description": "设备名称（当未提供 did 时使用）"},
                    "spec_type": {"type": "string", "description": "可选，直接指定 MIoT spec URN"},
                    "force_refresh": {"type": "boolean", "description": "是否强制重新从 miot-spec.org 拉取"},
                },
            },
            handler=op_get_device_spec,
        ),
        McpTool(
            name="mijia_home_get_device_state",
            description="读取指定米家设备当前的实时属性值（例如开关、亮度、温度、湿度、电量、运行模式等）。",
            input_schema={
                "type": "object",
                "properties": {
                    "did": {"type": "string", "description": "设备 ID"},
                    "device_name": {"type": "string", "description": "设备名称"},
                    "prop_names": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "可选，只读取指定属性名列表（留空则读取全部可读属性）",
                    },
                    "include_spec": {"type": "boolean", "description": "是否在返回中附带完整 MIoT-Spec（默认 false）"},
                },
            },
            handler=_mcp_get_device_state,
        ),
        McpTool(
            name="mijia_home_set_device_property",
            description="设置米家设备的可写属性（如开/关灯、调节亮度色温、设置空调目标温度或模式、开关插座/窗帘）。支持按 prop_name 或 siid+piid 设置，也支持 items 批量设置。",
            input_schema={
                "type": "object",
                "properties": {
                    "did": {"type": "string", "description": "设备 ID"},
                    "device_name": {"type": "string", "description": "设备名称"},
                    "prop_name": {"type": "string", "description": "属性名（例如 on、brightness、target-temperature、mode）"},
                    "siid": {"type": "integer", "description": "可选，MIoT Service ID（当不使用 prop_name 时）"},
                    "piid": {"type": "integer", "description": "可选，MIoT Property ID（当不使用 prop_name 时）"},
                    "value": {
                        "description": "要设置的新值（布尔、整数、浮点数或字符串）",
                    },
                    "items": {
                        "type": "array",
                        "description": "可选，批量设置多个属性，每项包含 prop_name(或 siid/piid) 与 value",
                        "items": {"type": "object"},
                    },
                },
            },
            handler=op_set_property,
        ),
        McpTool(
            name="mijia_home_run_device_action",
            description="执行米家设备的 MIoT 动作（例如扫地机开始清扫/回充、小爱语音播报、宠物喂食器出粮、切换开关等）。",
            input_schema={
                "type": "object",
                "properties": {
                    "did": {"type": "string", "description": "设备 ID"},
                    "device_name": {"type": "string", "description": "设备名称"},
                    "action_name": {"type": "string", "description": "动作名（从 mijia_home_get_device_spec 获取）"},
                    "siid": {"type": "integer", "description": "可选，Service ID"},
                    "aiid": {"type": "integer", "description": "可选，Action ID"},
                    "in_values": {
                        "type": "array",
                        "description": "可选，动作输入参数数组",
                    },
                },
            },
            handler=op_run_action,
        ),
        McpTool(
            name="mijia_home_list_scenes",
            description="列出米家 App 中的手动场景列表，支持按家庭 ID 或关键词过滤。",
            input_schema={
                "type": "object",
                "properties": {
                    "home_id": {"type": "string", "description": "可选，家庭 ID"},
                    "keyword": {"type": "string", "description": "可选，场景名称关键词"},
                    "force_refresh": {"type": "boolean", "description": "是否强制刷新"},
                },
            },
            handler=op_list_scenes,
        ),
        McpTool(
            name="mijia_home_run_scene",
            description="触发执行指定的米家手动场景（例如「回家模式」「晚安关灯」）。",
            input_schema={
                "type": "object",
                "properties": {
                    "scene_id": {"type": "string", "description": "场景 ID"},
                    "scene_name": {"type": "string", "description": "场景名称（未提供 scene_id 时按名称匹配）"},
                    "home_id": {"type": "string", "description": "可选，家庭 ID"},
                },
            },
            handler=op_run_scene,
        ),
        McpTool(
            name="mijia_home_list_consumables",
            description="查询米家设备耗材余量（滤芯寿命、扫地机边刷/滚刷等），按剩余比例从低到高排序。",
            input_schema={
                "type": "object",
                "properties": {
                    "home_id": {"type": "string", "description": "可选，家庭 ID"},
                },
            },
            handler=op_list_consumables,
        ),
    ]

    rpc_schemas = {
        "auth.status": {
            "description": "查询米家账号当前登录状态、服务器区域及缓存的家庭/设备数量",
            "inputSchema": mcp_tools[0].input_schema,
        },
        "auth.start_qr_slim": {
            "description": "发起米家 App 扫码登录（静默续期或返回精简扫码链接，不含大体积 base64）",
            "inputSchema": mcp_tools[1].input_schema,
        },
        "homes.list": {
            "description": "列出当前米家账号下的所有家庭及房间结构",
            "inputSchema": mcp_tools[2].input_schema,
        },
        "devices.list": {
            "description": "列出米家智能设备，支持按家庭 ID、房间名、关键词、类别与在线状态过滤",
            "inputSchema": mcp_tools[3].input_schema,
        },
        "devices.spec": {
            "description": "获取指定设备的 MIoT-Spec 可读/可写属性与动作规格",
            "inputSchema": mcp_tools[4].input_schema,
        },
        "devices.state_slim": {
            "description": "读取指定米家设备实时属性值（精简版，默认不附带完整 Spec）",
            "inputSchema": mcp_tools[5].input_schema,
        },
        "devices.set_property": {
            "description": "设置米家设备单个或批量可写属性（开关、亮度、色温、目标温度等）",
            "inputSchema": mcp_tools[6].input_schema,
        },
        "devices.run_action": {
            "description": "执行米家设备 MIoT 动作（如扫地机清扫/回充、小爱播报等）",
            "inputSchema": mcp_tools[7].input_schema,
        },
        "scenes.list": {
            "description": "列出米家 App 手动场景列表",
            "inputSchema": mcp_tools[8].input_schema,
        },
        "scenes.run": {
            "description": "触发执行指定米家手动场景",
            "inputSchema": mcp_tools[9].input_schema,
        },
        "consumables.list": {
            "description": "查询米家设备耗材余量（滤芯/边刷/滚刷等）",
            "inputSchema": mcp_tools[10].input_schema,
        },
    }

    return rpc_methods, rpc_schemas, mcp_tools


def create_mijia_server(
    env: PluginRuntimeEnv | None = None,
    client: MijiaClient | None = None,
    port: int | None = None,
):
    runtime_env = env or PluginRuntimeEnv.from_env()
    host_client = HostClient(runtime_env) if runtime_env.plugin_id else None

    data_dir = runtime_env.data_dir or str(Path(runtime_env.plugin_dir) / ".runtime-data")
    if client is None:

        def _on_auth_changed(payload: dict[str, Any]) -> None:
            if host_client is not None:
                try:
                    host_client.emit_event("plugin.data_changed", {"kind": "auth_changed", **payload})
                except Exception:
                    pass

        client = MijiaClient(
            data_dir=data_dir,
            region=runtime_env.get_config("region", "cn"),
            locale=runtime_env.get_config("locale", "zh_CN"),
            cache_ttl_secs=_parse_int(runtime_env.get_config("cache_ttl_secs", "30"), 30),
            include_shared=_parse_bool(runtime_env.get_config("include_shared", "true"), True),
            on_auth_changed=_on_auth_changed,
        )

    rpc_methods, rpc_schemas, mcp_tools = build_plugin_handlers(client, host_client=host_client)

    def _on_health(_ctx: HttpPluginContext) -> dict[str, Any]:
        status = client.get_auth_status(verify=False)
        return {
            "region": status["region"],
            "logged_in": status["logged_in"],
            "cached_device_count": status["cached_device_count"],
        }

    return create_http_plugin_server(
        name="mijia-home",
        version="1.0.0",
        rpc=rpc_methods,
        rpc_schemas=rpc_schemas,
        mcp_tools=mcp_tools,
        on_health=_on_health,
        env=runtime_env,
        port=port,
    )


def main() -> None:
    runtime_env = PluginRuntimeEnv.from_env()
    host_client = HostClient(runtime_env) if runtime_env.plugin_id else None
    data_dir = runtime_env.data_dir or str(Path(runtime_env.plugin_dir) / ".runtime-data")

    def _on_auth_changed(payload: dict[str, Any]) -> None:
        if host_client is not None:
            try:
                host_client.emit_event("plugin.data_changed", {"kind": "auth_changed", **payload})
            except Exception:
                pass

    client = MijiaClient(
        data_dir=data_dir,
        region=runtime_env.get_config("region", "cn"),
        locale=runtime_env.get_config("locale", "zh_CN"),
        cache_ttl_secs=_parse_int(runtime_env.get_config("cache_ttl_secs", "30"), 30),
        include_shared=_parse_bool(runtime_env.get_config("include_shared", "true"), True),
        on_auth_changed=_on_auth_changed,
    )
    rpc_methods, rpc_schemas, mcp_tools = build_plugin_handlers(client, host_client=host_client)

    def _on_health(_ctx: HttpPluginContext) -> dict[str, Any]:
        status = client.get_auth_status(verify=False)
        return {
            "region": status["region"],
            "logged_in": status["logged_in"],
            "cached_device_count": status["cached_device_count"],
        }

    serve_http_plugin(
        name="mijia-home",
        version="1.0.0",
        rpc=rpc_methods,
        rpc_schemas=rpc_schemas,
        mcp_tools=mcp_tools,
        on_health=_on_health,
        env=runtime_env,
    )


if __name__ == "__main__":
    main()
