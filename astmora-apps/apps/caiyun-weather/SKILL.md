# 彩云天气（caiyun-weather）

人机共用手册。数据来源：**彩云天气**。不要编造未返回的天气，不要泄露 Token。

## 凭据

1. 打开 https://dashboard.caiyunapp.com 注册并创建应用，复制 Token。
2. 在 Astmora「彩云天气」应用配置中填写 `token`（secret，不回显）、默认城市（默认深圳）。
3. 可选：`latitude` + `longitude` 覆盖城市；`refresh_ttl_secs` 默认 300；`alert_enabled` 默认开启。

## CLI

```bash
astmora app call caiyun-weather weather.status
astmora app call caiyun-weather weather.current --json '{"city":"上海"}'
astmora app call caiyun-weather weather.minutely --json '{"lat":22.54,"lng":114.06}'
astmora app call caiyun-weather weather.hourly
astmora app call caiyun-weather weather.daily
astmora app call caiyun-weather weather.alerts
astmora app call caiyun-weather weather.overview
astmora app call caiyun-weather weather.cities
```

斜杠命令：`/weather 深圳今天会下雨吗`

## 分钟级降水怎么说

只转述 `minutely.summary.text`（或 overview.minutely.text）：

- 无雨：未来两小时不会下雨
- 将雨：约 N 分钟后开始下小雨/中雨/大雨/暴雨，持续约 M 分钟
- 在下：正在下小雨，预计约 N 分钟后停

未配置时 error_code=`not_configured`，提示用户去 dashboard.caiyunapp.com 创建应用并填写 Token。未知城市为 `invalid_argument`，可改传 lat/lng。

## 安全

- Token 只出现在发往 api.caiyuntianqi.com 的 URL 路径中，禁止写入日志、聊天或界面。
- 上游失败如实说明 error_code，不要用猜测补全温度或预警。
- 回答末尾标注「数据来源：彩云天气」。
