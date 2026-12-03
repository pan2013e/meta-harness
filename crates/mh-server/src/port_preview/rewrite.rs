use std::sync::LazyLock;

use lol_html::{RewriteStrSettings, element, html_content::ContentType, rewrite_str, text};
use regex::{Captures, Regex};

const RUNTIME: &str = include_str!("runtime.js");
static JAVASCRIPT_IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?P<before>\b(?:from\s+|import\s*(?:\(\s*)?)["'])(?P<url>(?:/[^/]|https?://)[^"'\r\n]*)"#)
        .expect("literal module import regex")
});
static CSS_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?P<before>\b(?:url\(\s*["']?|@import\s+["']))(?P<url>(?:/[^/]|https?://)[^"')\s]*)"#)
        .expect("literal CSS URL regex")
});
static DOCTYPE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)^\s*<!doctype\b[^>]*>").expect("literal HTML doctype regex")
});

pub(super) fn loopback(url: &reqwest::Url) -> bool {
    matches!(
        url.host_str(),
        Some("localhost" | "127.0.0.1" | "[::1]" | "0.0.0.0")
    )
}

pub(super) fn resource_url(value: &str, port: u16, prefix: &str) -> Option<String> {
    let value = value.trim();
    if value.contains('\\') || value.starts_with(prefix) {
        return None;
    }
    if value.starts_with('/') && !value.starts_with("//") {
        return Some(format!("{prefix}{value}"));
    }
    let absolute = if value.starts_with("//") {
        format!("http:{value}")
    } else {
        value.to_owned()
    };
    let url = reqwest::Url::parse(&absolute).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !loopback(&url)
        || url.port_or_known_default() != Some(port)
    {
        return None;
    }
    let mut path = format!("{prefix}{}", url.path());
    if let Some(query) = url.query() {
        path.push('?');
        path.push_str(query);
    }
    if let Some(fragment) = url.fragment() {
        path.push('#');
        path.push_str(fragment);
    }
    Some(path)
}

fn replace_urls(source: &str, regex: &Regex, port: u16, prefix: &str) -> String {
    regex
        .replace_all(source, |parts: &Captures<'_>| {
            resource_url(&parts["url"], port, prefix).map_or_else(
                || parts[0].to_owned(),
                |url| format!("{}{url}", &parts["before"]),
            )
        })
        .into_owned()
}

pub(super) fn supported(mime: &str) -> bool {
    matches!(
        mime,
        "text/html"
            | "text/css"
            | "text/javascript"
            | "application/javascript"
            | "application/ecmascript"
            | "text/ecmascript"
    )
}

pub(super) fn body(source: &str, mime: &str, port: u16, prefix: &str) -> Result<String, String> {
    if mime == "text/css" {
        return Ok(replace_urls(source, &CSS_URL, port, prefix));
    }
    if mime != "text/html" {
        return Ok(replace_urls(source, &JAVASCRIPT_IMPORT, port, prefix));
    }

    let runtime = format!(
        r#"<script data-preview-path="{prefix}" data-preview-port="{port}">{RUNTIME}</script>"#
    );
    let mut injected = false;
    let mut rewritten = rewrite_str(
        source,
        RewriteStrSettings::new()
            .append_element_content_handler(element!("head", |element| {
                if !injected {
                    element.prepend(&runtime, ContentType::Html);
                    injected = true;
                }
                Ok(())
            }))
            .append_element_content_handler(element!("meta[http-equiv=refresh i]", |element| {
                element.remove();
                Ok(())
            }))
            .append_element_content_handler(element!(
                "[src], [href], [action], [formaction], [poster], [data], [style], [srcset]",
                |element| {
                    for attribute in ["src", "href", "action", "formaction", "poster", "data"] {
                        if let Some(value) = element.get_attribute(attribute)
                            && let Some(url) = resource_url(&value, port, prefix)
                        {
                            element.set_attribute(attribute, &url)?;
                        }
                    }
                    if let Some(style) = element.get_attribute("style") {
                        element.set_attribute(
                            "style",
                            &replace_urls(&style, &CSS_URL, port, prefix),
                        )?;
                    }
                    if let Some(srcset) = element.get_attribute("srcset")
                        && !srcset.to_ascii_lowercase().contains("data:")
                    {
                        let srcset = srcset
                            .split(',')
                            .map(|candidate| {
                                let (url, suffix) = candidate
                                    .trim()
                                    .split_once(char::is_whitespace)
                                    .unwrap_or((candidate.trim(), ""));
                                format!(
                                    "{} {suffix}",
                                    resource_url(url, port, prefix).as_deref().unwrap_or(url)
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        element.set_attribute("srcset", &srcset)?;
                    }
                    Ok(())
                }
            ))
            .append_element_content_handler(text!("script[type=module]", |chunk| {
                let formatted = replace_urls(chunk.as_str(), &JAVASCRIPT_IMPORT, port, prefix);
                chunk.replace(&formatted, ContentType::Html);
                Ok(())
            }))
            .append_element_content_handler(text!("style", |chunk| {
                let formatted = replace_urls(chunk.as_str(), &CSS_URL, port, prefix);
                chunk.replace(&formatted, ContentType::Html);
                Ok(())
            })),
    )
    .map_err(|error| error.to_string())?;
    if !injected {
        rewritten.insert_str(
            DOCTYPE.find(&rewritten).map_or(0, |found| found.end()),
            &runtime,
        );
    }
    Ok(rewritten)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_rewrites_common_demo_assets_and_keeps_relative_and_external_urls() {
        let preview = "/port-preview/9999/grant";
        let html = body(r#"<!doctype html><html><head><link rel="stylesheet" href="/main.css"><style>body{background:url('/bg.png')}</style></head><body><script type="module" src="/@vite/client"></script><script type="module">import '/entry.js';</script><img src="./relative.png"><img src="http://127.0.0.1:9999/js.png"><a href="https://example.net/extern">external</a></body></html>"#, "text/html", 9999, preview).unwrap();
        assert!(html.contains("data-preview-path="));
        for resource in ["main.css", "bg.png", "@vite/client", "entry.js", "js.png"] {
            assert!(
                html.contains(&format!("{preview}/{resource}")),
                "missing {resource}"
            );
        }
        assert!(html.contains(r#"src="./relative.png""#));
        assert!(html.contains("https://example.net/extern"));
        assert_eq!(
            body(
                "export { default } from '/src/index.js';",
                "application/javascript",
                9999,
                preview
            )
            .unwrap(),
            format!("export {{ default }} from '{preview}/src/index.js';")
        );
    }
}
