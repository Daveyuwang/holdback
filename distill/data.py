"""Training data for holdback's distilled detector, from public sources at fixed versions.

  natural      Nemotron-PII and PII Bench ZH rows with their dataset labels and the Privacy Filter's spans, and
               developer text with planted values -> data/natural.jsonl
  constructed  rows with exact labels: hash-heavy lockfile text, code where values of the same shape are secrets or
               not by their names, agent output and secrets as source code writes them; and Chinese documentation
               with the Privacy Filter's spans and planted values -> data/constructed.jsonl

The developer text also has the real people that bench/dev_eval.py's people() finds in it labeled, and the rows
holdback's public benchmark reads are left out.

A row is {"source", "text", "gold": [[start, end, category]]} with character offsets, and "teacher" with the Privacy
Filter's spans where it labeled the row. The sources: the datasets and repositories in SOURCES at fixed revisions,
the crates of rust/holdback/Cargo.lock (`cargo vendor`), and the Python packages in python_packages.txt as uv.lock
pins them, which `uv sync --group distill --group compare` installs. The Privacy Filter's spans come from the
release binary (`cargo build --release` in rust/holdback), which downloads its model on first use.

Usage: uv run --group distill python distill/data.py natural | constructed"""
import glob
import hashlib
import json
import os
import random
import re
import subprocess
import sys
import sysconfig
from collections import Counter
from pathlib import Path

HERE = Path(__file__).parent
DATA = HERE / "data"
REPO = HERE.parent
sys.path.insert(0, str(REPO / "bench"))
from dev_eval import CRATES, HELD_OUT_CRATES, people  # noqa: E402
from public_eval import ATTRIBUTES, entities  # noqa: E402
from spans import detector_env, run  # noqa: E402

SOURCES = {
    # (name in the rows, dataset, revision, split, first row, rows, rows to skip). The benchmark reads Nemotron-PII's
    # test split and 400 rows of PII Bench ZH in pages of 100 at rows 0, 2,000, 4,000 and 6,000 of this revision.
    "datasets": [("nemotron", "nvidia/Nemotron-PII", "b70ffaf5ff39e079776134c5bf4381f00a9fd1ed", "train", 0, 16000, []),
                 ("zh", "asgdaudahu/pii-bench-zh", "69a37af094940c4b999599011814283dee9cf123", "train", 1000, 6000,
                  [range(2000, 2100), range(4000, 4100), range(6000, 6100)])],
    # git object listings for the lockfile rows
    "repos": {"fd": ("https://github.com/sharkdp/fd", "b80cd53e65615060a62a5ea349a0d78b65d7029e"),
              "ripgrep": ("https://github.com/BurntSushi/ripgrep", "fdf7d95485ec69c599418b7e7154baa4518fed2c"),
              "serde": ("https://github.com/serde-rs/serde", "e306b0c7c40ad21d5bdf52bcd20da513904682ae")},
    # Chinese documentation of MIT-licensed projects, only the files ZH_DOCS_FILES matches
    "zh_docs": {"ant-design": ("https://github.com/ant-design/ant-design", "ee8db7734e6a4d2387a55324e7e35eecb5535e72"),
                "hooks": ("https://github.com/alibaba/hooks", "a0c33c21caefda40753fe4b3cbb3b1efbabd1a79"),
                "umi": ("https://github.com/umijs/umi", "6d47620e2063b117c17c0a5f3ac5a79cb2b133fd"),
                "vant": ("https://github.com/youzan/vant", "7cc499279866e74b117593abf612567d5a2eb28d")},
}
ZH_DOCS_FILES = ["*.zh-CN.md", "docs/docs/**/*.md", "!*.en-US.md"]
SKIP = {a.lower() for a in ATTRIBUTES} | {"title", "sex"}  # the labels the benchmarks do not count, and two more
EVAL_CRATES = set(CRATES) | set(HELD_OUT_CRATES)  # the crates holdback's benchmarks read
CHUNK = 4000
DEV_ROWS = 2000
CJK = re.compile(r"[\u4e00-\u9fff]")
TEACHER = detector_env("privacy-filter")


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()[:12]


def checkout(name: str, url: str, commit: str, parent: Path, files: list[str] | None = None) -> Path:
    """One commit of a repository, without history; with `files`, only the files those patterns match. The folder's
    name holds the commit and the patterns, so a new pin gets a new folder."""
    path = parent / f"{name}-{commit[:12]}" if not files else parent / f"{name}-{commit[:12]}-{digest(json.dumps(files).encode())}"
    if not path.exists():
        tmp = path.with_name(path.name + ".partial")
        subprocess.run(["rm", "-rf", str(tmp)], check=True)
        git = lambda *a: subprocess.run(["git", "-C", str(tmp), *a], check=True, capture_output=True)
        tmp.mkdir(parents=True)
        git("init", "-q")
        git("remote", "add", "origin", url)
        if files:
            git("sparse-checkout", "set", "--no-cone", *files)
        git("fetch", "-q", "--depth", "1", "origin", commit)
        git("checkout", "-q", "FETCH_HEAD")
        tmp.rename(path)
    return path


def crates() -> list[Path]:
    """The published source of every crate in rust/holdback/Cargo.lock, except the ones holdback's benchmarks read,
    in a folder named after the lock file's digest."""
    lock = REPO / "rust/holdback/Cargo.lock"
    vendor = DATA / f"crates-{digest(lock.read_bytes())}"
    if not vendor.exists():
        tmp = vendor.with_name(vendor.name + ".partial")
        subprocess.run(["rm", "-rf", str(tmp)], check=True)
        subprocess.run(["cargo", "vendor", "--locked", "--versioned-dirs", "--manifest-path", str(lock.with_name("Cargo.toml")), str(tmp)],
                       check=True, capture_output=True)
        tmp.rename(vendor)
    return [d for d in sorted(vendor.iterdir()) if d.is_dir() and d.name.rsplit("-", 1)[0] not in EVAL_CRATES]


def python_files() -> list[str]:
    """The top-level .py files of the packages in python_packages.txt, the packages the published model's developer
    text came from."""
    purelib = Path(sysconfig.get_paths()["purelib"])
    packages = (HERE / "python_packages.txt").read_text().split()
    if absent := [p for p in packages if not (purelib / p).is_dir()]:
        sys.exit(f"not installed: {', '.join(absent)}; run `uv sync --group distill --group compare` first")
    return sorted(f for p in packages for f in glob.glob(f"{purelib}/{p}/*.py"))


def fakers(rng, locales):
    """Faker instances seeded from `rng`, one per locale."""
    from faker import Faker
    out = [Faker(loc) for loc in locales]
    for f in out:
        f.seed_instance(rng.randint(0, 10**9))
    return out


def chunked(parts: list[str], rng) -> list[str]:
    """The parts cut into chunks of CHUNK characters, the short ones dropped, in random order."""
    chunks = [p[i:i + CHUNK] for p in parts for i in range(0, len(p), CHUNK)]
    chunks = [c for c in chunks if len(c) > 200]
    rng.shuffle(chunks)
    return chunks


def snippets(rng, per_crate: int, n: int, min_lines: int, most: int) -> list[list[str]]:
    """Runs of 2 to `most` non-blank lines from n source files, taking `per_crate` files from each crate's src/."""
    files = [f for d in crates() for f in sorted(glob.glob(f"{d}/src/*.rs"))[:per_crate]]
    out = []
    for f in rng.sample(files, min(n, len(files))):
        lines = [x for x in Path(f).read_text(errors="ignore").splitlines() if x.strip()]
        if len(lines) > min_lines:
            at = rng.randint(0, len(lines) - most)
            out.append(lines[at:at + rng.randint(2, most)])
    return out


def public_rows():
    """n rows of each dataset from its first row on, without the rows the benchmark reads."""
    from datasets import load_dataset
    seen = Counter()
    for name, dataset, revision, split, first, n, skip in SOURCES["datasets"]:
        key, labels = ("type", "entities") if name == "zh" else ("label", "spans")
        # read to the end of the slice: a stream left half read can keep its download running past the build
        rows = load_dataset(dataset, split=split, revision=revision, streaming=True).skip(first).take(n + sum(map(len, skip)))
        for i, r in enumerate(rows, first):
            if any(i in s for s in skip) or not r["text"].strip():
                continue
            spans = entities(r[labels], key)
            seen.update(kind for _, _, kind in spans)
            yield {"source": name, "text": r["text"], "gold": [[s, e, cat] for s, e, kind in spans if (cat := category(kind))]}
    print("dataset labels:", dict(seen.most_common()), file=sys.stderr)


def category(kind: str) -> str | None:
    """The detector's category for a dataset's label, or None for attributes the benchmarks do not count."""
    k = kind.lower()
    if k in SKIP:
        return None
    for words, cat in [(("email",), "private_email"), (("phone", "tel", "fax"), "private_phone"), (("birth", "dob"), "private_date"),
                       (("password", "pin", "cvv", "api_key", "token", "secret"), "secret"),
                       (("mac",), "private_url"),  # before "address", which mac_address also contains
                       (("address", "street", "city", "zip", "postcode", "building", "coordinate"), "private_address"),
                       (("ip", "url"), "private_url"), (("name", "person"), "private_person")]:
        if any(w in k for w in words):
            return cat
    return "account_number"


def planted(fake, rng):
    """A few lines holding made-up private values, and those values with their categories."""
    name, email, phone = fake.name(), fake.email(), fake.phone_number()
    key = rng.choice(["ghp_", "sk-", "xoxb-", "AKIA", "glpat-", ""]) + "".join(rng.choices("ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789", k=rng.randint(20, 40)))
    password = fake.password(length=rng.randint(10, 18))
    host = fake.domain_name()
    lines = rng.sample([
        (f"// maintainer: {name} ({email})", [(name, "private_person"), (email, "private_email")]),
        (f"Author: {name} <{email}>", [(name, "private_person"), (email, "private_email")]),
        (f'  "contact": {{"name": "{name}", "phone": "{phone}"}},', [(name, "private_person"), (phone, "private_phone")]),
        (f"export SERVICE_KEY={key}", [(key, "secret")]),
        (f'auth_token = "{key}"', [(key, "secret")]),
        (f"DATABASE_URL=postgres://svc:{password}@db.{host}:5432/main", [(password, "secret")]),
        (f"password: {password}", [(password, "secret")]),
        (f"# ask {name} before changing this", [(name, "private_person")]),
        (f"Signed-off-by: {name} <{email}>", [(name, "private_person"), (email, "private_email")]),
    ], k=rng.randint(1, 3))
    return lines


def plant(text: str, lines, rng) -> tuple[str, list]:
    """`text` with the planted lines put after a line break at a random point, and the spans of their values."""
    cut = text.find("\n", rng.randint(0, len(text) - 1)) + 1
    text = text[:cut] + "".join(line + "\n" for line, _ in lines) + text[cut:]
    gold, at = [], cut
    for line, values in lines:
        for value, cat in values:
            s = text.index(value, at)
            gold.append([s, s + len(value), cat])
        at += len(line) + 1
    return text, gold


def dev_rows():
    rng = random.Random(5)
    fakes = fakers(rng, ("en_US", "en_GB", "de_DE", "es_ES", "fr_FR", "zh_CN", "ja_JP", "pt_BR", "it_IT", "en_IN"))
    files = []
    for d in crates():
        files += sorted(glob.glob(f"{d}/src/**/*.rs", recursive=True))[:3] + glob.glob(f"{d}/Cargo.toml") + glob.glob(f"{d}/README.md")[:1]
    site = python_files()
    rng.shuffle(site)
    files += site[:400]
    parts = []
    for f in files:
        try:
            parts.append(Path(f).read_text()[:5 * CHUNK])
        except (UnicodeDecodeError, OSError):
            pass
    for n, text in enumerate(chunked(parts, rng)[:DEV_ROWS]):
        gold = []
        if n % 3 == 0:
            text, gold = plant(text, planted(rng.choice(fakes), rng), rng)
        yield {"source": "dev", "text": text, "gold": gold}


