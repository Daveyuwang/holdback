//! Structure-aware refinement of detector spans.
//!
//! The detector finds private values but replaces too much in code and agent traffic: whole connection
//! strings, URLs, dates, IDs. Here we (1) protect tokens an agent needs and that identify nobody, cutting
//! them out of detector spans, and (2) add precise spans for secrets the detector misses, replacing only the
//! secret part of a URL, connection string, config line or path. All offsets are byte offsets.
use crate::detect::Span;
use fancy_regex::Regex;
use std::borrow::Cow;
use std::sync::LazyLock;

fn re(p: &str) -> Regex {
    Regex::new(p).expect("valid pattern")
}

fn all(patterns: &[&str]) -> Vec<Regex> {
    patterns.iter().map(|p| re(p)).collect()
}

/// Tokens that are kept. Dates are kept unless they follow a birth keyword, and opaque IDs unless they are
/// assigned to something named like a secret.
static DATES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    all(&[
        r"\b\d{4}-\d{2}-\d{2}(?:[T ]\d{2}:\d{2}(?::\d{2})?(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?)?\b",
        r"\b\d{4}年\d{1,2}月\d{1,2}日",
        r"\b(?:(?:Mon|Tue|Wed|Thu|Fri|Sat|Sun),? )?(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]* {1,2}\d{1,2}(?:,? \d{2}:\d{2}(?::\d{2})?(?: [A-Z]{2,5})?)?(?:,? {1,2}\d{4})?\b",
        r"\b\d{2}/(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)/\d{4}:\d{2}:\d{2}:\d{2}",
    ])
});
static OPAQUE_IDS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    all(&[
        r"(?i)\b(?:[a-z]+_)?[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b", // also local_<uuid>
        // object ids of the Anthropic and OpenAI APIs; they look like tokens and name nothing private
        r"\b(?:toolu|srvtoolu|msg|req|call|fc|rs|resp|run|thread|asst|file|batch|msgbatch|sesn|cse|env)_[A-Za-z0-9]{8,}\b|\bchatcmpl-[A-Za-z0-9]{8,}\b",
        r"\b(?=[0-9a-f]*[a-f])(?=[0-9a-f]*\d)[0-9a-f]{7,40}\b",
        // timestamped run or build ids such as `20261126-085032-a1b2`
        r"\b(?:19|20)\d{6}-\d{6}-[0-9a-zA-Z]{3,12}\b",
        // a colour in CSS or a design file; `#1204` and `#3F4` may be flats
        r"(?:^|[^\w&/#])(#(?:[0-9a-fA-F]{2}){3,4})\b",
        // long unbroken base64 payloads (binary or media data inline in tool output); JWTs, NTLM tokens and secret-named values stay replaced
        r"(?<![A-Za-z0-9+/=_-])(?!eyJ|TlRMTVNT)(?=[A-Za-z0-9+/=_-]*[A-Z])(?=[A-Za-z0-9+/=_-]*[a-z])(?=[A-Za-z0-9+/=_-]*\d)(?:(?=[A-Za-z0-9+/=_-]*[+/=])[A-Za-z0-9+/]{64,}|[A-Za-z0-9+/]{128,})={0,2}(?![A-Za-z0-9+/=_-])",
    ])
});
static STRUCTURE: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    let scoped = r"(@[a-z0-9][a-z0-9._-]*/[a-z0-9][a-z0-9._-]*)";
    let inside = r#"[^{}\n|"']"#;
    let filter = format!(r"(?:\|[ \t]*([A-Za-z_]\w*){inside}*)?");
    all(&[
        r"(?<!\d\.)\b(?!\d{3}\.\d{2}\.\d{4}\b)v?\d+\.\d+\.\d+(?:[-+][\w.]+)?\b(?!\.\d)", // a version; 123.45.6789 is an SSN, 203.0.113.42 is IPv4
        r"\b(?:10|127)(?:\.\d{1,3}){3}\b|\b192\.168(?:\.\d{1,3}){2}\b|\b172\.(?:1[6-9]|2\d|3[01])(?:\.\d{1,3}){2}\b",
        r"\b(?:us|eu|ap|sa|ca|me|af)-(?:north|south|east|west|central|northeast|southeast)-\d\b",
        r"#\d{2,10}\b",
        r"\b(?:usr|acct|cus|ord|req|evt|inv)_[A-Za-z0-9]{3,}\b",
        r#"(?m)(?<=:)\d{2,5}(?=[/"'\s]|$)"#,
        r"\b\d{2,5}:\d{2,5}\b",
        r#""(?:GET|POST|PUT|DELETE|PATCH|HEAD|OPTIONS) [^"\s?]+"#,
        &format!(r#"(?:/Users/|/home/|[A-Za-z]:\\Users\\)[^/\\\s"']+([/\\][^{PATH_END}]+)"#),
        r"(?m)^([dlcbps-][rwxsStT-]{9}[@+.]?\s+\d+)\s+\S+\s+(\S+)\s+(\d+)\s", // ls -l: mode and link count, group, size
        r"(?i)(?<=\bport )\d{2,5}\b",
        // a port named by its key, as `port: 5432`, `"port": 5432`, `DB_PORT=5432`, `PGPORT=5433` or `端口：5432`;
        // `passport` and `report` are other words
        r#"(?i)(?:(?<![a-z])|(?<=\bpg))port["']?[ \t]*[:=][ \t]*["']?(\d{2,5})(?!\d)|端口[ \t：:]{0,2}(\d{2,5})(?!\d)"#,
        r"(?i)\b(?:no-?reply|do-?not-?reply)@[a-z0-9-]+(?:\.[a-z0-9-]+)+\b", // an address nobody reads
        r"\bClaude (?:Code|Opus|Sonnet|Haiku|Fable)\b(?: \d+(?:\.\d+)*)?", // the agent's own name, as in a commit trailer
        r"(?m)^\s*[-*] ([a-z][a-z0-9_-]*):(?= )", // the key of a definition list, as in a list of skills or commands
        // a checksum: hex after a word that says so, as in a lockfile, and the algorithm in front of it
        r"(?i)(?:checksum|sha(?:1|256|384|512)|md5|hash|digest|integrity)\W{1,12}([0-9a-f]{32,128})\b",
        r"(?i)\b(?:sha(?:1|224|256|384|512)|md5):[0-9a-f]{32,128}\b", // uv.lock hashes, image digests
        r"\b[a-z0-9][\w./:-]*@sha256:[0-9a-f]{64}\b", // and the image in front of its digest
        // a Subresource Integrity hash, as npm and yarn lockfiles and HTML integrity attributes write it
        r"\bsha(?:1|256|384|512)-[A-Za-z0-9+/]{27,}={0,2}",
        // a line of a Python wheel's RECORD file: path, hash and size
        r"\bsha(?:1|224|256|384|512)=[A-Za-z0-9_-]{27,}=*",
        r"(?m)^([^,\s][^,\n]*),sha(?:1|224|256|384|512)=[A-Za-z0-9_-]+=*,(\d*)$",
        // a package with its version after @, as Homebrew names formulae (openssl@3); an email has a domain there
        r"\b[a-z0-9][a-z0-9+_.-]*@\d+(?:\.\d+)*\b(?![.@\w])",
        // a published package under a scope of npm, which a lockfile or its version shows: `"@babel/core": "^7.26.0"`,
        // `@types/node@22.1.0`; elsewhere, as in `"@jhalvorsen/notes": "workspace:*"`, the scope may be somebody's login
        &format!(r#"node_modules/{scoped}|["']{scoped}["']:?\s*(?:["'](?:npm:|[\^~<>=*\d])|specifier:|\{{)|(?:^|[\s"'`(/]){scoped}@(?:npm:)?[\^~\d]"#),
        // functions in a template, and the number the first one is given: `{{ randAlphaNum 32 | b64enc | quote }}`
        &format!(r#"\{{\{{-?[ \t]*(?:\$\w+[ \t]*:=[ \t]*)?([A-Za-z]+[ \t]+\d{{1,4}}\b)?{inside}*{filter}{filter}{filter}\}}\}}"#),
        // a size in binary units: `5.0Gi`, `0Bi`; `221B` may be a house and `5GB` the end of a postcode
        r"(?:^|\s)(\d{1,5}(?:\.\d{1,3})?[KMGTPEB]iB?)\b",
        // ASCII character ranges in a raw regular expression, including the leading class of an email pattern.
        r#"\br["']\(?\^\[((?:[A-Za-z0-9]-[A-Za-z0-9]){2,}[_.+\-]*)\]"#,
        // A compiler diagnostic line number.
        r"(?im)^[ \t]*line[ \t]+([0-9]{1,10}):[ \t]+(?:expected|error|warning|note)\b",
        // a path under a system directory; user names live under /Users, /home and FreeBSD's /usr/home
        r#"(?:^|[\s"'=(])(/(?:opt|usr(?!/home/)|etc|dev|Library|Applications|System|nix|bin|sbin)(?:/[^\s"',;]+)+)"#,
        // seconds or milliseconds since 1970 under a key that names a time
        r#"(?i)"[\w-]*(?:time|timestamp|_at)":\s*(\d{9,13})\b"#,
        // a package name in a manifest or lockfile: `name = "x"`, or a line that is only a quoted name
        r#"(?m)^name = "([a-z0-9][a-z0-9_.-]*)""#,
        r#"(?m)^\s*"([a-z0-9][a-z0-9_.-]*)(?: [^"\n]*)?",?$"#,
        // ls -l: a file name without spaces, like the paths that are kept elsewhere
        r"(?m)^[dlcbps-][rwxsStT-]{9}[@+.]?\s+\d+\s+\S+\s+\S+\s+\d+\s+\w{3}\s+\d+\s+[\d:]+\s+(\S+)$",
        // a command at the start of a line, before its first option, or at the start of a substitution: `$(gh auth token)`
        r"(?m)^[ \t]*(?:\$ )?([a-z][a-z_-]+\d{0,2}) --?[a-z]|(\$\([a-z][a-z0-9_-]+)[ )]",
        // the number of a run, a job or a build: `gh run view 12345678901`
        r"(?i)\b(?:run|job|build|pipeline)(?: (?:view|watch|rerun|cancel|download))? #?(\d{6,12})\b",
        // a license named after the word license
        r"(?i)\blicen[sc]e\b[^\n]{0,16}?\b(MIT|ISC|0BSD|Zlib|Unlicense|Apache-2\.0|BSD-[23]-Clause|MPL-2\.0|L?GPL-[23]\.[01](?:-only|-or-later)?)\b",
        // owner/name@ref, as a workflow names an action; an email has a dot after the @ and no slash before it
        r"\b[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+@(?:v?\d+(?:\.\d+)*|[A-Za-z][\w-]*|[0-9a-f]{7,40})\b(?!\.)",
        // inline media or binary data URIs (base64 images, fonts, PDFs, audio, archives)
        r#"(?i)\bdata:(?:image|audio|video|font|application/(?:pdf|octet-stream|wasm|zip|gzip|x-font))[^,\s"']*;base64,[A-Za-z0-9+/=_-]{16,}"#,
        // existing holdback placeholders so the detector never replaces a number or word inside one
        r"\[[A-Z][A-Z_]*_\d+\]",
        // bracketed transcript or log timestamp ranges such as `[12.34-56.78]`
        r"\[(\d{1,4}\.\d{2}-\d{1,4}\.\d{2})\]",
    ])
});
// Names in import statements and decorator paths are code. Stop at the opening parenthesis
// so the detector and credential rules still see every decorator argument.
static SOURCE_NAMES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    let ident = r"[A-Za-z_][A-Za-z_0-9]*";
    let dotted = format!(r"{ident}(?:\.{ident})*");
    let bol = r"(?m)^[ \t]*(?:[0-9]+[ \t]+)?";
    vec![
        re(r"(?im)\bconfigured model is[ \t]+([A-Za-z][A-Za-z0-9_-]{1,31})[.!?][ \t]*\r?$"),
        re(&format!(r"{bol}from[ \t]+\.*({dotted})[ \t]+import\b")),
        re(&format!(r"{bol}import[ \t]+({dotted})(?=[ \t]*(?:[,;#\r]|$)|[ \t]+as[ \t])")),
        re(&format!(r"{bol}@({ident}(?:\.{ident})+)(?=[ \t]*(?:\(|\r?\n[ \t]*(?:(?:async[ \t]+)?def\b|class\b|@)))")),
    ]
});

fn source_names(text: &str) -> Vec<Range> {
    let mut ranges = Vec::new();
    for rx in SOURCE_NAMES.iter() {
        for cap in rx.captures_iter(text).flatten() {
            let m = cap.get(1).unwrap();
            // A long key can also be a valid identifier. Keep it eligible for secret detection.
            if m.as_str().split('.').all(|part| part.len() <= 40 && !(part.len() >= 16 && part.bytes().any(|b| b.is_ascii_digit()))) {
                ranges.push((m.start(), m.end()));
            }
        }
    }
    ranges
}

static CONTEXT_ID: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?:订单|单号|运单|快递|工单|order|tracking|ticket|invoice|ref|#).{0,4}?([A-Z]{1,5}-?\d{2,14}(?:-\d{2,14})*)\b"));
/// An id that the text itself names as a task, job, session or request id.
static NAMED_ID: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?i)\b(?:task|job|shell|run|session|request|trace|span|build|deploy)[ _-]?id\b["':= >]{1,4}([A-Za-z0-9_-]{6,40})|\bwith ID: ([a-z0-9]{6,16})\b"#)
});
static BIRTH: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)(?:dob|d\.o\.b|birth|born|出生|生日|geboren|geburtsdatum|\bgeb\.?|naissance|\bnée?\b|nacimiento|nacid[oa]|nascita|\bnat[oa]\b|geboorte)[^\n]{0,20}$")
});
/// Words before a number that make it private, such as an account number, a PIN or a postcode, rather than a count.
static NUMBER_NAMED: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)account|acct|\ba/c\b|iban|card|routing|\bssn\b|social security|passport|licen[cs]e|member|customer|employee|policy|patient|\bmrn\b|\btax\b|\bbank|banca|bancari|\bswift\b|\bid\b|identification|identity|national|record|medical|health|insurance|serial|device|vehicle|claim|confirmation|booking|reservation|\bpin\b|\bcvv|\bcvc|security code|verification|\botp\b|zip|postal|post ?code|address|building|\bapt\b|apartment|suite|unit|house|floor|room|street|avenue|boulevard|road|lane|p\.o\.|phone|\btel\b|mobile|fax|ext\.?|账号|账户|卡号|身份证|工号|会员|客户|编号|密码|验证码|邮编|电话|手机|地址|nummer|numero|número|numéro|conto|cuenta|compte|konto|rekening|contraseña|passwort|wachtwoord|mot de passe|documento|tarjeta|carta|carte|karte|codice|código|telefon|teléfono|téléphone|adres|indirizzo|dirección|\bcap\b|\bplz\b")
});
static SECRET_NAME: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(?:secret|token|passw|pwd|nonce|salt|credential|key|auth|authorization|authenticate|ntlm|basic)s?\W{1,8}$"));
const SURNAMES: &str = "王李张刘陈杨黄赵吴周徐孙马朱胡郭何高林罗郑梁谢宋唐许韩冯邓曹彭曾肖田董袁潘于蒋蔡余杜叶程苏魏吕丁任沈姚卢姜崔钟谭陆汪范金石廖贾夏韦付方白邹孟熊秦邱江尹薛闫段雷侯龙史陶黎贺顾毛郝龚邵万钱严覃武戴莫孔向汤";
static ZH_SPEAKER: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"(?m)^([{SURNAMES}][\x{{4e00}}-\x{{9fff}}]{{1,2}})[：:]")));

