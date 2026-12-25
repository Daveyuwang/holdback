//! Credentials by the place where they are written: after their key, as an option, in a header, a URL, a table or a sentence.
//! The place says how much the value itself has to show. The detector misses short passwords and IDs at such places, and it
//! takes the name of a variable for the password that it holds.
use crate::detect::Span;
use crate::precision::{CONSTANT, CSV_FIELD, NEAR, Range, all, re, since_last, until_next};
use fancy_regex::{Captures, Match, Regex};
use std::sync::LazyLock;

/// What a value has to show before it is a credential.
#[derive(Clone, Copy, PartialEq)]
enum Proof {
    /// Nothing: only a credential stands there, and a password may be a word.
    Place,
    /// It is not a single word.
    Password,
    /// It is not made of words. Names and stand-ins are, but no token or key is.
    NoWords,
    /// Letters and digits take turns, or other marks stand between them.
    Random,
}

impl Proof {
    fn holds(self, value: &str) -> bool {
        match self {
            Proof::Place => true,
            Proof::Password => value.len() >= 4 && value.contains(|c: char| !c.is_alphabetic()),
            Proof::NoWords => !words(value),
            Proof::Random => random(value),
        }
    }
}

/// Whether a value is made of words, as `refresh-token`, `userName`, `users.id` or `Your new key`, each with up to two digits at its
/// end. A long run of letters without a vowel among five of them is no word.
pub fn words(value: &str) -> bool {
    let word = |part: &str| {
        let letters = part.trim_end_matches(|c: char| c.is_ascii_digit());
        let vowel = |c: char| "aeiouyAEIOUY".contains(c);
        part.len() - letters.len() <= (if letters.is_empty() { 4 } else { 2 }) && letters.chars().all(char::is_alphabetic) && (letters.len() < 12 || letters.split(vowel).all(|run| run.len() < 5))
    };
    !value.ends_with('=') && value.split(|c: char| !c.is_alphanumeric()).all(word)
}

/// Whether a value could be a name in code or a product's: one or two words with a few digits, as `Tls13AeadAlgorithm` or `user_password`.
pub fn name_like(value: &str) -> bool {
    let digits = value.bytes().filter(u8::is_ascii_digit).count();
    digits <= 4
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
        && value.matches('-').count() < 2
        && value.split(|c: char| !c.is_ascii_alphabetic()).filter(|run| !run.is_empty()).all(|run| run.len() > 2 && words(run))
}

/// Whether a value reads as generated and not as a name with a number, a date, a path or an address.
fn random(value: &str) -> bool {
    let bytes = value.as_bytes();
    let digits = bytes.iter().filter(|b| b.is_ascii_digit()).count();
    let turns = bytes.windows(2).filter(|pair| pair[0].is_ascii_digit() && pair[1].is_ascii_alphabetic()).count();
    let marks = value.contains(|c: char| c.is_ascii_punctuation() && !"_.-:/".contains(c));
    value.len() >= 6
        && value.is_ascii()
        && digits > 0
        && digits < value.len()
        && (digits >= 4 || turns >= 2 || marks)
        && !value.starts_with(['/', '.', '~', '$', '%', '#', '@', '*'])
        && !value.starts_with("0x")
        && !value.contains("://")
        && !NUMERIC.is_match(value).unwrap_or(false)
}
/// A date, a time, a version, a range or a number with its unit.
static NUMERIC: LazyLock<Regex> = LazyLock::new(|| re(r"^v?[0-9][0-9.,:/_+-]*(?:T[0-9:.]+Z?|[A-Za-z]{0,3})$"));

/// Type names that a field named like a secret is declared with in code.
const TYPE_WORDS: &[&str] = &[
    "String", "string", "str", "bool", "boolean", "number", "int", "integer", "float", "double", "char", "bytes", "Bytes", "i8", "i16", "i32",
    "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32", "f64", "Option", "Optional", "Vec", "Box", "Arc", "Rc", "Cow",
    "SecretStr", "SecretString", "SecretBytes", "Secret", "Zeroizing", "PathBuf", "Path", "Uuid", "UUID", "static", "Any", "any", "unknown",
    "object", "None",
];

/// A variable that a template, a shell or a format string fills in: `${DB_PASSWORD}`, `$TOKEN`, `{secret}`,
/// `{{ api_key }}`, `${{ secrets.TOKEN }}`, `{{ .Values.token | quote }}`, `${TOKEN:?missing}`. A default after it, as in
/// `${DB_PASSWORD:-...}`, is a value and does not match, and neither does a value that only starts with `$`, as
/// `$uperS3cret` in a dotenv file.
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    let name = r"([A-Za-z_][A-Za-z0-9_.]*)";
    re(&format!(
        r"^(?:\$?\{{\{{[ \t]*\.?([A-Za-z_][A-Za-z0-9_.-]*)(?:[ \t]*\|{{1,2}}[ \t]*[A-Za-z_.][A-Za-z0-9_.-]*)*[ \t]*\}}\}}|\$?\{{[ \t]*{name}(?::?\?[^{{}}]*|[ \t]*)\}}|\$([A-Z_][A-Z0-9_]*))$"
    ))
});

/// Whether `start..end`, with the braces and `$` right around it, names a variable instead of holding a value. A
/// name that mixes letters and digits like a random token (`{k7Qz9fPw2}`) may be a value in braces.
pub fn reference(text: &str, start: usize, end: usize) -> bool {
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

/// What stands where a credential goes: `auth: required`, `id-token: write`, `API_KEY=your-api-key`, `<your token>`, `changeme`, `%s`, the
/// default password of a service, or a shell command that reads it, but not one that is given it to print.
static STAND_IN: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?xi)^(?:
        required|optional|enabled|disabled|none|null|nil|undefined|true|false|yes|no|read|write|empty|unset|unknown|invalid|missing|incorrect
        | (?:my|your|some|test|fake|dummy|example|sample|default|insert|enter|put|add|replace|from|via|see)(?:[-_\ ][a-z]+)+ | (?:my|your|test|fake|dummy)?(?:secret|password|passwd|token|api[-_]?key|key)
        | ok | okay | set | present | absent | stored | changed | hidden | masked | expired | revoked | rotated | found | accepted | rejected | valid | verified | provided | configured
        | change[-_\ ]?(?:me|it|this)(?:[-_\ ][a-z]+)* | place[-_]?holder | redacted | pass | pwd | credentials? | string | text | example | test | dummy | foo | bar | baz | foobar | todo | tbd
        | admin | root | guest | user | username | postgres | mysql | mariadb | mongo | redis | rabbitmq | minio | minioadmin | elastic
        | \$[0-9@\#*?!] | \$\{?[a-z_]*(?:pass|pwd|token|secret|key|auth|cred)[a-z_]*\}? | <[^<>]*> | \[[A-Z_\ ]+\] | %[a-z] | %\([a-z_]+\)s | \$\((?!\s*(?:echo|printf)\b)[^\r\n]+\)
    )$")
});
static MASK: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:\[(?:SECRET|PRIVATE_[A-Z_]+)_\d+\]|\[REDACTED\]|<REDACTED>)$"));
static PLACEHOLDER_CRED: LazyLock<Regex> = LazyLock::new(|| re(r"^\\?\[[A-Z][A-Z0-9_\[\]*+-]*\\?\]$"));
/// Not a value: `)` after the last argument of a call, `{}`, `...`, `~`, or the mark in front of a block of YAML.
static SYNTAX: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:[^A-Za-z0-9]{1,2}|\.{3})$"));