def hex_key(rng):
    """A made-up secret in hex, as many services issue them. Lockfile checksums look the same, so only the
    name it is assigned to tells them apart."""
    return "".join(rng.choices("0123456789abcdef", k=rng.choice([32, 40, 64])))


def checksums(d: Path, pattern: str, algorithm: str) -> str:
    """What `shasum -a 256` or `md5 -r` prints for the first 40 files under `d` that match `pattern`."""
    files = sorted(p.relative_to(d) for p in d.rglob(pattern) if p.is_file())[:40]
    sep = "  " if algorithm == "sha256" else " "
    return "".join(f"{hashlib.new(algorithm, (d / f).read_bytes()).hexdigest()}{sep}./{f}\n" for f in files)


def lock_rows():
    """Hash-heavy developer text with nothing private in it: other projects' Cargo.lock files, file checksums and git
    object listings. Only the planted values are labeled, so every checksum is a negative. npm lockfiles stay out:
    the held-out developer corpus has one, so it checks whether this carries over."""
    rng = random.Random(9)
    fakes = fakers(rng, ("en_US", "en_GB", "de_DE", "es_ES", "fr_FR", "zh_CN", "ja_JP", "pt_BR", "it_IT", "en_IN"))
    sources = crates()
    git = lambda repo, *a: subprocess.run(["git", "-C", str(repo), *a], capture_output=True, text=True, check=True).stdout
    parts = [(d / "Cargo.lock").read_text()[:2 * CHUNK] for d in sources if (d / "Cargo.lock").exists()]
    for d in rng.sample(sources, 40):
        parts.append(checksums(d, "*.rs", "sha256"))
        parts.append(checksums(d, "*", "md5"))
    for name, (url, commit) in sorted(SOURCES["repos"].items()):
        repo = checkout(name, url, commit, DATA / "repos")
        parts.append("".join(git(repo, "ls-files", "-s").splitlines(keepends=True)[:300]))
        parts.append("".join(git(repo, "rev-list", "--objects", "HEAD").splitlines(keepends=True)[:300]))
    for n, text in enumerate(chunked(parts, rng)[:800]):
        gold = []
        if n % 3 == 0:
            lines = planted(rng.choice(fakes), rng)
            if rng.random() < 0.5:  # a hex secret under a secret's name, so the name decides, not the characters
                key = hex_key(rng)
                lines.append((rng.choice([f"SECRET_KEY={key}", f'api_secret = "{key}"', f"  client_secret: {key}"]), [(key, "secret")]))
            text, gold = plant(text, lines, rng)
        yield {"source": "lock", "text": text, "gold": gold}


SECRET_NAMES = ["key", "secret", "token", "password", "passwd", "pwd", "api_key", "apikey", "api_secret", "access_key", "secret_key",
                "private_key", "client_secret", "auth_token", "access_token", "refresh_token", "session_secret", "signing_key",
                "encryption_key", "master_key", "app_secret", "consumer_secret", "webhook_secret", "db_password", "jwt_secret", "hmac_key",
                "bot_token", "subscription_key", "license_key", "private_token", "auth_key", "credential"]
PLAIN_NAMES = ["checksum", "sha", "sha1", "sha256", "md5", "hash", "digest", "etag", "commit", "commit_sha", "revision", "rev", "git_sha",
               "build_id", "object_id", "blob", "content_hash", "cache_key", "trace_id", "request_id", "span_id", "correlation_id", "uuid",
               "id", "guid", "image_digest", "file_hash", "parent", "tree", "sort_key", "partition_key", "run_id"]
FORMATS = {  # file kind -> assignment line templates; {n} is the name in that file's style, {v} the value
    "env": ["{N}={v}", "export {N}={v}", '{N}="{v}"'],
    "python": ['{n} = "{v}"', '    {n}="{v}",', '    "{n}": "{v}",', 'os.environ["{N}"] = "{v}"'],
    "js": ['const {c} = "{v}";', "  {c}: '{v}',", 'process.env.{N} = "{v}";'],
    "java": ['private static final String {N} = "{v}";', '    String {c} = "{v}";'],
    "go": ['{c} := "{v}"', '\t{C}: "{v}",'],
    "yaml": ["{n}: {v}", '  {n}: "{v}"', "    {k}: {v}"],
    "json": ['  "{n}": "{v}",', '    "{c}": "{v}"'],
    "toml": ['{n} = "{v}"', "{n}={v}"],
    "xml": ["<{c}>{v}</{c}>", '  <add key="{c}" value="{v}" />'],
    "php": ["${c} = '{v}';", "    '{n}' => '{v}',"],
}


def styles(name: str) -> dict:
    parts = name.split("_")
    camel = parts[0] + "".join(p.title() for p in parts[1:])
    return {"n": name, "N": name.upper(), "c": camel, "C": camel[0].upper() + camel[1:], "k": name.replace("_", "-")}


def value(rng, secret: bool) -> str:
    """The same shapes for both kinds of names, so only the name tells a secret from a checksum or an ID."""
    kind = rng.random()
    if kind < 0.45:
        return "".join(rng.choices("0123456789abcdef", k=rng.choice([16, 24, 32, 40, 48, 64, 128])))
    if kind < 0.65:
        import base64
        return base64.b64encode(rng.randbytes(rng.choice([15, 24, 32, 48]))).decode()
    if kind < 0.8:
        return "".join(rng.choices("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789", k=rng.randint(20, 48)))
    if kind < 0.9:
        import uuid
        return str(uuid.UUID(bytes=rng.randbytes(16)))
    if secret:  # shapes that only secrets have
        return rng.choice(["sk-", "ghp_", "xoxb-", "glpat-", "AKIA", "AIza"]) + "".join(rng.choices("ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789", k=rng.randint(20, 40)))
    return f"{rng.randint(0, 9)}.{rng.randint(0, 40)}.{rng.randint(0, 20)}"


def contrast_rows(n: int):
    """Code and config files where values of the same shapes sit under secret names (labeled) and under checksum, ID
    and hash names (not labeled), between lines of real source code."""
    rng = random.Random(13)
    filler = snippets(rng, 2, 300, 12, 6)
    for _ in range(n):
        kind = rng.choice(list(FORMATS))
        out, gold = [], []
        for _ in range(rng.randint(1, 3)):
            if rng.random() < 0.6:
                out += rng.choice(filler)
            for _ in range(rng.randint(2, 6)):
                secret = rng.random() < 0.5
                name = rng.choice(SECRET_NAMES if secret else PLAIN_NAMES)
                if rng.random() < 0.3:  # a prefix such as stripe_, github_, aws_
                    name = rng.choice(["stripe", "github", "aws", "app", "prod", "service", "redis", "s3", "oauth", "build", "repo", "cdn"]) + "_" + name
                v = value(rng, secret)
                line = rng.choice(FORMATS[kind]).format(v=v, **styles(name))
                if secret:
                    start = sum(len(x) + 1 for x in out) + line.index(v)
                    gold.append([start, start + len(v), "secret"])
                out.append(line)
        yield {"source": "contrast", "text": "\n".join(out) + "\n", "gold": gold}


class Doc:
    """Text built piece by piece, with the span of every labeled piece."""

    def __init__(self):
        self.parts, self.spans, self.size = [], [], 0

    def add(self, s: str, label: str | None = None):
        if label and s.strip():
            lead = len(s) - len(s.lstrip())
            self.spans.append([self.size + lead, self.size + lead + len(s.strip()), label])
        self.parts.append(s)
        self.size += len(s)

    def text(self) -> str:
        return "".join(self.parts)