static SECRET_RE: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    all(&[
        r"\bAKIA[0-9A-Z]{16}\b",
        r"\bASIA[0-9A-Z]{16}\b",
        r"\bghp_[A-Za-z0-9]{30,}\b",
        r"\bgithub_pat_[A-Za-z0-9_]{40,}\b",
        r"\bglpat-[A-Za-z0-9_-]{20,}\b",
        r"\bsk-(?:proj-|ant-)?[A-Za-z0-9_-]{20,}\b",
        r"\b[rs]k_live_[A-Za-z0-9]{16,}\b",
        r"(?i)(?<=\bBearer )[A-Za-z0-9._~+/-]{16,}=*",
        r"\bxox[abprs]-[A-Za-z0-9-]{10,}\b",
        r"\bAIza[0-9A-Za-z_-]{35}\b",
        r"\bnpm_[A-Za-z0-9]{30,}\b",
        r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b",
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]+?-----END [A-Z ]*PRIVATE KEY-----",
        r"(?<=hooks\.slack\.com/services/)[A-Za-z0-9/]+",
    ])
});
static URL_CRED: LazyLock<Regex> = LazyLock::new(|| re(r"(?<=://)([^/\s:@]+):([^@\s/]+)@"));
static URL_KEY_AT: LazyLock<Regex> = LazyLock::new(|| re(r"(?<=://)([0-9a-f]{16,})@"));
static QUERY_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)[?&](?:code|token|access_token|refresh_token|id_token|key|api_key|apikey|secret|sig|signature|password|pwd|auth)=([^&\s#]+)")
});
const SECRET_KEY_NAME: &str = r"[A-Za-z0-9_.-]*(?:PASSWORD|PASSWD|PASSPHRASE|PWD|SECRET|(?:(?<![A-Za-z])TOKEN|(?-i:(?<=[a-z])Token|(?<=[A-Z])TOKEN))(?![A-Za-z])|API_?KEY|ACCESS_?KEY|PRIVATE_?KEY|_KEY|AUTH(?![a-z]))[A-Za-z0-9_.-]*";
/// A key name that says its value is a secret, as `API_KEY`, `apiKey` or `auth`.
static SECRET_KEY: LazyLock<Regex> = LazyLock::new(|| re(&format!("(?i)^{SECRET_KEY_NAME}$")));
// Read the key before interpreting the right-hand side. The same text can be a type, a lookup or a literal.
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| re(r#"(?m)(?:^|[ \t,{(])["']?([A-Za-z_][A-Za-z0-9_.-]*)["']?[ \t]*([:=])[ \t]*"#));
static CREDENTIAL_FIELD: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)(?:^|[_.-])(?:pass|password|passphrase|passwd|pwd|secret|token|(?:access|refresh|auth|id)[_-]?token|(?:api|access|private|secret)[_-]?key)$|(?-i:[a-z](?:Token|Password|Secret|ApiKey|PrivateKey))$")
});
static QUOTED: LazyLock<Regex> = LazyLock::new(|| re(r#"^(?:"((?:[^"\\\r\n]|\\.)*)"|'((?:[^'\\\r\n]|\\.)*)')"#));
// Only recognize the lookup itself. A literal following a comma, `or`, `??` or `.unwrap_or`
// is a separate value, even if the environment variable or property is harmless.
static LOOKUP: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?x)^ (?:
        (?:os\.(?:getenv|environ\.get)|getenv|(?:std::)?env::var|System\.getenv|config\.get|get_secret|read_secret)
            \(\s*["'][A-Za-z_][A-Za-z_0-9]*["']\s*[,)]
        | (?:os\.environ|process\.env)\[\s*["'][A-Za-z_][A-Za-z_0-9]*["']\s*\]
        | process\.env\.[A-Za-z_][A-Za-z_0-9]*\b
        | (?:this|self|settings|config)(?:\.[A-Za-z_]+)+ (?=$|[\s;,)\]|?])
        | (?:input|getpass(?:\.getpass)?)\(\s*["'](?:[Pp]assword|[Tt]oken):?\s*["']\s*\)
    )"#)
});
static TYPED_DEFAULT: LazyLock<Regex> = LazyLock::new(|| re(r"^([\w\[\]<>,& \t]+)=[ \t]*(?:\([ \t]*\r?\n[ \t]*)?"));
static MASK: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:\[(?:SECRET|PRIVATE_[A-Z_]+)_\d+\]|\[REDACTED\]|<REDACTED>)$"));
/// A password on a command line: `--password=...`, `mysql -p...` with the password joined to the flag, `redis-cli -a ...`.
static CLI_SECRET: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    let value = r#"(?:"([^"\r\n]+)"|'([^'\r\n]+)'|([^\s"'-][^\s"']*))"#;
    vec![
        re(&format!(r#"(?i)(?:^|[\s"'])--(?:[a-z]+-)?(?:password|passwd)={value}"#)),
        re(&format!(r#"(?m)(?:^|[\s;&|(/])(?:mysql|mysqldump|mysqladmin|mariadb|mariadb-dump)(?=[ \t])[^\n|;&]*?\s-p{value}"#)),
        re(&format!(r#"(?m)(?:^|[\s;&|(/])redis-cli(?=[ \t])[^\n|;&]*?\s-a[ \t]+{value}"#)),
    ]
});
/// The author column of `git blame`, with the date as `--date=short` or the default writes it.
static BLAME_AUTHOR: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?m)^\^?[0-9a-f]{7,40}(?:[ \t]+\S+)?[ \t]+\(([^()\n]+?)[ \t]+\d{4}-\d{2}-\d{2}(?: \d{2}:\d{2}:\d{2} [+-]\d{4})?[ \t]+\d+\)")
});
// Only curl's -u/--user option takes a user:password pair. Preserve the login and any colons in the password.
static CURL: LazyLock<Regex> = LazyLock::new(|| re(r#"(?m)(?:^|[ \t;&|(/])curl[ \t](?:[^\n;&|"']|"[^"\n]*"|'[^'\n]*')*"#));
static CURL_USER: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?:^|[ \t])(?:-u[ \t]*|--user(?:=|[ \t]+))(?:"[^":\r\n]*:([^"\r\n]+)"|'[^':\r\n]*:([^'\r\n]+)'|[^\s:"']*:([^\s"']+))"#)
});
/// Marks that end a path in prose, in Markdown or in a list, Chinese ones included.
const PATH_END: &str = r#"\s"'`<>|,;:，。；：、！？（）《》「」“”‘’…"#;
/// The account that a home folder belongs to. A bracket ends its name too, and a full stop after it ends the sentence.
/// `$USER`, `%USERNAME%`, `<name>` and `{name}` stand for a name, so nothing matches there. A name in Latin letters
/// ends where Chinese text goes on without a space.
static PATH_USER: LazyLock<Regex> = LazyLock::new(|| {
    let (end, han) = (format!(r"/\\()\[\]{{}}*?!&=#{PATH_END}"), r"\x{4e00}-\x{9fff}");
    re(&format!(r"(?:/Users/|/home/|[A-Za-z]:\\Users\\)(?![$%])([^{end}{han}]*[^{end}{han}.]|[{han}][^{end}]*)"))
});
/// What stands before `/home/` when it is a page of an app or a folder of its source: `GET /home/feed`,
/// `http://localhost:3000/home/feed`, `href="/home/feed"`, `router.push('/home/feed')`, `src/pages/home/`.
static NOT_A_HOME: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?ix)(?:
        \b(?:GET|POST|PUT|PATCH|DELETE|HEAD)[ ] | ://(?:localhost|127\.0\.0\.1|0\.0\.0\.0)(?::\d+)?
        | (?:\bhref=|\baction=|Link[ ]to=|\b(?:(?:app|router)\.\w+|navigate|redirect)\()["']
        | (?<![\w.-])(?:\.\.|src|app|ui|api|pages|views|screens|components|features?|modules|sections|layouts|routes|controllers|templates|static|assets|styles|tests?|docs)
    )$"#)
});
/// The owner column of `ls -l`, also with sizes as `ls -lh` writes them.
static LS_OWNER: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^[dlcbps-][rwxsStT-]{9}[@+.]?\s+\d+\s+(\S+)\s+\S+\s+\d[\d.,]*[BKMGTPE]?\s"));
/// Accounts of systems, containers, cloud images and build machines, and the names that documents use for anybody.
const ACCOUNTS: &[&str] = &[
    "root", "daemon", "nobody", "www-data", "admin", "Administrator", "Shared", "Public", "Default", "linuxbrew", "ubuntu", "debian", "centos",
    "fedora", "ec2-user", "azureuser", "pi", "vagrant", "runner", "runneradmin", "circleci", "jenkins", "gitlab-runner", "vscode", "codespace",
    "gitpod", "node", "app", "git", "deploy", "user", "username", "you", "yourname",
];
/// An account of the system or of a build machine, not of a person: `root`, `_spotlight`, a numeric id.
fn system_account(name: &str) -> bool {
    ACCOUNTS.contains(&name) || name.starts_with('_') || name.chars().all(|c| c.is_ascii_digit())
}
static URL: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)\b[a-z][a-z0-9+.-]*://[^\s"'<>]+"#));
static FILE_PATH: LazyLock<Regex> = LazyLock::new(|| re(r#"(?<![\w:/.])~?/(?!/)[^\s"'`<>:]+|\b[A-Za-z]:\\[^\s"'`<>]+"#));
/// Field names sit where values sit, so the detector sometimes tags them. They are never private values.
const FIELD_WORDS: &[&str] = &["name", "email", "phone", "address", "user", "username", "date", "city", "id", "port"];
static CSV_FIELD: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z_][A-Za-z0-9_ -]{0,40}$"));
static EMAIL_IN: LazyLock<Regex> = LazyLock::new(|| re(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+"));
/// Lowercase words joined by - _ or . with no spaces: a build target, a package, a model or a folder name.
static JOINED_WORDS: LazyLock<Regex> = LazyLock::new(|| re(r"^[a-z][a-z0-9]*(?:[-_.][a-z0-9]+)+$"));
/// A word that announces a secret somewhere in the text just before a value ("the password is ...").
/// Excludes plural/compound words such as `max_tokens` and `tokenizer`.
static SECRET_NEAR: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)secret|(?:(?<![A-Za-z])token|(?-i:(?<=[a-z])Token|(?<=[A-Z])TOKEN))(?![A-Za-z])|passw|passphrase|(?<![a-z])pass[ \t]*[:=]|pwd|credential|\bkey\b|\bpin\b")
});
static FILE_NAME: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^[\w().-]+\.(?:toml|lock|rs|md|json|jsonl|ya?ml|txt|py|js|jsx|ts|tsx|sh|cfg|ini|conf|html|css|go|java|rb|c|h|cpp|hpp|sql|xml|csv|log|env|orig|pdf|png|jpe?g|gif|webp|svg|tex|bib|docx|xlsx|pptx|zip|tar|gz|whl|mp3|mp4|wav)$")
});
static PLACEHOLDER_CRED: LazyLock<Regex> = LazyLock::new(|| re(r"^\\?\[[A-Z][A-Z0-9_\[\]*+-]*\\?\]$"));
static FLOAT_NUM: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:0|[1-9]\d{0,5})\.\d{1,20}$"));
/// Numeric timestamps, durations, decimals and ranges mistaken for URLs (`99`, `99.99`, `12.34-56.78`), not
/// multi-dot SSNs (`179.03.7418`), dotted phone numbers or IP addresses (`203.0.113.42`).
static NUMERIC_URL: LazyLock<Regex> = LazyLock::new(|| re(r"^\d{1,5}(?:\.\d{1,4})?(?:-\d{1,5}(?:\.\d{1,4})?)?$"));
/// An IBAN, also in groups of four as it is printed.
static IBAN: LazyLock<Regex> = LazyLock::new(|| re(r"\b[A-Z]{2}\d{2}(?: ?[A-Z0-9]{4}){2,7}(?: ?[A-Z0-9]{1,3})?\b"));
static CONSTANT: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+$"));
/// True for a name such as `aarch64-apple-darwin` or `privacy-filter-q4`: it has a plain word in it and no
/// long part that mixes letters and digits, as a random token would.
fn is_name(value: &str) -> bool {
    let parts: Vec<&str> = value.split(['-', '_', '.']).collect();
    let word = |p: &&str| p.len() >= 3 && p.chars().all(|c| c.is_ascii_lowercase());
    let random = |p: &&str| p.len() >= 8 && p.chars().any(|c| c.is_ascii_digit()) && p.chars().any(|c| c.is_ascii_lowercase());
    JOINED_WORDS.is_match(value).unwrap_or(false) && parts.iter().any(word) && !parts.iter().any(random)
}

/// Where the characters right before `start` begin that hold none of `ends`.
fn since_last(text: &str, start: usize, ends: impl Fn(char) -> bool) -> usize {
    text[..start].char_indices().rev().find(|&(_, c)| ends(c)).map_or(0, |(i, c)| i + c.len_utf8())
}

/// The run of name characters (letters, digits, `-`, `_`, `.`) around a span, without dots or dashes at its ends,
/// and the byte offset where that run starts. Other characters at the span's own ends are not part of it: the run
/// around `=db.example.test` is the host, not `DB_HOST=db.example.test`.
fn enclosing_name(text: &str, start: usize, end: usize) -> (usize, &str) {
    let name_char = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    let span = &text[start..end];
    let lead = span.len() - span.trim_start_matches(|c: char| !name_char(c)).len();
    let tail = span.len() - span.trim_end_matches(|c: char| !name_char(c)).len();
    let (start, end) = if lead + tail < span.len() { (start + lead, end - tail) } else { (start, end) };
    let s = text[..start].char_indices().rev().take_while(|&(_, c)| name_char(c)).last().map_or(start, |(i, _)| i);
    let e = end + text[end..].chars().take_while(|&c| name_char(c)).count();
    let raw = &text[s..e];
    let trimmed = raw.trim_start_matches(['.', '-', '_']);
    let lead = raw.len() - trimmed.len();
    (s + lead, trimmed.trim_end_matches(['.', '-', '_']))
}

/// The key that the value at byte offset `at` is assigned to: `API_KEY` in `API_KEY=value`, `apiKey` in `apiKey = "value"`.
fn key_before(text: &str, at: usize) -> &str {
    let head = text[..at].trim_end_matches([' ', '\t', '=', ':', '"', '\'']);
    let from = head.char_indices().rev().take_while(|&(_, c)| c.is_ascii_alphanumeric() || "-_.".contains(c)).last().map_or(head.len(), |(i, _)| i);
    &head[from..]
}

/// The whitespace-delimited token around a span, trimmed of outer punctuation, when it names a file (including CJK names).
fn in_file_name(text: &str, start: usize, end: usize) -> bool {
    let from = since_last(text, start, |c| c.is_whitespace() || matches!(c, '/' | '\\' | ':' | '"' | '\'' | '`' | ',' | ';'));
    let to = text[end..].find(|c: char| c.is_whitespace() || matches!(c, '/' | '\\' | '"' | '\'' | '`' | ',' | ';')).map_or(text.len(), |i| end + i);
    let tok = text[from..to].trim_matches(['(', ')', '[', ']', '<', '>', '{', '}']);
    !tok.contains('@') && FILE_NAME.is_match(tok).unwrap_or(false)
}

/// The agents themselves and tools they call. Alone, the name is the assistant; "Claude Dubois" is still a person.
const AGENT_NAMES: &[&str] = &["claude", "codex", "bash", "glob", "grep"];

/// `start..end` with the letters, digits and underscores right around it: `PathBuf` for a tag on `Buf`.
fn word_around(text: &str, start: usize, end: usize) -> &str {
    let part = |c: &char| c.is_alphanumeric() || *c == '_';
    let before: usize = text[..start].chars().rev().take_while(part).map(char::len_utf8).sum();
    let after: usize = text[end..].chars().take_while(part).map(char::len_utf8).sum();
    &text[start - before..end + after]
}

/// The name of the command-line option a span lies in, without its dashes: `belnstuv` for `bel` in
/// `usage: cat [-belnstuv]`. The value after `=` is not part of the name: `--author=maria` keeps `maria` a candidate.
fn option_name(text: &str, start: usize, end: usize) -> Option<&str> {
    if text[start..end].contains(char::is_whitespace) {
        return None;
    }
    let from = since_last(text, start, char::is_whitespace);
    let to = text[end..].find(char::is_whitespace).map_or(text.len(), |i| end + i);
    let token = text[from..to].trim_start_matches(['[', '(', '"', '\'', '`']);
    let name = &token[..token.find('=').unwrap_or(token.len())];
    let bare = name.trim_start_matches('-').trim_end_matches([']', ')', '"', '\'', '`', ',', ';']);
    let in_name = end <= to - token.len() + name.len();
    (name.starts_with('-') && bare.starts_with(|c: char| c.is_ascii_alphabetic()) && in_name).then_some(bare)
}
/// `plugin:skill`, `image:tag`, `package:target`: lowercase names joined by a colon, with a hyphen or underscore
/// somewhere. A person found inside one is an identifier, unless a field name comes before the colon (`user:`).
static NAMESPACED: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?<![\w@./:-])(?=[a-z0-9:]*[-_])([a-z0-9]+(?:[-_][a-z0-9]+)*):[a-z0-9]+(?:[-_][a-z0-9]+)*(?![\w@/-])"));
/// Ordinary words that stand beside a count in reports and logs, without the `s` or `es` of a plural. Any other word
/// there may be a name, as in `maria 34` or in `22 mkowalczyk` from `uniq -c`.
const COUNT_WORDS: &str = "of held kept left used unused free total passed skipped failed ignored filtered measured added removed changed \
    unchanged modified updated deleted created moved renamed copied merged opened closed resolved blocked dropped \
    queued started finished completed cancelled aborted retried cached loaded saved written read sent received found \
    hidden shown seen lost cut pending running waiting ready done active idle open missing extra new old stale late \
    early small large wide narrow low high light dark first last right top bottom min max mean sum count size width \
    height length offset index depth rank score limit overflow row line page file test case item entry entri record \
    error warning failure step epoch batch chunk tokens word char byte block node pod port slot thread worker queue \
    job task run attempt retry retri request response commit branch issue event message frame layer shard level \
    column cell field match hit miss sample seed fold group bin split version release day hour minute second parsed \
    indexed linked mapped matched expected actual requested accepted rejected denied allowed assigned installed \
    uploaded downloaded processed compiled executed covered labeled labelled unlabeled replaced restored detected \
    leaked reviewed approved untouched partial full unique duplicate distinct empty other average valid invalid \
    stable flaky slow fast broken stuck spare planned shipped tried staged pushed pulled synced pinned trimmed \
    clipped nested sorted grouped joined mixed";
