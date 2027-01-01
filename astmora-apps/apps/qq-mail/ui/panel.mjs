/** QQ 邮箱右侧快捷面板。 */
function h(tag, attrs, ...kids) {
  const el = document.createElement(tag);
  if (attrs) {
    for (const [k, v] of Object.entries(attrs)) {
      if (v == null || v === false) continue;
      if (k === "className") el.className = v;
      else if (k === "textContent") el.textContent = String(v);
      else if (k.startsWith("on") && typeof v === "function") el.addEventListener(k.slice(2).toLowerCase(), v);
      else el.setAttribute(k, String(v));
    }
  }
  for (const kid of kids) {
    if (kid == null || kid === false) continue;
    el.appendChild(typeof kid === "string" ? document.createTextNode(kid) : kid);
  }
  return el;
}

export function mount(container, sdk) {
  const root = h("div", { className: "p-qq-mail-panel" });
  container.appendChild(root);
  const state = { status: null, unread: 0, items: [], error: "" };

  function render() {
    root.replaceChildren();
    if (!state.status?.configured) {
      root.appendChild(h("p", { textContent: "尚未配置 QQ 邮箱。请在应用配置填写邮箱与授权码。" }));
      return;
    }
    root.appendChild(h("header", { className: "p-qq-mail-panel-bar" },
      h("strong", { textContent: `未读 ${state.unread}` }),
      h("button", { type: "button", textContent: "刷新", onclick: load }),
      h("button", { type: "button", textContent: "打开", onclick: () => sdk.commands?.run?.("open-qq-mail") })));
    if (state.error) root.appendChild(h("p", { textContent: state.error }));
    for (const item of state.items.slice(0, 5)) {
      const who = item.from?.name || item.from?.email || "";
      root.appendChild(h("div", { className: "p-qq-mail-panel-row" },
        h("b", { textContent: who }),
        h("span", { textContent: item.subject || "(无主题)" })));
    }
  }

  async function load() {
    try {
      state.status = await sdk.rpc.call("account.status");
      if (state.status?.configured) {
        const unread = await sdk.rpc.call("mail.unread_count", { folder: "INBOX" });
        const list = await sdk.rpc.call("mail.list", { folder: "INBOX", limit: 5, offset: 0 });
        state.unread = unread.unread || 0;
        state.items = list.items || [];
      }
      state.error = "";
    } catch (err) {
      state.error = err?.message || "读取失败";
    }
    render();
  }

  load();
  return () => root.replaceChildren();
}