def agent_rows(n: int):
    """What coding agents read in logs, cluster and CI output, exports and configs, with exact labels by a fixed
    policy: people's names, personal user names, emails, phones, cities and public client IPs are private, as are
    secrets; pod names, request and trace IDs, UUIDs, hashes, digests, private-range IPs, ports and times are not."""
    from faker import Faker
    rng = random.Random(21)
    fakes = fakers(rng, ("en_US", "en_GB", "de_DE", "fr_FR", "es_ES", "it_IT", "pt_BR", "nl_NL", "en_IN", "zh_CN", "ja_JP", "ko_KR"))
    loose = Faker()  # passwords and card numbers; seeded apart from rng, so every other value stays as it was
    loose.seed_instance(21)
    hexs = lambda k: "".join(rng.choices("0123456789abcdef", k=k))
    alnum = lambda k: "".join(rng.choices("abcdefghijklmnopqrstuvwxyz0123456789", k=k))
    system_users = ["root", "admin", "ubuntu", "git", "deploy", "postgres", "oracle", "test", "www-data", "ec2-user", "jenkins", "nobody"]

    def person():
        f = rng.choice(fakes)
        first, last = f.first_name(), f.last_name()
        ascii_ok = (first + last).isascii()
        user = rng.choice([f"{first[0]}{last}", f"{first}.{last}", f"{first}{rng.randint(1, 99)}"]).lower() if ascii_ok else f"user{rng.randint(100, 999)}"
        email = f"{user if ascii_ok else alnum(8)}@{rng.choice(['example.com', 'example.org', 'mail.example.net', f.domain_name()])}"
        return f, f.name(), user, email

    def public_ip():
        while True:
            a = rng.randint(1, 223)
            if a not in (10, 127, 169, 172, 192):
                return f"{a}.{rng.randint(0, 255)}.{rng.randint(0, 255)}.{rng.randint(1, 254)}"

    def private_ip():
        return rng.choice([f"10.{rng.randint(0, 255)}.{rng.randint(0, 255)}.{rng.randint(1, 254)}", f"192.168.{rng.randint(0, 255)}.{rng.randint(1, 254)}",
                           f"172.{rng.randint(16, 31)}.{rng.randint(0, 255)}.{rng.randint(1, 254)}"])

    def ts():
        return f"2026-{rng.randint(1, 12):02d}-{rng.randint(1, 28):02d}T{rng.randint(0, 23):02d}:{rng.randint(0, 59):02d}:{rng.randint(0, 59):02d}Z"

    def secret():
        return rng.choice([lambda: "sk-" + alnum(40), lambda: "ghp_" + alnum(36), lambda: hexs(rng.choice([32, 40, 64])), lambda: "xoxb-" + alnum(30),
                           lambda: loose.password(length=rng.randint(12, 20))])()

    def access_log(d):
        for _ in range(rng.randint(4, 12)):
            d.add(public_ip(), "private_url")
            d.add(" - ")
            if rng.random() < 0.3:
                d.add(person()[2], "private_person")
            else:
                d.add("-")
            path = rng.choice(["/api/v2/orders", "/login", "/static/app.js", "/healthz", "/api/users/me", "/checkout", "/search"])
            d.add(f' [{rng.randint(1, 28):02d}/Nov/2026:{rng.randint(0, 23):02d}:{rng.randint(0, 59):02d}:{rng.randint(0, 59):02d} +0000] "{rng.choice(["GET", "POST", "PUT"])} {path}')
            if rng.random() < 0.15:
                d.add("?email=")
                d.add(person()[3], "private_email")
            d.add(f' HTTP/1.1" {rng.choice([200, 201, 302, 401, 404, 500, 502])} {rng.randint(100, 90000)} "-" "{rng.choice(["Mozilla/5.0 (Macintosh)", "curl/8.7.1", "python-requests/2.32.3", "Go-http-client/2.0"])}"\n')

    def auth_log(d):
        host = rng.choice(["web-1", "bastion", "api-2", "ci-runner"])
        for _ in range(rng.randint(4, 10)):
            d.add(f"Nov {rng.randint(1, 28):2d} {rng.randint(0, 23):02d}:{rng.randint(0, 59):02d}:{rng.randint(0, 59):02d} {host} sshd[{rng.randint(1000, 99999)}]: ")
            kind = rng.random()
            if kind < 0.4:
                d.add("Accepted publickey for ")
                d.add(person()[2], "private_person")
                d.add(" from ")
                d.add(public_ip(), "private_url")
                d.add(f" port {rng.randint(1024, 65535)} ssh2: ED25519 SHA256:{alnum(43)}\n")
            elif kind < 0.7:
                d.add(f"Invalid user {rng.choice(system_users)} from ")
                d.add(public_ip(), "private_url")
                d.add(f" port {rng.randint(1024, 65535)}\n")
            else:
                d.add(f"Connection closed by {private_ip()} port {rng.randint(1024, 65535)} [preauth]\n")

    def json_log(d):
        for _ in range(rng.randint(3, 8)):
            _, name, user, email = person()
            d.add('{"ts": "' + ts() + '", "level": "' + rng.choice(["info", "warn", "error"]) + '", "msg": "' + rng.choice(["user signed in", "payment failed", "profile updated", "token refreshed"]) + '", ')
            d.add(f'"user_id": "usr_{alnum(12)}", "email": "')
            d.add(email, "private_email")
            if rng.random() < 0.5:
                d.add('", "name": "')
                d.add(name, "private_person")
            d.add('", "ip": "')
            ip = public_ip() if rng.random() < 0.6 else private_ip()
            d.add(ip, "private_url" if not ip.startswith(("10.", "192.168.", "172.")) else None)
            d.add(f'", "request_id": "{uuid_str()}", "trace_id": "{hexs(32)}", "duration_ms": {rng.randint(1, 3000)}}}\n')

    def uuid_str():
        import uuid
        return str(uuid.UUID(bytes=rng.randbytes(16)))

    def kubectl(d):
        d.add("NAME                                READY   STATUS             RESTARTS   AGE   IP             NODE\n")
        for _ in range(rng.randint(3, 8)):
            app = rng.choice(["payments", "checkout", "auth", "search", "billing", "notifier", "gateway"])
            d.add(f"{app}-{rng.choice(['svc', 'api', 'worker'])}-{alnum(9)}-{alnum(5)}".ljust(36) + f"1/1     {rng.choice(['Running', 'CrashLoopBackOff', 'Pending'])}".ljust(27)
                  + f"{rng.randint(0, 9)}          {rng.randint(1, 30)}d   {private_ip()}".ljust(32) + f"node-{alnum(5)}\n")
        if rng.random() < 0.5:
            d.add("---\napiVersion: v1\nkind: Secret\nmetadata:\n  name: app-credentials\ndata:\n  DB_PASSWORD: ")
            import base64
            d.add(base64.b64encode(rng.randbytes(18)).decode(), "secret")
            d.add(f"\n  image: registry.example.com/app@sha256:{hexs(64)}\n")

    def docker(d):
        d.add("CONTAINER ID   IMAGE                          STATUS          PORTS                    NAMES\n")
        for _ in range(rng.randint(2, 6)):
            d.add(f"{hexs(12)}   {rng.choice(['postgres:16', 'redis:7.2', 'nginx:1.27', 'app:latest'])}".ljust(46) + f"Up {rng.randint(1, 59)} minutes   0.0.0.0:{rng.randint(3000, 9000)}->80/tcp   {rng.choice(['db', 'cache', 'web', 'worker'])}-{rng.randint(1, 3)}\n")
        if rng.random() < 0.5:
            d.add('"Env": [\n    "PATH=/usr/local/bin:/usr/bin",\n    "API_KEY=')
            d.add(secret(), "secret")
            d.add('",\n    "LOG_LEVEL=info"\n]\n')

    def git_log(d):
        for _ in range(rng.randint(2, 5)):
            _, name, _, email = person()
            d.add(f"commit {hexs(40)}\nAuthor: ")
            d.add(name, "private_person")
            d.add(" <")
            d.add(email, "private_email")
            d.add(f">\nDate:   {rng.choice(['Mon', 'Tue', 'Wed', 'Thu', 'Fri'])} Nov {rng.randint(1, 28)} {rng.randint(0, 23):02d}:{rng.randint(0, 59):02d}:{rng.randint(0, 59):02d} 2026 +0000\n\n    {rng.choice(['Fix retry on timeout', 'Add billing export', 'Bump deps', 'Refactor auth middleware'])}\n\n")

    def traceback(d):
        user = person()[2]
        d.add("Traceback (most recent call last):\n")
        for _ in range(rng.randint(2, 4)):
            d.add('  File "/home/')
            d.add(user, "private_person")
            d.add(f'/src/{rng.choice(["api", "worker", "billing"])}/{rng.choice(["views", "tasks", "models", "client"])}.py", line {rng.randint(10, 900)}, in {rng.choice(["handle", "run", "save", "fetch"])}\n')
        d.add(f"{rng.choice(['KeyError', 'ValueError', 'ConnectionError'])}: request {uuid_str()} failed\n")

    def csv_export(d):
        d.add("id,name,email,phone,city,plan,amount\n")
        for i in range(rng.randint(3, 10)):
            f, name, _, email = person()
            d.add(f"{i + 1},")
            d.add(name, "private_person")
            d.add(",")
            d.add(email, "private_email")
            d.add(",")
            d.add(f.phone_number(), "private_phone")
            d.add(",")
            d.add(f.city(), "private_address")
            d.add(f",{rng.choice(['free', 'pro', 'team'])},{rng.randint(0, 900)}.{rng.randint(0, 99):02d}\n")

    def config(d):
        _, _, user, email = person()
        d.add(f"service:\n  name: {rng.choice(['orders', 'ledger', 'mailer'])}\n  host: {rng.choice(['db.internal', 'redis.svc.cluster.local', 'api.staging.example.com'])}\n  port: {rng.choice([5432, 6379, 8080, 443])}\n")
        d.add("database:\n  user: app\n  password: ")
        d.add(secret(), "secret")
        if rng.random() < 0.5:  # credentials inside a connection URL: the password is the secret
            d.add(f"\n  url: {rng.choice(['postgres', 'mysql', 'redis', 'amqp', 'mongodb'])}://{rng.choice([user, 'app', 'svc'])}:")
            d.add(loose.password(length=rng.randint(10, 18), special_chars=False), "secret")
            d.add(f"@{rng.choice(['db.internal', '10.0.3.7', 'cache.svc.cluster.local'])}:{rng.choice([5432, 3306, 6379, 5672, 27017])}/app")
        for name in rng.sample(["nonce", "salt", "passphrase", "pin", "client_key", "app_key", "secret_access_key", "signing_secret"], rng.randint(1, 2)):
            d.add(f"\n  {name}: ")
            d.add(secret(), "secret")
        d.add("\nsmtp:\n  username: ")
        d.add(email, "private_email")
        d.add("\n  token: ")
        d.add(secret(), "secret")
        d.add(f"\n  request_timeout: {rng.randint(5, 60)}s\n  build_sha: {hexs(40)}\n")

    def github(d):
        """Pull request and review text: people's handles are private, organizations and teams are not."""
        org = rng.choice(["acme", "initech", "globex", "hooli", "wayne-labs"])
        for _ in range(rng.randint(2, 6)):
            f, name, user, email = person()
            handle = user.replace(".", "-")
            form = rng.randint(0, 5)
            if form == 0:
                d.add("@")
                d.add(handle, "private_person")
                d.add(rng.choice([" could you rebase this onto main?", " approved these changes", " requested changes", " left a review"]) + "\n")
            elif form == 1:
                d.add(rng.choice(["cc ", "/cc ", "Assigned to "]) + "@")
                d.add(handle, "private_person")
                d.add(f" for the {rng.choice(['flaky test', 'release notes', 'migration', 'docs fix'])}\n")
            elif form == 2:
                d.add(f"{rng.choice(['/src/billing/', '/docs/', '*.rs ', '/.github/'])}  @{org}/{rng.choice(['backend', 'platform', 'docs'])} @")
                d.add(handle, "private_person")
                d.add("\n")
            elif form == 3:
                d.add(rng.choice(["Co-authored-by: ", "Signed-off-by: ", "Reviewed-by: "]))
                d.add(name, "private_person")
                d.add(" <")
                d.add(email, "private_email")
                d.add(">\n")
            elif form == 4:
                d.add(f"Merge pull request #{rng.randint(10, 9999)} from ")
                d.add(handle, "private_person")
                d.add(f"/{rng.choice(['fix-timeout', 'feature/export', 'deps'])}\n")
            else:
                d.add(f"{rng.choice(['Fixes', 'Closes', 'Refs'])} {org}/{rng.choice(['api', 'web', 'cli'])}#{rng.randint(1, 9999)}, thanks @")
                d.add(handle, "private_person")
                d.add("\n")

    def chat(d):
        """Workplace chat and email: first names alone, often lowercase, are private; weekdays, teams, regions,
        quarters and companies are not."""
        def first():
            n = rng.choice(fakes[:9]).first_name()  # scripts with case
            return n.lower() if rng.random() < 0.5 else n
        filler = ["the Q3 numbers", "the EMEA rollout", "Thursday's sync", "the Design review", "the Acme renewal", "the Platform team's plan",
                  "Monday standup", "the Northwind contract", "the March launch", "the APAC forecast"]
        interjections = ["yeah", "yep", "btw", "lol", "ok", "okay", "sure", "hmm", "nvm", "fyi", "haha", "np", "ty", "omg", "kk", "yo", "ah", "oh",
                         "thanks", "cool", "great", "agreed", "same", "lgtm", "ack", "welp"]
        groups = ["team", "all", "everyone", "folks", "legal", "design", "finance", "y'all", "both"]
        for _ in range(rng.randint(3, 7)):
            if rng.random() < 0.4:  # messages with no name in them, opening the way a name sometimes does
                word = rng.choice(interjections)
                word = word if rng.random() < 0.7 else word.capitalize()
                d.add(rng.choice([f"{word} that works for me\n", f"{word}, the deck is updated\n", f"{word} quick q on {rng.choice(filler)}\n", f"{word}!\n",
                                  f"{word} - will do\n", f"hey {rng.choice(groups)}! {word}, {rng.choice(filler)} is moved to Friday\n",
                                  f"cc {rng.choice(groups)} on {rng.choice(filler)}\n", f"thanks {rng.choice(groups)}\n"]))
                continue
            form = rng.randint(0, 6)
            n1, n2 = first(), first()
            if form == 0:
                d.add(rng.choice(["hey ", "hi ", "morning ", "Hi "]))
                d.add(n1, "private_person")
                d.add(rng.choice(["! you around?", ", quick question on ", "! got a sec for "]) + (rng.choice(filler) if rng.random() < 0.6 else "") + "\n")
            elif form == 1:
                d.add(rng.choice(["looping in ", "can you ping ", "I'll pull ", "cc "]))
                d.add(n1, "private_person")
                d.add(rng.choice([" so they're in the loop", " directly", " in as well", ""]) + f" on {rng.choice(filler)}\n")
            elif form == 2:
                d.add(f"got {rng.choice(filler)} back from ")
                d.add(n1, "private_person")
                d.add(". " + rng.choice(["looks good", "a few gaps", "can we discuss on Friday?"]) + "\n")
            elif form == 3:
                d.add(n1, "private_person")
                d.add(rng.choice([", can you take a look at ", " — did you see ", ": thoughts on "]) + rng.choice(filler) + "?\n")
            elif form == 4:
                d.add(rng.choice(["Thanks,\n", "Best,\n", "—", "cheers\n"]))
                d.add(n1, "private_person")
                d.add("\n")
            elif form == 5:
                d.add(rng.choice(["good catch. ", "agreed. ", ""]))
                d.add(n1, "private_person")
                d.add(" and ")
                d.add(n2, "private_person")
                d.add(f" asked about {rng.choice(filler)} on {rng.choice(['Monday', 'Tuesday', 'Thursday'])}.\n")
            else:
                d.add(f"Agenda for {rng.choice(['Monday', 'Wednesday', 'Friday'])}: {rng.choice(filler)}, then {rng.choice(filler)} with the {rng.choice(['Sales', 'Finance', 'Legal', 'Marketing'])} team.\n")

    def payments(d):
        """Card numbers, CVCs and IBANs are private; masked cards, order and invoice ids, amounts and times are not."""
        def card():
            digits = loose.credit_card_number()
            sep = rng.choice([" ", "-", ""])
            return sep.join(digits[i:i + 4] for i in range(0, len(digits), 4)) if sep else digits
        for _ in range(rng.randint(2, 5)):
            form = rng.randint(0, 4)
            amount = f"{rng.randint(1, 2000)}.{rng.randint(0, 99):02d}"
            if form == 0:
                d.add('{"event": "' + rng.choice(["charge.failed", "charge.succeeded", "card.updated"]) + '", "card": {"number": "')
                d.add(card(), "account_number")
                d.add(f'", "exp": "{rng.randint(1, 12):02d}/{rng.randint(27, 33)}", "cvc": "')
                d.add(str(rng.randint(100, 9999)), "secret")
                d.add(f'"}}, "customer": "cus_{alnum(14)}", "amount": {amount}, "order": "ORD-{rng.randint(2024, 2026)}-{rng.randint(1000, 9999)}"}}\n')
            elif form == 1:
                d.add(f"{ts()} payment {rng.choice(['declined', 'captured', 'refunded'])} for card ")
                d.add(card(), "account_number")
                d.add(f" (invoice INV-{rng.randint(10000, 99999)}, {amount} {rng.choice(['USD', 'EUR', 'GBP'])})\n")
            elif form == 2:
                d.add(f"Charged ${amount} to {rng.choice(['Visa', 'Mastercard', 'Amex'])} ending in {rng.randint(1000, 9999)} on {rng.choice(['Nov', 'Dec', 'Jan'])} {rng.randint(1, 28)}\n")
            elif form == 3:
                d.add(f"refund {rng.randint(100000, 999999)} -> IBAN ")
                d.add(rng.choice(fakes[:9]).iban(), "account_number")
                d.add(f" amount {amount}\n")
            else:
                d.add(f"order_id,card,amount\n{rng.randint(1, 9999)},")
                d.add(card(), "account_number")
                d.add(f",{amount}\n{rng.randint(1, 9999)},**** **** **** {rng.randint(1000, 9999)},{amount}\n")

    kinds = [access_log, auth_log, json_log, kubectl, docker, git_log, traceback, csv_export, config, github, chat, payments]
    for _ in range(n):
        d = Doc()
        for fmt in rng.sample(kinds, rng.randint(1, 3)):
            fmt(d)
            d.add("\n")
        yield {"source": "agent", "text": d.text(), "gold": d.spans}


