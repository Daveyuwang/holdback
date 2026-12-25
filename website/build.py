# /// script
# requires-python = ">=3.12"
# dependencies = ["jinja2==3.1.6", "markdown-it-py==4.3.0"]
# ///
"""Builds the documentation site from the Markdown of this repository, in both languages: uv run website/build.py

The guide is in docs/en and docs/zh, with the same headings in both, so that a reader who changes the language stays at
the same place. The reports, SECURITY.md and CHANGELOG.md are shown as they are. A link between two of these files works
on GitHub and becomes a link between two pages here. A link that leads nowhere stops the build."""
import hashlib
import json
import os
import re
import shutil
import subprocess
from html import escape
from pathlib import Path
from urllib.parse import unquote

from jinja2 import Environment, FileSystemLoader, StrictUndefined
from markdown_it import MarkdownIt
from markdown_it.token import Token

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
OUT = HERE / "dist"
REPO = "https://github.com/Daveyuwang/holdback"
SITE = "https://daveyuwang.github.io/holdback"
LANGS = ("en", "zh")
VERSION = re.search(r'^version = "(.+)"$', (ROOT / "rust/holdback/Cargo.toml").read_text(), re.M)[1]

# The order of the pages. A page that is not in docs/en and docs/zh names its file for each language.
GROUPS = [
    ("Get started", "开始使用", ["home", "quickstart", "example", "install"]),
    ("Review a session", "审查会话", ["review", "send", "several-agents", "long-tasks", "project"]),
    ("Private data", "隐私数据", ["privacy", "correct", "limits"]),
    ("Clients", "客户端", ["claude-code", "hook-mode", "clients"]),
    ("Reference", "参考", ["commands", "configuration", "proxy", "troubleshooting", "stability"]),
    ("Results", "测评与记录", ["benchmarks", "report", "report-oversight", "security", "changelog"]),
]
ORDER = [slug for _, _, slugs in GROUPS for slug in slugs]
FILES = {
    "benchmarks": ("docs/benchmarks.md", "docs/benchmarks.zh-CN.md"),
    "report": ("docs/report.md", None),
    "report-oversight": ("docs/report-oversight.md", None),
    "security": ("SECURITY.md", None),
    "changelog": ("CHANGELOG.md", None),
}
# Titles for the menu, where the title of the file is too long for it.
SHORT = {
    "benchmarks": ("Benchmarks", "基准"),
    "report": ("Privacy report", "隐私技术报告"),
    "report-oversight": ("Review report", "审查技术报告"),
    "security": ("Security", "安全问题"),
    "changelog": ("Changelog", "更新日志"),
}
HOME = ("Overview", "概览")

