/** QQ 邮箱主界面。宿主约定：export function mount(container, sdk)，sdk.rpc.call。 */
const P = "p-qq-mail";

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

function who(addr) {
  if (!addr) return "";
  return addr.name || addr.email || "";
}

function scrub(html) {
  const doc = new DOMParser().parseFromString(String(html || ""), "text/html");
  doc.querySelectorAll("script,style,iframe,object,embed").forEach((n) => n.remove());
  doc.querySelectorAll("*").forEach((n) => {
    for (const attr of [...n.attributes]) {
      const name = attr.name.toLowerCase();
      const val = attr.value.toLowerCase().replace(/\s+/g, "");
      if (name.startsWith("on") || val.includes("javascript:")) n.removeAttribute(attr.name);
    }
  });
  return doc.body.textContent || "";
}

export function mount(container, sdk) {
  const state = {
    status: null, folders: [], folder: "INBOX", items: [], selected: null,
    message: null, error: "", loading: true, q: "",
  };
  const root = h("div", { className: `${P}-root` });
  container.appendChild(root);

  async function rpc(method, params) {
    return sdk.rpc.call(method, params || {});
  }

  function render() {
    root.replaceChildren();
    if (state.loading) {
      root.appendChild(h("div", { className: `${P}-muted`, textContent: "正在读取邮箱…" }));
      return;
    }
    if (!state.status?.configured) {
      root.appendChild(guide());
      return;
    }
    root.appendChild(toolbar());
    if (state.error) root.appendChild(h("div", { className: `${P}-error`, textContent: state.error }));
    root.appendChild(h("div", { className: `${P}-body` }, folders(), list(), reader()));
  }

  function guide() {
    return h("section", { className: `${P}-guide` },
      h("h2", { textContent: "连接 QQ 邮箱" }),
      h("p", { textContent: "在 QQ 邮箱设置中开启 IMAP/SMTP，生成授权码（不是 QQ 密码）。" }),
      h("p", { textContent: "再到 Astmora 应用配置填写邮箱地址与授权码。授权码不会回显。" }));
  }

  function toolbar() {
    const input = h("input", { className: `${P}-search`, placeholder: "搜索主题、发件人或摘要", value: state.q });
    input.addEventListener("input", (e) => { state.q = e.target.value; });
    return h("header", { className: `${P}-bar` },
      h("strong", { textContent: state.status.email || "QQ 邮箱" }),
      input,
      h("button", { type: "button", textContent: "搜索", onclick: search }),
      h("button", { type: "button", textContent: "刷新", onclick: () => load(true) }),
      h("button", { type: "button", textContent: "写邮件", onclick: compose }));
  }

  function folders() {
    return h("aside", { className: `${P}-folders` },
      ...state.folders.map((f) => h("button", {
        type: "button",
        className: f.name === state.folder ? `${P}-on` : "",
        textContent: `${f.name} (${f.unread || 0})`,
        onclick: () => { state.folder = f.name; loadList(); },
      })));
  }

  function list() {
    const rows = state.items.map((item) => h("button", {
      type: "button",
      className: `${P}-row${item.unread ? ` ${P}-unread` : ""}`,
      onclick: () => openMessage(item),
    },
      h("b", { textContent: who(item.from) || "(未知发件人)" }),
      h("span", { textContent: item.subject || "(无主题)" }),
      h("small", { textContent: item.date || "" }),
      h("em", { textContent: item.preview || "" })));
    return h("section", { className: `${P}-list` }, ...(rows.length ? rows : [h("p", { textContent: "没有邮件" })]));
  }

  function reader() {
    const msg = state.message;
    if (!msg) return h("article", { className: `${P}-read`, textContent: "选择一封邮件" });
    const text = msg.text_body || scrub(msg.sanitized_html);
    return h("article", { className: `${P}-read` },
      h("h3", { textContent: msg.subject || "(无主题)" }),
      h("p", { textContent: `发件人 ${who(msg.from)} ${msg.from?.email || ""}` }),
      h("p", { textContent: msg.date || "" }),
      h("pre", { textContent: text || "(空正文)" }),
      h("div", { className: `${P}-actions` },
        h("button", { type: "button", textContent: "标为已读", onclick: () => mark(true) }),
        h("button", { type: "button", textContent: "标为未读", onclick: () => mark(false) })));
  }

  async function load() {
    state.loading = true;
    render();
    try {
      state.status = await rpc("account.status");
      if (state.status?.configured) {
        const folderRes = await rpc("mail.folders");
        state.folders = folderRes.folders || [];
        await loadList(false);
      }
      state.error = "";
    } catch (err) {
      state.error = err?.message || "读取失败";
    }
    state.loading = false;
    render();
  }

  async function loadList(doRender = true) {
    const res = await rpc("mail.list", { folder: state.folder, limit: 30, offset: 0 });
    if (res?.ok === false) throw new Error(res.message || "列表失败");
    state.items = res.items || [];
    if (doRender) render();
  }

  async function openMessage(item) {
    try {
      const res = await rpc("mail.get", { folder: state.folder, uid: item.uid });
      if (res?.ok === false) throw new Error(res.message || "读取失败");
      state.message = res;
      state.selected = item.uid;
      render();
    } catch (err) {
      state.error = err?.message || "读取失败";
      render();
    }
  }

  async function mark(read) {
    if (!state.selected) return;
    const res = await rpc("mail.set_read", { folder: state.folder, uid: state.selected, read });
    if (res?.ok === false) { state.error = res.message || "更新失败"; render(); return; }
    await loadList();
  }

  async function search() {
    const keyword = state.q.trim();
    if (!keyword) return loadList();
    const res = await rpc("mail.search", { folder: state.folder, keyword, limit: 30 });
    if (res?.ok === false) { state.error = res.message || "搜索失败"; render(); return; }
    state.items = res.items || [];
    render();
  }

  function compose() {
    const to = h("input", { placeholder: "收件人，逗号分隔" });
    const subject = h("input", { placeholder: "主题" });
    const body = h("textarea", { placeholder: "纯文本正文" });
    const box = h("form", { className: `${P}-compose` },
      h("h3", { textContent: "写邮件" }), to, subject, body,
      h("button", { type: "button", textContent: "发送", onclick: () => confirmSend(to, subject, body, box) }),
      h("button", { type: "button", textContent: "取消", onclick: () => box.remove() }));
    root.appendChild(box);
  }

  async function confirmSend(to, subject, body, box) {
    const preview = body.value.slice(0, 80);
    const summary = `发给 ${to.value}\n主题 ${subject.value}\n正文 ${preview}`;
    if (!window.confirm(`确认发送？\n${summary}`)) return;
    const res = await rpc("mail.send", { to: to.value, subject: subject.value, body: body.value });
    if (res?.ok === false) { state.error = res.message || "发送失败"; render(); return; }
    box.remove();
    state.error = "";
    await loadList();
  }

  load();
  return () => { root.replaceChildren(); };
}