/// Words and their counts and nothing else but the level of a log line: `held 22`, `14 of 96 failed`, `INFO kept 3/12`.
static COUNTS: LazyLock<Regex> = LazyLock::new(|| {
    let (word, count) = (r"[a-z]{2,20}", r"\d{1,6}(?:(?: of |/)\d{1,6})?");
    let part = format!(r"(?:{word}(?:: ?|=| ){count}|{word} \({count}\)|{count} {word})");
    re(&format!(r"^(?:(?:TRACE|DEBUG|INFO|WARN|ERROR) +)?{part}(?:, {part})*$"))
});
/// Words that make a word or a number beside them private: a login, a contact, a passcode, a year of birth.
static PERSON_NAMED: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)user|login|author|owner|contact|person|people|client|guest|staff|nick|full_?name|first_?name|last_?name|\b(?:(?:pass)?code|pass|cell|born|dob|age|badge|locker|plate|(?:po)?box|salary|balance|cp)\b")
});
static HAS_CJK: LazyLock<Regex> = LazyLock::new(|| re(r"[\x{4e00}-\x{9fff}]"));
static HAS_ALNUM: LazyLock<Regex> = LazyLock::new(|| re(r"[A-Za-z0-9]"));
const STRIP: &[char] = &[' ', '\t', '\n', ':', '@', '/', '=', ',', ';', '.', '\'', '"', '(', ')', '[', ']', '<', '>', '#', '-', '_'];

type Range = (usize, usize);

/// The first group of a match that took part: the value, where a rule has one group per way to quote it.
fn value_of<'t>(c: &fancy_regex::Captures<'t, str>) -> fancy_regex::Match<'t> {
    (1..c.len()).find_map(|g| c.get(g)).expect("a value group")
}

fn group_spans(rx: &Regex, text: &str, group: usize, label: &str, out: &mut Vec<Span>) {
    for c in rx.captures_iter(text).flatten() {
        if let Some(m) = c.get(group) {
            out.push(Span { start: m.start(), end: m.end(), label: label.to_string() });
        }
    }
}

/// Type names that a field named like a secret is declared with in code.
const TYPE_WORDS: &[&str] = &[
    "String", "string", "str", "bool", "boolean", "number", "int", "integer", "float", "double", "char", "bytes", "Bytes", "i8", "i16", "i32",
    "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32", "f64", "Option", "Optional", "Vec", "Box", "Arc", "Rc", "Cow",
    "SecretStr", "SecretString", "SecretBytes", "Secret", "Zeroizing", "PathBuf", "Path", "Uuid", "UUID", "static", "Any", "any", "unknown",
    "object", "None",
];

/// A variable that a template, a shell or a format string fills in: `${DB_PASSWORD}`, `$TOKEN`, `{secret}`,
/// `{{ api_key }}`, `${{ secrets.TOKEN }}`, `{{ .Values.token | quote }}`. A default after it, as in
/// `${DB_PASSWORD:-...}`, is a value and does not match, and neither does a value that only starts with `$`, as
/// `$uperS3cret` in a dotenv file.
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    let name = r"([A-Za-z_][A-Za-z0-9_.]*)";
    re(&format!(
        r"^(?:\$?\{{\{{[ \t]*\.?([A-Za-z_][A-Za-z0-9_.-]*)(?:[ \t]*\|{{1,2}}[ \t]*[A-Za-z_.][A-Za-z0-9_.-]*)*[ \t]*\}}\}}|\$?\{{[ \t]*{name}[ \t]*\}}|\$([A-Z_][A-Z0-9_]*))$"
    ))
});

/// Whether `start..end`, with the braces and `$` right around it, names a variable instead of holding a value. A
/// name that mixes letters and digits like a random token (`{k7Qz9fPw2}`) may be a value in braces.
fn reference(text: &str, start: usize, end: usize) -> bool {
    let before = text[..start].len() - text[..start].trim_end_matches(['$', '{', ' ']).len();
    let after = text[end..].len() - text[end..].trim_start_matches(['}', ' ']).len();
    let token = text[start - before.min(3)..end + after.min(3)].trim();
    let Ok(Some(c)) = REFERENCE.captures(token) else { return false };
    let name = value_of(&c).as_str();
    // An environment variable name is words joined by underscores. A name with digits and no underscore, or a long
    // one that mixes digits with lowercase letters, reads as a value, so it stays replaced.
    let digits = name.contains(|c: char| c.is_ascii_digit());
    let random = digits && (!name.contains('_') || (name.len() >= 8 && name.contains(|c: char| c.is_ascii_lowercase())));
    token.matches('{').count() == token.matches('}').count() && !random
}

/// An unquoted right-hand side that is code and holds no value itself: a call, a lookup by key, a function, a shell
/// command, a string with variables in it, a template expression, `<your token>`. `Xy7(kL9)mn` goes on after its
/// bracket as no call does, so it stays a value.
static CODE: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?xm)\A(?:
        \$\([^\r\n]+\) | `[^`\r\n]*\$\{[^`\r\n]*`
        | ((?:(?:await|new)[ ])?[A-Za-z_$][\w$]*(?:(?:\?\.|\.|::)[A-Za-z_$][\w$]*)*)
            (?:\((?:[(\[{\ \t]*\r?$|[^\r\n]*\)(?=$|[\s;,.)\]\[?]))|\[[^\]\r\n]+\](?=$|[\s;,.)\]!?(]))
        | \([\w,\ \t]*\)[ ]*(?:=>|->|\{)
        | \$?\{\{[^{}\r\n]*\}\} | \$\{[A-Za-z_]\w*:?\?[^}\r\n]*\} | <[A-Za-z][A-Za-z\ _-]*>
    )"#)
});
/// Names joined by dots, none with a digit: `var.db_password`, `req.body.token`.
static MEMBER: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z_$]+(?:\.[A-Za-z_$]+)+$"));

/// If an unquoted right-hand side is code, the length of the name it starts with: `jwt.encode` in a call, or the whole of
/// a variable, which may have the name of its field, as in `self.token = token`.
fn code_name(field: &str, rhs: &str, value: &str, dotenv: bool) -> Option<usize> {
    let name = value.trim_end_matches([';', ')', '}', ']']);
    if field.rsplit('.').next() == Some(name) || (MEMBER.is_match(name).unwrap_or(false) && SECRET_KEY.is_match(name).unwrap_or(false)) {
        return Some(name.len());
    }
    let code = CODE.captures(rhs).ok().flatten().filter(|c| !dotenv || c.get(1).is_none())?;
    // a name with a digit in it is left to the detector
    Some(code.get(1).filter(|m| !m.as_str().contains(|c: char| c.is_ascii_digit())).map_or(0, |m| m.end()))
}

/// A key that says where a secret is or what kind it is, or the key of a table, a queue or a cache: `token_type: bearer`,
/// `secret_name = "app-db"`, `AUTH_HEADER=X-Api-Key`, `sort_key: createdAt`. A user name is still one.
static DESCRIBES: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?x)
        (?i:[_.-](?:header|env|var|field|param|prefix|type|kind|provider|method|mode|scheme|url|uri|endpoint|route|path|file|dir)$)
        | [a-z](?:Header|Env|Var|Field|Param|Prefix|Type|Kind|Provider|Method|Mode|Scheme|Url|URL|Uri|URI|Endpoint|Route|Path|File|Dir)$
        | (?i:(?<!user)[_.-]name$) | (?<!ser)Name$
        | (?i:(?:^|[_.-])(?:primary|foreign|sort|partition|hash|range|routing|cache|group|index)_?key$)")
});
/// A name, a path or an address without a random part: `X-Auth-Token`, `/oauth/token`, `https://auth.example.com/v1/token`.
static PLAIN: LazyLock<Regex> = LazyLock::new(|| re(r"^(?!.*[A-Za-z]{25})(?:https?://[\w.-]+(?::\d{2,5})?)?(?:/v\d|[A-Za-z_./: -])+$"));
/// What stands where a secret goes: `auth: required`, `id-token: write`, `API_KEY=your-api-key`, `<your token>`, or a
/// shell command that reads it, but not one that is given it to print.
static STAND_IN: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)^(?:required|optional|enabled|disabled|none|read|write|your[-_][a-z_-]+|<[a-z][a-z _-]*>|\$\((?!\s*(?:echo|printf)\b)[^\r\n]+\))$")
});
/// Not a value: `)` after the last argument of a call, `{}`, `...`, `~`, or the mark in front of a block of YAML.
static SYNTAX: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:[(){}\[\]]{1,2}|\.{3}|[~?\\]|[|>][+-]?)$"));
/// What stands before a value that has the next line to itself: `(` or `\`, or `|` and `>` in YAML. A block of YAML with
/// more than one word in its first line is a text.
static NEXT_LINE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:[(\\][ \t]*\r?\n[ \t]*|[|>][+-]?[ \t]*\r?\n[ \t]+(?=\S+[ \t]*(?:\r?\n|$)))"));
/// A key that counts or measures: `token_count`, `access_token_ttl`, `passwordMinLength`.
static MEASURES: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i:[_.-](?:count|limit|budget|usage|size|length|ttl|lifetime|timeout|expires_in)$)|[a-z](?:Count|Limit|Budget|Usage|Size|Length|Ttl|TTL|Lifetime|Timeout|ExpiresIn)$"));

/// Whether `value` is only a type, as in `api_key: String,`, `token: Option<String>` or `apiKey: string;`: a secret
/// in no context, and a word that would be replaced all over the code once it is a known value.
fn type_name(value: &str) -> bool {
    let mut words = value.split(|c: char| "<>[]&,;'() ".contains(c)).filter(|w| !w.is_empty()).peekable();
    words.peek().is_some() && words.all(|w| TYPE_WORDS.contains(&w))
}

/// A field that holds a credential, distinct from fields such as max_tokens or token_type.
fn credential_field(key: &str) -> bool {
    CREDENTIAL_FIELD.is_match(key).unwrap_or(false)
}

fn token_value(value: &str) -> bool {
    // The plural "tokens" can also describe syntax. Require more evidence for that field.
    value.len() >= 12 && value.contains(|c: char| c.is_ascii_digit())
}