MARKDOWN = MarkdownIt().enable("table")
# The marks of the workbench, drawn beside the words for them: a table under a heading, row by row. `tag` sets the words themselves
# as the page of the workbench does.
MARKS = {
    ("review", "read-the-picture"): ["result", "hollow", "holds", "old", "edit", "open", "kept", "agent"],
    ("review", "what-yellow-means"): ["tag"] * 9,
    ("several-agents", "all-projects-in-one-place"): ["asks", "count", "busy"],
    ("long-tasks", "read-the-board"): ["passed", "untested", "eye", "rows"],
}
DRAWN = {
    "result": '<circle class="pass" cx="13" cy="10" r="5.5"/><rect class="fail" x="33" y="5" width="10" height="10" rx="2.5" transform="rotate(45 38 10)"/>',
    "hollow": '<circle class="ring" cx="28" cy="10" r="4.8"/>',
    "holds": '<path class="good" d="M8 10h48"/><circle class="pass" cx="8" cy="10" r="5.5"/>',
    "old": '<path class="old" d="M16 10h40"/><circle class="pass" cx="8" cy="10" r="5.5"/>',
    "edit": '<path class="track" d="M0 10h56"/><path class="cut" d="M28 4v12"/>',
    "open": '<path class="thread" d="M2 10h20"/><path class="thread cut" d="M2 4v12"/><rect class="pen" x="20" y="2" width="36" height="16" rx="5"/>',
    "kept": '<path class="track" d="M0 10h56"/><rect class="bar" x="14" y="5" width="28" height="10" rx="3"/>',
    "agent": '<path class="track" d="M0 10h56"/><path class="work" d="M12 10h30"/>',
    "asks": '<rect class="pen" x="18" width="20" height="20" rx="6"/><text x="28" y="14.5">?</text>',
    "count": '<rect class="pen" x="18" width="20" height="20" rx="6"/><text x="28" y="14.5">3</text>',
    "busy": '<circle class="halo" cx="28" cy="10" r="9"/><circle class="pass" cx="28" cy="10" r="5"/>',
    "passed": '<rect class="pass" x="6" y="3" width="44" height="14" rx="4"/>',
    "untested": '<rect class="due" x="7" y="4" width="42" height="12" rx="3.5"/>',
    "eye": '<g class="eye" transform="translate(18) scale(.84)"><path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z"/><circle cx="12" cy="12" r="2.8"/></g>',
    "rows": '<path class="track" d="M0 5h56M0 15h56"/><rect class="fail" x="30" y="1.5" width="7" height="7" rx="1.5" transform="rotate(45 33.5 5)"/><circle class="pass" cx="44" cy="15" r="3.8"/>',
}
TEMPLATES = Environment(loader=FileSystemLoader(HERE), autoescape=True, undefined=StrictUndefined, trim_blocks=True, lstrip_blocks=True)


def source(lang, slug):
    """The file of a page, and whether it is in the language of the reader."""
    if slug not in FILES:
        return ROOT / "docs" / lang / f"{slug}.md", True
    own = FILES[slug][LANGS.index(lang)]
    return ROOT / (own or FILES[slug][0]), own is not None


def plain(token):
    return "".join(t.content for t in token.children or [] if t.type in ("text", "code_inline"))


def anchor(title, seen):
    """The anchor that GitHub gives a heading."""
    slug = re.sub(r"[^\w\- ]", "", title.lower()).replace(" ", "-")
    n = seen.get(slug, -1) + 1
    seen[slug] = n
    return f"{slug}-{n}" if n else slug


class Page:
    def __init__(self, lang, slug):
        self.lang, self.slug = lang, slug
        self.file, self.translated = source(lang, slug)
        self.text = self.file.read_text()
        tokens = MARKDOWN.parse(self.text)
        assert tokens[0].type == "heading_open" and tokens[0].tag == "h1", f"{self.file}: the first line is the title"
        self.title = plain(tokens[1])
        self.tokens = tokens[3:]
        # Links to the other documents, which the menu has already.
        first = self.tokens[1] if self.tokens[0].type == "paragraph_open" else None
        if first and all(t.type in ("link_open", "link_close") or t.level or not t.content.strip(" ·") for t in first.children):
            self.tokens = self.tokens[3:]
        self.lead = ""
        if self.tokens[0].type == "paragraph_open":
            self.lead = plain(self.tokens[1])
            if slug not in FILES:
                self.intro, self.tokens = self.tokens[1], self.tokens[3:]
        seen = {}
        self.heads = []
        for i, t in enumerate(self.tokens):
            if t.type == "heading_open":
                label = plain(self.tokens[i + 1])
                # `git` is the anchor on GitHub, `id` the one here.
                self.heads.append(dict(level=int(t.tag[1]), label=label, git=anchor(label, seen), token=t))
        for h in self.heads:
            h["id"] = h["git"]

    @property
    def menu(self):
        k = LANGS.index(self.lang)
        return SHORT[self.slug][k] if self.slug in SHORT else self.title

    def spot(self, fragment):
        """The anchor here for one that works on GitHub."""
        found = [h["id"] for h in self.heads if h["git"] == unquote(fragment)]
        assert found, f"{self.file.relative_to(ROOT)} has no heading #{unquote(fragment)}"
        return found[0]