def secret_rows(n: int):
    """Secrets as source code writes them, each kind next to values of the same shape that are not secrets: byte
    arrays (authData vs magic), short passwords (pass vs mode), SQL and command-line passwords, Basic authorization,
    provider tokens and private keys. Code lines from real crates sit between them."""
    import base64
    rng = random.Random(29)
    filler = snippets(rng, 1, 200, 10, 5)
    alnum = lambda k, chars="abcdefghijklmnopqrstuvwxyz0123456789": "".join(rng.choices(chars, k=k))
    secret_names = ["authData", "key", "secretKey", "hmacKey", "aesKey", "privKey", "seed", "psk", "masterSecret", "sessionKey", "signingKey",
                    "salt", "nonce", "token", "apiSecret", "encKey"]
    plain_names = ["magic", "header", "prefix", "delimiter", "pngSignature", "gzipMagic", "versionBytes", "opcodes", "palette", "lut", "crcTable",
                   "bom", "marker", "padding", "testInput", "fixture"]
    pw_names = ["pass", "password", "passwd", "pwd", "psw", "pw", "db_pass", "mysql_pwd", "root_password", "admin_pass", "repsw", "userPassword"]
    word_names = ["mode", "status", "theme", "color", "lang", "region", "label", "title", "env", "tier", "kind", "level"]
    words = ["admin", "hunter2", "letmein", "changeme", "qwerty", "secret", "dragon", "monkey", "sunshine", "welcome1", "admin123", "pass1234"]

    def byte_list():
        k = rng.choice([8, 12, 16, 24, 32])
        vals = [rng.randint(0, 255) for _ in range(k)]
        return ", ".join(f"0x{v:02x}" for v in vals) if rng.random() < 0.5 else ", ".join(str(v) for v in vals)

    def short_value():
        return rng.choice([alnum(rng.randint(4, 9), "abcdefghijklmnopqrstuvwxyz"), rng.choice(words), rng.choice(words) + str(rng.randint(1, 99))])

    def line(d, secret: bool):
        kind = rng.randint(0, 6)
        if kind == 0:  # byte arrays
            name = rng.choice(secret_names if secret else plain_names)
            body = byte_list()
            pre, post = rng.choice([(f"{name} := []byte{{", "}"), (f"var {name} = [{body.count(',') + 1}]byte{{", "}"),
                                    (f"static const uint8_t {name}[] = {{", "};"), (f"byte[] {name} = new byte[]{{", "};"),
                                    (f"{name} = bytes([", "])"), (f"const {name.upper()}: [u8; {body.count(',') + 1}] = [", "];")])
            d.add(pre)
            d.add(body, "secret" if secret else None)
            d.add(post + "\n")
        elif kind == 1:  # short passwords and words of the same shape under other names
            name, v = rng.choice(pw_names if secret else word_names), short_value()
            pre, post = rng.choice([(f"var {name} = '", "';"), (f"{name}: '", "'"), (f'{name} = "', '"'), (f"${name} = '", "';"),
                                    (f"{name.upper()}=", ""), (f'String {name} = "', '";'), (f'"{name}": "', '",')])
            d.add(pre)
            d.add(v, "secret" if secret else None)
            d.add(post + "\n")
        elif kind == 2:  # SQL and command lines
            user, v = rng.choice(["gotest", "app", "reporting", "gh-ost", "svc_etl"]), short_value() if rng.random() < 0.5 else alnum(rng.randint(10, 20))
            if secret:
                pre, post = rng.choice([(f"CREATE USER {user} IDENTIFIED BY '", "';"), (f"ALTER USER '{user}'@'%' IDENTIFIED BY \"", '";'),
                                        (f"CREATE ROLE {user} WITH LOGIN PASSWORD '", "';"), ("mysql -uroot -p", " -e 'SHOW DATABASES'"),
                                        ("PGPASSWORD=", f" psql -h db -U {user}"), (f"sqlcmd -S db -U {user} -P ", " -Q \"SELECT 1\""),
                                        (f"curl -u {user}:", " https://api.example.com/v1/jobs")])
                d.add(pre)
                d.add(v, "secret")
                d.add(post + "\n")
            else:
                d.add(rng.choice([f"SELECT * FROM users WHERE status = '{v}';", f"CREATE TABLE {user}_log (id bigint, note text);",
                                  f"GRANT SELECT ON reports TO {user};", f"mysql -uroot -e 'USE {v}'", f"psql -h db -U {user} -c 'SELECT 1'"]) + "\n")
        elif kind == 3:  # Basic authorization and other headers
            if secret:
                cred = base64.b64encode(f"{alnum(rng.randint(4, 8), 'abcdefghijklmnopqrstuvwxyz')}:{alnum(rng.randint(6, 14))}".encode()).decode()
                pre, post = rng.choice([("Authorization: Basic ", ""), ("BASIC_AUTH_HEADER_VALUE = 'Basic ", "'"), ('headers["Authorization"] = "Basic ', '"'),
                                        ('curl -H "Authorization: Basic ', '" https://ci.example.com/api')])
                d.add(pre)
                d.add(cred, "secret")
                d.add(post + "\n")
            else:
                d.add(rng.choice(["Content-Type: application/json", "Accept: text/html", "Authorization: Bearer ***", "X-Request-Id: " + alnum(16),
                                  "Cache-Control: no-cache", 'headers["Accept"] = "application/json"']) + "\n")
        elif kind == 4:  # provider tokens, bare or assigned
            if secret:
                v = rng.choice([lambda: rng.choice(["xoxb-", "xoxp-", "xoxa-", "xoxe-", "xapp-", "xoxr-"]) + "-".join(alnum(rng.randint(8, 13)) for _ in range(3)),
                                lambda: rng.choice(["ghp_", "gho_", "ghu_", "ghs_", "ghr_"]) + alnum(36, "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"),
                                lambda: "github_pat_" + alnum(82, "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_"),
                                lambda: rng.choice(["AKIA", "ASIA"]) + alnum(16, "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"),
                                lambda: "AIza" + alnum(35, "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"),
                                lambda: rng.choice(["sk_live_", "rk_live_", "sk_test_"]) + alnum(24, "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"),
                                lambda: "SG." + alnum(22, "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_") + "." + alnum(43, "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"),
                                lambda: rng.choice(["sk-proj-", "sk-ant-api03-", "hf_", "npm_", "pypi-", "glpat-"]) + alnum(rng.randint(30, 48), "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"),
                                lambda: "eyJ" + base64.urlsafe_b64encode(rng.randbytes(24)).decode().rstrip("=") + ".eyJ" + base64.urlsafe_b64encode(rng.randbytes(30)).decode().rstrip("=") + "." + base64.urlsafe_b64encode(rng.randbytes(32)).decode().rstrip("=")])()
                pre = rng.choice(["", "token: ", "SLACK_BOT_TOKEN=", "export GITHUB_TOKEN=", "aws_access_key_id = ", "Authorization: Bearer ", "  - api_key: "])
                d.add(pre)
                d.add(v, "secret")
                d.add("\n")
            else:
                d.add(rng.choice([f"commit {alnum(40, '0123456789abcdef')}", f"image: app@sha256:{alnum(64, '0123456789abcdef')}",
                                  f"request_id={alnum(8)}-{alnum(4)}-{alnum(4)}-{alnum(4)}-{alnum(12)}", f"run_id: {rng.randint(10**9, 10**10)}",
                                  f"build: {alnum(7, '0123456789abcdef')}"]) + "\n")
        elif kind == 5:  # private keys
            if secret:
                kind_name = rng.choice(["RSA PRIVATE KEY", "PRIVATE KEY", "EC PRIVATE KEY", "OPENSSH PRIVATE KEY"])
                d.add(f"-----BEGIN {kind_name}-----\n")
                body = "\n".join(base64.b64encode(rng.randbytes(48)).decode() for _ in range(rng.randint(2, 5)))
                d.add(body, "secret")
                d.add(f"\n-----END {kind_name}-----\n")
            else:
                d.add("-----BEGIN CERTIFICATE-----\n" + "\n".join(base64.b64encode(rng.randbytes(48)).decode() for _ in range(2)) + "\n-----END CERTIFICATE-----\n")
        else:  # connection strings with the password field
            if secret:
                pre = rng.choice(["Server=db;Database=app;User Id=sa;Password=", "Data Source=db;Initial Catalog=app;User ID=app;Pwd=",
                                  "host=db port=5432 dbname=app user=app password="])
                d.add(pre)
                d.add(short_value() if rng.random() < 0.4 else alnum(rng.randint(10, 18)), "secret")
                d.add(";\n" if "Server" in pre or "Data Source" in pre else "\n")
            else:
                d.add("Server=db;Database=app;Integrated Security=true;Encrypt=true;\n")

    for _ in range(n):
        d = Doc()
        for _ in range(rng.randint(3, 8)):
            if rng.random() < 0.35:
                for x in rng.choice(filler):
                    d.add(x + "\n")
            line(d, rng.random() < 0.5)
        yield {"source": "secret", "text": d.text(), "gold": d.spans}


