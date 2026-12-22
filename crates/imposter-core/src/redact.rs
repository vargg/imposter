//! Taking known secrets out of what a headless run reports. Filtering by known values cannot
//! find every sensitive value a server returns; it removes the ones the run was given and
//! the credentials it sent.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use regex::Regex;

use crate::capture::Taken;
use crate::check::Verdict;
use crate::execution::{ExecutionRecord, Response};
use crate::model::{Auth, RequestTemplate};
use crate::settings::AppSettings;
use crate::url;

/// What stands in for a removed value.
pub const MARK: &str = "«redacted»";

/// Headers whose whole value is a credential, by lowercase name.
pub const SECRET_HEADERS: [&str; 4] = [
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
];

/// Secrets shorter than this would remove ordinary text wherever it appears ("1", "dev"), so
/// a run refuses them as secret inputs.
pub const MIN_SECRET: usize = 4;

/// A stored credential as `show` may print it: as written when it is nothing but
/// `{{placeholders}}`, optionally after an auth scheme word (`Bearer {{token}}`); otherwise
/// [`MARK`], since a literal value is the secret itself. Empty stays empty.
pub fn shown(text: &str) -> String {
    let mut rest = text.to_owned();
    for placeholder in crate::variables::placeholders(text).into_iter().rev() {
        rest.replace_range(placeholder.range, " ");
    }
    let rest = rest.trim();
    let scheme = ["bearer", "basic", "digest", "token"]
        .iter()
        .any(|word| rest.eq_ignore_ascii_case(word));
    if text.is_empty() || ((rest.is_empty() || scheme) && text.contains("{{")) {
        text.to_owned()
    } else {
        MARK.to_owned()
    }
}

/// The values to remove, longest first so a secret containing another goes whole.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    needles: Vec<String>,
}

fn userinfo() -> &'static Regex {
    static PATTERN: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"([A-Za-z][A-Za-z0-9+.\-]*://)[^\s/?#@]+@")
            .expect("the userinfo pattern is a valid regular expression")
    })
}

const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// Percent-encoding of every byte outside RFC 3986's unreserved set, as URLs and forms
/// carry a value.
fn percent_encoded(value: &str, space_as_plus: bool) -> String {
    let mut out = String::with_capacity(value.len() * 3);
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(byte));
            }
            b' ' if space_as_plus => out.push('+'),
            other => {
                out.push('%');
                out.push(char::from(HEX[usize::from(other >> 4)]));
                out.push(char::from(HEX[usize::from(other & 0xF)]));
            }
        }
    }
    out
}

impl Redactor {
    /// Remove `value` and the forms it travels in: percent-encoded (URLs, forms) and base64
    /// (both alphabets, with and without padding). Empty values are ignored.
    pub fn secret(&mut self, value: &str) {
        if value.is_empty() {
            return;
        }
        let bytes = value.as_bytes();
        let forms = [
            value.to_owned(),
            percent_encoded(value, false),
            percent_encoded(value, true),
            STANDARD.encode(bytes),
            STANDARD_NO_PAD.encode(bytes),
            URL_SAFE.encode(bytes),
            URL_SAFE_NO_PAD.encode(bytes),
        ];
        for form in forms {
            if !self.needles.contains(&form) {
                self.needles.push(form);
            }
        }
        self.needles
            .sort_by_key(|needle| std::cmp::Reverse(needle.len()));
    }

    /// Remove the credentials `template` sends and the client key password in `settings`.
    /// Basic credentials also go as the `user:password` pair a server could echo.
    pub fn credentials(&mut self, template: &RequestTemplate, settings: &AppSettings) {
        self.request_credentials(template, false);
        self.secret(&settings.password);
    }

    /// Redact literal credentials in a stored definition while preserving references.
    pub fn definition_credentials(&mut self, template: &RequestTemplate) {
        self.request_credentials(template, true);
    }