fn stand_in(value: &str) -> bool {
    let first = value.chars().next();
    let same = value.len() > 2 && value.chars().all(|c| Some(c) == first);
    let short = value.len() < 4 && value.bytes().all(|b| b.is_ascii_alphabetic());
    same || short || value.len() < 3 || type_name(value) || [&*STAND_IN, &*SYNTAX, &*MASK, &*PLACEHOLDER_CRED].iter().any(|rx| rx.is_match(value).unwrap_or(false))
}

/// Tokens that show by their beginning what they are.
static SECRET_RE: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    all(&[
        r"\bAKIA[0-9A-Z]{16}\b",
        r"\bASIA[0-9A-Z]{16}\b",
        r"\bghp_[A-Za-z0-9]{30,}\b",
        r"\bgithub_pat_[A-Za-z0-9_]{40,}\b",
        r"\bglpat-[A-Za-z0-9_-]{20,}\b",
        r"\bsk-(?:proj-|ant-)?[A-Za-z0-9_-]{20,}\b",
        r"\b[rs]k_live_[A-Za-z0-9]{16,}\b",
        r"\bxox[abprs]-[A-Za-z0-9-]{10,}\b",
        r"\bAIza[0-9A-Za-z_-]{35}\b",
        r"\bnpm_[A-Za-z0-9]{30,}\b",
        r"\bTlRMTVNT[A-Za-z0-9+/]{16,}={0,2}", // NTLM
        r"\bS[ACNOUX][A-Z2-7]{56}\b",           // the seed of a NATS key
        r"\b[0-9]{8,10}:AA[A-Za-z0-9_-]{33}\b", // a Telegram bot
        r"\b[MNO][A-Za-z0-9_-]{23,25}\.[A-Za-z0-9_-]{6}\.[A-Za-z0-9_-]{27,38}\b", // a Discord bot
        r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b",
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]+?-----END [A-Z ]*PRIVATE KEY-----",
    ])
});
/// The same for services whose prefix is short or may begin a name, so the rest has to look random.
static PREFIXED: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\b(?:gh[ousr]_|gl(?:dt|rt|soat|ptt)-|pypi-|rubygems_|dckr_pat_|hf_|gsk_|xai-|nvapi-|pplx-|r8_|lin_api_|figd_|shp(?:at|ss|ca|pa)_|sq0(?:atp|csp)-|whsec_|GOCSPX-|ya29\.|SG\.|do[op]_v1_|sbp_|sntrys_|tskey-|PMAK-|hv[sb]\.|glsa_|ntn_|xapp-|AGE-SECRET-KEY-1)[A-Za-z0-9_.+/=-]{16,}")
});

pub static URL_CRED: LazyLock<Regex> = LazyLock::new(|| re(r"://([^/\s:@]*):([^@\s/]+)@"));
pub static URL_KEY_AT: LazyLock<Regex> = LazyLock::new(|| re(r"://([0-9a-f]{16,})@"));
const SECRET_KEY_NAME: &str = r"[A-Za-z0-9_.-]*(?:PASSWORD|PASSWD|PASSPHRASE|PWD|SECRET|(?:(?<![A-Za-z])TOKEN|(?-i:(?<=[a-z])Token|(?<=[A-Z])TOKEN))(?![A-Za-z])|API_?KEY|ACCESS_?KEY|PRIVATE_?KEY|_KEY|AUTH(?![a-z]))[A-Za-z0-9_.-]*";
/// A key name that says its value is a secret, as `API_KEY`, `apiKey` or `auth`.
pub static SECRET_KEY: LazyLock<Regex> = LazyLock::new(|| re(&format!("(?i)^{SECRET_KEY_NAME}$")));
static CREDENTIAL_FIELD: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)(?:^|[_.-])(?:pass|password|passphrase|passwd|pwd|secret|token|(?:access|refresh|auth|id)[_-]?token|(?:api|access|account|private|secret)[_-]?key)$|(?-i:[a-z](?:Token|Password|Secret|ApiKey|PrivateKey|AccessKey|AccountKey|SecretKey|Passphrase|Passwd|Pwd))$")
});
/// A field for a password, which may be a word. Tokens and keys are generated.
static PASSWORD_FIELD: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)pass(?:word|wd|phrase|code)?$|pwd$"));
/// The name of a variable of the environment.
static CONSTANT_KEY: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Z][A-Z0-9_]+$"));
/// A key that says where a secret is or what kind it is, or the key of a table, a queue or a cache: `token_type: bearer`,
/// `secret_name = "app-db"`, `AUTH_HEADER=X-Api-Key`, `sort_key: createdAt`. A user name is still one.
static DESCRIBES: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?x)
        (?i:[_.-](?:header|env|var|field|param|prefix|type|kind|provider|method|mode|scheme|url|uri|endpoint|route|path|file|dir|stdin)$)
        | [a-z](?:Header|Env|Var|Field|Param|Prefix|Type|Kind|Provider|Method|Mode|Scheme|Url|URL|Uri|URI|Endpoint|Route|Path|File|Dir)$
        | (?i:(?<!user)[_.-]name$) | (?<!ser)Name$
        | (?i:(?:^|[_.-])(?:primary|foreign|sort|partition|hash|range|routing|cache|group|index)_?key$)")
});
/// A name, a path or an address without a random part: `X-Auth-Token`, `/oauth/token`, `https://auth.example.com/v1/token`.
static PLAIN: LazyLock<Regex> = LazyLock::new(|| re(r"^(?!.*[A-Za-z]{25})(?:https?://[\w.-]+(?::\d{2,5})?)?(?:/v\d|[A-Za-z_./: -])+$"));
/// A key that counts or measures, or the number of a word in a vocabulary: `token_count`, `access_token_ttl`, `eos_token_id`, `passwordMinLength`.
static MEASURES: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i:[_.-](?:count|limit|budget|usage|size|length|ttl|lifetime|timeout|expires_in)$)|[a-z](?:Count|Limit|Budget|Usage|Size|Length|Ttl|TTL|Lifetime|Timeout|ExpiresIn)$|(?i:token_?ids?$|^(?:[a-z]+_)*(?:per|max|min|num)_)"));

/// Whether a key says that its value is a credential, and not where one is kept, of what kind it is or how long it lasts.
pub fn names_credential(key: &str) -> bool {
    let is = |rx: &Regex| rx.is_match(key).unwrap_or(false);
    (credential_field(key) || is(&SECRET_KEY)) && !is(&DESCRIBES) && !is(&MEASURES)
}