def zh_docs_rows():
    """Chinese technical writing from the docs of MIT-licensed projects (ant-design, vant, ahooks, umi), in chunks;
    one in three gets a planted line with a Faker name, email or phone."""
    from faker import Faker
    rng = random.Random(41)
    fake = Faker("zh_CN")
    fake.seed_instance(41)
    files = sorted(f for name, (url, commit) in SOURCES["zh_docs"].items()
                   for f in glob.glob(str(checkout(name, url, commit, DATA / "zh_docs", ZH_DOCS_FILES) / "**/*.md"), recursive=True))
    chunks = []
    for f in files:
        lines, cur = Path(f).read_text(errors="ignore").splitlines(keepends=True), ""
        for line in lines:
            cur += line
            if len(cur) > 800:
                chunks.append(cur)
                cur = ""
        if len(cur) > 300:
            chunks.append(cur)
    chunks = [c for c in chunks if len(CJK.findall(c)) > 0.12 * len(c)]
    rng.shuffle(chunks)
    templates = ["> 如有疑问，请联系{name}（{email}）。", "本节由{name}整理，问题请打电话 {phone}。", "感谢{name}提供的示例。",
                 "维护者：{name} <{email}>", "反馈请发邮件给 {email}，或在群里找{name}。"]
    for n, text in enumerate(chunks):
        d = Doc()
        if n % 3 == 0:
            cut = text.find("\n", rng.randint(0, len(text) - 1)) + 1
            d.add(text[:cut])
            for part in re.split(r"(\{\w+\})", rng.choice(templates)):
                if part == "{name}":
                    d.add(fake.name(), "private_person")
                elif part == "{email}":
                    d.add(fake.email(), "private_email")
                elif part == "{phone}":
                    d.add(fake.phone_number(), "private_phone")
                else:
                    d.add(part)
            d.add("\n" + text[cut:])
        else:
            d.add(text)
        yield {"source": "zh_docs", "text": d.text(), "gold": d.spans}


def not_a_name(text: str, span: list) -> bool:
    """A person span in Chinese documentation that cannot be a name: a package path such as `umi/max`, a dotted name,
    or Chinese text longer than four characters or with punctuation in it."""
    v = text[span[0]:span[1]]
    return span[2] == "private_person" and (bool(CJK.search(v)) and (len(v) > 4 or any(c in "，。、；：！？（）《》“”‘’【】" for c in v)) or "/" in v or "." in v)


def with_people(row: dict) -> dict:
    """The row with the real people's names and emails in its text labeled, where no planted value is."""
    found = [p for p in people(row["text"]) if not any(p[0] < g[1] and g[0] < p[1] for g in row["gold"])]
    return dict(row, gold=row["gold"] + found)


def write(path: Path, rows: list[dict]):
    path.write_text("".join(json.dumps(r, ensure_ascii=False) + "\n" for r in rows))
    print(path.name, dict(Counter(r["source"] for r in rows)))


def natural():
    """data/natural.jsonl: the public rows with the teacher's spans, then the developer text, labeled with its planted
    values and its real people. Labeling takes most of the time and resumes where it stopped."""
    DATA.mkdir(exist_ok=True)
    rows = list(public_rows())
    # named by the rows it labels, so that a run with other rows starts over instead of resuming
    partial = DATA / f"natural.{hashlib.sha256(json.dumps(rows).encode()).hexdigest()[:12]}.partial.jsonl"
    for other in DATA.glob("natural.*partial.jsonl"):
        if other != partial:
            other.unlink()
    done = sum(1 for _ in open(partial)) if partial.exists() else 0
    with open(partial, "a") as out:
        for i in range(done, len(rows), 400):
            batch = rows[i:i + 400]
            for r, s in zip(batch, run([r["text"] for r in batch], env=TEACHER)):
                out.write(json.dumps(dict(r, teacher=s["detected"]), ensure_ascii=False) + "\n")
            out.flush()
            print(f"teacher labels {i + len(batch)} of {len(rows)}", flush=True)
    write(DATA / "natural.jsonl", [json.loads(line) for line in open(partial)] + [with_people(r) for r in dev_rows()])
    partial.unlink()


def email_with_tld(fake, rng) -> str:
    """An email address with varied modern and country TLDs (Faker defaults mostly to .com/.org/.net)."""
    e = fake.email()
    if rng.random() < 0.55:
        local, domain = e.split("@", 1)
        host = domain.rsplit(".", 1)[0]
        tld = rng.choice(["io", "dev", "rs", "me", "systems", "software", "cloud", "co.uk", "de", "fr", "nl", "es", "it", "org", "net"])
        return f"{local}@{host}.{tld}"
    return e


def messy_dev_rows(n: int):
    """Hard negatives from messy daily coding-agent output (base64 data URIs, raw base64 chunks, grep line numbers
    and ranges, transcript timestamps, JSON float arrays, timestamped run IDs, API kwargs, model slugs, CJK file
    names, ls -l listings and JSON-escaped newlines) paired with real secrets and personal data."""
    import base64
    rng = random.Random(53)
    fakes = fakers(rng, ("en_US", "en_GB", "de_DE", "fr_FR", "zh_CN"))
    hexs = lambda k: "".join(rng.choices("0123456789abcdef", k=k))
    sys_users = ["root", "_spotlight", "daemon", "nobody", "www-data", "runner", "ubuntu"]
    cjk_stems = ["笔记", "实验", "草稿", "报告", "数据", "方案", "配置", "测试", "结果", "汇总"]
    models = ["claude-sonnet-4-5", "claude-haiku-5-5", "claude-opus-5-5", "gpt-4o", "gpt-5-mini", "qwen3.8-flash", "deepseek-flash"]

    def blob_block(d):
        raw = base64.b64encode(rng.randbytes(rng.randint(120, 320))).decode()
        mime = rng.choice(["image/png", "image/webp", "application/pdf", "font/woff2"])
        d.add(rng.choice([f"preview: data:{mime};base64,{raw}\n", f'{{"type":"image","mimeType":"{mime}","data":"{raw}"}}\n', f"payload:\n{raw}\n"]))
        if rng.random() < 0.55:
            kind = rng.randint(0, 2)
            if kind == 0:
                ntlm = "TlRMTVNTUA" + base64.b64encode(rng.randbytes(rng.randint(70, 120))).decode()
                d.add(rng.choice(["Authorization: NTLM ", "WWW-Authenticate: NTLM "]))
                d.add(ntlm, "secret")
                d.add("\n")
            elif kind == 1:
                sec = base64.b64encode(rng.randbytes(rng.randint(36, 72))).decode()
                d.add(rng.choice(["API_SECRET=", "SIGNING_KEY=", '  "client_secret": "']))
                d.add(sec, "secret")
                d.add('"\n' if d.parts[-2].endswith('"') else "\n")
            else:
                jwt = "eyJ" + base64.urlsafe_b64encode(rng.randbytes(20)).decode().rstrip("=") + ".eyJ" + base64.urlsafe_b64encode(rng.randbytes(24)).decode().rstrip("=") + "." + base64.urlsafe_b64encode(rng.randbytes(28)).decode().rstrip("=")
                d.add("Authorization: Bearer ")
                d.add(jwt, "secret")
                d.add("\n")

    def grep_metrics_block(d):
        for _ in range(rng.randint(2, 5)):
            ln = rng.randint(10, 990)
            span_hi = ln + rng.randint(5, 180)
            t1, t2 = rng.uniform(0.5, 95.0), rng.uniform(96.0, 240.0)
            d.add(rng.choice([
                f"src/{rng.choice(['server', 'vault', 'hooks', 'precision'])}.rs:{ln}:## handle request\n",
                f"Changed lines {ln}-{span_hi}, {ln + 200}-{span_hi + 200} in {rng.choice(['src/app.py', 'src/index.ts'])}.\n",
                f"[{t1:05.2f}-{t2:05.2f}] run == 202611{rng.randint(10, 28):02d}-{rng.randint(100000, 235959)}-{hexs(4)} elapsed {rng.uniform(1.0, 400.0):.2f}s\n",
                f'metrics = [["p50", 0.50, {rng.random():.16f}], ["p99", 0.99, {rng.random():.16f}]]\n',
                f"rate {rng.randint(10, 9999)}.{rng.randint(10**11, 10**13 - 1)} ms across {rng.randint(10, 999)} items\n",
            ]))
        if rng.random() < 0.5:
            f = rng.choice(fakes)
            d.add(rng.choice(["Owner: ", "Contact ", "Reporter: "]))
            d.add(f.name(), "private_person")
            d.add(" <")
            d.add(email_with_tld(f, rng), "private_email")
            d.add(">, tel ")
            d.add(f.phone_number(), "private_phone")
            d.add("\n")

    def slugs_files_ls_block(d):
        f_ls = rng.choice(fakes[:3])
        login = (f_ls.first_name()[0] + f_ls.last_name()).lower()
        login = "".join(c for c in login if c.isascii() and c.isalnum()) or "jsmith"
        d.add(f'client.messages.create(model="{rng.choice(models)}", max_tokens={rng.choice([1024, 2048, 4096, 8192])}, temperature=0.{rng.randint(1, 9)})\n')
        d.add(f"artifact verify-{rng.choice(['eval', 'bench', 'smoke'])}-test-{rng.randint(100, 999)}-2026-v{rng.randint(1, 9)} saved to Ch{rng.randint(1, 9)}-{rng.choice(cjk_stems)}({rng.choice(cjk_stems)}).{rng.choice(['pdf', 'xlsx', 'md', 'png'])}\n")
        d.add(f"template: postgres://app:[PRIVATE_SECRET_{rng.randint(100, 999)}]@db.internal:5432/orders\n")
        d.add(f"-rw-r--r--  1 {rng.choice(sys_users)}  wheel  {rng.randint(40, 9999)} Nov {rng.randint(1, 28):2d} 08:12 hosts\n")
        d.add("-rw-r--r--  1 ")
        d.add(login, "private_person")
        d.add(f"  staff  {rng.randint(100, 9999)} Nov {rng.randint(1, 28):2d} 09:45 notes.md\n")
        if rng.random() < 0.65:
            f_csv = rng.choice(fakes)
            d.add('{"file":"customers.csv","content":"name,email\\n')
            d.add(f_csv.name(), "private_person")
            d.add(",")
            d.add(email_with_tld(f_csv, rng), "private_email")
            d.add('\\n"}\n')

    blocks = [blob_block, grep_metrics_block, slugs_files_ls_block]
    for _ in range(n):
        d = Doc()
        for fn in rng.sample(blocks, rng.randint(1, 3)):
            fn(d)
        yield {"source": "messy_dev", "text": d.text(), "gold": d.spans}


