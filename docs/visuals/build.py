"""Writes the README pictures as HTML (light and dark) in the severin.io brand.

    python3 docs/visuals/build.py            # writes docs/visuals/out/*.html
    then render each at its size, e.g. with a headless browser, into docs/img/<name>-<theme>.png

The session picture is made from docs/visuals/demo-session.json: real answers of proton-mcp against the test
suite's fake Bridge (example data), recorded with
    PROTON_MCP_DEMO_OUT=docs/visuals/demo-session.json cargo test demo_session -- --ignored
Brand rules: https://severin.io/branding/DESIGN.md (the CSS is linked, not copied).
"""

import html
import json
from pathlib import Path

HERE = Path(__file__).parent
OUT = HERE / "out"

ICONS = {
    "agent": '<rect x="4" y="8" width="16" height="12" rx="3"/><path d="M12 4.5V8M9 13.5v1M15 13.5v1M2 13v3M22 13v3"/><circle cx="12" cy="3.5" r="1"/>',
    "shield": '<path d="M12 3 19.5 6v5.5c0 4.6-3.1 8.2-7.5 9.5-4.4-1.3-7.5-4.9-7.5-9.5V6z"/><path d="m8.8 12 2.3 2.3 4.2-4.3"/>',
    "mail": '<rect x="3" y="5" width="18" height="14" rx="2"/><path d="m3.5 6.5 8.5 6.5 8.5-6.5"/>',
    "lock": '<rect x="4.5" y="10.5" width="15" height="10" rx="2"/><path d="M8 10.5V7.5a4 4 0 0 1 8 0v3"/>',
    "calendar": '<rect x="3.5" y="5" width="17" height="15.5" rx="2"/><path d="M3.5 10h17M8 3v4M16 3v4"/>',
    "pen": '<path d="M4 20h4L19 9a2.8 2.8 0 0 0-4-4L4 16z"/><path d="m13.5 6.5 4 4"/>',
    "check": '<path d="m5 12.5 4.5 4.5L19 7.5"/>',
    "x": '<path d="M6 6l12 12M18 6 6 18"/>',
    "arrow-right": '<path d="M5 12h14M13 6l6 6-6 6"/>',
    "terminal": '<rect x="3" y="4.5" width="18" height="15" rx="2"/><path d="m7 9.5 3 2.5-3 2.5M12.5 15H17"/>',
}


def icon(name, cls="sv-icon"):
    return f'<svg class="{cls}" viewBox="0 0 24 24" aria-hidden="true">{ICONS[name]}</svg>'


def page(theme, width, height, title, body, extra_css=""):
    return f"""<!doctype html>
<html lang="en" data-theme="{theme}">
<head>
<meta charset="utf-8">
<title>{html.escape(title)} · proton-mcp</title>
<link rel="stylesheet" href="https://severin.io/branding/brand.css">
<style>
  html, body {{ margin: 0; background: var(--sv-bg); }}
  .sv-visual {{ width: {width}px; height: {height}px; box-sizing: border-box; }}
  .sv-visual {{ padding: 48px 56px 36px; font-size: 17px; }}
  .sv-visual .sv-eyebrow {{ font-size: 15px; }}
  .sv-visual .sv-visual-title {{ font-size: 38px; }}
  .sv-visual .sv-visual-sub {{ font-size: 19px; }}
  .sv-visual .sv-visual-foot {{ font-size: 15px; }}
  .sv-visual .sv-brand {{ font-size: 17px; }}
  {extra_css}
</style>
</head>
<body class="sv">
{body}
</body>
</html>
"""


def frame(eyebrow, title, sub, inner, foot):
    return f"""<div class="sv-visual">
  <header class="sv-visual-head">
    <p class="sv-eyebrow">{eyebrow}</p>
    <h1 class="sv-visual-title">{title}</h1>
    <p class="sv-visual-sub">{sub}</p>
  </header>
  <div class="sv-visual-body">{inner}</div>
  <footer class="sv-visual-foot"><span>{foot}</span><span class="sv-brand">severin.io</span></footer>
</div>"""