def pair(en, zh):
    """Gives a Chinese page the anchors of the English one."""
    shape = [[h["level"] for h in p.heads] for p in (en, zh)]
    if shape[0] == shape[1]:
        for a, b in zip(en.heads, zh.heads):
            b["id"] = a["id"]
    else:
        assert en.slug in FILES, f"docs/en/{en.slug}.md and docs/zh/{en.slug}.md have different headings"


def draw(tokens, start, marks):
    """Puts the marks in front of the first cells of the table at `start`, or sets their words as tags."""
    cells = []
    for i in range(start, len(tokens)):
        if tokens[i].type == "table_close":
            break
        if tokens[i].type == "tr_open" and tokens[i + 1].type == "td_open":
            cells.append((tokens[i + 1], tokens[i + 2]))
    assert len(cells) == len(marks), f"{len(cells)} rows for {len(marks)} marks"
    for (cell, words), mark in zip(cells, marks):
        if mark == "tag":
            tags = "".join(f'<span class="tag">{escape(w)}</span> ' for w in re.split(r", |、", words.content))
            words.children = [Token("html_inline", "", 0, content=tags)]
        else:
            cell.attrSet("class", "drawn")
            words.children.insert(0, Token("html_inline", "", 0, content=f'<svg viewBox="0 0 56 20" aria-hidden="true">{DRAWN[mark]}</svg>'))


class Book:
    """The pages of one language."""

    def __init__(self, lang):
        self.lang = lang
        self.pages = {slug: Page(lang, slug) for slug in ORDER[1:]}
        self.images = set()

    def url(self, page, target):
        """Where a link in the file of `page` leads: to a page of the site, a picture, or a file on GitHub."""
        if re.match(r"[a-z]+:", target):
            return target
        path, _, fragment = target.partition("#")
        if not path:
            return "#" + page.spot(fragment)
        file = (page.file.parent / path).resolve()
        assert file.exists() and file.is_relative_to(ROOT), f"{page.file.relative_to(ROOT)}: no file {target}"
        for slug, other in self.pages.items():
            # A document in the other language is the same page here.
            if file in {other.file, *(ROOT / f for f in FILES.get(slug, ()) if f)}:
                there = other if file == other.file else None
                return f"../{slug}/" + (f"#{there.spot(fragment)}" if fragment and there else "")
        if file.suffix in (".png", ".gif", ".svg"):
            self.images.add(file)
            return f"../../assets/{file.name}"
        return f"{REPO}/blob/main/{file.relative_to(ROOT)}" + (f"#{fragment}" if fragment else "")

    def render(self, page):
        """The HTML of a page, and its parts for the search."""
        parts = [dict(id="", label=page.menu, text=[page.lead])]
        heads = {id(h["token"]): h for h in page.heads}
        out = []
        marks = {spot: row for (slug, spot), row in MARKS.items() if slug == page.slug}
        for i, t in enumerate(page.tokens):
            if t.type == "heading_open":
                h = heads[id(t)]
                drawn = marks.pop(h["id"], None)
                t.attrSet("id", h["id"])
                parts.append(dict(id=h["id"], label=h["label"], text=[]))
                inner = page.tokens[i + 1]
                link, end = Token("link_open", "a", 1), Token("link_close", "a", -1)
                link.attrs = {"href": "#" + h["id"], "class": "at"}
                inner.children = [link, *inner.children, end]
            elif t.type == "inline":
                for c in t.children:
                    if c.type == "link_open" and c.attrGet("class") != "at":
                        c.attrSet("href", self.url(page, c.attrGet("href")))
                    elif c.type == "image":
                        c.attrSet("src", self.url(page, c.attrGet("src")))
                        c.attrSet("loading", "lazy")
                if page.tokens[i - 1].type != "heading_open":
                    parts[-1]["text"].append(plain(t))
            elif t.type == "fence":
                parts[-1]["text"].append(t.content)
            elif t.type == "table_open":
                out.append(Token("html_block", "", 0, content='<div class="table" tabindex="0">'))
                table = i
            out.append(t)
            if t.type == "table_close":
                out.append(Token("html_block", "", 0, content="</div>"))
                if drawn:
                    draw(page.tokens, table, drawn)
                    drawn = None
        assert not marks, f"{page.slug} has no heading {list(marks)}"
        # A line may end between a Chinese comma and a name in code.
        page.html = re.sub("([、，。：；])<code", r"\1<wbr><code", MARKDOWN.renderer.render(out, MARKDOWN.options, {}))
        page.parts = [dict(id=p["id"], label=p["label"], text=" ".join(" ".join(p["text"]).split())) for p in parts]

    def intro(self, page):
        if page.slug in FILES:
            return ""
        for c in page.intro.children:
            if c.type == "link_open":
                c.attrSet("href", self.url(page, c.attrGet("href")))
        return MARKDOWN.renderer.render([page.intro], MARKDOWN.options, {})