def european_rows(n_pii: int = 250, n_neg: int = 250):
    """Balanced synthetic French, German, Spanish, Italian and Dutch workplace prose generated with Faker (MIT):
    half embed 2 to 5 PII spans inside ordinary workplace prose with non-PII companies, departments, job titles,
    countries, dates and amounts; half are pure zero-PII technical/business prose to keep precision calibrated."""
    rng = random.Random(62)
    alnum = lambda k: "".join(rng.choices("ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!@#$", k=k))
    specs = [
        ("de_DE", {
            "orgs": ["Nordstern Software GmbH", "Alpenblick Logistik AG", "Werkstatt Digital GmbH", "Küstendaten Systems GmbH", "Verbund Energie AG", "Zentralarchiv Technik GmbH"],
            "depts": ["Buchhaltung", "Kundenservice", "Entwicklung", "Qualitätssicherung", "Personalabteilung", "Vertrieb", "Betrieb"],
            "roles": ["Projektleiter", "Systemadministrator", "Sachbearbeiterin", "Teamleiter", "Produktmanager", "Softwareentwickler"],
            "countries": ["Deutschland", "Österreich", "Schweiz", "Schweden", "Norwegen", "Polen", "Irland"],
            "topics": ["Wartungsfenster", "Quartalsbericht", "Schnittstellenprüfung", "Lieferplan", "Vertragsverlängerung", "Freigabeprozess", "Sicherheitsprüfung", "Datenbankumstellung"],
            "neg_templates": [
                "Betreff: {topic} ({org}, {dept})\n\nDie {dept} hat am {date} um {time} Uhr die neue Fassung v{ver} für {country} freigegeben. Der {role} bestätigte, dass alle {n1} Prüfungen erfolgreich liefen und keine Störungen im Betrieb auftraten. Die Abrechnung über {amt} EUR läuft unter Vorgang {ref}; der nächste Termin ist am {date2}.",
                "Protokoll der Besprechung am {date} ({dept}, {org})\n\nThema: {topic} und Aktualisierung der Dokumentation. Alle Dienste laufen stabil auf Port {port} unter /srv/app/config.yaml. Für den Export nach {country} wurden {n1} Einträge geprüft; die Gesamtsumme beträgt {amt} EUR (Referenz {ref}). Der {role} schließt die Auswertung bis {date2} ab.",
                "Statusmeldung {ref} | {org}\n\nIm Rahmen von {topic} wurden {n1} Module aktualisiert und die Antwortzeit um {pct}% gesenkt. Zuständig ist die {dept} gemeinsam mit dem {role}. Weitere Unterlagen zum Projekt in {country} liegen im Ordner /docs/berichte/v{ver}.pdf bereit.",
                "Kurzes Update aus der {dept}: Die Bestellung {ref} für {org} wurde heute um {time} Uhr geprüft. Das Team für {topic} plant die Umstellung für den {date2}. Kostenrahmen bleibt bei {amt} EUR; Fragen bitte an den {role} richten.",
                "Hallo Team, bitte prüft die neue Liste zur {topic} vor der Besprechung am {date}. Die Zahlen aus {country} zeigen {n1} abgeschlossene Aufgaben und eine Verbesserung um {pct}%. Alle Einstellungen bleiben auf Version v{ver}.",
            ],
            "pii_intros": [
                "Betreff: Rückfrage zu {topic} ({org}, Vorgang {ref})\n\nGuten Tag ",
                "Mitteilung der {dept} ({org}) vom {date} bezüglich {topic}:\n\nKundendaten für ",
                "Übergabeprotokoll ({country}, Referenz {ref}, Betrag {amt} EUR)\n\nAnsprechperson in der {dept} ({role}): ",
            ],
            "pii_outros": [
                "Der Vorgang {ref} wurde am {date} geprüft und von der {dept} an {org} weitergeleitet. Bitte senden Sie Rückmeldungen bis {date2}.",
                "Alle technischen Prüfungen zu {topic} sind abgeschlossen ({n1} Datensätze, Version v{ver}, Land: {country}).",
            ],
            "dob": ["Geburtsdatum: ", "geboren am "],
            "addr": ["Adresse: ", "Anschrift: "],
            "bldg": ["Gebäude ", "Hausnummer "],
            "zip": ["PLZ ", "Postleitzahl: "],
            "user": ["Benutzername: ", "Konto: "],
            "pw": ["Passwort: ", "Kennwort: "],
            "id": ["Steuernummer: ", "Sozialversicherungsnummer: ", "Ausweisnummer: ", "Führerscheinnummer: "],
            "iban": ["IBAN: ", "Kontonummer: "],
            "cc": ["Kreditkarte: "],
            "tel": ["Telefon: ", "Mobil: "],
        }),
        ("fr_FR", {
            "orgs": ["Atelier Lumière SAS", "Horizon Numérique SARL", "Systèmes Atlantique SA", "Réseau Alpine SAS", "Bureau Central Conseil", "Énergie Claire SA"],
            "depts": ["Comptabilité", "Service client", "Ingénierie", "Ressources humaines", "Support technique", "Logistique", "Exploitation"],
            "roles": ["Chef de projet", "Administrateur système", "Responsable qualité", "Développeur principal", "Chargée de mission", "Analyste"],
            "countries": ["France", "Belgique", "Suisse", "Canada", "Portugal", "Suède", "Irlande"],
            "topics": ["fenêtre de maintenance", "rapport trimestriel", "mise à jour de l'interface", "plan de livraison", "audit de sécurité", "migration de la base", "validation du contrat"],
            "neg_templates": [
                "Objet : {topic} ({org}, {dept})\n\nLe service {dept} a validé la version v{ver} le {date} à {time} pour le marché {country}. Le {role} confirme que les {n1} tests automatiques sont passés sans incident. La facture de {amt} EUR porte la référence {ref} et l'échéance est fixée au {date2}.",
                "Compte rendu de réunion du {date} ({dept}, {org})\n\nSujet : {topic} et revue de la documentation interne. Les services répondent normalement sur le port {port} avec le fichier /etc/app/settings.toml. Pour le déploiement en {country}, {n1} éléments ont été contrôlés (montant {amt} EUR, dossier {ref}).",
                "Note technique {ref} | {org}\n\nDans le cadre de la {topic}, {n1} composants ont été optimisés et le temps de réponse a baissé de {pct}%. Le {role} de la {dept} publiera le bilan complet avant le {date2}.",
                "Petit point de la {dept} : la commande {ref} pour {org} a été vérifiée à {time}. Le budget reste fixé à {amt} EUR et la livraison pour {country} est prévue le {date2}. Merci de transmettre vos remarques au {role}.",
                "Bonjour à tous, merci de relire le document sur la {topic} avant la réunion du {date}. Les relevés montrent {n1} demandes traitées avec un gain de {pct}% sous la version v{ver}.",
            ],
            "pii_intros": [
                "Objet : suivi de {topic} ({org}, dossier {ref})\n\nBonjour ",
                "Note du service {dept} ({org}) du {date} concernant {topic} :\n\nFiche enregistrée pour ",
                "Transfert interne ({country}, référence {ref}, montant {amt} EUR)\n\nContact transmis par le {role} : ",
            ],
            "pii_outros": [
                "Le dossier {ref} a été vérifié le {date} par la {dept} chez {org}. Merci de répondre avant le {date2}.",
                "Les vérifications techniques liées à la {topic} sont terminées ({n1} lignes traitées, version v{ver}, pays : {country}).",
            ],
            "dob": ["Date de naissance : ", "né le ", "née le "],
            "addr": ["Adresse : ", "Domicile : "],
            "bldg": ["Bâtiment ", "Immeuble "],
            "zip": ["Code postal : ", "CP "],
            "user": ["Nom d'utilisateur : ", "Identifiant : "],
            "pw": ["Mot de passe : ", "Code d'accès : "],
            "id": ["Numéro de sécurité sociale : ", "Numéro fiscal : ", "Carte d'identité : ", "Permis de conduire : "],
            "iban": ["IBAN : ", "Numéro de compte : "],
            "cc": ["Carte bancaire : "],
            "tel": ["Téléphone : ", "Portable : "],
        }),
        ("es_ES", {
            "orgs": ["Horizonte Sistemas S.L.", "Norte Logística S.A.", "Estudio Brisa Digital S.L.", "Redes del Sur S.A.", "Gestión Integral Técnica", "Energía Clara S.A."],
            "depts": ["Contabilidad", "Atención al cliente", "Ingeniería", "Recursos humanos", "Soporte técnico", "Operaciones", "Calidad"],
            "roles": ["Jefe de proyecto", "Administrador de sistemas", "Responsable de producto", "Ingeniero de software", "Analista de datos", "Coordinadora"],
            "countries": ["España", "Portugal", "México", "Colombia", "Chile", "Irlanda", "Suecia"],
            "topics": ["ventana de mantenimiento", "informe trimestral", "actualización de la plataforma", "plan de entregas", "auditoría técnica", "migración de datos", "revisión de contrato"],
            "neg_templates": [
                "Asunto: {topic} ({org}, {dept})\n\nEl departamento de {dept} aprobó la versión v{ver} el {date} a las {time} para las operaciones en {country}. El {role} confirmó que las {n1} pruebas finalizaron sin errores. La factura de {amt} EUR figura con referencia {ref} y vencimiento el {date2}.",
                "Acta de reunión del {date} ({dept}, {org})\n\nTema: {topic} y revisión de procedimientos internos. Todos los nodos responden en el puerto {port} usando /var/config/service.yaml. Para la entrega en {country} se revisaron {n1} registros por un importe de {amt} EUR (expediente {ref}).",
                "Aviso técnico {ref} | {org}\n\nDurante la {topic} se actualizaron {n1} módulos y la latencia se redujo un {pct}%. El {role} de {dept} cerrará el informe final el {date2}.",
                "Resumen rápido desde {dept}: el pedido {ref} de {org} quedó verificado a las {time}. El importe acordado es de {amt} EUR y el envío a {country} saldrá el {date2}. Cualquier duda se coordina con el {role}.",
                "Hola equipo, revisen por favor el borrador de {topic} antes de la sesión del {date}. Los datos reflejan {n1} tareas cerradas y una mejora del {pct}% en la versión v{ver}.",
            ],
            "pii_intros": [
                "Asunto: seguimiento de {topic} ({org}, referencia {ref})\n\nHola ",
                "Comunicación de {dept} ({org}) del {date} sobre {topic}:\n\nDatos registrados de ",
                "Resumen interno ({country}, expediente {ref}, total {amt} EUR)\n\nPersona de contacto ({role}): ",
            ],
            "pii_outros": [
                "El expediente {ref} fue revisado el {date} por {dept} en {org}. Por favor responda antes del {date2}.",
                "Las comprobaciones de {topic} concluyeron correctamente ({n1} elementos, versión v{ver}, país: {country}).",
            ],
            "dob": ["Fecha de nacimiento: ", "nacido el ", "nacida el "],
            "addr": ["Dirección: ", "Domicilio: "],
            "bldg": ["Edificio ", "Portal "],
            "zip": ["Código postal: ", "CP "],
            "user": ["Usuario: ", "Nombre de usuario: "],
            "pw": ["Contraseña: ", "Clave de acceso: "],
            "id": ["DNI: ", "NIF: ", "Número de seguridad social: ", "Permiso de conducir: "],
            "iban": ["IBAN: ", "Cuenta bancaria: "],
            "cc": ["Tarjeta de crédito: "],
            "tel": ["Teléfono: ", "Móvil: "],
        }),
        ("it_IT", {
            "orgs": ["Officina Digitale S.r.l.", "Nord Logistica S.p.A.", "Sistemi Aperti S.r.l.", "Rete Chiara S.p.A.", "Studio Tecnico Centrale", "Energia Nuova S.p.A."],
            "depts": ["Amministrazione", "Servizio clienti", "Sviluppo", "Risorse umane", "Supporto tecnico", "Operazioni", "Qualità"],
            "roles": ["Responsabile di progetto", "Amministratore di sistema", "Analista tecnico", "Sviluppatore senior", "Coordinatrice", "Direttore operativo"],
            "countries": ["Italia", "Svizzera", "Austria", "Francia", "Spagna", "Svezia", "Irlanda"],
            "topics": ["finestra di manutenzione", "relazione trimestrale", "aggiornamento del servizio", "piano di consegna", "verifica di sicurezza", "migrazione del database", "rinnovo contrattuale"],
            "neg_templates": [
                "Oggetto: {topic} ({org}, {dept})\n\nIl reparto {dept} ha approvato la versione v{ver} in data {date} alle {time} per il mercato {country}. Il {role} ha confermato che tutti i {n1} controlli sono riusciti senza errori. La fattura di {amt} EUR riporta il riferimento {ref} con scadenza il {date2}.",
                "Verbale della riunione del {date} ({dept}, {org})\n\nArgomento: {topic} e aggiornamento della documentazione. I servizi rispondono regolarmente sulla porta {port} con /etc/service/app.toml. Per la distribuzione in {country} sono stati verificati {n1} elementi (totale {amt} EUR, pratica {ref}).",
                "Nota tecnica {ref} | {org}\n\nNel corso della {topic} sono stati aggiornati {n1} moduli riducendo i tempi di risposta del {pct}%. Il {role} del reparto {dept} chiuderà il riepilogo entro il {date2}.",
                "Breve aggiornamento da {dept}: l'ordine {ref} per {org} è stato controllato alle {time}. Il totale confermato è {amt} EUR con consegna in {country} prevista per il {date2}. Per chiarimenti rivolgersi al {role}.",
                "Ciao a tutti, controllate il documento su {topic} prima dell'incontro del {date}. I numeri mostrano {n1} attività completate e un miglioramento del {pct}% nella versione v{ver}.",
            ],
            "pii_intros": [
                "Oggetto: aggiornamento su {topic} ({org}, pratica {ref})\n\nGentile ",
                "Comunicazione del reparto {dept} ({org}) del {date} su {topic}:\n\nScheda registrata per ",
                "Passaggio interno ({country}, riferimento {ref}, importo {amt} EUR)\n\nReferente indicato dal {role}: ",
            ],
            "pii_outros": [
                "La pratica {ref} è stata verificata il {date} dal reparto {dept} presso {org}. Si prega di rispondere entro il {date2}.",
                "Tutte le verifiche relative a {topic} sono concluse ({n1} record, versione v{ver}, paese: {country}).",
            ],
            "dob": ["Data di nascita: ", "nato il ", "nata il "],
            "addr": ["Indirizzo: ", "Residenza: "],
            "bldg": ["Edificio ", "Civico "],
            "zip": ["CAP ", "Codice postale: "],
            "user": ["Nome utente: ", "Utente: "],
            "pw": ["Password: ", "Codice di accesso: "],
            "id": ["Codice fiscale: ", "Numero documento: ", "Tessera sanitaria: ", "Patente di guida: "],
            "iban": ["IBAN: ", "Conto bancario: "],
            "cc": ["Carta di credito: "],
            "tel": ["Telefono: ", "Cellulare: "],
        }),
        ("nl_NL", {
            "orgs": ["Kustlijn Techniek B.V.", "Noordzee Logistiek N.V.", "Helder Software B.V.", "Polder Systemen B.V.", "Centraal Beheer Data B.V.", "Groene Stroom N.V."],
            "depts": ["Administratie", "Klantenservice", "Ontwikkeling", "Personeelszaken", "Technische dienst", "Logistiek", "Kwaliteit"],
            "roles": ["Projectleider", "Systeembeheerder", "Productbeheerder", "Softwareontwikkelaar", "Teamleider", "Analist"],
            "countries": ["Nederland", "België", "Duitsland", "Zweden", "Noorwegen", "Denemarken", "Ierland"],
            "topics": ["onderhoudsvenster", "kwartaalverslag", "platformupdate", "leveringsplanning", "veiligheidscontrole", "databasemigratie", "contractverlenging"],
            "neg_templates": [
                "Onderwerp: {topic} ({org}, {dept})\n\nDe afdeling {dept} heeft versie v{ver} op {date} om {time} vrijgegeven voor {country}. De {role} bevestigde dat alle {n1} testen zonder fouten zijn geslaagd. De factuur van {amt} EUR heeft kenmerk {ref} met vervaldatum {date2}.",
                "Verslag van het overleg op {date} ({dept}, {org})\n\nOnderwerp: {topic} en bijwerken van de handleiding. Alle diensten draaien stabiel op poort {port} met /etc/app/config.yaml. Voor de levering in {country} zijn {n1} regels nagekeken (bedrag {amt} EUR, dossier {ref}).",
                "Statusbericht {ref} | {org}\n\nTijdens het {topic} zijn {n1} onderdelen vernieuwd en daalde de verwerkingstijd met {pct}%. De {role} van {dept} rondt het verslag uiterlijk op {date2} af.",
                "Korte update vanuit {dept}: bestelling {ref} voor {org} is om {time} goedgekeurd. Het bedrag blijft {amt} EUR en de zending naar {country} vertrekt op {date2}. Vragen kunnen naar de {role}.",
                "Hallo team, kijk graag nog even naar het overzicht voor het {topic} vóór het overleg van {date}. De cijfers tonen {n1} afgeronde taken en een winst van {pct}% op versie v{ver}.",
            ],
            "pii_intros": [
                "Onderwerp: vervolg op {topic} ({org}, kenmerk {ref})\n\nBeste ",
                "Bericht van {dept} ({org}) op {date} over {topic}:\n\nGegevens geregistreerd voor ",
                "Interne overdracht ({country}, dossier {ref}, bedrag {amt} EUR)\n\nContactpersoon via de {role}: ",
            ],
            "pii_outros": [
                "Dossier {ref} is op {date} gecontroleerd door {dept} bij {org}. Graag een reactie vóór {date2}.",
                "Alle technische controles voor het {topic} zijn afgerond ({n1} items, versie v{ver}, land: {country}).",
            ],
            "dob": ["Geboortedatum: ", "geboren op "],
            "addr": ["Adres: ", "Woonadres: "],
            "bldg": ["Gebouw ", "Huisnummer "],
            "zip": ["Postcode: ", "Postcode "],
            "user": ["Gebruikersnaam: ", "Login: "],
            "pw": ["Wachtwoord: ", "Toegangscode: "],
            "id": ["BSN: ", "Burgerservicenummer: ", "Paspoortnummer: ", "Rijbewijsnummer: "],
            "iban": ["IBAN: ", "Rekeningnummer: "],
            "cc": ["Creditcard: "],
            "tel": ["Telefoon: ", "Mobiel: "],
        }),
    ]
    from faker import Faker
    for locale, kw in specs:
        fake = Faker(locale)
        fake.seed_instance(rng.randint(0, 10**9))
        ctx = lambda: {
            "org": rng.choice(kw["orgs"]),
            "dept": rng.choice(kw["depts"]),
            "role": rng.choice(kw["roles"]),
            "country": rng.choice(kw["countries"]),
            "topic": rng.choice(kw["topics"]),
            "date": f"{rng.randint(1, 28):02d}.{rng.randint(1, 12):02d}.2026" if locale == "de_DE" else f"2026-{rng.randint(1, 12):02d}-{rng.randint(1, 28):02d}",
            "date2": f"{rng.randint(1, 28):02d}.{rng.randint(1, 12):02d}.2026" if locale == "de_DE" else f"2026-{rng.randint(1, 12):02d}-{rng.randint(1, 28):02d}",
            "time": f"{rng.randint(8, 18):02d}:{rng.choice(['00', '15', '30', '45'])}",
            "ver": f"{rng.randint(1, 4)}.{rng.randint(0, 12)}.{rng.randint(0, 9)}",
            "n1": rng.randint(12, 480),
            "amt": f"{rng.randint(120, 9850)},{rng.randint(0, 99):02d}",
            "ref": f"{rng.choice(['INV', 'ORD', 'TIC', 'REF'])}-2026-{rng.randint(1000, 9999)}",
            "port": rng.choice([5432, 6379, 8080, 8443, 9090]),
            "pct": rng.randint(8, 65),
        }
        # Pure negative European prose rows (zero PII)
        for _ in range(n_neg):
            text = rng.choice(kw["neg_templates"]).format(**ctx())
            yield {"source": f"eu_{locale[:2]}_neg", "text": text, "gold": []}
        # Sparser PII embedded inside natural European workplace prose
        for _ in range(n_pii):
            d, c = Doc(), ctx()
            name = fake.name()
            user = fake.user_name()
            email = email_with_tld(fake, rng)
            phone = fake.phone_number()
            street = fake.street_name()
            bldg = fake.building_number()
            postcode = fake.postcode()
            city = fake.city()
            dob_dt = fake.date_of_birth(minimum_age=18, maximum_age=80)
            dob = dob_dt.strftime(rng.choice(["%d.%m.%Y", "%d/%m/%Y", "%Y-%m-%d", "%d-%m-%Y"]))
            pw = alnum(rng.randint(10, 16))
            id_num = rng.choice([f"{rng.randint(100, 999)}-{rng.randint(1000, 9999)}-{rng.randint(10, 99)}",
                                 f"{rng.randint(10**8, 10**10 - 1)}",
                                 f"{''.join(rng.choices('ABCDEFGHJKLMNPQRSTUVWXYZ', k=2))}{rng.randint(1000000, 9999999)}"])
            iban = fake.iban()
            cc = fake.credit_card_number()
            d.add(rng.choice(kw["pii_intros"]).format(**c))
            d.add(name, "private_person")
            if rng.random() < 0.7:
                d.add(" (")
                d.add(email, "private_email")
                d.add(")")
            d.add(".\n\n")
            fields = rng.sample(["dob", "addr", "bldg", "user_pw", "id", "iban", "cc", "tel"], rng.randint(2, 4))
            for fkind in fields:
                if fkind == "dob":
                    d.add(rng.choice(kw["dob"]))
                    d.add(dob, "private_date")
                    d.add("\n")
                elif fkind == "addr":
                    d.add(rng.choice(kw["addr"]))
                    d.add(f"{street} {bldg}", "private_address")
                    d.add(", ")
                    d.add(postcode, "private_address")
                    d.add(" ")
                    d.add(city, "private_address")
                    d.add("\n")
                elif fkind == "bldg":
                    d.add(rng.choice(kw["bldg"]))
                    d.add(bldg, "private_address")
                    d.add(", ")
                    d.add(rng.choice(kw["zip"]))
                    d.add(postcode, "private_address")
                    d.add("\n")
                elif fkind == "user_pw":
                    d.add(rng.choice(kw["user"]))
                    d.add(user, "private_person")
                    d.add(" | ")
                    d.add(rng.choice(kw["pw"]))
                    d.add(pw, "secret")
                    d.add("\n")
                elif fkind == "id":
                    d.add(rng.choice(kw["id"]))
                    d.add(id_num, "account_number")
                    d.add("\n")
                elif fkind == "iban":
                    d.add(rng.choice(kw["iban"]))
                    d.add(iban, "account_number")
                    d.add("\n")
                elif fkind == "cc":
                    d.add(rng.choice(kw["cc"]))
                    d.add(cc, "account_number")
                    d.add("\n")
                else:
                    d.add(rng.choice(kw["tel"]))
                    d.add(phone, "private_phone")
                    d.add("\n")
            d.add("\n" + rng.choice(kw["pii_outros"]).format(**c) + "\n")
            yield {"source": f"eu_{locale[:2]}", "text": d.text(), "gold": d.spans}


