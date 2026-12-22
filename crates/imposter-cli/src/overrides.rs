//! One-off edits to the copy of a saved request selected by `imposter send`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use imposter_core::model::{BodyType, ParamItem, RequestAuth, RequestTemplate, is_method_token};
use imposter_core::url;
use lexopt::Parser;

use crate::Flag;

const BODY_HEADERS: [&str; 3] = ["content-type", "content-length", "transfer-encoding"];

pub const FLAGS: &[Flag] = &[
    Flag {
        name: "--method",
        value: "METHOD",
        help: "Replace the saved method for this send.",
    },
    Flag {
        name: "--url",
        value: "URL",
        help: "Replace the saved URL and its query for this send.",
    },
    Flag {
        name: "--query",
        value: "NAME=VALUE",
        help: "Replace a query parameter. Repeat for multiple values of the same name.",
    },
    Flag {
        name: "--header",
        value: "NAME=VALUE",
        help: "Replace a header, ignoring case. Repeat for multiple values of the same name.",
    },
    Flag {
        name: "--remove-query",
        value: "NAME",
        help: "Remove all saved query values of this name.",
    },
    Flag {
        name: "--remove-header",
        value: "NAME",
        help: "Remove all saved header values of this name, ignoring case.",
    },
    Flag {
        name: "--clear-query",
        value: "",
        help: "Clear the query before applying new parameters.",
    },
    Flag {
        name: "--clear-headers",
        value: "",
        help: "Clear saved header rows before applying new headers.",
    },
    Flag {
        name: "--body",
        value: "TEXT",
        help: "Replace the body with UTF-8 text. Use @PATH to read a file, or @@ for a literal @.",
    },
    Flag {
        name: "--body-type",
        value: "json|text",
        help: "Set the type of --body (default text).",
    },
    Flag {
        name: "--body-file",
        value: "PATH",
        help: "Stream a file as the body. Set Content-Type with --header.",
    },
    Flag {
        name: "--no-body",
        value: "",
        help: "Remove the saved body.",
    },
    Flag {
        name: "--no-auth",
        value: "",
        help: "Disable the saved Auth configuration for this send.",
    },
    Flag {
        name: "--no-cookies",
        value: "",
        help: "Disable saved cookie rows and the cookie jar for this send.",
    },
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overrides {
    method: Option<String>,
    url: Option<String>,
    query: Rows,
    headers: Rows,
    body: Option<Body>,
    body_type: Option<BodyType>,
    no_auth: bool,
    no_cookies: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Rows {
    clear: bool,
    remove: Vec<String>,
    replace: Vec<ParamItem>,
}

impl Rows {
    fn is_empty(&self) -> bool {
        !self.clear && self.remove.is_empty() && self.replace.is_empty()
    }

    fn apply(&self, rows: &mut Vec<ParamItem>, names_match: impl Fn(&str, &str) -> bool) {
        if self.clear {
            rows.clear();
        } else {
            rows.retain(|row| {
                !self.remove.iter().any(|name| names_match(name, &row.name))
                    && !self
                        .replace
                        .iter()
                        .any(|new| names_match(&new.name, &row.name))
            });
        }
        rows.extend(self.replace.iter().cloned());
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Body {
    Text(String),
    File(PathBuf),
    None,
}

fn read_arg(parser: &mut Parser) -> Result<OsString, String> {
    parser.value().map_err(|error| error.to_string())
}

fn read_text(parser: &mut Parser, flag: &str) -> Result<String, String> {
    read_arg(parser)?
        .into_string()
        .map_err(|_| format!("--{flag} must be valid UTF-8"))
}

fn checked_name(name: String, flag: &str, header: bool) -> Result<String, String> {
    if name.trim().is_empty() || (header && !is_method_token(&name)) {
        return Err(format!("--{flag} requires a valid name"));
    }
    Ok(name)
}

fn pair(parser: &mut Parser, flag: &str, header: bool) -> Result<ParamItem, String> {
    let text = read_text(parser, flag)?;
    let (name, value) = text
        .split_once('=')
        .ok_or_else(|| format!("--{flag} requires NAME=VALUE"))?;
    if header
        && value
            .bytes()
            .any(|byte| byte < b' ' && byte != b'\t' || byte == 127)
    {
        return Err("--header contains an invalid value".to_owned());
    }
    Ok(ParamItem::new(
        checked_name(name.to_owned(), flag, header)?,
        value,
    ))
}

fn set_once<T>(field: &mut Option<T>, value: T, flag: &str) -> Result<(), String> {
    if field.is_some() {
        return Err(format!("{flag} is given more than once"));
    }
    *field = Some(value);
    Ok(())
}

impl Overrides {
    pub(crate) fn takes(flag: &str) -> bool {
        FLAGS
            .iter()
            .any(|entry| entry.name.strip_prefix("--") == Some(flag))
    }

    pub(crate) fn parse(&mut self, flag: &str, parser: &mut Parser) -> Result<(), String> {
        match flag {
            "method" => {
                let method = read_text(parser, flag)?;
                if !is_method_token(&method) {
                    return Err("--method requires an HTTP method token".to_owned());
                }
                set_once(&mut self.method, method, "--method")?;
            }
            "url" => set_once(&mut self.url, read_text(parser, flag)?, "--url")?,
            "query" => self.query.replace.push(pair(parser, flag, false)?),
            "header" => self.headers.replace.push(pair(parser, flag, true)?),
            "remove-query" => {
                self.query
                    .remove
                    .push(checked_name(read_text(parser, flag)?, flag, false)?);
            }
            "remove-header" => {
                self.headers
                    .remove
                    .push(checked_name(read_text(parser, flag)?, flag, true)?);
            }
            "clear-query" => self.query.clear = true,
            "clear-headers" => self.headers.clear = true,
            "body" => set_once(
                &mut self.body,
                Body::Text(read_text(parser, flag)?),
                "A body override",
            )?,
            "body-type" => {
                let kind = match read_text(parser, flag)?.as_str() {
                    "json" => BodyType::Json,
                    "text" => BodyType::Text,
                    _ => return Err("--body-type takes json or text".to_owned()),
                };
                set_once(&mut self.body_type, kind, "--body-type")?;
            }
            "body-file" => set_once(
                &mut self.body,
                Body::File(read_arg(parser)?.into()),
                "A body override",
            )?,
            "no-body" => set_once(&mut self.body, Body::None, "A body override")?,
            "no-auth" => self.no_auth = true,
            "no-cookies" => self.no_cookies = true,
            _ => return Err(format!("Unknown send override --{flag}")),
        }
        Ok(())
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.body_type.is_some() && !matches!(self.body, Some(Body::Text(_))) {
            return Err("--body-type requires --body".to_owned());
        }
        Ok(())
    }

    pub(crate) async fn apply(&self, template: &mut RequestTemplate) -> Result<(), String> {
        if let Some(method) = &self.method {
            template.method.clone_from(method);
        }
        if let Some(url) = &self.url {
            template.url.clone_from(url);
            template.queries.clear();
        }
        if !self.query.is_empty() {
            let mut parts = url::split(&template.url);
            if template.queries.is_empty() && !self.query.clear {
                template.queries = url::parse_pairs(&parts.query)
                    .into_iter()
                    .map(|(name, value)| ParamItem::new(name, value))
                    .collect();
            }
            self.query
                .apply(&mut template.queries, |left, right| left == right);
            // An empty row list would otherwise fall back to the old URL query.
            parts.query.clear();
            template.url = url::join_with_fragment(&parts);
        }
        if let Some(body) = &self.body {
            template.headers.retain(|row| {
                !BODY_HEADERS
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&row.name))
            });
            let (kind, bytes) = match body {
                Body::Text(value) => (
                    self.body_type.unwrap_or(BodyType::Text),
                    body_text(value).await?.into_bytes(),
                ),
                Body::File(path) => (BodyType::Binary, body_file(path).await?.into_bytes()),
                Body::None => (BodyType::None, Vec::new()),
            };
            template.body_type = kind;
            template.body = bytes;
        }
        self.headers
            .apply(&mut template.headers, str::eq_ignore_ascii_case);
        if self.no_auth {
            template.auth = RequestAuth::default();
        }
        if self.no_cookies {
            template.cookies.clear();
            template.options.attach_cookies = Some(false);
            template.options.cookie_jar = Some(false);
        }
        Ok(())
    }
}

async fn body_text(value: &str) -> Result<String, String> {
    let Some(path) = value.strip_prefix('@') else {
        return Ok(value.to_owned());
    };
    if path.starts_with('@') {
        return Ok(path.to_owned());
    }
    if path == "-" {
        return Err("--body requires a named file after @".to_owned());
    }
    tokio::fs::read_to_string(path)
        .await
        .map_err(|error| format!("Cannot read --body file {path}: {error}"))
}

async fn body_file(path: &Path) -> Result<String, String> {
    let absolute = std::path::absolute(path)
        .map_err(|error| format!("Cannot resolve --body-file: {error}"))?;
    let name = absolute
        .to_str()
        .ok_or_else(|| "--body-file path must be valid UTF-8".to_owned())?;
    // Check readability before the engine can start OAuth or any other HTTP exchange.
    let metadata = tokio::fs::metadata(&absolute)
        .await
        .map_err(|error| format!("Cannot read --body-file {name}: {error}"))?;
    if !metadata.is_file() {
        return Err("--body-file must name a regular file".to_owned());
    }
    tokio::fs::File::open(&absolute)
        .await
        .map_err(|error| format!("Cannot read --body-file {name}: {error}"))?;
    Ok(name.to_owned())
}