def fence(self, tokens, i, options, env):
    """A block of code. The button that copies it is added by the page's script."""
    kind = tokens[i].info.split()[0] if tokens[i].info else "text"
    return f'<div class="code" data-kind="{escape(kind)}"><pre tabindex="0"><code>{escape(tokens[i].content.rstrip())}</code></pre></div>\n'


def inline(self, tokens, i, options, env):
    """A name, a flag or a short command stays on one line."""
    text = tokens[i].content
    return f'<code{" class=\"long\"" if len(text) > 36 else ""}>{escape(text)}</code>'


MARKDOWN.add_render_rule("fence", fence)
MARKDOWN.add_render_rule("code_inline", inline)


def for_agents(book, page):
    """The Markdown of a page with links that work anywhere."""

    def to(m):
        url = book.url(page, m[2])
        if url.startswith("../../"):
            url = f"{SITE}/{url[6:]}"
        elif url.startswith("../"):
            slug, _, spot = url[3:].partition("/")
            url = f"{SITE}/{page.lang}/{slug}.md{spot}"
        return f"{m[1]}({url})"

    return re.sub(r"(!?\[(?:[^\[\]]|\[[^\]]*\])*\])\(([^)\s]+)\)", to, page.text)


def demo():
    """Puts the working example of the start page into the site, if the program is built. What was recorded is kept for
    the next time, because it takes a minute."""
    program = Path(os.environ.get("HOLDBACK", ROOT / "rust/holdback/target/release/holdback"))
    if not program.exists():
        print("no working example on the start page: run cargo build --release in rust/holdback first")
        return False
    key = hashlib.sha256(program.read_bytes() + (HERE / "demo.mjs").read_bytes()).hexdigest()[:16]
    kept = HERE / ".demo" / key
    if not kept.exists():
        shutil.rmtree(kept.parent, ignore_errors=True)
        subprocess.run(["node", HERE / "demo.mjs", kept.parent / "new"], check=True)
        (kept.parent / "new").rename(kept)
    shutil.copytree(kept, OUT / "demo")
    page = (kept / "index.html").read_text()
    assert page.count("<head>") == 1
    # There is no project of the visitor's own that the page could go back to.
    first = f"<head>\n<script>\n{(HERE / 'demo.js').read_text()}</script>\n<style>.rail .chip {{ display: none }}</style>"
    put(OUT / "demo/index.html", page.replace("<head>", first))
    return True