def zh_prose_rows(n_pos: int = 800, n_neg: int = 400):
    """Balanced Chinese news-style reports, meeting minutes and engineering notes generated with Faker (zh_CN):
    restores Chinese training share and teaches 2- and 3-character Chinese person names in natural sentence grammar
    beside unlabeled organizations, titles, regions, dates and ordinary nouns."""
    from faker import Faker
    rng = random.Random(67)
    fake = Faker("zh_CN")
    fake.seed_instance(67)

    orgs = ["华星科技有限公司", "云帆数据研究院", "启明软件实验室", "东海信息中心", "远景工程部", "基础架构组",
            "安全合规委员会", "国家超算平台", "清源开源社区", "星河智能集团", "系统研发部", "运维保障中心"]
    roles = ["高级工程师", "项目负责人", "首席研究员", "技术总监", "发言人", "主治医师", "教授", "记者", "产品经理", "架构师", "副主任"]
    regions = ["华东地区", "长三角", "珠三角", "国内", "欧洲", "北美", "亚太区", "全国", "海外"]
    topics = ["分布式存储架构", "数据库迁移方案", "接口性能优化", "模型推理加速", "季度业务复盘", "安全审计报告",
              "版本发布计划", "云端缓存机制", "开源生态建设", "自动化测试流程", "能耗监测系统", "跨区域容灾演练"]
    nouns = ["系统", "版本", "模块", "服务", "接口", "方案", "指标", "流程", "报告", "数据", "配置", "任务", "规范", "标准"]

    def zh_name():
        want3 = rng.random() < 0.72
        for _ in range(12):
            nm = fake.name()
            if (len(nm) == 3) == want3:
                return nm
        return fake.name()

    neg_templates = [
        "{org}在{date}发布了{topic}进展通报。{role}介绍，本阶段共完成{n1}项核心{noun}升级，平均响应耗时下降{pct}%，覆盖{region}主要业务节点。后续将按计划推进v{ver}验收工作。",
        "会议纪要（{date}，{org}）：本次讨论聚焦{topic}与{noun}治理。各小组汇报了过去{n2}周的测试结果，整体通过率达到99.{pct}%。{region}机房将于{date2}实施例行维护，单号{ref}。",
        "{org}联合多方发布了《2026年{topic}白皮书》。报告指出，随着{region}数字化基础设施完善，相关{noun}在生产环境的稳定性提升明显，预计全年节约成本{amt}万元。",
        "变更公告（编号{ref}）：{org}已完成v{ver}版本灰度发布，重点修复了高并发下的队列积压和日志切分问题。涉及配置文件位于/etc/service/config.yaml，监听端口{port}。",
    ]

    def ctx():
        return {
            "org": rng.choice(orgs),
            "org2": rng.choice(orgs),
            "role": rng.choice(roles),
            "role2": rng.choice(roles),
            "region": rng.choice(regions),
            "topic": rng.choice(topics),
            "noun": rng.choice(nouns),
            "date": f"2026年{rng.randint(1, 12)}月{rng.randint(1, 28)}日",
            "date2": f"2026年{rng.randint(1, 12)}月{rng.randint(1, 28)}日",
            "ver": f"{rng.randint(1, 4)}.{rng.randint(0, 9)}.{rng.randint(0, 9)}",
            "n1": rng.randint(8, 120),
            "n2": rng.randint(2, 12),
            "pct": rng.randint(12, 85),
            "amt": rng.randint(50, 800),
            "ref": f"CHG-2026-{rng.randint(1000, 9999)}",
            "port": rng.choice([5432, 6379, 8080, 9000]),
        }

    for _ in range(n_neg):
        yield {"source": "zh_prose_neg", "text": rng.choice(neg_templates).format(**ctx()), "gold": []}

    for _ in range(n_pos):
        d, c = Doc(), ctx()
        kind = rng.randint(0, 4)
        n1, n2, n3 = zh_name(), zh_name(), zh_name()
        if kind == 0:
            d.add(f"本报讯（{c['role']}")
            d.add(n1, "private_person")
            d.add(f"报道）{c['date']}，{c['org']}召开了{c['topic']}专题研讨会。{c['role2']}")
            d.add(n2, "private_person")
            d.add(f"在会上表示，过去{c['n2']}个月内团队共完成{c['n1']}项{c['noun']}改造，{c['region']}核心服务可用率保持在99.9%以上。来自{c['org2']}的")
            d.add(n3, "private_person")
            d.add("也分享了落地经验。")
        elif kind == 1:
            d.add(f"项目周报（{c['date']}，{c['org']}）：本周{c['topic']}由")
            d.add(n1, "private_person")
            d.add("和")
            d.add(n2, "private_person")
            d.add(f"牵头推进，已合入v{c['ver']}分支。值班{c['role']}")
            d.add(n3, "private_person")
            d.add("负责线上回归验证，如有异常请联系 ")
            d.add(email_with_tld(fake, rng), "private_email")
            d.add(" 或致电 ")
            d.add(fake.phone_number(), "private_phone")
            d.add("。")
        elif kind == 2:
            d.add(f"评审记录（单号{c['ref']}）：")
            d.add(n1, "private_person")
            d.add(f"提出的{c['topic']}方案已通过{c['org']}初审。参会人员包括")
            d.add(n1, "private_person")
            d.add("、")
            d.add(n2, "private_person")
            d.add("及")
            d.add(n3, "private_person")
            d.add(f"，会议决定于{c['date2']}前完成全部{c['n1']}个测试用例。")
        elif kind == 3:
            d.add(f"{c['org']}{c['role']}")
            d.add(n1, "private_person")
            d.add(f"昨日接受采访时指出，当前{c['region']}在{c['topic']}领域的投入持续增长，相关{c['noun']}标准预计在{c['date2']}前定稿。")
            d.add(n2, "private_person")
            d.add(f"补充称，{c['org2']}将同步开放测试环境供行业评估。")
        else:
            d.add(f"工单 {c['ref']}（{c['date']}）：用户")
            d.add(n1, "private_person")
            d.add(f"反馈在{c['org']}平台升级v{c['ver']}后出现延迟升高。工程师")
            d.add(n2, "private_person")
            d.add("已定位到端口{port}的连接池参数，回访电话 ".format(**c))
            d.add(fake.phone_number(), "private_phone")
            d.add("，邮箱 ")
            d.add(email_with_tld(fake, rng), "private_email")
            d.add("。")
        yield {"source": "zh_prose", "text": d.text(), "gold": d.spans}


