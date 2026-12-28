"""Writes the website to site/out: `python site/build.py`. Needs only Python."""

import html
import json
import re
import shutil
from pathlib import Path

HERE = Path(__file__).parent
OUT = HERE / "out"
REPOSITORY = "https://github.com/Levyks/nats-relay"

# File, name in the navigation, title, description.
PAGES = [
    ("index", None, "Relay, a console for NATS", "See the clusters, streams, consumers, messages and keys of NATS in a browser. One small container."),
    ("start", "Get started", "Get started", "Run Relay with Docker and look at your first cluster."),
    ("clusters", "Connect clusters", "Connect clusters", "Addresses, sign-in and the system account."),
    ("server", "Run a server", "Run a server", "TLS, reverse proxies, settings, backups and updates."),
    ("access", "Users and access", "Users and access", "Groups, and what users and groups can do on each cluster."),
    ("ldap", "Sign in with LDAP", "Sign in with LDAP", "Let an LDAP directory check the passwords of your users."),
    ("messages", "Read messages", "Read messages", "How Relay reads message bodies, Protobuf and remote calls."),
    ("mcp", "AI programs", "AI programs", "Let Claude Code and other AI programs look at your clusters over MCP."),
    ("api", "Tokens and API", "Access tokens and the API", "Ask Relay from a script, with an access token."),
    ("download", "Download", "Download", "The desktop program and the server for Windows and Linux."),
    ("source", "Build it", "Build it from source", "The web console and the desktop program from source."),
]

# The width and height of the pictures, so that the page does not jump.
PICTURES = {"overview": (1600, 1000), "consumers": (1400, 598), "messages": (1400, 841), "subjects": (1400, 682), "kv": (1400, 765)}


def picture(match):
    name, alt = match.group(1), match.group(2)
    width, height = PICTURES[name]
    first = name == "overview"
    lazy = "" if first else ' loading="lazy"'
    return (
        f'<picture><source srcset="img/{name}-dark.webp" media="(prefers-color-scheme: dark)">'
        f'<img src="img/{name}-light.webp" width="{width}" height="{height}" alt="{alt}"{lazy}></picture>'
    )


# What the questions are for, and the permission by its name on the screens.
QUESTIONS = {
    "ClusterList": "The clusters that the token sees.",
    "OverviewGet": "Servers, totals and what needs attention.",
    "RateHistory": "Messages and bytes per second, as far as Relay was connected.",
    "ServerList": "The servers of the cluster.",
    "EventPage": "Events, the newest first.",
    "ConnectionList": "Connections, by part of a name, address, user or subject.",
    "ReachOf": "Who would get a message on a subject.",
    "StreamList": "All streams.",
    "StreamGet": "One stream.",
    "ConsumerList": "The consumers of a stream, or with <code>null</code> of all.",
    "ConsumerGet": "One consumer.",
    "MessageList": "Messages of a stream. <code>from</code> is also <code>{\"at\": \"before\", \"seq\": 5}</code>, <code>sequence</code> or <code>time</code>, and <code>next</code> is where to go on.",
    "MessageGet": "One message with its headers and body.",
    "BucketList": "All key-value buckets.",
    "KeyList": "Keys of a bucket, by part of a key or a pattern. Go on with <code>after</code>.",
    "KeyHistory": "A key and its earlier revisions.",
    "Publish": "Sends a message. With <code>confirm</code> it waits until a stream has stored it.",
    "Request": "Sends a request and waits for the reply.",
    "KeyPut": "Writes a key and answers its revision. The value is Base64. <code>expect</code> is also <code>{\"if\": \"new\"}</code> or <code>{\"if\": \"revision\", \"revision\": 3}</code>.",
    "KeyDelete": "Deletes a key.",
}
RIGHTS = {"any": "None", "view": "Look", "read": "Read contents", "publish": "Send messages", "keys": "Write keys"}


def questions():
    """The documented API, from the examples that a test of the server checks."""
    examples = json.loads((HERE / "api.json").read_text("utf-8"))
    assert [e["name"] for e in examples] == list(QUESTIONS)
    code = lambda value: f"<pre><code>{html.escape(json.dumps(value, indent=2, ensure_ascii=False), quote=False)}</code></pre>"
    return "".join(
        f'<h3 id="{e["name"]}">{e["name"]}</h3><p>{QUESTIONS[e["name"]]} Permission: {RIGHTS[e["right"]]}.</p>'
        f'{code(e["question"])}<details><summary>Answer</summary>{code(e["answer"])}</details>'
        for e in examples
    )


def main():
    shutil.rmtree(OUT, ignore_errors=True)
    shutil.copytree(HERE / "static", OUT)
    (OUT / ".nojekyll").touch()
    layout = (HERE / "layout.html").read_text("utf-8")
    docs = [p for p in PAGES if p[1]]
    for file, name, title, description in PAGES:
        body = (HERE / "pages" / f"{file}.html").read_text("utf-8")
        body = body.replace("{{api}}", questions()) if file == "api" else body
        body = re.sub(r"\{\{shot (\w+) \| ([^}]+)\}\}", picture, body)
        # Every heading of a document can be linked to.
        body = re.sub(r'<h2 id="([\w-]+)">(.*?)</h2>', r'<h2 id="\1"><a href="#\1">\2</a></h2>', body)
        nav = "".join(
            f'<a href="{f}.html"{" aria-current=page" if f == file else ""}>{n}</a>' for f, n, *_ in docs
        )
        if name:
            place = [d[0] for d in docs].index(file)
            after = docs[place + 1] if place + 1 < len(docs) else None
            following = f'<p class="next">Next: <a href="{after[0]}.html">{after[1]}</a></p>' if after else ""
            body = (
                f'<div class="doc"><nav class="side" aria-label="Documentation">{nav}</nav>'
                f"<main><h1>{title}</h1>{body}{following}</main></div>"
            )
        page = layout
        for key, value in {
            "title": title if file == "index" else f"{title} · Relay",
            "description": description,
            "body": body,
            "repository": REPOSITORY,
        }.items():
            page = page.replace("{{" + key + "}}", value)
        page = page.replace("{{repository}}", REPOSITORY)
        left = re.search(r"\{\{.*?\}\}", page.replace("{{service}}", ""))
        assert not left, f"{file}: {left.group(0)}"
        (OUT / f"{file}.html").write_text(page, "utf-8", newline="\n")
    print(f"written to {OUT}")


main()