def check_links(books):
    """Follows the links of every Markdown file as GitHub shows it, and those that lead to this site."""
    names = subprocess.run(["git", "ls-files", "-co", "--exclude-standard", "*.md"], cwd=ROOT, check=True, capture_output=True, text=True).stdout.split()
    for file in (ROOT / name for name in names):
        if not file.exists():
            continue
        targets = []
        for t in MARKDOWN.parse(file.read_text()):
            for c in [t, *(t.children or [])]:
                targets += [c.attrGet(a) for a in ("href", "src") if c.attrGet(a)]
                if c.type in ("html_block", "html_inline"):
                    targets += re.findall(r'(?:href|src|srcset)="([^" ]+)"', c.content)
        for target in targets:
            path, _, fragment = target.partition("#")
            broken = f"{file.relative_to(ROOT)} links to {target}"
            if path.startswith(f"{SITE}/"):
                lang, _, slug = path[len(SITE) + 1 :].strip("/").partition("/")
                assert lang in ("", "demo", "llms.txt") or lang in books and (not slug or slug in books[lang].pages), broken
                assert not slug or not fragment or fragment in {h["id"] for h in books[lang].pages[slug].heads}, broken
                continue
            if path.startswith(f"{REPO}/blob/main/"):
                path = "/" + path[len(REPO) + 11 :]
            elif re.match(r"[a-z]+:", path):
                continue
            there = (ROOT / path[1:] if path.startswith("/") else file.parent / path).resolve() if path else file
            assert there.exists(), broken
            if fragment and there.suffix == ".md":
                seen, tokens = {}, MARKDOWN.parse(there.read_text())
                assert unquote(fragment) in {anchor(plain(tokens[i + 1]), seen) for i, t in enumerate(tokens) if t.type == "heading_open"}, broken


def put(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def build():
    books = {lang: Book(lang) for lang in LANGS}
    for slug in ORDER[1:]:
        pair(books["en"].pages[slug], books["zh"].pages[slug])

    check_links(books)
    shutil.rmtree(OUT, ignore_errors=True)
    shutil.copytree(HERE / "assets", OUT / "assets")
    live = demo()
    llms = [f"# holdback\n\n> See what a coding agent left open, send it back, and keep private data on your computer.\n"]
    for k, lang in enumerate(LANGS):
        book = books[lang]

        def tr(en, zh):
            return zh if lang == "zh" else en

        for page in book.pages.values():
            book.render(page)
        menu = [(g[k], [(slug, HOME[k] if slug == "home" else book.pages[slug].menu) for slug in g[2]]) for g in GROUPS]
        index = []
        for n, slug in enumerate(ORDER):
            page = book.pages.get(slug)
            group = next(label for label, slugs in menu if slug in dict(slugs))
            around = [ORDER[i] if 0 <= i < len(ORDER) else None for i in (n - 1, n + 1)]
            names = {s: label for _, slugs in menu for s, label in slugs}
            up = "../" if page is None else "../../"
            data = dict(
                lang=lang, tr=tr, page=page, slug=slug, group=group, menu=menu, up=up, repo=REPO, site=SITE, version=VERSION,
                title=page.title if page else "holdback", intro=book.intro(page) if page else "",
                around=[(s, names[s]) if s else None for s in around],
                names=names, install=next(t.content.strip() for t in book.pages["quickstart"].tokens if t.type == "fence"),
                file=str(page.file.relative_to(ROOT)) if page else "",
                live=live, logo=(ROOT / "docs/logo.svg").read_text(),
            )
            where = OUT / lang if page is None else OUT / lang / slug
            put(where / "index.html", TEMPLATES.get_template("home.html" if page is None else "page.html").render(data))
            if page:
                put(OUT / lang / f"{slug}.md", for_agents(book, page))
                index += [[f"{slug}/" + (f"#{p['id']}" if p["id"] else ""), page.menu, p["label"], p["text"]] for p in page.parts]
        put(OUT / lang / "search.json", json.dumps(index, ensure_ascii=False, separators=(",", ":")))
        for image in book.images:
            shutil.copyfile(image, OUT / "assets" / image.name)
        llms.append(tr("## English", "## 简体中文") + "\n")
        llms += [f"- [{p.menu}]({SITE}/{lang}/{p.slug}.md): {p.lead}" for p in book.pages.values() if p.translated] + [""]
    put(OUT / "llms.txt", "\n".join(llms))
    for name in ("index.html", "404.html"):
        put(OUT / name, TEMPLATES.get_template(name).render(site=SITE, repo=REPO))
    put(OUT / "sitemap.txt", "\n".join(f"{SITE}/{lang}/" + (f"{slug}/" if slug != "home" else "") for lang in LANGS for slug in ORDER) + "\n")
    print(f"{len(ORDER)} pages in each language for holdback {VERSION}")


if __name__ == "__main__":
    build()