fn hex_parameter(value: &str) -> bool {
    value.len() >= 16 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Tool arguments arrive as separate keys and values. Apply the same evidence as a quoted assignment,
/// without ever treating the bare value as a secret in other messages or sessions.
pub fn credential_argument(field: &str, value: &str) -> bool {
    !value.trim().is_empty()
        && (credential_field(field)
            || (field.eq_ignore_ascii_case("tokens") && token_value(value))
            || ((field.eq_ignore_ascii_case("nonce") || field.eq_ignore_ascii_case("salt")) && hex_parameter(value)))
        && !reference(value, 0, value.len())
}

fn literal(out: &mut Vec<Span>, text: &str, start: usize, end: usize) {
    if start < end && !reference(text, start, end) {
        out.push(Span { start, end, label: "secret".into() });
    }
}

fn fallback(tail: &str, argument: bool) -> Option<&str> {
    let tail = tail.trim_start();
    let value = if argument {
        tail.strip_prefix("default").and_then(|s| s.trim_start().strip_prefix('=')).unwrap_or(tail)
    } else {
        tail.strip_prefix("or ").or_else(|| tail.strip_prefix("||")).or_else(|| tail.strip_prefix("??"))
            .or_else(|| tail.strip_prefix(".unwrap_or("))?
    };
    Some(value.trim_start())
}

fn credential_list(text: &str, mut rest: &str, plural: bool, out: &mut Vec<Span>) {
    loop {
        rest = rest.trim_start();
        let off = text.len() - rest.len();
        if let Ok(Some(item)) = QUOTED.captures(rest) {
            let m = value_of(&item);
            if !plural || token_value(m.as_str()) {
                literal(out, text, off + m.start(), off + m.end());
            }
            rest = &rest[item.get(0).unwrap().end()..];
        } else {
            // A YAML flow sequence can also contain bare tokens. Do not swallow a nested object.
            let Some(stop) = rest.find([',', ']', '\r', '\n']) else { return };
            let value = rest[..stop].trim_end();
            if value.is_empty() || value.contains(['{', '[', ':', '"', '\'']) {
                return;
            }
            if token_value(value) {
                literal(out, text, off, off + value.len());
            }
            rest = &rest[stop..];
        }
        let Some(next) = rest.trim_start().strip_prefix(',') else { return };
        rest = next;
    }
}

/// A named credential can contain a short string or an opaque ID that would normally be kept. Preserve
/// the syntax around the literal, including the quotes, so a tool can still edit the neighbouring field.
fn assignments(text: &str, out: &mut Vec<Span>, holes: &mut Vec<Range>) {
    for c in ASSIGNMENT.captures_iter(text).flatten() {
        let key = c.get(1).unwrap();
        let field = key.as_str();
        let credential = credential_field(field);
        let nonce = field.eq_ignore_ascii_case("nonce") || field.eq_ignore_ascii_case("salt");
        let plural = field.eq_ignore_ascii_case("tokens");
        let head = &text[..key.start()];
        let quoted_key = head.ends_with(['"', '\'']);
        let prefix = head.trim_end_matches(['"', '\'', ' ', '\t']);
        let prefix = prefix.strip_suffix("export").unwrap_or(prefix).trim_end_matches([' ', '\t']);
        let config = prefix.is_empty() || prefix.ends_with('\n');
        if !credential && !nonce && !plural && !((config || quoted_key) && SECRET_KEY.is_match(field).unwrap_or(false)) {
            continue;
        }
        let colon = c.get(2).unwrap().as_str() == ":";
        let mut rhs = &text[c.get(0).unwrap().end()..];
        if let Ok(Some(mark)) = NEXT_LINE.find(rhs) && (colon || !rhs.starts_with(['|', '>'])) {
            rhs = &rhs[mark.end()..];
        }
        if rhs.starts_with(['=', ':', '>']) || (field.eq_ignore_ascii_case("pass") && !config && !quoted_key) {
            continue;
        }
        if rhs.starts_with(['\r', '\n']) {
            let next = rhs.trim_start();
            // An empty assignment must not take the next field as its value.
            if next.is_empty() || ASSIGNMENT.find(next).ok().flatten().is_some_and(|m| m.start() == 0) {
                continue;
            }
            rhs = next;
        }
        // The length is checked here, because `{1,64}` in the pattern would cost 5 MB for its tables.
        if colon && let Ok(Some(cap)) = TYPED_DEFAULT.captures(rhs) && cap[1].chars().count() <= 64 && type_name(&cap[1]) {
            rhs = &rhs[cap.get(0).unwrap().end()..];
        }
        if let Ok(Some(read)) = LOOKUP.find(rhs) {
            let end = text.len() - rhs.len() + read.end();
            holes.push((key.start(), end));
            let Some(default) = fallback(&text[end..], read.as_str().ends_with(',')) else { continue };
            rhs = default;
        }
        // the prefix of a string in Python or Rust: `b"..."`, `rb'...'`, `f"..."`
        let prefix = rhs.bytes().take(2).take_while(|b| b"bfruBFRU".contains(b)).count();
        let prefix = if rhs[prefix..].starts_with(['"', '\'']) { prefix } else { 0 };
        let format = rhs[..prefix].contains(['f', 'F']);
        rhs = &rhs[prefix..];
        let mut start = text.len() - rhs.len();
        if let Some(rest) = rhs.strip_prefix('[') && (credential || plural) {
            if let Some(end) = rhs.find(']') && MASK.is_match(&rhs[..=end]).unwrap_or(false) {
                holes.push((key.start(), start + end + 1));
            } else {
                credential_list(text, rest, plural, out);
            }
            continue;
        }
        if plural {
            continue;
        }
        let value = if let Ok(Some(cap)) = QUOTED.captures(rhs) {
            let m = value_of(&cap);
            start += m.start();
            m.as_str()
        } else if config && !nonce {
            // Even a truncated quoted config line can contain a credential.
            let bare = rhs.strip_prefix(['"', '\'']).unwrap_or(rhs);
            start = text.len() - bare.len();
            let value = bare.split(|c: char| c.is_whitespace() || "\"'#,".contains(c)).next().unwrap_or("");
            if (colon && type_name(value)) || matches!(value, "{" | "None" | "null" | "true" | "false") {
                continue;
            }
            // `KEY=value` without a space is a dotenv file or a shell: nothing is called there, so `Summer(2024)` is a value
            let dotenv = c.get(0).unwrap().end() == key.end() + 1 && !colon && (head.is_empty() || head.ends_with('\n') || head.ends_with("export "));
            if let Some(name) = code_name(field, bare, value, dotenv) {
                holes.push((key.start(), start + name));
                continue;
            }
            value
        } else {
            continue;
        };
        if format && value.contains('{') {
            continue; // a variable goes in there
        }
        if MASK.is_match(value).unwrap_or(false)
            || (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) && MEASURES.is_match(field).unwrap_or(false))
        {
            holes.push((key.start(), start + value.len()));
            continue;
        }
        if (nonce && !hex_parameter(value)) || (!credential && value.chars().count() < 6) {
            continue;
        }
        holes.push((key.start(), start));
        let lower = field.to_ascii_lowercase();
        if (DESCRIBES.is_match(field).unwrap_or(false) && PLAIN.is_match(value).unwrap_or(false))
            || STAND_IN.is_match(value).unwrap_or(false)
            || SYNTAX.is_match(value).unwrap_or(false)
            // Keep explicit path syntax eligible for the normal detector and home-directory rules. A shell sets `PWD`,
            // `OLDPWD` and `SSH_AUTH_SOCK` itself.
            || ((["_file", "_path", "_dir", "_sock"].iter().any(|end| lower.ends_with(end)) || matches!(field, "PWD" | "OLDPWD"))
                && value.starts_with(['/', '~']))
        {
            continue;
        }
        literal(out, text, start, start + value.len());
    }
}

fn rule_spans(text: &str, holes: &mut Vec<Range>) -> Vec<Span> {
    let mut out = vec![];
    for rx in SECRET_RE.iter() {
        group_spans(rx, text, 0, "secret", &mut out);
    }
    for c in URL_CRED.captures_iter(text).flatten() {
        if let Some(m) = c.get(2)
            && !PLACEHOLDER_CRED.is_match(m.as_str()).unwrap_or(false)
        {
            out.push(Span { start: m.start(), end: m.end(), label: "secret".into() });
        }
    }
    group_spans(&URL_KEY_AT, text, 1, "secret", &mut out);
    assignments(text, &mut out, holes);
    for cmd in CURL.find_iter(text).flatten() {
        for cap in CURL_USER.captures_iter(cmd.as_str()).flatten() {
            let m = value_of(&cap);
            literal(&mut out, text, cmd.start() + m.start(), cmd.start() + m.end());
        }
    }
    for rx in std::iter::once(&*QUERY_SECRET).chain(CLI_SECRET.iter()) {
        for c in rx.captures_iter(text).flatten() {
            let m = value_of(&c);
            literal(&mut out, text, m.start(), m.end());
        }
    }
    for c in BLAME_AUTHOR.captures_iter(text).flatten() {
        let m = c.get(1).unwrap();
        if m.as_str() != "Not Committed Yet" {
            out.push(Span { start: m.start(), end: m.end(), label: "private_person".into() });
        }
    }
    // a login name, in a home folder or as the owner in `ls -l`, which the detector finds in some listings only
    for rx in [&*PATH_USER, &*LS_OWNER] {
        for c in rx.captures_iter(text).flatten() {
            let (whole, m) = (c.get(0).unwrap(), c.get(1).unwrap());
            if ACCOUNTS.contains(&m.as_str()) {
                holes.push((whole.start(), whole.end()));
            } else if !system_account(m.as_str()) && !NOT_A_HOME.is_match(chars_before(text, whole.start(), 32)).unwrap_or(false) {
                out.push(Span { start: m.start(), end: m.end(), label: "private_person".into() });
            }
        }
    }
    group_spans(&ZH_SPEAKER, text, 1, "private_person", &mut out);
    out
}

static MEDIA_DATA_URI: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?i)\bdata:(?:image|audio|video|font|application/(?:pdf|octet-stream|wasm|zip|gzip|x-font))[^,\s"']*;base64,[A-Za-z0-9+/=_-]{16,}"#)
});
static LONG_BASE64_BLOB: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?<![A-Za-z0-9+/=_-])(?!eyJ|TlRMTVNT)(?=[A-Za-z0-9+/=_-]*[A-Z])(?=[A-Za-z0-9+/=_-]*[a-z])(?=[A-Za-z0-9+/=_-]*\d)[A-Za-z0-9+/]{256,}={0,2}(?![A-Za-z0-9+/=_-])")
});

/// Non-prose binary blobs (inline media data URIs and >=256-char raw base64 payloads not named as secrets) that can
/// be bypassed before running the neural detector so large encoded payloads do not burn CPU or evict the window cache.
pub fn skippable_blobs(text: &str) -> Vec<(usize, usize)> {
    if text.len() < 256 && !text.contains(";base64,") {
        return vec![];
    }
    let mut ranges: Vec<(usize, usize)> = vec![];
    for m in MEDIA_DATA_URI.find_iter(text).flatten() {
        if m.end() - m.start() >= 64 {
            ranges.push((m.start(), m.end()));
        }
    }
    if text.len() >= 256 {
        for m in LONG_BASE64_BLOB.find_iter(text).flatten() {
            if !SECRET_NAME.is_match(chars_before(text, m.start(), 24)).unwrap_or(false) {
                ranges.push((m.start(), m.end()));
            }
        }
    }
    if ranges.is_empty() {
        return ranges;
    }
    let rules = rule_spans(text, &mut vec![]);
    ranges.retain(|&(s, e)| !rules.iter().any(|r| r.start < e && s < r.end));
    ranges.sort();
    let mut merged: Vec<(usize, usize)> = vec![];
    for (s, e) in ranges {
        match merged.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(e),
            _ => merged.push((s, e)),
        }
    }
    merged
}

/// Runs `detector` on each text without its large inline binary/base64 blobs.
pub fn detect_prose(detector: &mut crate::detect::Detector, texts: &[&str]) -> anyhow::Result<Vec<Vec<Span>>> {
    let prose: Vec<Prose> = texts.iter().map(|text| Prose::of(text)).collect();
    let found = detector.detect_all(&prose.iter().map(|prose| prose.text.as_ref()).collect::<Vec<_>>())?;
    Ok(texts.iter().zip(&prose).zip(found).map(|((text, prose), spans)| prose.back(text, spans)).collect())
}

/// A text with two spaces for each large blob.
struct Prose<'a> {
    text: Cow<'a, str>,
    /// Where each part between the blobs starts, here and in the original. Empty when there is no blob.
    starts: Vec<(usize, usize)>,
}

impl<'a> Prose<'a> {
    fn of(original: &'a str) -> Self {
        let blobs = skippable_blobs(original);
        if blobs.is_empty() {
            return Self { text: original.into(), starts: vec![] };
        }
        let (mut text, mut starts, mut at) = (String::with_capacity(original.len().min(4096)), vec![], 0);
        for (start, end) in blobs {
            starts.push((text.len(), at));
            text.push_str(&original[at..start]);
            text.push_str("  ");
            at = end;
        }
        starts.push((text.len(), at));
        text.push_str(&original[at..]);
        Self { text: text.into(), starts }
    }

    /// The spans at their places in the original.
    fn back(&self, original: &str, mut spans: Vec<Span>) -> Vec<Span> {
        if self.starts.is_empty() {
            return spans;
        }
        let place = |at: usize| {
            let (here, there) = self.starts[self.starts.partition_point(|&(here, _)| here <= at).saturating_sub(1)];
            (there + (at - here)).min(original.len())
        };
        for sp in &mut spans {
            (sp.start, sp.end) = (place(sp.start), place(sp.end));
        }
        spans.retain(|sp| sp.end > sp.start && original.is_char_boundary(sp.start) && original.is_char_boundary(sp.end));
        spans
    }
}

/// High-confidence structural secrets (known key prefixes, private keys, JWTs, URL credentials, secret assignments).
/// Used where NER cannot rewrite text in place, such as guarding user prompts in hook mode.
pub fn high_confidence_secrets(text: &str) -> Vec<Span> {
    let mut out: Vec<Span> = rule_spans(text, &mut vec![]).into_iter().filter(|sp| sp.label == "secret").collect();
    out.sort();
    let mut merged: Vec<Span> = vec![];
    for sp in out {
        match merged.last_mut() {
            Some(last) if sp.start < last.end => last.end = last.end.max(sp.end),
            _ => merged.push(sp),
        }
    }
    merged
}

/// The 24 characters before byte offset `at`.
fn chars_before(text: &str, at: usize, n: usize) -> &str {
    let head = &text[..at];
    let start = head.char_indices().rev().nth(n - 1).map(|(i, _)| i).unwrap_or(0);
    &head[start..]
}

fn protected(text: &str, rules: &[Span], mut out: Vec<Range>) -> Vec<Range> {
    for (patterns, unless_after) in [(&*DATES, Some(&*BIRTH)), (&*OPAQUE_IDS, Some(&*SECRET_NAME)), (&*STRUCTURE, None)] {
        for rx in patterns {
            let groups = if rx.captures_len() > 1 { 1..rx.captures_len() } else { 0..1 };
            for c in rx.captures_iter(text).flatten() {
                for m in groups.clone().filter_map(|g| c.get(g)) {
                    if !unless_after.is_some_and(|u| u.is_match(chars_before(text, m.start(), 24)).unwrap_or(false)) {
                        out.push((m.start(), m.end()));
                    }
                }
            }
        }
    }
    for c in CONTEXT_ID.captures_iter(text).flatten().chain(NAMED_ID.captures_iter(text).flatten()) {
        let m = c.get(1).or_else(|| c.get(2)).unwrap();
        out.push((m.start(), m.end()));
    }
    // the header of a CSV, such as `name,email,plan`: the first line of a block of lines with the same number of
    // commas, made of field names, one of them a word like name or email
    let lines: Vec<(usize, &str)> = text.split_inclusive('\n').scan(0, |at, l| Some((std::mem::replace(at, *at + l.len()), l.trim_end_matches(['\n', '\r'])))).collect();
    for (i, &(at, line)) in lines.iter().enumerate() {
        let commas = line.matches(',').count();
        let field = |cell: &str| cell.to_ascii_lowercase().split(['_', ' ', '-']).any(|w| FIELD_WORDS.contains(&w));
        if commas > 0
            && (i == 0 || !lines[i - 1].1.contains(','))
            && lines.get(i + 1).is_some_and(|&(_, next)| next.matches(',').count() == commas)
            && line.split(',').all(|c| CSV_FIELD.is_match(c.trim()).unwrap_or(false))
            && line.split(',').any(field)
        {
            out.push((at, at + line.len()));
        }
    }
    for m in URL.find_iter(text).flatten() {
        let (url, base) = (m.as_str(), m.start());
        let scheme_end = url.find("://").unwrap() + 3;
        let cred_end = URL_CRED.find(url).ok().flatten().or_else(|| URL_KEY_AT.find(url).ok().flatten()).map(|c| c.end());
        let host_start = cred_end.unwrap_or(scheme_end);
        let q = url.find('?').unwrap_or(url.len());
        out.push((base, base + scheme_end));
        out.push((base + host_start, base + q));
    }
    out.retain(|&(s, e)| !rules.iter().any(|r| r.start < e && s < r.end));
    out
}