def author_rows(n: int = 600):
    """Package manifests (`Cargo.toml`, `package.json`, `pyproject.toml`) with full names, lone first names and
    one-word maintainer handles labeled as people, beside project teams and orgs left unlabeled."""
    rng = random.Random(72)
    fakes = fakers(rng, ("en_US", "en_GB", "de_DE", "fr_FR", "es_ES", "it_IT", "nl_NL", "zh_CN", "ja_JP"))
    teams = ["The Project Developers", "Acme Contributors", "Core Maintainers", "Platform Team", "Open Source Foundation", "The Rust Project Developers"]
    crate_names = ["fastbuf", "ringlog", "tinyparse", "hexview", "pathnorm", "netprobe", "kvstore", "jsonwalk"]
    syllables = ["bl", "kr", "tr", "sn", "dr", "pl", "gr", "st", "fl", "ch", "br", "cl", "sk", "wr", "pr", "sp"]
    endings = ["uss", "ix", "on", "er", "en", "ar", "ak", "el", "im", "ot", "an", "is", "uk", "ev", "ox", "al"]

    def short_handle():
        return rng.choice(syllables) + rng.choice(endings)

    for _ in range(n):
        d = Doc()
        fmt = rng.randint(0, 2)
        pkg = rng.choice(crate_names) + "-" + rng.choice(["rs", "core", "util", "io"])
        ver = f"{rng.randint(0, 3)}.{rng.randint(0, 20)}.{rng.randint(0, 9)}"
        entries = []
        for _ in range(rng.randint(1, 4)):
            f = rng.choice(fakes)
            kind = rng.randint(0, 5)
            if kind == 0:
                entries.append((f.name(), email_with_tld(f, rng)))
            elif kind == 1:
                entries.append((f.first_name(), None))  # lone first name
            elif kind == 2:
                handle = f.user_name().replace(".", "").replace("_", "")[:12]
                entries.append((handle, email_with_tld(f, rng) if rng.random() < 0.4 else None))
            elif kind == 3:
                entries.append((short_handle(), email_with_tld(f, rng) if rng.random() < 0.3 else None))  # short lowercase handle
            elif kind == 4:
                entries.append((f.name(), None))
            else:
                entries.append((None, rng.choice(teams)))  # non-person team
        if fmt == 0:
            d.add(f'[package]\nname = "{pkg}"\nversion = "{ver}"\nedition = "2024"\nlicense = "MIT OR Apache-2.0"\nauthors = [\n')
            for person, second in entries:
                d.add('  "')
                if person is None:
                    d.add(second)
                elif second is not None:
                    d.add(person, "private_person")
                    d.add(" <")
                    d.add(second, "private_email")
                    d.add(">")
                else:
                    d.add(person, "private_person")
                d.add('",\n')
            d.add("]\n")
        elif fmt == 1:
            d.add(f'{{\n  "name": "{pkg}",\n  "version": "{ver}",\n  "license": "Apache-2.0",\n  "contributors": [\n')
            for idx, (person, second) in enumerate(entries):
                comma = "," if idx + 1 < len(entries) else ""
                d.add('    "')
                if person is None:
                    d.add(second)
                elif second is not None:
                    d.add(person, "private_person")
                    d.add(" <")
                    d.add(second, "private_email")
                    d.add(">")
                else:
                    d.add(person, "private_person")
                d.add(f'"{comma}\n')
            d.add("  ]\n}\n")
        else:
            d.add(f'[project]\nname = "{pkg}"\nversion = "{ver}"\nauthors = [\n')
            for person, second in entries:
                if person is None:
                    d.add(f'  {{name = "{second}"}},\n')
                elif second is not None:
                    d.add('  {name = "')
                    d.add(person, "private_person")
                    d.add('", email = "')
                    d.add(second, "private_email")
                    d.add('"},\n')
                else:
                    d.add('  {name = "')
                    d.add(person, "private_person")
                    d.add('"},\n')
            d.add("]\n")
        yield {"source": "authors", "text": d.text(), "gold": d.spans}


def constructed():
    """data/constructed.jsonl. The Chinese documentation's teacher spans are the Privacy Filter's after holdback's
    rules, without person spans that cannot be names; its gold spans are the planted values."""
    DATA.mkdir(exist_ok=True)
    rows = list(contrast_rows(1500)) + list(agent_rows(2000)) + list(secret_rows(1500)) + list(lock_rows())
    docs = list(zh_docs_rows())
    for r, s in zip(docs, run([r["text"] for r in docs], env=TEACHER)):
        r["teacher"] = [x for x in s["refined"] if not not_a_name(r["text"], x)]
    write(DATA / "constructed.jsonl", rows + docs)


def v3_extra():
    """data/constructed_v3.jsonl: existing data/constructed.jsonl plus messy developer hard negatives, balanced
    synthetic European workplace prose (FR/DE/ES/IT/NL, 1:1 PII and zero-PII), balanced Chinese prose (restoring
    Chinese training share) and manifest author lists (lone first names, short handles and varied email TLDs)."""
    DATA.mkdir(exist_ok=True)
    base = [json.loads(line) for line in open(DATA / "constructed.jsonl")] if (DATA / "constructed.jsonl").exists() else []
    extra = list(messy_dev_rows(1000)) + list(european_rows(250, 250)) + list(zh_prose_rows(800, 400)) + list(author_rows(600))
    write(DATA / "constructed_v3.jsonl", base + extra)


if __name__ == "__main__":
    if os.environ.get("PYTHONHASHSEED") != "0":  # Faker builds some value lists, Italian cities among them, from sets
        os.execve(sys.executable, [sys.executable, *sys.argv], os.environ | {"PYTHONHASHSEED": "0"})
    {"natural": natural, "constructed": constructed, "v3_extra": v3_extra}[sys.argv[1]]()