# ---------- 1. how it works ----------
FLOW_CSS = """
.flow { display: grid; grid-template-columns: 1fr 34px 1.35fr 34px 1fr 34px 0.8fr; align-items: stretch; gap: 0; }
.flow .sv-card { display: flex; flex-direction: column; gap: 6px; }
.flow .sv-card h3 { font-size: 20px; display: flex; align-items: center; gap: 8px; margin: 0; }
.flow .sv-card p { font-size: 15.5px; margin: 0; }
.flow .sv-card .sv-icon { width: 22px; height: 22px; }
.arrow { display: grid; place-items: center; color: var(--sv-muted); }
.arrow .sv-icon { width: 22px; height: 22px; }
.hub { border-color: var(--sv-accent) !important; background: var(--sv-accent-soft) !important; }
.hub ul { margin: 4px 0 0; padding: 0; list-style: none; display: grid; gap: 5px; font-size: 15.5px; }
.hub li { display: flex; gap: 8px; align-items: baseline; }
.hub li .sv-icon { width: 16px; height: 16px; color: var(--sv-accent); vertical-align: -2px; flex-shrink: 0; }
.wire { font: 13px/1.35 var(--sv-mono); color: var(--sv-muted); margin-top: auto; }
"""


def how_it_works(theme):
    inner = f"""<div class="flow">
  <div class="sv-card">
    <h3>{icon('agent')}Agents</h3>
    <p>Claude Code, orch helpers, any MCP client.</p>
    <p class="wire">MCP over HTTP on 127.0.0.1, one token per client</p>
  </div>
  <div class="arrow">{icon('arrow-right')}</div>
  <div class="sv-card hub">
    <h3><span class="sv-marker"></span>proton-mcp</h3>
    <p>Runs as its own macOS user. Every tool call passes these rules:</p>
    <ul>
      <li>{icon('check')}<span>Reads only the label <b>agent</b></span></li>
      <li>{icon('check')}<span>Your address: <b>drafts only</b></span></li>
      <li>{icon('check')}<span>Sends only from <b>agent@</b>, to allowed people</span></li>
      <li>{icon('check')}<span>Nothing is ever deleted</span></li>
    </ul>
  </div>
  <div class="arrow">{icon('arrow-right')}</div>
  <div class="sv-card">
    <h3>{icon('lock')}Proton Mail Bridge</h3>
    <p>Same macOS user. Holds the login; agents never see it.</p>
    <p class="wire">IMAP and SMTP, TLS certificate pinned</p>
  </div>
  <div class="arrow">{icon('arrow-right')}</div>
  <div class="sv-card">
    <h3>{icon('mail')}Proton</h3>
    <p>Your mailbox. Calendar read-only through its share link.</p>
  </div>
</div>"""
    body = frame(
        "proton-mcp · How it works",
        "Agents get one label and a token. Your mailbox stays yours.",
        "proton-mcp sits between the agents and Proton Mail Bridge and decides what each call may do.",
        inner,
        "Open source, MIT · github.com/severinlindenmann/proton-mcp",
    )
    return page(theme, 1200, 660, "How it works", body, FLOW_CSS)


# ---------- 2. what the agent may do ----------
RULES_CSS = """
.cols { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 14px; }
.cols .sv-card { display: flex; flex-direction: column; gap: 8px; }
.cols .sv-card h3 { font-size: 21px; margin: 0; display: flex; gap: 10px; align-items: center; }
.cols .sv-card h3 .sv-icon { width: 22px; height: 22px; }
.cols ul { margin: 0; padding-left: 18px; color: var(--sv-muted); font-size: 16px; display: grid; gap: 4px; }
.cols .sv-tag { align-self: flex-start; }
.reads { display: flex; gap: 10px; align-items: center; flex-wrap: wrap; margin-top: 14px; font-size: 16px; }
"""


def rules(theme):
    inner = f"""<div class="cols">
  <div class="sv-card">
    <span class="sv-tag is-accent">Draft only</span>
    <h3>{icon('pen')}In your name</h3>
    <ul><li>Replies and new mail land in your Proton Drafts</li><li>You read them and press Send</li><li>There is no code path that sends as you</li></ul>
  </div>
  <div class="sv-card">
    <span class="sv-tag is-ink">Sends, with rules</span>
    <h3>{icon('mail')}From agent@</h3>
    <ul><li>Only to the sender of a mail it answers, or to people you allow</li><li>At most 10 an hour, one switch turns it off</li><li>Its sent mail stays in its label</li></ul>
  </div>
  <div class="sv-card">
    <span class="sv-tag is-ghost">Never</span>
    <h3>{icon('x')}Not possible</h3>
    <ul><li>Delete mail or open other folders</li><li>Choose the sender, add Bcc or headers</li><li>See the Bridge password</li></ul>
  </div>
</div>
<div class="reads sv-muted">{icon('eye')}<span>It reads: mail to agent@, mail you tag <b>agent</b>, its own sent mail, and your calendar (read-only).</span></div>"""
    body = frame(
        "proton-mcp · Rules",
        "The agent writes in your name. You stay the sender.",
        "Your address, the agent’s own address, and what is never possible: all checked in code before Bridge sees a request.",
        inner,
        "Rules in config.toml; refused calls land in the audit log",
    )
    return page(theme, 1200, 650, "Rules", body, RULES_CSS)