/// The whole run of digits around an account number that is only a piece of it, or the whole IBAN that it is a piece of.
fn whole_number(text: &str, sp: &Span, ibans: &[Range]) -> Option<Span> {
    if sp.label != "account_number" {
        return None;
    }
    if let Some(&(s, e)) = ibans.iter().find(|&&(s, e)| s < sp.end && sp.start < e) {
        let (start, end) = (s.min(sp.start), e.max(sp.end));
        return (start < sp.start || end > sp.end).then(|| Span { start, end, label: sp.label.clone() });
    }
    if !text[sp.start..sp.end].bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let start = sp.start - text[..sp.start].bytes().rev().take_while(u8::is_ascii_digit).count();
    let end = sp.end + text[sp.end..].bytes().take_while(u8::is_ascii_digit).count();
    (start < sp.start || end > sp.end).then(|| Span { start, end, label: sp.label.clone() })
}

/// Whether `start..end` is a short ascending line range (`120-145`, including a partial capture like `120-14` inside
/// `120-145`), not a phone number, postcode or 5-digit tax number (`30132-61564`).
fn line_range(text: &str, start: usize, end: usize, spans: &[Span], own: &Span) -> bool {
    let sep = |c: char| c.is_whitespace() || matches!(c, '=' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'');
    let from = since_last(text, start, sep);
    let to = text[end..].find(sep).map_or(text.len(), |i| end + i);
    let line = chars_before(text, start, 32).rsplit('\n').next().unwrap_or_default();
    if spans.iter().any(|o| !std::ptr::eq(o, own) && o.start <= end + 1 && start <= o.end + 1)
        || NUMBER_NAMED.is_match(line).unwrap_or(false)
        || SECRET_NEAR.is_match(line).unwrap_or(false)
    {
        return false;
    }
    let bare = text[from..to].trim_matches(|c: char| !c.is_ascii_alphanumeric());
    if let Some((a, b)) = bare.split_once('-')
        && (1..=4).contains(&a.len())
        && (1..=4).contains(&b.len())
        && !a.starts_with('0')
        && !b.starts_with('0')
        && let (Ok(lo), Ok(hi)) = (a.parse::<u32>(), b.parse::<u32>())
        && lo < hi
        && hi - lo <= 500
    {
        return true;
    }
    false
}

/// Whether `start..end` is a count or an ordinary word beside it in a quoted string, a table cell, a list item or a line
/// that holds only counts. The detector takes some of them for a name, an address or an account. It may be right when the
/// phrase, the line before it or the key of its value or list names something private: `pin 4821`, `OTP 482193 sent`, or
/// `"pins": [` some lines above `"first 4821"`.
fn counted(text: &str, start: usize, end: usize) -> bool {
    let mark = |c: char| "\"'`|\n".contains(c);
    let before = chars_before(text, start, 200);
    let from = start - before.len() + before.rfind(mark).map_or(0, |i| i + 1);
    let to = text[end..].find(mark).map_or(text.len(), |i| end + i);
    let phrase = text[from..to].trim_matches([' ', '\t', '\r', ',']);
    let phrase = phrase.strip_prefix(['-', '*']).unwrap_or(phrase).trim_start();
    if !COUNTS.is_match(phrase).unwrap_or(false) {
        return false;
    }
    let before = chars_before(text, from, 200);
    let key = before.rfind([':', '=']).map_or("", |at| key_before(before, at));
    let line = chars_before(before, before.len(), 32).rsplit('\n').next().unwrap_or_default();
    if [key, line, phrase].iter().any(|s| [&*NUMBER_NAMED, &*SECRET_NEAR, &*PERSON_NAMED].iter().any(|rx| rx.is_match(s).unwrap_or(false))) {
        return false;
    }
    let ordinary = |word: &str| {
        let singular = word.strip_suffix("es").into_iter().chain(word.strip_suffix('s')).chain([word]);
        word.is_empty() || singular.into_iter().any(|w| COUNT_WORDS.split(' ').any(|k| k == w))
    };
    text[start..end].bytes().all(|b| b.is_ascii_digit()) || phrase.split(|c: char| !c.is_ascii_lowercase()).all(ordinary)
}

/// Whether `start..end` is a number of up to six digits standing alone, such as a count, a process id, a size or a
/// line number: no other letter or digit in its word (the rest of `756.8847.7647.90`, `14355` or `CH-9555`), no
/// neighbor span, and nothing on its line before it that names something private.
fn standalone_number(text: &str, start: usize, end: usize, spans: &[Span], own: &Span) -> bool {
    let value = &text[start..end];
    let sep = |c: char| c.is_whitespace() || matches!(c, '=' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'');
    let from = since_last(text, start, sep);
    let to = text[end..].find(sep).map_or(text.len(), |i| end + i);
    let line = chars_before(text, start, 32).rsplit('\n').next().unwrap_or_default();
    (1..=6).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_digit())
        && !text[from..start].chars().chain(text[end..to].chars()).any(char::is_alphanumeric)
        && !spans.iter().any(|o| !std::ptr::eq(o, own) && o.start <= end + 1 && start <= o.end + 1)
        && !NUMBER_NAMED.is_match(line).unwrap_or(false)
        && !SECRET_NEAR.is_match(line).unwrap_or(false)
}

/// Whether `start..end` lies inside a decimal float (`0.9999999999`, `1234.5678901234`) not named as private,
/// with at least `min_frac` fractional digits after the dot.
fn decimal_float(text: &str, start: usize, end: usize, min_frac: usize) -> bool {
    let from = since_last(text, start, |c| !(c.is_ascii_digit() || c == '.'));
    let to = text[end..].find(|c: char| !(c.is_ascii_digit() || c == '.')).map_or(text.len(), |i| end + i);
    let line = chars_before(text, start, 32).rsplit('\n').next().unwrap_or_default();
    let token = &text[from..to];
    token.split_once('.').is_some_and(|(_, frac)| frac.len() >= min_frac)
        && FLOAT_NUM.is_match(token).unwrap_or(false)
        && !NUMBER_NAMED.is_match(line).unwrap_or(false)
        && !SECRET_NEAR.is_match(line).unwrap_or(false)
}

/// The parts of `start..end` on each line.
fn lines_of(text: &str, start: usize, end: usize) -> Vec<Range> {
    let mut out = vec![];
    let mut from = start;
    for (i, _) in text[start..end].match_indices('\n') {
        out.push((from, start + i));
        from = start + i + 1;
    }
    out.push((from, end));
    out
}

fn subtract(span: &Span, holes: &[Range]) -> Vec<Range> {
    let mut pieces = vec![(span.start, span.end)];
    for &(hs, he) in holes {
        let mut next = vec![];
        for (ps, pe) in pieces {
            if he <= ps || hs >= pe {
                next.push((ps, pe));
                continue;
            }
            if hs > ps {
                next.push((ps, hs));
            }
            if he < pe {
                next.push((he, pe));
            }
        }
        pieces = next;
    }
    pieces
}

/// Detector spans -> refined spans, non-overlapping and sorted.
pub fn refine(text: &str, spans: &[Span]) -> Vec<Span> {
    refine_with(text, spans, TextRules::of(text))
}

/// What `refine` finds in the text alone, before it sees the detector's spans, so that it can run beside the
/// detector.
pub struct TextRules {
    rules: Vec<Span>,
    holes: Vec<Range>,
    paths: Vec<Range>,
    ibans: Vec<Range>,
    namespaced: Vec<Range>,
}

impl TextRules {
    pub fn of(text: &str) -> Self {
        #[cfg(test)]
        crate::odd::trap("the rules", text);
        let mut holes = source_names(text);
        let rules = rule_spans(text, &mut holes);
        let holes = protected(text, &rules, holes);
        let paths: Vec<Range> = FILE_PATH.find_iter(text).flatten().map(|m| (m.start(), m.end())).collect();
        let ibans: Vec<Range> = IBAN.find_iter(text).flatten().map(|m| (m.start(), m.end())).collect();
        let namespaced: Vec<Range> = NAMESPACED
            .captures_iter(text)
            .flatten()
            .filter(|c| !FIELD_WORDS.contains(&&c[1]))
            .map(|c| (c.get(0).unwrap().start(), c.get(0).unwrap().end()))
            .collect();
        TextRules { rules, holes, paths, ibans, namespaced }
    }
}