    fn request_credentials(&mut self, template: &RequestTemplate, definition: bool) {
        let mut credential = |value: &str| {
            if !definition || crate::variables::placeholders(value).is_empty() {
                self.secret(value);
            }
        };
        match template.auth.active() {
            Ok(Some(Auth::Basic(credentials))) => {
                credential(&credentials.password);
                if !credentials.password.is_empty() {
                    credential(&format!(
                        "{}:{}",
                        credentials.username, credentials.password
                    ));
                }
            }
            Ok(Some(Auth::Digest(credentials))) => credential(&credentials.password),
            Ok(Some(Auth::Bearer(token))) => credential(&token.token),
            // Its percent-encoded form covers a key sent in the query.
            Ok(Some(Auth::ApiKey(key))) => credential(&key.value),
            // The token it got is sent as a Bearer token, which the request as sent holds.
            Ok(Some(Auth::OAuth2(oauth))) => credential(&oauth.client_secret),
            Ok(None) | Err(_) => {}
        }
        if let Some(password) = &template.options.password {
            credential(password);
        }
        for header in template.headers.iter().filter(|row| row.is_sent()) {
            if SECRET_HEADERS.contains(&header.name.to_ascii_lowercase().as_str()) {
                credential(&header.value);
                if header.name.eq_ignore_ascii_case("authorization")
                    && let Some((_, value)) = header.value.split_once(' ')
                {
                    credential(value);
                }
            }
        }
        for cookie in template.cookies.iter().filter(|row| row.is_sent()) {
            credential(&cookie.value);
        }
    }

    /// Whether nothing was given to remove.
    pub fn is_empty(&self) -> bool {
        self.needles.is_empty()
    }

    /// `text` with every known secret replaced by [`MARK`], and nothing else changed: what
    /// History keeps, where a `user:password@` the user typed is theirs to see.
    pub fn known(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for needle in &self.needles {
            if out.contains(needle.as_str()) {
                out = out.replace(needle.as_str(), MARK);
            }
        }
        out
    }

    /// `bytes` through [`Redactor::known`] when they are UTF-8; other bytes stay as they are.
    pub fn bytes(&self, bytes: &mut Vec<u8>) {
        if let Ok(text) = std::str::from_utf8(bytes) {
            let out = self.known(text);
            if out != text {
                *bytes = out.into_bytes();
            }
        }
    }

    /// Every field of `template` a variable can fill, as resolution walks them.
    pub fn template(&self, template: &mut RequestTemplate) {
        // A body that is not text is left as it is; the fields before it are done.
        let _ = crate::variables::visit_texts(template, &mut |text| *text = self.known(text));
    }

    /// Everything of `response` a server or a check could echo a value into: headers,
    /// body, reason, checks, captures and script results. A secret capture's value goes
    /// whole, however short.
    pub fn response(&self, response: &mut Response) {
        for (_, value) in &mut response.headers {
            *value = self.known(value);
        }
        self.bytes(&mut response.body);
        if let Some(stream) = &mut response.stream {
            for event in &mut stream.events {
                event.event = self.known(&event.event);
                event.id = self.known(&event.id);
                event.data = self.known(&event.data);
            }
        }
        response.reason = self.known(&response.reason);
        for result in &mut response.checks {
            result.check.expected = self.known(&result.check.expected);
            if let Some(actual) = &mut result.actual {
                *actual = self.known(actual);
            }
            if let Verdict::Unchecked(reason) = &mut result.verdict {
                *reason = self.known(reason);
            }
        }
        for captured in &mut response.captures {
            if let Taken::Value(value) = &mut captured.taken {
                *value = if captured.secret {
                    MARK.to_owned()
                } else {
                    self.known(value)
                };
            }
        }
        if let Some(script) = &mut response.script {
            for test in &mut script.tests {
                test.message = self.known(&test.message);
            }
            script.error = self.known(&script.error);
        }
    }

    /// A History record without the secrets: the request as sent and the response.
    pub fn record(&self, record: &mut ExecutionRecord) {
        self.template(&mut record.resolved.template);
        self.template(&mut record.template.template);
        self.response(&mut record.response);
    }