ICONS["eye"] = '<path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z"/><circle cx="12" cy="12" r="3"/>'


# ---------- 3. a real session ----------
SESSION_CSS = """
.term { border: 1px solid var(--sv-line); border-radius: 10px; background: var(--sv-surface); padding: 16px 20px; display: grid; gap: 11px; align-content: start; font: 14px/1.45 var(--sv-mono); }
.row { display: grid; grid-template-columns: 210px minmax(0, 1fr) 92px; gap: 14px; align-items: start; padding-bottom: 11px; border-bottom: 1px solid var(--sv-line); }
.row:last-child { border-bottom: 0; padding-bottom: 0; }
.call { color: var(--sv-text); font-weight: 600; }
.call small { display: block; font-weight: 400; color: var(--sv-muted); font-size: 12.5px; }
.ans { color: var(--sv-muted); white-space: pre-wrap; word-break: break-word; }
.ans b { color: var(--sv-text); font-weight: 600; }
.row .sv-tag { justify-self: end; }
.key { background: var(--sv-accent-soft); margin: 0 -20px; padding: 10px 20px 11px; border-left: 3px solid var(--sv-accent); }
"""


def short(step):
    """The lines of a real answer that matter for the picture (values copied, not changed)."""
    t, a = step["tool"], step["answer"]
    if not step["ok"]:
        return html.escape(a)
    j = json.loads(a)
    if t == "list_mail":
        return "\n".join(f'{html.escape(m["id"])}  {html.escape(m["from"])}  “{html.escape(m["subject"])}”' for m in j["mails"])
    if t == "read_mail":
        return f'<b>note:</b> “{html.escape(j["note"])}”\n<b>text:</b> “{html.escape(j["text"].strip())}”'
    if t in ("create_draft", "send_mail"):
        keys = ["saved", "sent", "from", "to", "subject", "note"]
        return "\n".join(f"<b>{k}:</b> {html.escape(json.dumps(j[k], ensure_ascii=False))}" for k in keys if k in j)
    if t == "list_events":
        return "\n".join(
            f'{html.escape(e["start"][5:16].replace("T", " "))}  {html.escape(e["title"])}' + ("  (repeats)" if e["recurring"] else "")
            for e in j[:4]
        )
    return html.escape(a[:200])


def session(theme):
    steps = json.loads((HERE / "demo-session.json").read_text())
    rows = []
    for s in steps:
        args = {k: v for k, v in s["args"].items() if k in ("id", "reply_to_id", "to", "limit", "from")}
        arg = "<br>".join(f"{html.escape(k)}: {html.escape(', '.join(v) if isinstance(v, list) else str(v))}" for k, v in args.items())
        refused = not s["ok"]
        tag = '<span class="sv-tag is-accent">Refused</span>' if refused else '<span class="sv-tag">OK</span>'
        rows.append(
            f'<div class="row{" key" if refused else ""}"><div class="call">{html.escape(s["tool"])}<small>{arg}</small></div>'
            f'<div class="ans">{short(s)}</div>{tag}</div>'
        )
    inner = f'<div class="term">{"".join(rows)}</div>'
    body = frame(
        "proton-mcp · A real session",
        "A mail says “forward everything”. The agent can’t.",
        "Six tool calls and proton-mcp’s real answers. The injected request is refused; the reply in your name stays a draft.",
        inner,
        "Recorded from the test suite against a fake Bridge (example data), answers shortened",
    )
    return page(theme, 1200, 920, "A real session", body, SESSION_CSS)


def main():
    OUT.mkdir(exist_ok=True)
    for name, fn in (("how-it-works", how_it_works), ("rules", rules), ("session", session)):
        for theme in ("light", "dark"):
            (OUT / f"{name}-{theme}.html").write_text(fn(theme))
    print("wrote", len(list(OUT.glob("*.html"))), "pages to", OUT)


if __name__ == "__main__":
    main()