/// `refine` with the text's rules already found.
pub fn refine_with(text: &str, spans: &[Span], found: TextRules) -> Vec<Span> {
    let TextRules { rules, holes, paths, ibans, namespaced } = found;
    let mut kept = vec![];
    for sp in spans {
        // a piece of a longer number stands for the whole number: `43` alone in the constant
        // `76624777043294442917917351357515459181` would break it, and would then be replaced wherever 43 appears
        let whole;
        let sp = match whole_number(text, sp, &ibans) {
            Some(run) => {
                whole = run;
                &whole
            }
            None => sp,
        };
        // a file path is not a URL; replacing it leaves an agent unable to name the files next to it
        if sp.label == "private_url" && paths.iter().any(|&(s, e)| s < sp.end && sp.start < e) {
            continue;
        }
        if matches!(sp.label.as_str(), "private_person" | "private_url") && namespaced.iter().any(|&(s, e)| s <= sp.start && sp.end <= e) {
            continue;
        }
        // a build target or a folder name is not a secret or an address, unless the text calls it a secret; a span
        // inside such a name, like the end of the pod name `tickets-svc-3de40b-xbgw0`, is judged by the whole name
        let value = &text[sp.start..sp.end];
        let (name_start, name) = enclosing_name(text, sp.start, sp.end);
        // the words before the span, and before the name in it: `DB_PASS=` before `=correct-horse-battery`; a span with
        // punctuation at its ends is also named by the key it is assigned to, as `API_KEY` before `=correct-horse-battery`
        let punct = |c: char| !(c.is_ascii_alphanumeric() || "-_.".contains(c));
        let named_secret = [sp.start, name_start].iter().any(|&at| SECRET_NEAR.is_match(chars_before(text, at, 32)).unwrap_or(false))
            || ((value.starts_with(punct) || value.ends_with(punct)) && SECRET_KEY.is_match(key_before(text, name_start)).unwrap_or(false));
        if matches!(sp.label.as_str(), "secret" | "private_address") && is_name(name) && !named_secret {
            continue;
        }
        // a constant in code or a file name is not a person or address: `SWIGLU_ALPHA`, `Cargo.toml`, `Ch1-笔记.pdf`;
        // a mention after @ is a user, even when it looks like a constant (`<@U02LIZ_MARCHETTI>` in Slack)
        let mention = text[..sp.start].ends_with('@');
        if sp.label == "private_person" && !mention && (CONSTANT.is_match(value).unwrap_or(false) || FILE_NAME.is_match(value).unwrap_or(false)) {
            continue;
        }
        if matches!(sp.label.as_str(), "private_person" | "private_address") && !mention && in_file_name(text, sp.start, sp.end) {
            continue;
        }
        // a build target or hyphenated model/run slug taken for a person (whole or a slice inside it), when it has a
        // digit and three parts or more: `aarch64-apple-darwin`, `claude-sonnet-4-5`, not `@maria-gonzalez-1990`,
        // `maria-gonzalez` or the user name `m.gonzalez88`
        let name_mention = text[..name_start].ends_with('@');
        if sp.label == "private_person" && !mention && !name_mention && is_name(name) && name.contains(|c: char| c.is_ascii_digit()) && name.split(['-', '_', '.']).count() >= 3 {
            continue;
        }
        let option = option_name(text, sp.start, sp.end);
        if matches!(sp.label.as_str(), "private_person" | "private_address") && option.is_some() {
            continue;
        }
        // a type or a variable is not a secret: `str` in `db_password: str`, `secret` in `api_key: {secret}`
        let around = word_around(text, sp.start, sp.end);
        if sp.label == "secret" && (type_name(around) || (around == value && reference(text, sp.start, sp.end))) {
            continue;
        }
        // a short cluster of flags is not a secret: `fsS` in `curl -fsS`; `-pS3cret` may still hold a password
        if sp.label == "secret" && !named_secret && option.is_some_and(|o| o.len() <= 5 && o.chars().all(|c| c.is_ascii_alphabetic())) {
            continue;
        }
        // shell syntax is not a secret: `&& cat` in `ls -la && cat -A notes.txt`
        if sp.label == "secret" && value.split_whitespace().any(|t| matches!(t, "&&" | "||" | "|" | ";" | ">" | ">>" | "<")) {
            continue;
        }
        let pieces = subtract(sp, &holes);
        let left: usize = pieces.iter().map(|(s, e)| e - s).sum();
        if sp.label == "private_date" && left * 2 < sp.end - sp.start {
            continue; // the date itself is kept, and what is left around it is not a date
        }
        // each line's part of a span is judged on its own, so that a placeholder never takes a line break with it:
        // `plan\nMaria Gonzalez` from a CSV header and the row under it
        for (s, e) in pieces.into_iter().flat_map(|(s, e)| lines_of(text, s, e)) {
            let frag = &text[s..e];
            let stripped = frag.trim_matches(STRIP);
            // hosts, paths and numeric timestamps/decimals are kept, so what is left of a URL has nothing to replace
            // unless it carries credentials, is an IP address (`203.0.113.42`), or is a multi-dot ID (`179.03.7418`).
            let plain = stripped.chars().all(|c| c.is_ascii_alphanumeric() || "._/-".contains(c)) && stripped.contains(|c: char| c.is_ascii_alphabetic());
            if sp.label == "private_url" && (plain || NUMERIC_URL.is_match(stripped).unwrap_or(false)) {
                continue;
            }
            let cjk = HAS_CJK.is_match(stripped).unwrap_or(false);
            if !cjk && (stripped.chars().count() < 2 || !HAS_ALNUM.is_match(stripped).unwrap_or(false)) {
                continue;
            }
            let mut at = (s + frag.find(stripped).unwrap_or(0), 0);
            at.1 = at.0 + stripped.len();
            let known = |word: &str| [FIELD_WORDS, AGENT_NAMES].iter().any(|words| words.contains(&word.to_ascii_lowercase().as_str()));
            if known(stripped) || known(word_around(text, at.0, at.1)) {
                continue;
            }
            // a word and its count name nobody and open nothing
            if !matches!(sp.label.as_str(), "private_email" | "private_url") && counted(text, at.0, at.1) {
                continue;
            }
            // a JSON-escaped newline or tab (`\nMaria Gonzalez`) can cause the detector to merge `n` into the name
            if let Some(first) = text[at.0..at.1].chars().next()
                && matches!(first, 'n' | 'r' | 't')
                && text[..at.0].bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
                && text[at.0 + 1..at.1].chars().next().is_some_and(|c| c.is_uppercase() || !c.is_ascii())
            {
                at.0 += 1;
            }
            if matches!(sp.label.as_str(), "account_number" | "secret" | "private_address" | "private_phone")
                && line_range(text, at.0, at.1, spans, sp)
            {
                continue;
            }
            let grep_line = text[at.1..].starts_with(':');
            if (matches!(sp.label.as_str(), "account_number" | "secret") || (sp.label == "private_address" && grep_line))
                && standalone_number(text, at.0, at.1, spans, sp)
            {
                continue;
            }
            if matches!(sp.label.as_str(), "account_number" | "secret" | "private_phone")
                && decimal_float(text, at.0, at.1, if sp.label == "private_phone" { 6 } else { 1 })
            {
                continue;
            }
            // an email span is the address, not the cell after it: `maria@example.com,pro`
            if sp.label == "private_email" && let Ok(Some(m)) = EMAIL_IN.find(stripped) {
                at = (at.0 + m.start(), at.0 + m.end());
            }
            kept.push(Span { start: at.0, end: at.1, label: sp.label.clone() });
        }
    }
    kept.extend(rules);
    kept.sort();
    let mut merged: Vec<Span> = vec![];
    for sp in kept {
        match merged.last_mut() {
            Some(last) if sp.start < last.end => last.end = last.end.max(sp.end),
            _ => merged.push(sp),
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use crate::detect::Span;
    use crate::models::DISTILLED;
    use crate::vault::Vault;
    use serde_json::Value;

    /// Spans the detector produced on real tool output that could not be reproduced outside it. The rules must
    /// drop them and keep the ones that are real.
    #[test]
    fn drops_names_tagged_on_real_output() {
        let replaced = |text: &str, value: &str, label: &str| {
            let at = text.find(value).unwrap();
            let span = Span { start: at, end: at + value.len(), label: label.into() };
            super::refine(text, &[span]).iter().any(|s| s.start < at + value.len() && at < s.end)
        };
        let jobs = "success  build (macos-latest, aarch64-apple-darwin)\nsuccess  build (ubuntu-22.04, x86_64-unknown-linux-musl)";
        assert!(!replaced(jobs, "aarch64-apple-darwin", "private_address"));
        assert!(!replaced(jobs, "x86_64-unknown-linux-musl", "secret"));
        assert!(!replaced("the privacy model is in /Users/alex/.cache/tool/privacy-filter-q4", "privacy-filter-q4", "secret"));
        assert!(!replaced("- uses: actions/cache@v4\n- uses: dtolnay/rust-toolchain@stable", "actions/cache@v4", "secret"));
        assert!(!replaced("- uses: actions/cache@v4\n- uses: dtolnay/rust-toolchain@stable", "dtolnay/rust-toolchain@stable", "private_email"));
        assert!(!replaced("added marketplace from acme-labs/widget", "acme-labs/widget", "private_url"));
        assert!(!replaced(jobs, "aarch64-apple-darwin", "private_person"));
        assert!(replaced("ask maria-gonzalez about it", "maria-gonzalez", "private_person"));
        assert!(replaced("user m.gonzalez88 logged in", "m.gonzalez88", "private_person"));
        let lock = "[[package]]\nname = \"bstr\"\nversion = \"1.12.0\"\nchecksum = \"234113d19d0d7d613b40e86fb654acf958910802bcceab913a4f9e7cda03b1a4\"\ndependencies = [\n \"bytemuck_derive\",\n \"regex-automata 0.4.9\",\n]";
        assert!(!replaced(lock, "bstr", "private_person"));
        assert!(!replaced(lock, "234113d19d0d7d613b40e86fb654acf958910802bcceab913a4f9e7cda03b1a4", "secret"));
        assert!(!replaced(lock, "bytemuck_derive", "private_person"));
        assert!(!replaced("-rwxr-xr-x  1 root  wheel  196320 Aug 12 21:51 bputil", "bputil", "private_person"));
        assert!(!replaced("const SWIGLU_ALPHA: f32 = 1.702;", "SWIGLU_ALPHA", "private_person"));
        assert!(!replaced("curl -sSL https://example.com/install.sh", "sSL", "secret"));
        let constant = "const M_HIGH: u128 = 76624777043294442917917351357515459181;";
        let at = constant.find("7515").unwrap();
        let piece = Span { start: at, end: at + 4, label: "account_number".into() };
        let whole: Vec<&str> = super::refine(constant, &[piece]).iter().map(|s| &constant[s.start..s.end]).collect();
        assert_eq!(whole, ["76624777043294442917917351357515459181"]);
        assert!(replaced("mysql -uroot -pS3cr3tPa55 orders", "pS3cr3tPa55", "secret"));
        assert!(replaced("good call <@U02LIZ_MARCHETTI>, thanks", "U02LIZ_MARCHETTI", "private_person"));
        assert!(super::refine("tiktoken-rs = \"0.12.1\"\nmax_tokens = 100000\ntokenizer = \"o200k_base\"", &[]).is_empty());
        assert_eq!(super::refine("auth_token = \"hunter2hunter2\"\n\"accessToken\": \"hunter2hunter2\"\nGITHUB_TOKEN=hunter2hunter2", &[]).len(), 3);
        assert!(replaced("signing key 234113d19d0d7d613b40e86fb654acf958910802bcceab913a4f9e7cda03b1a4", "234113d19d0d7d613b40e86fb654acf958910802bcceab913a4f9e7cda03b1a4", "secret"));
        let record = "requests/__init__.py,sha256=Vn7I4lQ9VtgNnYxWQqzKqFWlYG4K5HfdG7rqLKZG8eA,5139\nrequests-2.32.3.dist-info/INSTALLER,sha256=zuuue4knoyJ-UwPPXg8fezS7VCrXJQrAP7zeNuwvFQg,4";
        assert!(!replaced(record, "Vn7I4lQ9VtgNnYxWQqzKqFWlYG4K5HfdG7rqLKZG8eA", "secret"));
        assert!(!replaced(record, "requests-2.32.3.dist-info/INSTALLER", "private_url"));
        assert!(!replaced(record, "5139", "account_number"));
        assert!(!replaced("\"full_name\": \"openssl@3\",\n\"versioned\": [\"python@3.12\"]", "openssl@3", "private_email"));
        assert!(!replaced("\"full_name\": \"openssl@3\",\n\"versioned\": [\"python@3.12\"]", "python@3.12", "private_email"));
        assert!(replaced("write to jane.doe@example.com today", "jane.doe@example.com", "private_email"));
        assert!(!replaced("\"cellar\": \"/opt/homebrew/Cellar\",", "Cellar", "private_person"));
        assert!(replaced("cd /home/jsmith/src/app", "jsmith", "private_person"));
        assert!(replaced("mail is in /var/mail/jsmith", "jsmith", "private_person"));
        assert!(replaced("cd /usr/home/jsmith/src", "jsmith", "private_person"));
        let listing = "drwxr-xr-x  5 jsmith  staff   160B Nov 20 06:35 .\n-rw-r--r--  1 root  wheel    77 Nov 12 08:00 hosts\n-rw-------  1 _spotlight  staff  1.2K Nov 2 09:12 db\n-rw-r--r--  1 501  20  12 Nov 2 09:12 x";
        let owners: Vec<&str> = super::refine(listing, &[]).iter().map(|s| &listing[s.start..s.end]).collect();
        assert_eq!(owners, ["jsmith"]);
        assert!(!replaced("\"installed_time\": 1794938741,", "1794938741", "private_phone"));
        assert!(replaced("\"phone\": 13800138000,", "13800138000", "private_phone"));
        let sri = "\"integrity\": \"sha512-vq24Bq3ym5HEQm2NKCr3yXDwjc7vTsEThRDnkp2DK9p1uqLR+DHurm/NOTo0KG7HYHU7eppKZj3MyqYuMBf62g==\",";
        assert!(!replaced(sri, "vq24Bq3ym5HEQm2NKCr3yXDwjc7vTsEThRDnkp2DK9p1uqLR+DHurm/NOTo0KG7HYHU7eppKZj3MyqYuMBf62g", "secret"));
        assert!(!replaced("<script src=\"x.js\" integrity=\"sha384-oqVuAfXRKap7fdgcCY5uykM6+R9GqQ8K/uxy9rx7HNQlGYl1kPzQho1wx4JwY8wC\">", "oqVuAfXRKap7fdgcCY5uykM6+R9GqQ8K", "secret"));
        assert!(replaced("name = \"Maria Gonzalez\"", "Maria Gonzalez", "private_person"));
        assert!(replaced("SSN on file: 123.45.6789", "123.45.6789", "account_number"));
        assert!(!replaced("upgrade to version 12.4.1 today", "12.4.1", "account_number"));
        assert!(!replaced("$ grep -r unsafe src | wc -l\n151", "151", "account_number"));
        assert!(!replaced("killed PID 48213", "48213", "account_number"));
        assert!(!replaced("max_connections = 65536", "65536", "account_number"));
        assert!(replaced("account 4471023", "4471023", "account_number"));
        assert!(replaced("Customer ID: 48213", "48213", "account_number"));
        assert!(replaced("工号 104382", "104382", "account_number"));
        assert!(replaced("**PIN**: 519782", "519782", "account_number"));
        assert!(replaced("ZIP Code: 90280", "90280", "account_number"));
        assert!(replaced("transfer to 12345678901", "12345678901", "account_number"));
        assert!(!replaced("nc: connect to db.internal.example.io port 5433 failed", "db.internal.example.io", "private_url"));
        assert!(!replaced("database orders is ready", "orders", "private_url"));
        assert!(!replaced("pod tickets-svc-3de40b-xbgw0 restarted", "3de40b-xbgw0", "secret"));
        assert!(replaced("export GITHUB_TOKEN=build-svc-3de40b-xbgw0", "3de40b-xbgw0", "secret"));
        assert!(replaced("ping @maria-gonzalez-1990 about it", "maria-gonzalez", "private_person"));
        let digest = "hash = \"sha256:0f3c9a7e5b1d2c4a6e8f0b1d3c5a7e9f1b3d5c7a9e0f2b4d6c8a0e1f3b5d7c9a\"";
        assert!(super::refine(digest, &[Span { start: digest.find("sha").unwrap(), end: digest.len() - 1, label: "secret".into() }]).is_empty());
        let host = "psql: could not connect to db.internal.example.io:5433/orders";
        assert!(super::refine(host, &[Span { start: host.find("db.").unwrap(), end: host.len(), label: "private_url".into() }]).is_empty());
        assert!(!replaced("src/lib.rs\nCargo.toml\nREADME.md", "Cargo.toml", "private_person"));
        assert!(replaced("signed off by j.smith", "j.smith", "private_person"));
        let access = "203.0.113.42 - - [14/Nov/2026:10:12:01] \"GET /health\"";
        assert_eq!(super::refine(access, &[Span { start: 0, end: 12, label: "private_url".into() }]).iter().map(|s| &access[s.start..s.end]).collect::<Vec<_>>(), ["203.0.113.42"]);
        assert!(replaced("connect with app_admin:S3cr3t-Pa55w0rd!@db.internal.example.io", "app_admin:S3cr3t-Pa55w0rd!@db.internal.example.io", "private_url"));
        assert!(!replaced("- acme-tools:code-review: Review a change.", "acme-tools:code-review", "private_url"));
        assert!(!replaced("license: MIT", "MIT", "private_person"));
        assert!(!replaced("license = \"MIT OR Apache-2.0\"", "MIT", "private_person"));
        assert!(replaced("ask MIT about it", "MIT", "private_person"));
        // real ones stay
        assert!(replaced("login with the code a8f3k2zq-9dk2l1xx-zz81", "a8f3k2zq-9dk2l1xx-zz81", "secret"));
        assert!(replaced("the password is correct-horse-battery", "correct-horse-battery", "secret"));
        assert!(replaced("write to maria-gonzalez@gmail.com", "maria-gonzalez@gmail.com", "private_email"));
        assert!(replaced("ship to 221b-baker-street", "221b-baker-street", "private_address"));
        assert!(replaced("see https://internal.example.com/reset?token=abc123def456", "https://internal.example.com/reset?token=abc123def456", "private_url"));
        // non-prose base64, numeric private_url, line numbers/ranges, floats, run IDs, max_tokens, slug fragments, CJK files
        let data_uri = "img: data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
        assert!(!replaced(data_uri, "iVBORw0KGgo", "secret"));
        let b64 = "payload: QWxhZGRpbjpvcGVuIHNlc2FtZSBhbmQgbW9yZSBieXRlcyBoZXJlLzEyMzQ1Njc4OTArYWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXo=";
        assert!(!replaced(b64, "QWxhZGRpb", "secret"));
        let secret_b64 = "API_SECRET=QWxhZGRpbjpvcGVuIHNlc2FtZSBhbmQgbW9yZSBieXRlcyBoZXJlLzEyMzQ1Njc4OTArYWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXo=";
        assert!(replaced(secret_b64, "QWxhZGRpb", "secret"));
        assert!(!replaced("[12.34-56.78] hello world", "12.34-56.78", "private_url"));
        assert!(!replaced("elapsed 99.99s on port 80", "99.99", "private_url"));
        assert!(!replaced("see 42 of 99 items", "99", "private_url"));
        assert!(replaced("client 2001:db8::1 connected", "2001:db8::1", "private_url"));
        assert!(!replaced("lines 120-145, 200-230 and 310-355", "120-145", "private_address"));
        assert!(!replaced("lines 120-145, 200-230 and 310-355", "310-35", "private_phone"));
        assert!(!replaced("line 412:## Heading", "412", "private_address"));
        assert!(replaced("call 415-555-0198 or 555-0198", "555-0198", "private_phone"));
        assert!(replaced("Building 412, Apt 305", "412", "private_address"));
        assert!(!replaced(r#"["score",0.99,0.9999999999999999]"#, "0.9999999999999999", "secret"));
        assert!(!replaced("rate 1234.5678901234567 ms", "5678901234567", "account_number"));
        assert!(!replaced("run == 20261126-085032-ab12 done", "20261126-085032", "account_number"));
        assert!(!replaced("client.messages.create(model=\"m\", max_tokens=4096)", "4096", "secret"));
        assert!(replaced("export AUTH_TOKEN=4096", "4096", "secret"));
        assert!(super::refine("postgres://app:[PRIVATE_SECRET_120]@db.internal:5432/orders", &[]).is_empty());
        assert!(super::refine(r"postgres://app:\[SECRET_[0-9]*\]@db.internal:5432/orders", &[]).is_empty());
        assert!(!replaced("job verify-eval-test-123-2026-v1 finished", "eval", "private_person"));
        assert!(!replaced("model claude-sonnet-4-5 ready", "sonnet-4", "private_person"));
        assert!(!replaced("opened Ch1-笔记(草稿).pdf today", "笔记", "private_address"));
        assert!(!replaced("opened Ch1-笔记.pdf today", "Ch1-笔记.pdf", "private_person"));
        // regressions that must stay replaced: dotted SSN, 5-digit tax number, building number, NTLM token
        assert!(replaced("verification number 179.03.7418 ok", "179.03.7418", "private_url"));
        assert!(replaced("tax id 30132-61564 on file", "30132-61564", "account_number"));
        assert!(replaced("treatment at 495 In Moor Lane", "495", "private_address"));
        assert!(replaced("Contact 03594.171179 for details", "03594.171179", "private_phone"));
        assert!(replaced("Authorization: NTLM TlRMTVNTUAADAAAAJEMVZXOHUXFCIZpWQPLYXUQCPVLbHBMBZEVIBLKKNROVDOzIoEUJIBDULFMPMINXuyPIVRryFkWWIUSBskp0qs76tKiOXMOdbqhkSfrDunxRfh0c+satgxOF4W57yVv5L3dmVCTsh2O9k7ByE94QY6XBTADHM33=", "TlRMTVNTUAAD", "secret"));
        // JSON-escaped newline before a name keeps `\n` intact and replaces only the name
        let escaped = r#"{"content":"name,email\nMaria Gonzalez,maria@example.com"}"#;
        let at = escaped.find("nMaria Gonzalez").unwrap();
        let got: Vec<&str> = super::refine(escaped, &[Span { start: at, end: at + "nMaria Gonzalez".len(), label: "private_person".into() }])
            .iter()
            .map(|s| &escaped[s.start..s.end])
            .collect();
        assert_eq!(got, ["Maria Gonzalez"]);
        // pre-NER blob skipping keeps surrounding secrets at exact byte offsets
        let huge = format!("before data:image/png;base64,{} after email maria.gonzalez@gmail.com", "Ab3+".repeat(100));
        let blobs = super::skippable_blobs(&huge);
        assert_eq!(blobs.len(), 1);
        let mut det = crate::models::DISTILLED.open(&crate::models::DISTILLED.dir()).unwrap();
        let found = super::detect_prose(&mut det, &[&huge]).unwrap().remove(0);
        assert!(found.iter().any(|sp| &huge[sp.start..sp.end] == "maria.gonzalez@gmail.com"));
        assert!(!found.iter().any(|sp| sp.start < blobs[0].1 && blobs[0].0 < sp.end));
    }

    /// Both detectors, each downloaded by one start of holdback with HOLDBACK_DETECTOR set to its name.
    fn detectors() -> Vec<crate::detect::Detector> {
        let open = |m: &crate::models::Model| {
            let hint = format!("run `HOLDBACK_DETECTOR={} holdback serve` once to download it", m.name);
            assert!(m.dir() != m.cache_dir() || m.cached(), "the cache does not hold the pinned {} model; {hint}", m.name);
            m.open(&m.dir()).unwrap_or_else(|e| panic!("{e:#}; {hint}"))
        };
        vec![open(&crate::models::PRIVACY_FILTER), open(&crate::models::DISTILLED)]
    }

    /// Cases from real agent traffic, run through both detectors: each value in `kept` must survive and each value
    /// in `replaced` must go.
    #[test]
    fn keeps_what_an_agent_needs() {
        let cases: &[(&str, &[&str], &[&str])] = &[
            ("from qmod4to7 import Handler\nfrom .helpers import parse\n", &["qmod4to7"], &[]),
            ("@mocker.SKIP\ndef test_setting():\n    return True", &["mocker.SKIP"], &[]),
            ("from mplehosted.net import Handler\nfrom .helpers import parse\n", &["mplehosted.net"], &[]),
            ("from Brown import Handler\nfrom .helpers import parse\n", &["Brown"], &[]),
            ("The configured model is Mako.\n", &["Mako"], &[]),
            ("line 2947105386: expected a literal", &["2947105386"], &[]),
            ("    r\"(^[x-yA-Z5-8_.+-]+@[a-zA-Z0-9-]+\\.[a-zA-Z0-9-.]+$)\")", &["x-yA-Z5-8"], &[]),
            ("@fixture.check(token=\"fixtureSecret8Demo\")\ndef verify(): pass", &["fixture.check"], &["fixtureSecret8Demo"]),
            ("The configured model is Lena Example.\nContact: example-contact@example.invalid", &[], &["example-contact@example.invalid"]),
            ("Contact: fixture.person@example.invalid\nline 45: expected a literal", &["45"], &["fixture.person@example.invalid"]),
            (
                "- acme-tools:code-review: Review a change.\n- acme-tools:oss-ideas: Find a project idea.\n- yu-skills:clear-writing: Write emails in Yu's style.",
                &["acme-tools:code-review", "acme-tools:oss-ideas", "yu-skills:clear-writing"],
                &[],
            ),
            ("Deploy my-app:latest. The owner is user:jean-luc and Maria Gonzalez reviews.", &["my-app:latest"], &["jean-luc", "Maria Gonzalez"]),
            (
                "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>\nCo-Authored-By: Daniel Okafor <dokafor88@outlook.com>",
                &["Claude Opus 5.5", "noreply@anthropic.com"],
                &["Daniel Okafor", "dokafor88@outlook.com"],
            ),
            ("Reply to 12345+mgonzalez@users.noreply.github.com. Claude Dubois signed off.", &[], &["12345+mgonzalez@users.noreply.github.com", "Claude Dubois"]),
            (
                "Name: Priya Raman, email priya.raman@proton.me, order ORD-2026-0412 on port 5432. Ticket TKT-88213, invoice INV-2026-0412.",
                &["ORD-2026-0412", "5432", "TKT-88213", "INV-2026-0412"],
                &["Priya Raman", "priya.raman@proton.me"],
            ),
            ("Passport AB-1234567, account 6222020200112345678.", &[], &["AB-1234567", "6222020200112345678"]),
            ("*/15 * * * * curl -fsS https://hc-ping.com/check", &["curl -fsS"], &[]),
            (
                // the made-up key is written in two parts so that secret scanners do not take it for a real one
                concat!("DATABASE_URL=postgres://app_admin:S3cr3t-Pa55w0rd!@db.internal.acme.io:5432/orders\nSTRIPE_SECRET_KEY=sk_", "live_51HxQ2bEXAMPLEq7Wm3Tn8Vy\n"),
                &["STRIPE_SECRET_KEY=", "DATABASE_URL=", "db.internal.acme.io:5432/orders"],
                &[concat!("sk_", "live_51HxQ2bEXAMPLEq7Wm3Tn8Vy"), "S3cr3t-Pa55w0rd!"],
            ),
            (
                "Summoned by a doc comment (turn headed `[Artifact comment sent to Claude]`): answer under that root. Ask Claude Dubois if unsure.",
                &["to Claude]"],
                &["Claude Dubois"],
            ),
            (
                r#"[{"sessionId": "local_1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d", "title": "New session"}] tool_use_id: toolu_01CbaUpeqjCd9Rn2LQ35hHQX completed"#,
                &["local_1a2b3c4d", "0e1f2a3b4c5d", "toolu_01CbaUpeqjCd9Rn2LQ35hHQX"],
                &[],
            ),
            (
                "Command running in background with ID: bc927kf5m. <task-id>bq814mz2x</task-id> api_token = msg_01CbaUpeqjCd9Rn2LQ35hHQX",
                &["bc927kf5m", "bq814mz2x"],
                &["msg_01CbaUpeqjCd9Rn2LQ35hHQX"],
            ),
            (
                "论文润色、实验组织 and 论文表格.\n- dataviz: Use this skill whenever you are about to create a chart.\n- loop: Run a prompt on a recurring interval.",
                &["dataviz", "loop"],
                &[],
            ),
            (
                "pwd && ls -la && cat -A customers.csv\ndrwxr-xr-x@ 3 alex  wheel   96 Nov 20 06:35 .\ncat: illegal option -- A\nusage: cat [-belnstuv] [file ...]\n$ wc -l src/*.rs | tail -1\n151 total",
                &["&& cat", "belnstuv", "151"],
                &["alex"],
            ),
            (
                "-rw-r--r--@ 1 alex  wheel  101 Nov 20 06:40 customers.csv\nname,email,plan\nMaria Gonzalez,maria.gonzalez@gmail.com,pro\nDaniel Okafor,dokafor88@outlook.com,team\n",
                &["wheel", "name,email,plan", ",pro", ",team"],
                &["alex", "Maria Gonzalez", "maria.gonzalez@gmail.com", "Daniel Okafor", "dokafor88@outlook.com"],
            ),
            // a short count beside an ordinary word, in a report as JSON and in a table
            ("{\n  \"small\": [\n    \"held 22\"\n  ],\n  \"unnamed\": 0\n}\n", &["held 22"], &[]),
            (
                "{\n  \"light/zh/first/base\": {\n    \"low\": [],\n    \"overflow\": 0,\n    \"small\": [\n      \"held 22\"\n    ],\n    \"unnamed\": 0\n  },\n  \"dark/en/last/wide\": {\n    \"low\": [\n      \"kept 14 of 96\"\n    ],\n    \"overflow\": 3,\n    \"small\": [\n      \"held 2048\",\n      \"moved 107\"\n    ],\n    \"unnamed\": 0\n  }\n}\n",
                &["held 22", "kept 14 of 96", "held 2048", "moved 107"],
                &[],
            ),
            ("| case | result |\n| --- | --- |\n| base | held 22 |\n| wide | 3 failed, 46 passed |\n", &["held 22", "3 failed, 46 passed"], &[]),
            // but a login or a name beside a number is replaced, and so is a house or a flat that looks like a size or a colour
            ("$ git log --format=%an | sort | uniq -c\n     22 mkowalczyk\n      7 root\n", &["     22 ", "7 root"], &["mkowalczyk"]),
            ("const members = [\"maria 34\", \"tomasz 41\"];\n", &["const members = [\""], &["maria", "tomasz"]),
            ("Send the parcel to 12B Alder Street, Apt #3F4, Portland, OR 97205.", &["Send the parcel to "], &["12B Alder Street", "#3F4", "Portland", "97205"]),
            // the scope of a published package is part of its name; the scope of any other package may be a login
            (
                "{\n  \"dependencies\": {\n    \"@koa/router\": \"^12.0.1\",\n    \"@jhalvorsen/notes\": \"workspace:*\"\n  }\n}\n",
                &["@koa/router"],
                &["jhalvorsen"],
            ),
            // a home folder ends where its name does, and some belong to nobody
            (
                "Logs are in `/Users/runner`, `/home/ubuntu` or (/Users/Shared); on Windows in C:\\Users\\Public.\n| **/home/runner** | </Users/runner> |",
                &["/Users/runner`", "/home/ubuntu`", "/Users/Shared)", "C:\\Users\\Public.", "/home/runner**", "/Users/runner>"],
                &[],
            ),
            (
                "Copy `/Users/jhalvorsen` and (/home/mkowalczyk); then C:\\Users\\tnakagawa, done. `/Users/rvandijk`目录",
                &["` and (", "); then", ", done.", "`目录"],
                &["jhalvorsen", "mkowalczyk", "tnakagawa", "rvandijk"],
            ),
            ("/Users/runner;", &["/Users/runner"], &[]),
            // the rest of its path ends there too, so what comes after a comma is judged by itself
            (
                "/Users/jhalvorsen/report.csv,jane.roe@example.com,415-555-0198",
                &["/report.csv,"],
                &["jhalvorsen", "jane.roe@example.com", "415-555-0198"],
            ),
            // a folder of the source or a page of the app may be called home, too
            (
                "modified: src/pages/home/index.tsx\nmodified: app/home/components/Hero.tsx\nGET /home/feed 200 in 12ms\nopen http://localhost:3000/home/settings",
                &["index.tsx", "components/Hero.tsx", "feed 200", "settings"],
                &[],
            ),
        ];
        // the detector's window cache changes no output: a text seen after a similar one gets the same spans
        // as it gets from a detector that has seen nothing
        let base: String = (0..400).map(|i| format!("line {i}: Maria Gonzalez wrote to dokafor88@outlook.com about order {i}\n")).collect();
        let edited = base.replacen("line 200: Maria Gonzalez", "line 200: Daniel Okafor and Priya Raman", 1);
        for (mut detector, mut fresh) in detectors().into_iter().zip(detectors()) {
            detector.detect(&base).unwrap();
            assert_eq!(detector.detect(&edited).unwrap(), fresh.detect(&edited).unwrap());
            for (text, kept, replaced) in cases {
                let spans = super::refine(text, &detector.detect(text).unwrap());
                let hit = |v: &str| {
                    let at = text.find(v).unwrap();
                    spans.iter().any(|s| s.start < at + v.len() && at < s.end)
                };
                for v in *kept {
                    assert!(!hit(v), "{}: {v:?} was replaced in {text:?}", detector.name());
                }
                for v in *replaced {
                    assert!(hit(v), "{}: {v:?} was kept in {text:?}", detector.name());
                }
            }
        }
    }

    /// A one-line JSON response has no line break for a window to end at. No name or email in it may be cut in two
    /// by a window edge and replaced only in part, by either detector.
    #[test]
    fn keeps_values_whole_at_window_edges() {
        let (first, last) = (["Maria", "Daniel", "Priya", "Hannah", "Oliver", "Sofia", "Lucas", "Aisha"], ["Gonzalez", "Okafor", "Raman", "Becker", "Clarke", "Rossi", "Novak", "Dubois"]);
        let mut values = vec![];
        let records: Vec<String> = (0..200)
            .map(|i| {
                let (f, l) = (first[i % 8], last[i / 8 % 8]);
                let (name, email) = (format!("{f} {l}"), format!("{}.{}{i}@example.com", f.to_lowercase(), l.to_lowercase()));
                let record = format!(r#"{{"id":{},"status":"active","name":"{name}","email":"{email}","region":"eu-west-1"}}"#, 10_000 + i);
                values.extend([name, email]);
                record
            })
            .collect();
        let text = format!(r#"{{"users":[{}],"next":null}}"#, records.join(","));
        for mut detector in detectors() {
            let spans = detector.detect(&text).unwrap();
            let (mut at, mut cut) = (0, vec![]);
            for v in &values {
                let start = at + text[at..].find(v.as_str()).unwrap();
                at = start + v.len();
                let inside: Vec<usize> = (start..at).filter(|&i| !b" @.".contains(&text.as_bytes()[i])).collect();
                let hit = inside.iter().filter(|&&i| spans.iter().any(|s| s.start <= i && i < s.end)).count();
                if 0 < hit && hit < inside.len() {
                    cut.push(v);
                }
            }
            assert!(cut.is_empty(), "{} replaced only part of {cut:?}", detector.name());
        }
    }

    /// A text with `«secret»` and `‹useful›` marks -> the text without marks and the byte ranges of each kind.
    fn marked(src: &str) -> (String, Vec<super::Range>, Vec<super::Range>) {
        let (mut text, mut secret, mut useful, mut open) = (String::new(), vec![], vec![], vec![]);
        for c in src.chars() {
            match c {
                '«' | '‹' => open.push((c, text.len())),
                '»' | '›' => {
                    let (kind, start) = open.pop().unwrap();
                    assert_eq!((kind, c), if kind == '«' { ('«', '»') } else { ('‹', '›') });
                    if kind == '«' { &mut secret } else { &mut useful }.push((start, text.len()));
                }
                _ => text.push(c),
            }
        }
        assert!(open.is_empty());
        (text, secret, useful)
    }

    /// The same kind of token in two roles: a port beside a password, a path beside a token, a code name beside a
    /// person, a date or an ID beside private account data, also after CJK text and emoji and inside quotes. Every
    /// character of a `«secret»` must be replaced, and no character of a `‹useful›` token. Prints positions, never
    /// values.
    #[test]
    fn paired_roles_cover_secrets_and_keep_useful_tokens() {
        let cases: &[&str] = &[
            // a port beside a password
            "postgres://app_user:«Fake-Pw-7731x»@‹db.example.test›:‹5432›/‹orders›",
            "postgres://svc:«5432FakePw»@‹db.example.test›:‹5432›/app",
            "DB_HOST=‹db.example.test›\nDB_PORT=‹5432›\nDB_PASSWORD=«fake-Pass-5432»\n",
            "database:\n  host: ‹db.example.test›\n  port: ‹5432›\n  password: \"«fake yaml pass 5432»\"\n",
            "export PGPORT=‹5433› PGPASSWORD=«Fake5433pw»",
            "psql -h ‹db.example.test› -p ‹5432› -U app --password=«FakeCli5432pw»",
            "mysql -h ‹127.0.0.1› -P ‹3306› -u root -p«FakeMy3306pw» ‹orders›",
            "redis-cli -h ‹cache.example.test› -p ‹6379› -a «FakeRedis6379pw» PING",
            "DB_PORT=‹5432› DB_PASSWORD=«pw5432fake5432»",
            "port: ‹5432›\npin: «5432»",
            // a path beside a token
            "$ cat ‹/srv/fixture-app/.env.local›\nAPI_TOKEN=«tok-fake-8Hq2Lm9Zr4Xw»\n",
            "GET https://‹api.example.test›‹/v1/files/report-2026.csv›?token=«FakeQueryTok9921» 200",
            "curl -H \"Authorization: Bearer «FakeBearer0123456789abc»\" https://‹api.example.test›‹/v2/items/42›",
            "‹/home/runner/work/app/config.json›: \"api_key\": \"«fake_key_Zx81Qm77Lp»\"",
            // a code name beside a person
            "def ‹get_user_name›(‹user_id›):\n    # reviewed by «Odalys Fenwright»\n    return users[‹user_id›].name\n",
            "‹a1b2c3d4› («Odalys Fenwright» ‹2026-03-14›  ‹12›) fn ‹apply_discount›(order: &Order) {",
            "^‹a1b2c3d4› src/‹billing.rs› («Teodor Quillam» ‹2026-03-14 09:30:00 +0100› ‹13›)     let ‹rate› = ‹0.15›;",
            "const reviewer = \"«Teodor Quillam»\";\nexport function ‹assignReviewer›(‹prId›) {}",
            "class ‹QuillamExporter›:  # owner: «Teodor Quillam»",
            // a date or an ID beside private account data
            "{\"created_at\": \"‹2026-03-14T09:30:00Z›\", \"request_id\": \"‹req_8f2a9c1d7e›\", \"iban\": \"«DE00 1234 5678 9012 3456 78»\"}",
            "DOB: «1984-07-21», joined ‹2026-03-14›",
            "Ticket ‹ABC-1234› opened by Customer ID «48213» on ‹2026-03-14›",
            "Order ‹ORD-2026-0412› paid from account «4410228891» on ‹2026-03-14›",
            // a type beside a value: a field named like a secret is declared with a type, and assigned a secret
            "struct Config {\n    api_key: ‹String›,\n    token: ‹Option<String>›,\n}",
            "interface Config {\n  apiKey: ‹string›;\n  password: ‹string›;\n}",
            "class Settings(BaseModel):\n    secret_key: ‹SecretStr›\n    db_password: ‹str›\n",
            "api_key_type: ‹String›\napi_key: «StringFake77»\n",
            // a variable beside a value
            "environment:\n  DB_PASSWORD: ‹${DB_PASSWORD}›\n  API_TOKEN: ‹$API_TOKEN›\n  DB_PORT: ‹5432›\n",
            "password: ${DB_PASSWORD:-«fake-default-pw»}",
            "let line = format!(\"api_key: {‹secret›}\");\nlet header = format!(\"token: {{ ‹token› }}\");",
            "api_key: «Zq7Lm2xFake»\n",
            "DB_PASSWORD=«$uperFake5ecret»\nAPI_KEY=«{k7Qz9fPw2x}»\n",
            // offsets after CJK text and emoji, quotes and punctuation
            "✅ 已通知 «odalys.fenwright@example.test»，端口 ‹5432› 已开放",
            "🔐 DATABASE_URL=\"postgres://svc:«Fake-Pw-77x»@‹db.example.test›:‹5432›/app\"",
            "数据库密码：«FakePw-5432-zz»，端口：‹5432›",
            "password='«Fake;Pw,5432»'",
            "curl -fsS --user 'fixture:«quiet»' https://‹api.example.test›/v1/check",
            "curl -u fixture:«sim123» --user=\"svc:«short;&:test»\" https://‹api.example.test›/",
            "db.pass = «a32b9d11fe72cc11aa»\nDB_PORT=‹5432›",
            "const password = \"«12ab34cd»\";\nlet token = \"«String»\";",
            "settings = {'password': '«tiny»', 'passphrase': '«test-pass-77»'}",
            "connect(password=\"«quiet»\", port=‹5432›)",
            "{\"tokens\":[\"«0a12b3c45d6e789f»\",\"«f1e23a45-6789-44b1-9999-12345ffe6789»\"],\"port\":‹5432›}",
            "{'access_token': ['«FakeValue13»', '«abcd0123abdef012»'], 'max_tokens': ‹2048›}",
            "{\"request_id\":\"‹1a23b456-ffff-4fff-aaaa-aaaabbbbcccc›\",\"nonce\":\"«0a12b3c45d6e789f»\"}",
            "api_key = ‹os.getenv›(\"‹SERVICE_KEY›\", \"«fake-default-7878»\")",
            "token = ‹process.env.API_TOKEN› || '«demo-1234»';",
            "password = ‹config.get›('‹DB_PASSWORD›', '«quiet»')",
            "secret = ‹os.getenv›('‹API_TOKEN›', default='«fake-default-222»')",
            "auth_token = ‹env::var›(\"‹AUTH_TOKEN›\").unwrap_or(\"«fake-default»\".into());",
            "token = ‹self.token›\npassword = ‹this.credentials.password›;",
            "password: ‹Optional[str]› = '«quiet»'",
            "password:\n  «shortfixture»\nport: ‹5432›",
            "tokens = [«de11ab45bf0166ba», «91a9c314852b1983»]",
            "token = '«self.token»'",
            "api_key_file = ‹/etc/demo/config.env›",
            "TOKEN_COUNT=‹120000›",
            "API_KEY=‹[SECRET_222]›",
            "password = ‹os.environ›[\"‹DB_PASSWORD›\"]\ntoken = ‹std::env::var›(\"‹API_TOKEN›\")?;",
            "AUTH_TOKEN=\nDB_PORT=‹5432›",
            "API_KEY=«1234»\nDB_PORT=‹5432›",
            // code, a reference or a word that stands where a value could
            "GITHUB_TOKEN=‹$(gh auth token)› ‹./release.sh›\nDB_PASSWORD=«Xy7(kL9)mn»\n",
            "self.token = ‹token›\npassword = ‹request.form›[‹\"password\"›]\ntoken = ‹await create_token›(user)\nsecret = b\"«tr0ub4dor3xyz»\"\n",
            "env:\n  GITHUB_TOKEN: ‹${{ secrets.GITHUB_TOKEN }}›\n  API_TOKEN: «tr0ub4dor3xyz»\npermissions:\n  id-token: ‹write›\n",
            "password: \"‹{{ .Values.db.password | quote }}›\"\napi_key: \"«tr0ub4dor3xyz»\"\n",
            "token_type: ‹bearer›\ntoken_endpoint: ‹/oauth/token›\nauth: ‹required›\naccess_token: «tr0ub4dor3xyz»\n",
            "secret_name = \"‹app-db-credentials›\"\npassword = ‹var.db_password›\nauth_user_name = \"«mkowalczyk»\"\n",
            "password = «f8xK{2}vTq9mW»\n",
            "DB_PASSWORD=«Summer(2024)»\nexport SMTP_PASS=«river(stone)»\npassword = ‹token_hex›(16)\n",
            "token_count: ‹1841›\naccess_token_ttl: ‹3600›\ndb_password: «tr0ub4dor3xyz»\n",
            "OPENAI_API_KEY=‹<your key>›\nAPI_KEY=‹your-api-key-here›\nAPI_TOKEN=«tr0ub4dor3xyz»\n",
            "stringData:\n  password: |-\n    «correct-horse-battery-9»\n  ‹user›: ‹app›\n",
            "api_key: >-\n  «correct-horse-battery-9»\nport: ‹8443›\n",
            "password = (\n    \"«correct-horse-battery-9»\"\n)\nport = ‹5432›\n",
            "password: str = (\n    \"«correct-horse-battery-9»\"\n)\nport = ‹5432›\n",
            "export DEPLOY_TOKEN=\\\n«correct-horse-battery-9»\n‹./release.sh›\n",
            "password: ‹|›\n  ‹The password that the job uses.›\n",
            "PASSWORD=\"«abc#def5432»\"",
            "{\"password\": \"«Fake\\\"Pw5432»\", \"port\": ‹5432›}",
        ];
        let mut failures = vec![];
        for mut detector in detectors() {
            for (i, src) in cases.iter().enumerate() {
                let (text, secret, useful) = marked(src);
                let spans = super::refine(&text, &super::detect_prose(&mut detector, &[&text]).unwrap()[0]);
                let covered = |at: usize| spans.iter().any(|s| s.start <= at && at < s.end);
                let labels = |s: usize, e: usize| spans.iter().filter(|sp| sp.start < e && s < sp.end).map(|sp| sp.label.as_str()).collect::<Vec<_>>();
                for (k, &(s, e)) in secret.iter().enumerate() {
                    let chars: Vec<usize> = text[s..e].char_indices().map(|(j, _)| s + j).collect();
                    let open = chars.iter().filter(|&&at| !covered(at)).count();
                    if open > 0 {
                        failures.push(format!("{} case {i} secret {k}: {open} of {} characters left, found {:?}", detector.name(), chars.len(), labels(s, e)));
                    }
                }
                for (k, &(s, e)) in useful.iter().enumerate() {
                    if spans.iter().any(|sp| sp.start < e && s < sp.end) {
                        failures.push(format!("{} case {i} useful {k}: replaced as {:?}", detector.name(), labels(s, e)));
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));

        // the same rules keep their secret evidence: a key that names a password, a number named as a passport
        let left = |src: &str, label: &str| {
            let (text, secret, _) = marked(src);
            let spans = super::refine(&text, &[Span { start: secret[0].0 - 1, end: secret[0].1, label: label.into() }]);
            text[secret[0].0..secret[0].1].char_indices().filter(|&(j, _)| !spans.iter().any(|s| s.start <= secret[0].0 + j && secret[0].0 + j < s.end)).count()
        };
        assert_eq!(left("DB_PASS=«correct-horse-battery»", "secret"), 0);
        assert_eq!(left("PASS: «correct-horse-battery»", "secret"), 0);
        assert_eq!(left("docker run -e API_KEY=«correct-horse-battery-staple» app", "secret"), 0);
        assert_eq!(left("const apiKey = \"«correct-horse-battery-staple»\";", "secret"), 0);
        let host = "docker run -e DB_HOST=db.example.org app";
        let at = host.find('=').unwrap();
        assert!(super::refine(host, &[Span { start: at, end: at + 15, label: "secret".into() }]).is_empty());
        // a variable in double braces, with spaces inside, is judged with both closing braces
        let tpl = "Bearer {{ DB_PASSWORD }}";
        let at = tpl.find('D').unwrap();
        assert!(super::refine(tpl, &[Span { start: at, end: at + 11, label: "secret".into() }]).is_empty());
        assert_eq!(left("PASSPORT=«12345»", "account_number"), 0);
        assert_eq!(left("passport: «12345»", "account_number"), 0);
        // and they find nothing where no value is given: a password prompt, a variable, an uncommitted line
        for text in [
            "mysql -u root -p orders",
            "mysqldump --password=$DB_PASSWORD orders",
            "pip install mysql-connector -pre",
            "curl --user \"$USER:$PASSWORD\" https://api.example.test/ping",
            "max_tokens=1024\ntokens = ['public', 'class', 'static']",
            "AUTH_TOKEN=\nDB_PORT=5432",
            "api_key = os.getenv(\"API_KEY\")\ntoken = process.env.API_TOKEN",
            "password: Optional[str] = None",
            "user.password == \"synthetic\"",
            "token: String\napi_key: str",
            "00000000 (Not Committed Yet 2026-03-14  12) x = 1",
        ] {
            assert!(super::refine(text, &[]).is_empty(), "{text}");
        }
    }

    /// Ordinary developer material, by kind: nothing in it may be replaced, neither alone nor when all of it goes through
    /// one map that already holds private values. `known` has texts in which something still is replaced, and why; when
    /// one of them changes, it moves to the others or gets a new reason.
    #[test]
    fn ordinary_developer_text_stays_unchanged() {
        let corpus: Value = serde_json::from_str(include_str!("testdata/unchanged.json")).unwrap();
        let text_of = |v: &Value| v.as_str().unwrap().to_string();
        let texts: Vec<(&String, String)> =
            corpus["unchanged"].as_object().unwrap().iter().flat_map(|(kind, texts)| texts.as_array().unwrap().iter().map(move |t| (kind, text_of(t)))).collect();
        assert!(texts.len() >= 150);
        let open = || DISTILLED.open(&DISTILLED.dir()).unwrap();
        let mut detector = open();
        let mut replaced = |text: &str| super::refine(text, &super::detect_prose(&mut detector, &[text]).unwrap()[0]);
        let mut changed = vec![];
        for (kind, text) in &texts {
            for s in replaced(text) {
                let line = text[..s.start].matches('\n').count();
                changed.push(format!("{kind}, alone: {:?} in {:?}", &text[s.start..s.end], text.lines().nth(line).unwrap()));
            }
        }
        let mut vault = Vault::new(open());
        let private = "Reviewed by Odalys Fenwright <odalys.fenwright@example.test>, +1 415 555 0198\nDB_PASSWORD=CobaltMeadow-42\n";
        for _ in 0..2 {
            assert_eq!(vault.redact_in(private, Some("one")).unwrap().matches('[').count(), 4);
        }
        for (kind, text) in &texts {
            let after = vault.redact_in(text, Some("one")).unwrap();
            changed.extend(text.lines().zip(after.lines()).filter(|(a, b)| a != b).map(|(a, b)| format!("{kind}, in one map: {a:?} became {b:?}")));
        }
        assert!(changed.is_empty(), "{} lines changed:\n{}", changed.len(), changed.join("\n"));
        for entry in corpus["known"].as_array().unwrap() {
            let text = text_of(&entry["text"]);
            let now: Vec<&str> = replaced(&text).iter().map(|s| &text[s.start..s.end]).collect();
            assert_eq!(serde_json::json!(now), entry["replaced"], "{text:?} no longer changes as `known` says ({})", text_of(&entry["why"]));
        }
    }

    /// `$NAME` is left as a variable only when NAME reads as one: words joined by underscores. A dollar sign in front
    /// of a value with digits does not make it a reference.
    #[test]
    fn a_dollar_value_with_digits_stays_replaced() {
        for (text, value) in [("DB_PASSWORD=$QWERTY7\n", "QWERTY7"), ("--password=$ZX9KQ2PLM8", "ZX9KQ2PLM8")] {
            let spans = super::refine(text, &[]);
            let at = text.find(value).unwrap();
            assert!(spans.iter().any(|s| s.start <= at && s.end >= at + value.len()), "{text}: {} spans", spans.len());
        }
        for text in ["DB_PASSWORD=$DB_PASS\n", "DB_PASSWORD=${DB_PASSWORD_2}\n", "--password=$PGPASSWORD"] {
            assert!(super::refine(text, &[]).is_empty(), "{text}");
        }
    }
}