    /// `text` with every known secret and any `user:password@` in a URL replaced by [`MARK`].
    pub fn text(&self, text: &str) -> String {
        let out = userinfo().replace_all(text, format!("${{1}}{MARK}@").as_str());
        self.known(&out)
    }

    /// A header as reported: credential headers lose their whole value.
    pub fn header(&self, name: &str, value: &str) -> (String, String) {
        let value = if SECRET_HEADERS.contains(&name.to_ascii_lowercase().as_str()) {
            MARK.to_owned()
        } else {
            self.text(value)
        };
        (self.text(name), value)
    }

    /// Every string in `value`, keys included, through [`Redactor::text`].
    pub fn json(&self, value: &mut serde_json::Value) {
        use serde_json::Value;
        match value {
            Value::String(text) => *text = self.text(text),
            Value::Array(items) => items.iter_mut().for_each(|item| self.json(item)),
            Value::Object(map) => {
                let entries = std::mem::take(map);
                for (key, mut item) in entries {
                    self.json(&mut item);
                    map.insert(self.text(&key), item);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }

    /// Redact data in JSON whose object keys belong to a published schema.
    pub fn json_values(&self, value: &mut serde_json::Value) {
        use serde_json::Value;
        match value {
            Value::String(text) => *text = self.text(text),
            Value::Array(items) => items.iter_mut().for_each(|item| self.json_values(item)),
            Value::Object(map) => map.values_mut().for_each(|item| self.json_values(item)),
            _ => {}
        }
    }
}

/// Sanitize a persisted History record, including credentials known from their field even
/// when the original input was an ordinary variable.
pub fn history(record: &mut ExecutionRecord, secrets: &[String]) {
    let mut redactor = Redactor::default();
    for secret in secrets {
        remember(&mut redactor, secret);
    }
    mask_credentials(&mut record.template.template, &mut redactor, true);
    mask_credentials(&mut record.resolved.template, &mut redactor, false);
    mask(&mut redactor, &mut record.settings.password, false);
    mask_userinfo(&mut redactor, &mut record.settings.proxy_url, false);
    for identity in &mut record.settings.host_identities {
        mask(&mut redactor, &mut identity.password, false);
    }
    for (name, value) in &mut record.response.headers {
        mask_header(&mut redactor, name, value, false);
    }
    for cookie in &record.response.set_cookies {
        remember_cookie(&mut redactor, &cookie.header, true);
    }
    for (request, definition) in [(&mut record.template, true), (&mut record.resolved, false)] {
        let mut scrub = |text: &mut String| {
            if !definition {
                *text = redactor.known(text);
                return;
            }
            // References in a restored template must keep their original names.
            let mut cleaned = String::new();
            let mut start = 0;
            for placeholder in crate::variables::placeholders(text) {
                cleaned.push_str(&redactor.known(&text[start..placeholder.range.start]));
                cleaned.push_str(&text[placeholder.range.clone()]);
                start = placeholder.range.end;
            }
            cleaned.push_str(&redactor.known(&text[start..]));
            *text = cleaned;
        };
        let _ = crate::variables::visit_texts(&mut request.template, &mut scrub);
        for value in request.collection_variables_snapshot.values_mut() {
            scrub(value);
        }
        scrub(&mut request.template.scripts.before);
        scrub(&mut request.template.scripts.after);
        for check in &mut request.template.checks {
            scrub(&mut check.expected);
        }
    }
    redactor.response(&mut record.response);
}

fn remember(redactor: &mut Redactor, value: &str) {
    if value != MARK && value.chars().count() >= MIN_SECRET {
        redactor.secret(value);
    }
}

fn mask(redactor: &mut Redactor, value: &mut String, definition: bool) {
    if !definition || crate::variables::placeholders(value).is_empty() {
        remember(redactor, value);
    }
    if definition {
        *value = shown(value);
    } else if !value.is_empty() {
        MARK.clone_into(value);
    }
}

fn remember_cookie(redactor: &mut Redactor, value: &str, set: bool) {
    let first = if set {
        value.split(';').next().unwrap_or_default()
    } else {
        value
    };
    for pair in first.split(';') {
        if let Some((_, value)) = pair.trim().split_once('=') {
            remember(redactor, value);
        }
    }
}

fn mask_header(redactor: &mut Redactor, name: &str, value: &mut String, definition: bool) {
    let name = name.to_ascii_lowercase();
    if definition && name == "cookie" {
        *value = value
            .split(';')
            .map(|pair| {
                let Some((name, value)) = pair.trim().split_once('=') else {
                    return shown(pair.trim());
                };
                let mut value = value.trim().to_owned();
                mask(redactor, &mut value, true);
                format!("{name}={value}")
            })
            .collect::<Vec<_>>()
            .join("; ");
        return;
    }
    if SECRET_HEADERS.contains(&name.as_str()) {
        if !definition || crate::variables::placeholders(value).is_empty() {
            match name.as_str() {
                "cookie" | "set-cookie" => remember_cookie(redactor, value, name == "set-cookie"),
                _ => {
                    if let Some((_, credential)) = value.split_once(' ') {
                        remember(redactor, credential);
                    }
                }
            }
        }
        mask(redactor, value, definition);
    }
}

fn mask_userinfo(redactor: &mut Redactor, address: &mut String, definition: bool) {
    let mut parts = url::split(address);
    if let Some((userinfo, host)) = parts.netloc.rsplit_once('@') {
        let credential = userinfo
            .splitn(2, ':')
            .map(|value| {
                let mut encoded = value.to_owned();
                if !definition || crate::variables::placeholders(value).is_empty() {
                    remember(redactor, &url::unquote_plus(&value.replace('+', "%2B")));
                }
                mask(redactor, &mut encoded, definition);
                encoded
            })
            .collect::<Vec<_>>()
            .join(":");
        parts.netloc = format!("{credential}@{host}");
        *address = url::join_with_fragment(&parts);
    }
}

fn mask_credentials(template: &mut RequestTemplate, redactor: &mut Redactor, definition: bool) {
    for credentials in [&mut template.auth.basic, &mut template.auth.digest]
        .into_iter()
        .flatten()
    {
        let pair = format!("{}:{}", credentials.username, credentials.password);
        if !credentials.password.is_empty()
            && (!definition || crate::variables::placeholders(&pair).is_empty())
        {
            remember(redactor, &pair);
        }
        mask(redactor, &mut credentials.password, definition);
    }
    if let Some(bearer) = &mut template.auth.bearer_token {
        mask(redactor, &mut bearer.token, definition);
    }
    if let Some(key) = &mut template.auth.api_key {
        mask(redactor, &mut key.value, definition);
    }
    if let Some(oauth) = &mut template.auth.oauth2 {
        mask(redactor, &mut oauth.client_secret, definition);
        mask_userinfo(redactor, &mut oauth.token_url, definition);
        mask_userinfo(redactor, &mut oauth.auth_url, definition);
    }
    if let Some(password) = &mut template.options.password {
        mask(redactor, password, definition);
    }
    if let Some(proxy) = &mut template.options.proxy_url {
        mask_userinfo(redactor, proxy, definition);
    }
    mask_userinfo(redactor, &mut template.url, definition);
    for row in &mut template.headers {
        mask_header(redactor, &row.name, &mut row.value, definition);
    }
    for row in &mut template.cookies {
        mask(redactor, &mut row.value, definition);
    }
}

/// A restored draft must have its omitted credentials filled before it reaches the wire.
pub fn needs_credentials(template: &RequestTemplate) -> bool {
    let masked = |value: &str| value.contains(MARK);
    let auth = match template.auth.active() {
        Ok(Some(Auth::Basic(credentials) | Auth::Digest(credentials))) => {
            masked(&credentials.password)
        }
        Ok(Some(Auth::Bearer(token))) => masked(&token.token),
        Ok(Some(Auth::ApiKey(key))) => masked(&key.value),
        Ok(Some(Auth::OAuth2(oauth))) => masked(&oauth.client_secret) || masked(&oauth.token_url),
        _ => false,
    };
    auth || masked(&template.url)
        || template.options.password.as_deref().is_some_and(masked)
        || template.options.proxy_url.as_deref().is_some_and(masked)
        || template
            .headers
            .iter()
            .filter(|row| row.is_sent())
            .any(|row| masked(&row.value))
        || template
            .cookies
            .iter()
            .filter(|row| row.is_sent())
            .any(|row| masked(&row.value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::RequestAuth;

    fn redactor(secrets: &[&str]) -> Redactor {
        let mut redactor = Redactor::default();
        for secret in secrets {
            redactor.secret(secret);
        }
        redactor
    }

    #[test]
    fn secrets_go_in_every_form_they_travel_in() {
        let redactor = redactor(&["s3cr et/+"]);
        for form in [
            "s3cr et/+",
            "s3cr%20et%2F%2B",
            "s3cr+et%2F%2B",
            &STANDARD.encode("s3cr et/+"),
            &URL_SAFE_NO_PAD.encode("s3cr et/+"),
        ] {
            assert_eq!(
                redactor.text(&format!("a {form} b")),
                "a «redacted» b",
                "{form}"
            );
        }
        assert_eq!(redactor.text("nothing here"), "nothing here");
    }

    #[test]
    fn the_longest_secret_goes_whole() {
        let redactor = redactor(&["abcd", "abcdefgh"]);
        assert_eq!(
            redactor.text("x abcdefgh y abcd"),
            "x «redacted» y «redacted»"
        );
    }

    #[test]
    fn url_passwords_and_credential_headers_go() {
        let redactor = Redactor::default();
        assert_eq!(
            redactor.text("see https://ann:pw@example.com/a?b=c@d and ftp://x@y"),
            "see https://«redacted»@example.com/a?b=c@d and ftp://«redacted»@y"
        );
        assert_eq!(
            redactor.header("Set-Cookie", "sid=1"),
            ("Set-Cookie".into(), MARK.into())
        );
        assert_eq!(
            redactor.header("x-trace", "1"),
            ("x-trace".into(), "1".into())
        );
    }

    #[test]
    fn credentials_of_the_active_auth_and_key_password_go() {
        let mut redactor = Redactor::default();
        let template = RequestTemplate {
            auth: RequestAuth::basic("ann", "hunter22"),
            ..RequestTemplate::default()
        };
        let settings = AppSettings {
            password: "keypass".into(),
            ..AppSettings::default()
        };
        redactor.credentials(&template, &settings);
        let echoed = format!("Basic {} hunter22 keypass", STANDARD.encode("ann:hunter22"));
        assert_eq!(
            redactor.text(&echoed),
            "Basic «redacted» «redacted» «redacted»"
        );

        let mut bearer = Redactor::default();
        bearer.credentials(
            &RequestTemplate {
                auth: RequestAuth::bearer("tok-123"),
                ..RequestTemplate::default()
            },
            &AppSettings::default(),
        );
        assert_eq!(bearer.text("tok-123"), MARK);

        let mut key = Redactor::default();
        key.credentials(
            &RequestTemplate {
                auth: RequestAuth::api_key("key", "k3y/+v", crate::model::ApiKeyIn::Query),
                ..RequestTemplate::default()
            },
            &AppSettings::default(),
        );
        assert_eq!(
            key.text("https://h/a?key=k3y%2F%2Bv and k3y/+v"),
            "https://h/a?key=«redacted» and «redacted»",
            "an API key goes, as typed and as sent in the query"
        );
    }

    #[test]
    fn only_placeholders_are_shown_for_a_stored_credential() {
        assert_eq!(shown("{{token}}"), "{{token}}");
        assert_eq!(shown("Bearer {{token}}"), "Bearer {{token}}");
        assert_eq!(
            shown("{{user}}:{{pass}}"),
            MARK,
            "a literal colon is not a scheme"
        );
        assert_eq!(shown(" {{a}} {{b}} "), " {{a}} {{b}} ");
        assert_eq!(shown("hunter22"), MARK);
        assert_eq!(shown("Bearer abc123"), MARK);
        assert_eq!(shown("Bearer"), MARK, "a scheme alone is not a placeholder");
        assert_eq!(shown("{{token}}x"), MARK);
        assert_eq!(shown(""), "");
    }

    #[test]
    fn json_is_redacted_everywhere_keys_included() {
        let redactor = redactor(&["topsecret"]);
        let mut value = serde_json::json!({
            "a": ["topsecret", 1, null, {"topsecret": "x topsecret"}],
        });
        redactor.json(&mut value);
        assert_eq!(
            value,
            serde_json::json!({"a": ["«redacted»", 1, null, {"«redacted»": "x «redacted»"}]})
        );
    }

    #[test]
    fn a_record_loses_known_secrets_and_keeps_everything_else() {
        use crate::capture::Captured;
        use crate::check::{Check, CheckResult, Op};
        use crate::execution::ExecutionRecord;
        use crate::model::{BodyType, ParamItem, Request};
        use crate::select::Selector;

        let mut resolved = RequestTemplate {
            url: "https://user:pass@x/items?key=sk-12345".into(),
            headers: vec![ParamItem::new("x-api-key", "sk-12345")],
            body_type: BodyType::Json,
            body: br#"{"key": "sk-12345"}"#.to_vec(),
            ..RequestTemplate::default()
        };
        resolved.auth.bearer_token = Some(crate::model::BearerToken {
            token: "sk-12345".into(),
        });
        let mut record = ExecutionRecord {
            timestamp: crate::execution::Timestamp(0),
            request_id: None,
            template: Request::default(),
            settings: AppSettings::default(),
            environment_id: None,
            environment: String::new(),
            via: crate::execution::Via::default(),
            resolved: Request {
                template: resolved,
                ..Request::default()
            },
            response: Response {
                headers: vec![("x-echo".into(), "sk-12345".into())],
                body: br#"{"token": "tok-999", "echo": "sk-12345"}"#.to_vec(),
                checks: vec![CheckResult {
                    check: Check::new(Selector::Status, Op::Equals, "sk-12345"),
                    verdict: Verdict::Failed,
                    actual: Some("sk-12345".into()),
                }],
                captures: vec![
                    Captured {
                        variable: "token".into(),
                        taken: Taken::Value("t1".into()),
                        target: "Dev secrets".into(),
                        secret: true,
                    },
                    Captured {
                        variable: "id".into(),
                        taken: Taken::Value("7".into()),
                        target: "Dev".into(),
                        secret: false,
                    },
                ],
                ..Response::default()
            },
        };
        redactor(&["sk-12345"]).record(&mut record);
        let template = &record.resolved.template;
        assert_eq!(
            template.url, "https://user:pass@x/items?key=«redacted»",
            "userinfo is the user's"
        );
        assert_eq!(template.headers[0].value, MARK);
        assert_eq!(template.body, r#"{"key": "«redacted»"}"#.as_bytes());
        assert_eq!(template.auth.bearer_token.as_ref().unwrap().token, MARK);
        let response = &record.response;
        assert_eq!(response.headers[0].1, MARK);
        assert_eq!(
            response.body,
            r#"{"token": "tok-999", "echo": "«redacted»"}"#.as_bytes()
        );
        assert_eq!(response.checks[0].check.expected, MARK);
        assert_eq!(response.checks[0].actual.as_deref(), Some(MARK));
        assert_eq!(
            response.captures[0].taken,
            Taken::Value(MARK.into()),
            "short, but a secret"
        );
        assert_eq!(response.captures[1].taken, Taken::Value("7".into()));
    }
}
