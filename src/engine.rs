use url::Url;

pub const HOME: &str = "volteia://newtab";
pub const SEARCH_ENGINES: &[&str] = &[
    "duckduckgo",
    "brave",
    "google",
    "bing",
    "startpage",
    "wikipedia",
];

pub fn chrome_html() -> String {
    include_str!("../ui/index.html")
        .replace(
            "/*VOLTEIA_CSS*/",
            &format!(
                "{}\n{}",
                include_str!("../ui/chrome.css"),
                include_str!("../ui/features.css")
            ),
        )
        .replace("/*VOLTEIA_ICONS*/", include_str!("../ui/icons.json"))
        .replace(
            "/*VOLTEIA_LOGO*/",
            include_str!("../resources/volteia-logo.svg"),
        )
        .replace("/*VOLTEIA_JS*/", include_str!("../ui/chrome.js"))
}

pub fn web_url(value: &str) -> Result<String, String> {
    if value.len() > 8192 || value.chars().any(char::is_control) {
        return Err("Address is too long or contains control characters.".into());
    }
    let url = Url::parse(value).map_err(|_| "Invalid web address.")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(
            "Only HTTP and HTTPS addresses without embedded credentials are allowed.".into(),
        );
    }
    Ok(url.into())
}

pub fn address(value: &str) -> Result<String, String> {
    address_with_search(value, "duckduckgo")
}

pub fn address_with_search(value: &str, search: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() || value == HOME || value == "octane://newtab" {
        return Ok(HOME.into());
    }
    if value.contains("://") {
        return web_url(value);
    }
    if !value.chars().any(char::is_whitespace)
        && (value.contains('.') || value.starts_with("localhost") || value.starts_with("[::1]"))
    {
        let scheme = if value.starts_with("localhost")
            || value.starts_with("127.")
            || value.starts_with("[::1]")
        {
            "http"
        } else {
            "https"
        };
        return web_url(&format!("{scheme}://{value}"));
    }
    let (bang, query) = value.split_once(' ').unwrap_or(("", value));
    let search = match bang {
        "!g" => "google",
        "!b" => "bing",
        "!w" => "wikipedia",
        "!br" => "brave",
        "!ddg" => "duckduckgo",
        _ => search,
    };
    let query = if matches!(bang, "!g" | "!b" | "!w" | "!br" | "!ddg") {
        query
    } else {
        value
    };
    let (base, key) = match search {
        "brave" => ("https://search.brave.com/search", "q"),
        "google" => ("https://www.google.com/search", "q"),
        "bing" => ("https://www.bing.com/search", "q"),
        "startpage" => ("https://www.startpage.com/sp/search", "query"),
        "wikipedia" => ("https://en.wikipedia.org/w/index.php", "search"),
        _ => ("https://duckduckgo.com/", "q"),
    };
    let mut url = Url::parse(base).expect("static search URL");
    url.query_pairs_mut().append_pair(key, query);
    Ok(url.into())
}

pub fn origin(value: &str) -> String {
    Url::parse(value)
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_default()
}

pub fn navigation_allowed(value: &str) -> bool {
    value == "about:blank" || web_url(value).is_ok()
}

pub const SNAPSHOT_SCRIPT: &str = include_str!("../ui/snapshot.js");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_bar_distinguishes_urls_and_searches() {
        assert_eq!(
            address("example.com/docs").unwrap(),
            "https://example.com/docs"
        );
        assert_eq!(address("localhost:8123").unwrap(), "http://localhost:8123/");
        assert_eq!(
            address("privacy first").unwrap(),
            "https://duckduckgo.com/?q=privacy+first"
        );
        assert_eq!(address("").unwrap(), HOME);
        assert_eq!(address("octane://newtab").unwrap(), HOME);
    }

    #[test]
    fn rejects_nonweb_credentials_and_malformed_hosts() {
        for url in [
            "https://",
            "file:///C:/secrets",
            "javascript:alert(1)",
            "https://u:p@example.org",
            "http://[broken",
            "https://example.com\n",
        ] {
            assert!(web_url(url).is_err(), "{url}");
        }
        assert!(web_url("https://example.org/?x=a@b").is_ok());
    }

    #[test]
    fn search_choice_and_bangs_encode_queries_locally() {
        assert_eq!(
            address_with_search("rust & memory", "brave").unwrap(),
            "https://search.brave.com/search?q=rust+%26+memory"
        );
        assert_eq!(
            address_with_search("!w Rust language", "google").unwrap(),
            "https://en.wikipedia.org/w/index.php?search=Rust+language"
        );
        assert_eq!(
            address_with_search("example.org", "bing").unwrap(),
            "https://example.org/"
        );
    }
}
