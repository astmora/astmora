---
name: qq-mail
description: "读取 QQ 邮箱收件箱、搜索与阅读邮件，并在用户确认后发送纯文本邮件。通过 `astmora app call qq-mail <method>` 调用。"
tools:
  - read
  - bash
---

# QQ 邮箱（`qq-mail`）

IMAP 读信 + SMTP 纯文本发信。授权码只存在应用 Secret 配置里，禁止索要、复述或写入聊天。

## 准备授权码（交给用户自己操作）

1. 打开 QQ 邮箱网页版 → 设置 → 账户。
2. 开启 POP3/IMAP/SMTP 服务，生成授权码（16 位，不是 QQ 密码）。
3. 在 Astmora 应用配置填写 `email` 与 `auth_code`。不要把授权码发到对话里。

## 常用命令

```bash
astmora app call qq-mail account.status
astmora app call qq-mail account.verify
astmora app call qq-mail mail.folders
astmora app call qq-mail mail.unread_count --json '{"folder":"INBOX"}'
astmora app call qq-mail mail.list --json '{"folder":"INBOX","limit":20}'
astmora app call qq-mail mail.get --json '{"folder":"INBOX","uid":"123"}'
astmora app call qq-mail mail.search --json '{"keyword":"发票","folder":"INBOX"}'
astmora app call qq-mail mail.set_read --json '{"folder":"INBOX","uid":"123","read":true}'
```

发信（仅在用户明确确认之后）：

```bash
astmora app call qq-mail mail.send --json '{"to":["a@example.com"],"subject":"主题","body":"正文"}'
```

## 硬性规则

- 发信前必须用一句话复述收件人、主题和正文，并得到用户确认。未确认不得调用 `mail.send`。
- 不索要 QQ 密码或授权码；配置缺失时只引导用户去应用设置填写。
- 不编造邮件。上游失败就原样说明 `error_code` 与 `message`。
- 本版不支持删除邮件，也不收发附件。