/// Places other than an assignment where a credential stands. The last group of a match is the value. Where a group is
/// called `key`, that has to name a credential.
static PLACES: LazyLock<Vec<(Proof, Regex)>> = LazyLock::new(|| {
    // a quoted value, or one without quotes in a command
    let value = r#"(?:"((?:[^"\\\r\n]|\\.)+)"|'([^'\r\n]+)'|([^\s"'`,;<>|&(){}\[\]\\-][^\s"'`,;<>|&(){}\[\]\\]*))"#;
    let quoted = r#"(?:"((?:[^"\\\r\n]|\\.)+)"|'((?:[^'\\\r\n]|\\.)+)')"#;
    let key = r"(?<key>[A-Za-z_][A-Za-z0-9_.-]*)";
    // a space or the next line, which may begin with a number or a mark
    let gap = r"(?:[ \t]+|[ \t]*\r?\n(?:[^\n]*?[\t→:+>-])??[ \t]*)";
    let places = [
        // the address of a Slack webhook is the credential
        (Proof::Place, r"hooks\.slack\.com/services/([A-Za-z0-9/]+)".into()),
        // Authorization: Basic dXNlcjpwYXNz
        (Proof::NoWords, r#"(?i)authorization["'`]?[ \t]*(?:=>|[:=,])[ \t]*["'`]?(?:basic|bearer|token|apikey|key)[ \t]+([^\s"'`,;<>(){}\\]{6,})"#.to_string()),
        (Proof::NoWords, r"(?i)\bbearer ([A-Za-z0-9._~+/-]{16,}=*)".into()),
        // --password secret, --api-key=secret
        (Proof::NoWords, format!(r#"(?:^|[\s"'\[(])--?{key}(?:=|[ \t]+){value}"#)),
        (Proof::Place, format!(r#"(?i)(?:^|[\s"'])--(?:[a-z]+-)?(?:password|passwd)={value}"#)),
        // a password after its flag: mysql -psecret, redis-cli -a secret, sshpass -p secret, openssl -passin pass:secret
        (Proof::Place, format!(r#"(?m)(?:^|[\s;&|(/:+>-])(?:mysql|mysqldump|mysqladmin|mariadb|mariadb-dump)(?=[ \t])[^\n|;&]*?\s-p{value}"#)),
        (Proof::Place, format!(r#"(?m)(?:^|[\s;&|(/:+>-])(?:redis-cli(?=[ \t])[^\n|;&]*?\s-a|sshpass[ \t]+-p)[ \t]*{value}"#)),
        (Proof::Place, r#"-pass(?:in|out)?[ \t]+pass:([^\s"'`]+)"#.into()),
        // gh secret set API_KEY --body secret, aws secretsmanager create-secret --secret-string secret
        (Proof::NoWords, format!(r#"(?m)\b(?:secrets?|secretsmanager|keyvault)[ \t][^\n|;&]*?[ \t]--?(?:body|b|value|secret-string|data)(?:=|[ \t]+){value}"#)),
        // machine api.example.com login app password secret
        (Proof::Place, format!(r"\bmachine[ \t]+\S+{gap}login[ \t]+\S+{gap}password[ \t]+(\S+)")),
        // ENV API_TOKEN secret
        (Proof::Place, format!(r"(?m)^(?:[^\n]*[→\t:+>-])?[ \t]*ENV[ \t]+{key}[ \t]+(\S+)")),
        (Proof::NoWords, format!(r#"(?i)[?&](?:code|{key})=([^&\s#"'`<>)\]}}]+)"#)),
        // <password>secret</password>
        (Proof::NoWords, format!(r"<(?:[A-Za-z][A-Za-z0-9-]*:)?{key}>([^<>\s]+)</")),
        // name: API_KEY, value: secret
        (Proof::NoWords, format!(r#"(?i)\b(?:name|key)["']?[ \t]*[:=][ \t]*["']?{key}["']?[ \t]*,?{gap}?(?:["'{{,]+[ \t]*)?value["']?[ \t]*[:=][ \t]*{value}"#)),
        // IDENTIFIED BY 'secret', WITH PASSWORD 'secret'
        (Proof::Place, r"(?i)\b(?:identified[ \t]+by|(?:with|user|role|login)\b[^;\n]*?[ \t]password)[ \t]+'((?:[^'\\\r\n]|\\.)+)'".into()),
        // setenv("API_KEY", "secret"), builder.password("secret")
        (Proof::Random, format!(r#"[A-Za-z0-9_][ \t]*\([ \t]*["']{key}["'][ \t]*,[ \t]*{quoted}"#)),
        (Proof::Random, format!(r"\b{key}\([ \t]*{quoted}[ \t]*\)")),
        // the password is secret, 密码是 secret
        (Proof::Random, r#"(?i)\b(?:password|passphrase|passcode|token|api[ _-]?key|secret(?:[ _-]key)?|credentials?)[ \t]+(?:is|was)[ \t]*:?[ \t]*["'`]?([^\s"'`,;]+)"#.into()),
        (Proof::Password, format!(r"(?i)\b(?:password|passphrase|passcode)[ \t]+(?:is|was)[ \t]*:?[ \t]*{quoted}")),
        (Proof::Password, r#"(?:密码|口令|密钥|秘钥|令牌|授权码)[ \t]*(?:[：:=]|是|为)[ \t]*["'`“「]?([!-~]{6,})"#.into()),
        // db.example.com:5432:app:app:secret in .pgpass
        (Proof::Place, r"(?m)^[A-Za-z0-9.*-]+:(?:[0-9]+|\*):[^:\s]+:[^:\s]+:([^:\s]+)$".into()),
    ];
    places.map(|(proof, pattern)| (proof, re(&pattern))).into()
});
// Only curl's -u/--user option takes a user:password pair. Preserve the login and any colons in the password.
static CURL: LazyLock<Regex> = LazyLock::new(|| re(r#"(?m)(?:^|[ \t;&|(/:+>-])curl[ \t](?:[^\n;&|"']|"[^"\n]*"|'[^'\n]*')*"#));
static CURL_USER: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?:^|[ \t])(?:-u[ \t]*|--user(?:=|[ \t]+))(?:"[^":\r\n]*:([^"\r\n]+)"|'[^':\r\n]*:([^'\r\n]+)'|[^\s:"']*:([^\s"']+))"#)
});

/// Credentials by rule. `holes` gets what is none although it stands beside a key: names, types and stand-ins.
pub fn find(text: &str, holes: &mut Vec<Range>) -> Vec<Span> {
    let mut out = vec![];
    for rx in SECRET_RE.iter() {
        group_spans(rx, text, 0, "secret", &mut out);
    }
    let mut add = |c: &Captures<str>, start: usize, proof: Proof, holes: &mut Vec<Range>| {
        let value = c.iter().flatten().last().unwrap();
        // a mark at the end belongs to the sentence, unless a quote or another mark follows
        let ends = text[start + value.end()..].chars().next().is_none_or(char::is_whitespace);
        let shown = if ends { value.as_str().trim_end_matches(['.', ',', ':', ';']) } else { value.as_str() };
        let (from, to) = (start + value.start(), start + value.start() + shown.len());
        if stand_in(&text[from..to]) {
            holes.push((from, to));
        } else if proof.holds(&text[from..to]) && !sentence(&text[from..to]) {
            literal(&mut out, text, from, to);
        }
    };
    for c in PREFIXED.captures_iter(text).flatten() {
        add(&c, 0, Proof::Random, holes);
    }
    for c in URL_CRED.captures_iter(text).flatten() {
        add(&c, 0, Proof::Place, holes);
    }
    for (proof, rx) in PLACES.iter() {
        for c in rx.captures_iter(text).flatten() {
            let key = c.name("key").map(|key| key.as_str());
            if key.is_none_or(names_credential) {
                let password = key.is_some_and(|key| PASSWORD_FIELD.is_match(key).unwrap_or(false));
                add(&c, 0, if password && *proof != Proof::Place { Proof::Password } else { *proof }, holes);
            }
        }
    }
    for cmd in CURL.find_iter(text).flatten() {
        for c in CURL_USER.captures_iter(cmd.as_str()).flatten() {
            add(&c, cmd.start(), Proof::Place, holes);
        }
    }
    group_spans(&URL_KEY_AT, text, 1, "secret", &mut out);
    assignments(text, &mut out, holes);
    columns(text, &mut out);
    out
}

/// The key that the value at byte offset `at` is assigned to: `API_KEY` in `API_KEY=value`, `apiKey` in `apiKey = "value"`.
pub fn key_before(text: &str, at: usize) -> &str {
    let head = text[..at].trim_end_matches([' ', '\t', '=', ':', '"', '\'']);
    let from = head.char_indices().rev().take_while(|&(_, c)| c.is_ascii_alphanumeric() || "-_.".contains(c)).last().map_or(head.len(), |(i, _)| i);
    &head[from..]
}

/// A key and what puts its value after it. What the right-hand side is, a type, a lookup or a value, is read after that.
static ASSIGNMENT: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?m)(?:^|[^A-Za-z0-9_.])([A-Za-z_][A-Za-z0-9_.-]*)(\\?["'`]?\]?\??)[ \t]*(:=|=>|[:=])"#));
static QUOTED: LazyLock<Regex> = LazyLock::new(|| re(r#"^(?:"((?:[^"\\\r\n]|\\.)*)"|'((?:[^'\\\r\n]|\\.)*)'|`((?:[^`$\r\n]|\$(?!\{))*)`)"#));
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
/// A type and the `=` in front of the default: `password: str = "..."`, `const API_KEY: &str = "..."`.
static TYPED_DEFAULT: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"^(?:&(?:'[a-z_]+[ ])?)?[A-Za-z_][A-Za-z0-9_.:]*(?:[\[<][^=\r\n]*[\]>])?(?:[ ]?\|[ ]?[A-Za-z_][A-Za-z0-9_.\[\]]*)*(?:[ \t]+=(?![=>])[ \t]*|=(?=["']))(?:\([ \t]*\r?\n[ \t]*)?"#)
});
/// What stands before a value that has the next line to itself: `(` or `\`, or `|` and `>` in YAML. A block of YAML with
/// more than one word in its first line is a text.
static NEXT_LINE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:[(\\][ \t]*\r?\n[ \t]*|[|>][+-]?[ \t]*\r?\n[ \t]+(?=\S+[ \t]*(?:\r?\n|$)))"));

/// The object that a key holds: `"password": {"type": "string"}`.
static OBJECT: LazyLock<Regex> = LazyLock::new(|| re(r#"^\{[ \t]*(?:["'}\r\n]|[A-Za-z_][A-Za-z0-9_-]*[ \t]*[:=,]|$)"#));

/// What may stand in front of the text of a line: its number, the file and line that a search gives, and the marks of a diff, a quote
/// or a list. The third group is the rest up to the text, and the fourth holds the words that declare a variable.
static LEAD: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:[ \t]*[0-9]+(?:→|\t|[:-]|[ ]?[|│])|([^\s:=]+)[:-][0-9]+[:-]|([^\s:=]*[./][^\s:=]*):)?((?:[ \t]*[+>*-])*[ \t]*(?:export[ \t]+)?)((?:(?:pub(?:\([a-z]+\))?|let|const|var|val|static|mut|readonly|public|private|protected|final|declare|def)[ \t]+)*)$")
});

/// The unquoted value that `rhs` starts with: up to a space, to the quote that the key stands behind, to a line break written as
/// `\n`, or to the next key of a list such as `user=app,password=...`.
fn bare_value(rhs: &str, quote: Option<char>) -> &str {
    let next_key = |rest: &str| {
        let name = rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || "_.-".contains(c));
        name.len() < rest.len() && name.starts_with('=')
    };
    let end = |&(i, c): &(usize, char)| {
        let rest = &rhs[i + c.len_utf8()..];
        c.is_whitespace() || Some(c) == quote || (c == '\\' && rest.starts_with(['n', 'r', 't', '"'])) || (",;&".contains(c) && next_key(rest))
    };
    let end = rhs.char_indices().find(end).map_or(rhs.len(), |(i, _)| i);
    rhs[..end].trim_end_matches([',', ';', '"', '\''])
}

/// A name in code at the start of a right-hand side, with what may stand before it, and the rest of the line.
static NAME: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^((?:&(?:'[a-z_]+[ ])?(?:mut[ ])?|\*(?:const[ ]|mut[ ])?|::|(?:await|new|not|typeof|void|yield|lambda|readonly|dyn|impl|mut|ref|async)[ ])*)([A-Za-z_$][A-Za-z0-9_$]*(?:(?:\?\.|\.|::|->)[A-Za-z_$][A-Za-z0-9_$]*)*)([^\r\n]*)")
});
/// What closes an expression at the end of its line, before a comment: `,`, `;` or `),`.
static ENDS: LazyLock<Regex> = LazyLock::new(|| re(r"^[!?)\]}]*[,;]?[)\]}]*[,;]?[ \t]*(?://.*|\#.*|/\*.*)?$"));
/// What goes on with an expression: an operator, a type's arguments or a default.
static GOES_ON: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:[!?]?[ \t]*(?:\|\||&&|\?\?|[=!]==?(?=[ \t]*\S)|[<>]=?[ ]|[+*/%|?-][ ]|=[ ])|[ ](?:or|and|if|is|in|as|not|else|instanceof)[ ]|[ ]\{|::<|<[A-Za-z&'\[(*]|\[|\()")
});

/// The line before `at` as far as it matters.
fn line_before(text: &str, at: usize) -> &str {
    &text[since_last(text, at, |c| c == '\n')..at]
}

/// The line after `at` as far as it matters.
fn line_after(text: &str, at: usize) -> &str {
    &text[at..until_next(text, at, |c| matches!(c, '\r' | '\n'))]
}

/// If an unquoted right-hand side is code, the length of the part that is certain to be a name or a type. It is 0 where the
/// detector has to decide: in a name with a digit, or where only the lines around say that this is code.
fn code_name(text: &str, field: &str, start: usize, value: &str, key: &Key) -> Option<usize> {
    let line = line_after(text, start);
    let name = value.trim_end_matches([';', ')', '}', ']']);
    let own = field.rsplit(['.', '-']).next().unwrap_or(field);
    let is = |rx: &Regex, text: &str| rx.is_match(text).unwrap_or(false);
    let constant = !key.dotenv && is(&CONSTANT, name);
    if stand_in(value) {
        return Some(value.len());
    }
    if own.eq_ignore_ascii_case(name) || ((constant || is(&MEMBER, name)) && is(&SECRET_KEY, name)) {
        return Some(name.len());
    }
    let digits = |part: &str| part.bytes().filter(u8::is_ascii_digit).count();
    let certain = |m: Match, most: usize| if m.as_str().split(['.', ':', '>']).any(|part| digits(part) > most) { 0 } else { m.end() };
    if let Some(code) = CODE.captures(line).ok().flatten().filter(|c| !key.dotenv || c.get(1).is_none()) {
        let word = code.get(1).or_else(|| code.get(2));
        return Some(word.map_or(0, |name| if key.declared { name.end() } else { certain(name, 3) }));
    }
    let c = NAME.captures(line).ok().flatten().filter(|_| !key.dotenv)?;
    let (sign, name, rest) = (&c[1], c.get(2).unwrap(), &c[3]);
    let (word, typed) = (name.as_str(), name.as_str().starts_with(|c: char| c.is_ascii_uppercase()));
    let own_field = ["self.", "this."].iter().any(|own| word.starts_with(own));
    if key.declared || !sign.is_empty() || own_field || word.contains("::") || rest.starts_with(['<', '[']) {
        return Some(certain(name, 2));
    }
    let digits = digits(word);
    if digits > 2 {
        return None;
    }
    let named = is(&SECRET_KEY, word);
    // a single word may be a password as well, and only the lines around can tell
    let single = digits > 0 || (word.len() >= 6 && word.bytes().all(|b| b.is_ascii_lowercase()));
    let mark = is(&ENDS, rest) && rest.contains([',', ';']);
    let last = is(&ENDS, rest) && text[start + line.len()..].trim_start().starts_with(['}', ')', ']']);
    let closed = rest.trim_start().starts_with(['}', ')', ']', ',']);
    if digits == 0 && (is(&GOES_ON, rest) || (closed && named) || (mark && (named || word.len() < 6))) {
        return Some(name.end());
    }
    let joined = |c: char| c == '_' || c == '.' || c.is_ascii_uppercase();
    let spaced = key.mark == "=" && key.spaced;
    let code = key.mark == ":="
        || is(&GOES_ON, rest)
        || ((mark || last) && !single)
        || (is(&ENDS, rest) && !single && !typed && (spaced || named) && word[1..].contains(joined))
        || ((mark || last || (is(&ENDS, rest) && (spaced || typed || named))) && in_code(text, start, key.file));
    code.then_some(if !is(&PASSWORD_FIELD, field) && is(&COMPOUND, word) { name.end() } else { 0 })
}

/// How a key is written: what puts its value after it, with a space or without, whether the line declares a variable or stands in
/// a file or a shell that calls nothing, and the file that a search names.
struct Key<'a> {
    mark: &'a str,
    spaced: bool,
    declared: bool,
    dotenv: bool,
    file: Option<&'a str>,
}

/// An unquoted right-hand side that is code and holds no value itself: a call, a lookup by key, a function, a shell
/// command, a string with variables in it, a template expression, `<your token>`. `Xy7(kL9)mn` goes on after its
/// bracket as no call does, so it stays a value.
static CODE: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?xm)\A(?:
        \$\([^\r\n]+\) | `[^`\r\n]*\$\{[^`\r\n]*`
        | ((?:(?:await|new)[ ])?[A-Za-z_$][\w$]*(?:(?:\?\.|\.|::)[A-Za-z_$][\w$]*)*)
            (?:(?:\(|![(\[{])(?:[(\[{\ \t]*\r?$|[^\r\n]*[)\]}](?=$|[\s;,.)\]\[?]))|\[[^\]\r\n]+\](?=$|[\s;,.)\]!?(\[]))
        | \([\w,\ \t]*\)[ ]*(?:=>|->|\{) | (?:move[ ])?\|[\w,:&\ \t]*\| | ((?:async[ ]+)?(?:function|func|fn|lambda))\b[ *]*[\w$]*[ ]?[(:]
        | (?:if|match|switch|when|case)[ ][^\r\n]*\{[ \t]*\r?$ | /(?:[^/\\\r\n]|\\.)+/[dgimsuvy]*(?=[;,)]|$)
        | \$?\{\{[^{}\r\n]*\}\} | \$\{[A-Za-z_]\w*:?\?[^}\r\n]*\} | <[A-Za-z][A-Za-z\ _-]*> | <[^\r\n]*>::[A-Za-z_]
    )"#)
});
/// Names joined by dots, none with a digit: `var.db_password`, `req.body.token`.
static MEMBER: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z_$]+(?:\.[A-Za-z_$]+)+$"));

/// A name of several words, as a type, a constant or its member has: `KeyBlock`, `Ed25519Key`, `CSRF_TOKEN_NAME`, `Keyword.Type`,
/// `tokens.Kind`. A generated key has capital letters anywhere, and a password may be written like this.
pub static COMPOUND: LazyLock<Regex> = LazyLock::new(|| {
    // the name of an algorithm or a format may have a number: `ECDSA256`, `Ed25519`
    let short = "(?:(?:[A-Z]{2,5}|Sha|Ed|X|Aes|Rsa|Md|Base|Utf|Curve|Blake|Argon|OAuth)[0-9]{1,5}|[A-Z]{2,5})";
    let (word, joint) = ("(?:[A-Z][a-z]{2,})", r"(?:\.|::)");
    let class = format!("{short}?{word}+");
    re(&format!(
        r"^(?:{short}{word}+|{word}{{2,}}|[A-Z]+(?:_[A-Z]+)+|(?:{class}|[a-z_]{{3,}})(?:{joint}[a-z_]{{3,}})*{joint}{class}|[a-z_]{{2,}}(?:\.[a-z_]{{2,}})+)$"
    ))
});
/// A single word, which is no token either.
static WORD: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Z]?[a-z]{2,10}$"));

/// Languages and endings of files in which a word without quotes is a name.
const SOURCE: &str = " rs py pyi js jsx mjs cjs ts tsx mts cts vue svelte go java kt kts scala groovy swift m mm c h cc cpp cxx hpp cs fs rb php dart lua ex exs erl hs clj jl zig nim sol tf hcl \
    rust python javascript typescript golang kotlin ruby csharp objc elixir haskell diff ";
/// A line that only source code has: one that ends with a bracket or a semicolon, or that begins with a word of the language.
static CODE_LINE: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?x)^(?:[ \t]*[0-9]+(?:→|\t)|[+-])?[ \t]*(?:
        [^\#\s][^\r\n]*(?:[;{(]|=>)[ \t]*$ | [)}\]]+[;,)]*[ \t]*$ | //|/\*|\*/|\#\[|\#include|@[A-Za-z_.]+(?:\(|$)
        | (?:(?:pub(?:\([a-z]+\))?|export|default|public|private|protected|static|final|abstract|async|override|unsafe)[ ])*
            (?:(?:def|class|fn|func|fun|function|impl|struct|enum|trait|interface|let|const|var|val|import|package|namespace|return|raise|throw|elif|except|finally|end)\b(?![ \t]*[:=])
                | from[ ]\S+[ ]import[ ] | for[ ][a-z_, ]+[ ]in[ ] | use[ ][a-z_]+:: | type[ ][A-Za-z]+[ ]=)
        | [A-Za-z_][A-Za-z0-9_.\[\]"']*[ ]=[ ][A-Za-z0-9_.]+\(
    )"#)
});

/// Whether the lines around `at` are source code. A search, a diff and a block of Markdown say so by the name or the language of a
/// file, else a line nearby that only code has. A line without an end nearby is data.
fn in_code(text: &str, at: usize, file: Option<&str>) -> bool {
    let source = |name: &str| SOURCE.contains(&format!(" {} ", name.rsplit(['.', '/']).next().unwrap_or(name).to_ascii_lowercase()));
    if let Some(file) = file {
        return source(file);
    }
    let (before, after) = (&text[..at - line_before(text, at).len()], &text[at + line_after(text, at).len()..]);
    if !(before.is_empty() || before.ends_with('\n')) || !(after.is_empty() || after.starts_with(['\r', '\n'])) {
        return false;
    }
    let code = |line: &str| CODE_LINE.is_match(line).unwrap_or(false);
    for (i, line) in before.lines().rev().take(200).enumerate() {
        if let Some(language) = line.trim_start().strip_prefix("```") {
            return source(language.trim());
        }
        if let Some(file) = ["+++ ", "--- ", "diff --git ", "==> "].iter().find_map(|mark| line.strip_prefix(mark)) {
            return source(file.trim_end_matches([' ', '<', '=', '\t', '\r']));
        }
        if i < 12 && code(line) {
            return true;
        }
    }
    after.lines().skip(1).take(6).take_while(|line| !line.trim_start().starts_with("```")).any(code)
}

/// Whether more of the same value follows at `at`, as after the first letters of `ab;c9*d`, and not the next field.
fn goes_on(text: &str, at: usize) -> bool {
    let rest = text[at..until_next(text, at, char::is_whitespace)].trim_start_matches(|c: char| c.is_ascii_punctuation());
    !rest.is_empty() && !rest.contains(['=', ':', '('])
}

/// Whether `value` is only a type, as in `api_key: String,`, `token: Option<String>` or `apiKey: string;`: a secret
/// in no context, and a word that would be replaced all over the code once it is a known value.
pub fn type_name(value: &str) -> bool {
    let mut words = value.split(|c: char| "<>[]&,;'()!? ".contains(c)).filter(|w| !w.is_empty()).peekable();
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
            // the rules of a form are words: `'token' => ['required', 'uuid']`
            let word = m.as_str().chars().all(|c| c.is_ascii_alphabetic());
            if (!plural && !word && !stand_in(m.as_str())) || token_value(m.as_str()) {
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

/// A number. The group is what only code writes after one, or the hexadecimal form of a short one.
static NUMBER: LazyLock<Regex> =
    LazyLock::new(|| re(r"^[-+]?(?:[0-9][0-9_]*(?:\.[0-9]+)?(_?(?:[iuf](?:8|16|32|64|128|size)|[uU]?[lL]{1,2}|[uUn]))?|(0x[0-9A-Fa-f_]{1,16}(?:[iu](?:8|16|32|64|128|size))?))$"));
/// Whether a value is a text of a page or an error message: `Enter your password`, `Invalid token`.
fn sentence(value: &str) -> bool {
    SENTENCE.is_match(value).unwrap_or(false) && words(value)
}
/// What stands between two pieces of code in a sentence: "set `DB_PASS=` and the `API_KEY=`".
static BETWEEN: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)^(?=\W)(?:\W*\b(?:and|or|nor|then|plus|before|after|to|from|with|without|as|not|but|than|into|for|in|of|on|by|is|are|like|via|if|when|until|while|instead|the|an?|its|each|both|also|(?:field|setting|variable|option|key|value|flag|header|line|parameter)s?|和|与|或|及|以及|或者|还有|然后)\b)+\W+$")
});
/// Words that such a text has and a passphrase does not.
static SENTENCE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)^(?=[^ ]+[ ]).*\b(?:the|a|an|your|this|is|are|if|must|should|for|to|from|of|or|and|not|no|with|please|enter|invalid|incorrect|wrong|missing|required|new|old|current|confirm|passwords?|tokens?|secrets?|keys?|passphrase)\b")
});
/// What such an explanation is about, which a passphrase does not say: `password: SMTP login password`.
static ABOUT: LazyLock<Regex> = LazyLock::new(|| re(r"(?i) (?:passwords?|passphrase|tokens?|secrets?|keys?|credentials?|login|account|users?|authenticat[a-z]+)\b"));
/// A passphrase without quotes, which takes the rest of its line: `password: blue window kettle`.
static PHRASE: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z0-9]+(?: [A-Za-z0-9]+){1,9}(?=[ \t]*(?:$| #))"));
/// The words that begin an explanation: `token: the one from your settings`.
static EXPLAINS: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)^(?:(?:the|a|an|your|this|that|is|are|was|if|when|must|should|used|needs?|set|see|same|as|for|to|from|in|of|or|and|not|no|only|can|may|will|where|which|what|with|any|all|by|on|at|it|its)[ ,]|[a-z]+(?:[ ,]+[a-z']+){2})")
});

/// A named credential can contain a short string or an opaque ID that would normally be kept. Preserve
/// the syntax around the literal, including the quotes, so a tool can still edit the neighbouring field.
fn assignments(text: &str, out: &mut Vec<Span>, holes: &mut Vec<Range>) {
    let mut at = 0;
    while let Ok(Some(c)) = ASSIGNMENT.captures_from_pos(text, at) {
        let (key, closing, mark) = (c.get(1).unwrap(), &c[2], c.get(3).unwrap());
        at = mark.start(); // it may stand right before the next key, as in `--set=password=...`
        let field = key.as_str();
        let credential = credential_field(field);
        let nonce = field.eq_ignore_ascii_case("nonce") || field.eq_ignore_ascii_case("salt");
        let plural = field.eq_ignore_ascii_case("tokens");
        let named = SECRET_KEY.is_match(field).unwrap_or(false);
        if !credential && !nonce && !plural && !named {
            continue;
        }
        let head = &text[..key.start()];
        let quote = head.chars().next_back().filter(|c| "\"'`".contains(*c));
        let quoted_key = quote.is_some_and(|quote| closing.trim_start_matches('\\').starts_with(quote));
        let line = line_before(text, key.start()).trim_end_matches(['"', '\'', '`', '\\']);
        let lead = LEAD.captures(line).ok().flatten();
        let config = lead.is_some();
        let group = |i: usize| lead.as_ref().and_then(|c| c.get(i)).map_or("", |m| m.as_str());
        let mut declared = !group(4).is_empty();
        let mut rhs = &text[mark.end()..];
        let spaced = rhs.starts_with([' ', '\t']) || text[..mark.start()].ends_with([' ', '\t']);
        let (mark_at, mark, colon) = (mark.start(), mark.as_str(), mark.as_str() == ":");
        rhs = rhs.trim_start_matches([' ', '\t']);
        // `KEY=value` without a space is a variable of the environment, wherever it stands
        let constant = mark == "=" && !spaced && closing.is_empty() && CONSTANT_KEY.is_match(field).unwrap_or(false);
        if !credential && !nonce && !plural && !config && !quoted_key && !constant && quote.is_none() {
            continue;
        }
        if let Ok(Some(marker)) = NEXT_LINE.find(rhs) && (colon || !rhs.starts_with(['|', '>'])) {
            rhs = &rhs[marker.end()..];
        }
        let variable = colon && rhs.starts_with('\'') && text[..mark_at].ends_with(' '); // `PASSWORD :'name'` in psql
        if variable || OBJECT.is_match(rhs).unwrap_or(false) || rhs.starts_with(['=', ':', '>']) || (field.eq_ignore_ascii_case("pass") && !config && !quoted_key) || (mark == "=>" && !quoted_key && !head.ends_with(':')) {
            continue;
        }
        if rhs.starts_with(['\r', '\n']) {
            // A value may have the next line to itself. An empty assignment must not take the next field as its value.
            let next = rhs.trim_start();
            let indent = |line: &str| line.len() - line.trim_start().len();
            let deeper = indent(rhs.trim_start_matches(['\r', '\n'])) > indent(line);
            let first = next.lines().next().unwrap_or_default().trim_end();
            if !deeper || !config || first.contains([' ', '\t']) || first.ends_with([':', '{', '[', '(', ',']) {
                continue;
            }
            rhs = next;
        }
        if colon && let Ok(Some(typed)) = TYPED_DEFAULT.find(&rhs[..rhs.floor_char_boundary(NEAR)]) {
            rhs = &rhs[typed.end()..];
            declared = true;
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
        if rhs.starts_with('[') && MEASURES.is_match(field).unwrap_or(false) && let Some(end) = rhs.find(']') {
            holes.push((key.start(), start + end + 1)); // the numbers of some tokens
            continue;
        }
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
        let password = PASSWORD_FIELD.is_match(field).unwrap_or(false);
        let (value, proof) = if let Ok(Some(cap)) = QUOTED.captures(rhs) {
            let m = value_of(&cap);
            if BETWEEN.is_match(m.as_str()).unwrap_or(false) {
                continue;
            }
            start += m.start();
            (m.as_str(), if constant || password { Proof::Place } else { Proof::NoWords })
        } else if let Some(rest) = rhs.strip_prefix("\\\"") {
            // JSON within a string
            start += 2;
            let Some(end) = rest.find("\\\"") else { continue };
            (&rest[..end], if password { Proof::Place } else { Proof::NoWords })
        } else if nonce || mark == "=>" {
            continue;
        } else if config || constant {
            // Even a truncated quoted config line can contain a credential.
            let bare = rhs.strip_prefix(['"', '\'']).unwrap_or(rhs);
            start = text.len() - bare.len();
            let value = bare_value(bare, quote.filter(|_| !quoted_key));
            // Nothing is called in a dotenv file or a shell, so `Summer(2024)` is a value there.
            let dotenv = constant || (mark == "=" && !spaced && closing.is_empty() && config && (!group(3).ends_with([' ', '\t']) || group(3).contains("export")));
            let file = Some([group(1), group(2)].concat()).filter(|file| !file.is_empty());
            let written = Key { mark, spaced, declared, dotenv, file: file.as_deref() };
            if let Some(name) = code_name(text, field, start, value, &written) {
                holes.push((key.start(), start + name));
                continue;
            }
            if !password && !dotenv && COMPOUND.is_match(value).unwrap_or(false) {
                holes.push((key.start(), start + value.len()));
                continue;
            }
            let rest = line_after(text, start);
            let phrase = PHRASE.find(rest).ok().flatten().filter(|_| password && !constant && !sentence(rest));
            let value = phrase.map_or(value, |all| all.as_str());
            let told = Some(rest.split(['"', '\'', '`', '(', '{']).next().unwrap_or(rest)).filter(|told| !constant && sentence(told));
            if told.is_some_and(|told| ABOUT.is_match(told).unwrap_or(false)) {
                holes.push((key.start(), start + value.len()));
                continue;
            }
            let explains = (!password && EXPLAINS.is_match(rest).unwrap_or(false)) || told.is_some();
            let word = !password && !constant && WORD.is_match(value).unwrap_or(false);
            // `secret: app-credentials` names one that is kept elsewhere
            (value, if explains || word || (!constant && (field == "secret" || !credential)) { Proof::NoWords } else { Proof::Place })
        } else {
            let value = bare_value(rhs, quote);
            let written = Key { mark, spaced, declared, dotenv: quote.is_some(), file: None };
            if let Some(name @ 1..) = code_name(text, field, start, value, &written) {
                holes.push((key.start(), start + name));
                continue;
            }
            let end = value.find(|c: char| "\"'`,;&(){}[]<>|\\，。；、）」』”’".contains(c)).unwrap_or(value.len());
            // a header or a variable in a string: "X-Api-Key: ...", 'token=...'
            (value[..end].trim_end_matches(['.', ':']), if quote.is_some() && !quoted_key { Proof::NoWords } else { Proof::Random })
        };
        if format && value.contains('{') {
            continue; // a variable goes in there
        }
        if sentence(value) || (value.len() < 4 && goes_on(text, start + value.len())) {
            continue;
        }
        let number = |c: Captures<str>| {
            let of_code = declared || c.get(1).or(c.get(2)).is_some();
            of_code || value.len() < 4 || field.eq_ignore_ascii_case("pass") || MEASURES.is_match(field).unwrap_or(false)
        };
        let measured = MEASURES.is_match(field).unwrap_or(false) && NUMERIC.is_match(value).unwrap_or(false);
        let choices = value.contains('|') && words(value); // `required|string|min:12`
        if stand_in(value) || measured || choices || NUMBER.captures(value).ok().flatten().is_some_and(number) {
            holes.push((key.start(), start + value.len()));
            continue;
        }
        if (nonce && !hex_parameter(value)) || (!credential && value.chars().count() < 6) {
            continue;
        }
        holes.push((key.start(), start));
        let lower = field.to_ascii_lowercase();
        let described = DESCRIBES.is_match(field).unwrap_or(false) && PLAIN.is_match(value).unwrap_or(false);
        if described && !value.contains(['/', ' ']) {
            holes.push((start, start + value.len())); // the name of a secret
        }
        if described
            || !proof.holds(value)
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

/// A column of a table that holds credentials, by its name in the first row.
static COLUMN: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?im)(?:^|[,;|\t])[ "']*(?:[a-z0-9]+[_ -])*(?:password|passwd|passphrase|secret|token|(?:api|access|private|secret)[_ ]?key|密码|口令)[ "']*(?:[,;|\t\r\n]|\z)"#));

static ROW_LEAD: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:[ \t]*[0-9]+(?:→|\t|[:-])|[^\s:,|]+[:-][0-9]+[:-]|[+>-][ ]?)"));

/// The cells below the name of such a column, in CSV, in columns with tabs and in Markdown, as long as the rows have as many cells.
fn columns(text: &str, out: &mut Vec<Span>) {
    let mut done = 0; // the end of the lines that have been read
    for m in COLUMN.find_iter(text).flatten() {
        let name = m.end() - m.as_str().trim_start_matches([',', ';', '|', '\t', ' ', '"', '\'', '\r', '\n']).len();
        if name < done {
            continue;
        }
        let begin = text[..name].rfind('\n').map_or(0, |i| i + 1);
        let mut lines = text[begin..].split_inclusive('\n');
        // the number, the file or the mark in front of each line
        let lead = |line: &str| ROW_LEAD.find(line).ok().flatten().map_or(0, |m| m.end());
        let head = lines.next().unwrap_or_default();
        done = begin + head.len();
        let (begin, head) = (begin + lead(head), &head[lead(head)..]);
        let Some(mark) = [',', '\t', '|', ';'].into_iter().find(|mark| head.contains(*mark)) else { continue };
        let names: Vec<&str> = cells(head, mark).map(|(_, name)| name).collect();
        let field = |name: &&str| name.is_empty() || !name.is_ascii() || CSV_FIELD.is_match(name).unwrap_or(false);
        if names.iter().filter(|name| !name.is_empty()).count() < 2 || !names.iter().all(field) {
            continue;
        }
        let mut at = begin + head.len();
        for line in lines {
            let skip = lead(line);
            let row: Vec<(usize, &str)> = cells(&line[skip..], mark).map(|(from, cell)| (skip + from, cell)).collect();
            if row.len() != names.len() {
                break;
            }
            for (name, (from, value)) in names.iter().zip(&row) {
                let name = name.replace(' ', "_");
                // in CSV without spaces a password may be a word, while a list of names in code has them
                let proof = match PASSWORD_FIELD.is_match(&name).unwrap_or(false) {
                    true if mark == ',' && !head.contains(", ") && !line.contains(", ") => Proof::Place,
                    true => Proof::Password,
                    false => Proof::NoWords,
                };
                let of_credentials = credential_field(&name) || !name.is_ascii();
                if of_credentials && value.len() > 2 && !stand_in(value) && proof.holds(value) && !sentence(value) {
                    literal(out, text, at + from, at + from + value.len());
                }
            }
            at += line.len();
        }
        done = at;
    }
}

/// The cells of a row and where each begins, without the spaces and quotes around it. A mark between double quotes parts nothing.
fn cells(line: &str, mark: char) -> impl Iterator<Item = (usize, &str)> {
    let mut quoted = false;
    let parts = line.split(move |c: char| {
        quoted ^= c == '"';
        c == mark && !quoted
    });
    let mut at = 0;
    parts.map(move |cell| {
        let begin = at;
        at += cell.len() + mark.len_utf8();
        let trimmed = cell.trim_matches([' ', '\t', '\r', '\n', '"', '\'', '`', '*']);
        (begin + (cell.len() - cell.trim_start_matches([' ', '\t', '\r', '\n', '"', '\'', '`', '*']).len()), trimmed)
    })
}

/// The first group of a match that took part: the value, where a rule has one group per way to quote it.
fn value_of<'t>(c: &fancy_regex::Captures<'t, str>) -> fancy_regex::Match<'t> {
    (1..c.len()).find_map(|g| c.get(g)).expect("a value group")
}

pub fn group_spans(rx: &Regex, text: &str, group: usize, label: &str, out: &mut Vec<Span>) {
    for c in rx.captures_iter(text).flatten() {
        if let Some(m) = c.get(group) {
            out.push(Span { start: m.start(), end: m.end(), label: label.to_string() });
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::models::DISTILLED;
    use crate::precision::{detect_prose, refine};
    use std::collections::BTreeMap;

    /// The first letters of a password are no stand-in, and what stands behind a closing quote explains nothing.
    #[test]
    fn a_part_of_a_password_is_not_judged_alone() {
        let (text, mut holes) = ("Update password: +A;k9*9Bx>.", vec![]);
        super::find(text, &mut holes);
        assert!(holes.iter().all(|hole| hole.1 <= text.find("+A").unwrap()), "{holes:?}");
        let text = r#"redact("API_SECRET=maplevalue", Some("sess-a"), "the token of the user")"#;
        assert_eq!(super::find(text, &mut vec![]).len(), 1);
    }

    /// Every way to write a secret in `testdata/secret_forms.json`, as it stands in a file, with the number of each line, in a
    /// diff and in the output of a search: all of the secret goes. In a form `{v}` stands for any secret, `{q}` for one between quotes,
    /// `{p}` for one of letters, digits and dashes, `{b}` for a login and a password in base64, and `{s}` for words with spaces. `bench/credential_eval.py`
    /// goes through the same forms with many more secrets.
    #[test]
    fn a_secret_goes_as_a_whole_wherever_it_is_written() {
        let forms: BTreeMap<String, String> = serde_json::from_str(include_str!("testdata/secret_forms.json")).unwrap();
        let plain = ["k7Qp2vXw9Lz4Rt8Ns3Bd6Hf1", "9f3c1e7ab2d84f60c5e19b7a", "b7Kd93xQ"];
        let mut cases = vec![];
        for (name, form) in &forms {
            let mark = ["{v}", "{q}", "{p}", "{b}", "{s}"].into_iter().find(|mark| form.contains(mark)).unwrap();
            let words = ["passw", "pwd"].iter().any(|key| form.to_lowercase().contains(key)) && mark != "{p}";
            for secret in plain.into_iter().chain(words.then_some("Maple-harbor7!")).filter(|_| mark != "{s}").chain((mark == "{s}").then_some("river stone maple harbor")) {
                let secret = if mark == "{b}" { "YXBwOms3UXAydlh3OUx6NFJ0OE5zM0JkNkhmMQ==" } else { secret };
                let text = form.replace(mark, secret);
                let lines = |lead: &dyn Fn(usize) -> String| text.lines().enumerate().map(|(i, line)| format!("{}{line}\n", lead(i + 1))).collect::<String>();
                cases.push((name, secret, format!("{text}\n")));
                cases.push((name, secret, lines(&|i| format!("{i:6}\t"))));
                cases.push((name, secret, format!("@@ -1,4 +1,5 @@\n{}", lines(&|_| "+".into()))));
                cases.push((name, secret, lines(&|i| format!("config/app:{i}:"))));
            }
        }
        let texts: Vec<&str> = cases.iter().map(|(.., text)| text.as_str()).collect();
        let found = detect_prose(&mut DISTILLED.open(&DISTILLED.dir()).unwrap(), &texts).unwrap();
        let mut left = vec![];
        for ((name, secret, text), found) in cases.iter().zip(&found) {
            let at = text.find(secret).unwrap();
            let spans = refine(text, found);
            if !(at..at + secret.len()).all(|i| spans.iter().any(|s| s.start <= i && i < s.end)) {
                left.push(format!("{name}: {:?}", text.lines().find(|line| line.contains(*secret)).unwrap()));
            }
        }
        assert!(cases.len() > 1_000 && left.is_empty(), "{} of {} left:\n{}", left.len(), cases.len(), left.join("\n"));
    }
}
