//! Which web pages the side panel's browser may show, and which of them the
//! agent may use. The user may open any web page. The agent's tools work on
//! localhost, on the sites the project allows, and on a site the user let it
//! use for one turn; any other site asks the user first (see
//! `sessions/sites.rs`).

use tauri::Url;

/// Turns what the user or agent typed into a web address, or says why not.
/// `:5173` and a bare local host get `http://`; any other bare host gets
/// `https://`. Only http(s) addresses with a host are taken.
pub fn web_url(input: &str) -> Result<Url, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("No address given.".into());
    }
    let full = if input.starts_with(':') {
        format!("http://localhost{input}")
    } else if input.contains("://") {
        input.to_string()
    } else {
        let host = input.split(['/', '?', '#']).next().unwrap_or_default();
        let host = host.rsplit_once(':').filter(|(_, port)| port.parse::<u16>().is_ok()).map_or(host, |(h, _)| h);
        let scheme = if is_local_host(host) { "http" } else { "https" };
        format!("{scheme}://{input}")
    };
    let url = Url::parse(&full).map_err(|_| format!("Not a web address: {input}"))?;
    let has_host = url.host_str().is_some_and(|h| !h.is_empty());
    if !matches!(url.scheme(), "http" | "https") || !has_host || input.contains(char::is_whitespace) {
        return Err(format!("Not a web address: {input}"));
    }
    Ok(url)
}

fn is_local_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

/// A page on this computer: localhost over http(s), or a blank page.
pub fn is_local(url: &Url) -> bool {
    if url.as_str() == "about:blank" {
        return true;
    }
    matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(is_local_host)
}

/// A web page the browser may show at all: http(s), or a blank page.
pub fn is_web(url: &Url) -> bool {
    url.as_str() == "about:blank" || matches!(url.scheme(), "http" | "https")
}

/// The site a page is on: its host, lowercased, without the port.
pub fn site_of(url: &Url) -> Option<String> {
    url.host_str().filter(|h| !h.is_empty()).map(str::to_ascii_lowercase)
}

/// A site as the allowed list keeps it: lowercased host, or `*.` and a
/// domain for every subdomain of it. Says why when it can't be one.
pub fn clean_entry(input: &str) -> Result<String, String> {
    let entry = input.trim().to_ascii_lowercase();
    let bad = || format!("Not a site: {}. Type a host like docs.example.com or *.example.com.", input.trim());
    if entry.is_empty() || entry.contains("://") || entry.contains(['/', ' ', '?', '#', '@']) {
        return Err(bad());
    }
    let host = entry.strip_prefix("*.").unwrap_or(&entry);
    if host.is_empty() || host.contains('*') || host.starts_with('.') || host.ends_with('.') {
        return Err(bad());
    }
    // Checked the way an address would be.
    if Url::parse(&format!("https://{host}/")).ok().and_then(|u| u.host_str().map(str::to_string)).as_deref() != Some(host) {
        return Err(bad());
    }
    Ok(entry)
}

/// Whether a list entry covers a site. `*.x.com` covers every subdomain of
/// x.com, not x.com itself; any other entry covers just that host.
pub fn matches(entry: &str, site: &str) -> bool {
    match entry.strip_prefix("*.") {
        Some(domain) => site.len() > domain.len() + 1 && site.ends_with(domain) && site[..site.len() - domain.len()].ends_with('.'),
        None => entry == site,
    }
}

/// Whether the agent may use this page: local ones always, others when the
/// project's list or a one-turn grant covers their site.
pub fn allowed(url: &Url, list: &[String], once: &[String]) -> bool {
    if is_local(url) {
        return true;
    }
    let Some(site) = site_of(url) else {
        return false;
    };
    list.iter().any(|entry| matches(entry, &site)) || once.iter().any(|s| *s == site)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_addresses_become_web_addresses() {
        assert_eq!(web_url("localhost:5173").unwrap().as_str(), "http://localhost:5173/");
        assert_eq!(web_url(":3000/x").unwrap().as_str(), "http://localhost:3000/x");
        assert_eq!(web_url("127.0.0.1:8080").unwrap().as_str(), "http://127.0.0.1:8080/");
        assert_eq!(web_url("example.com").unwrap().as_str(), "https://example.com/");
        assert_eq!(web_url("docs.stripe.com/api?x=1").unwrap().as_str(), "https://docs.stripe.com/api?x=1");
        assert_eq!(web_url("http://example.com").unwrap().as_str(), "http://example.com/");
        assert!(web_url("https://localhost").is_ok());
        assert!(web_url("file:///etc/passwd").is_err());
        assert!(web_url("javascript:alert(1)").is_err());
        assert!(web_url("data:text/html,hi").is_err());
        assert!(web_url("stripe docs").is_err());
        assert!(web_url("").is_err());
    }

    #[test]
    fn only_this_computer_is_local() {
        let local = |s: &str| is_local(&Url::parse(s).unwrap());
        assert!(local("http://localhost:5173/"));
        assert!(local("http://[::1]:4000/"));
        assert!(local("about:blank"));
        assert!(!local("http://localhost.evil.com/"));
        assert!(!local("https://example.com/"));
    }

    #[test]
    fn list_entries_are_hosts_or_wildcards() {
        assert_eq!(clean_entry(" Docs.Stripe.com ").unwrap(), "docs.stripe.com");
        assert_eq!(clean_entry("*.vercel.app").unwrap(), "*.vercel.app");
        assert_eq!(clean_entry("staging.local:8080").ok(), None);
        for bad in ["", "https://x.com", "x.com/path", "*", "*.", "a.*.com", "two words.com", ".x.com"] {
            assert!(clean_entry(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_wildcard_covers_subdomains_only() {
        assert!(matches("docs.stripe.com", "docs.stripe.com"));
        assert!(!matches("docs.stripe.com", "stripe.com"));
        assert!(matches("*.vercel.app", "my-app.vercel.app"));
        assert!(matches("*.vercel.app", "a.b.vercel.app"));
        assert!(!matches("*.vercel.app", "vercel.app"));
        assert!(!matches("*.vercel.app", "evilvercel.app"));
    }

    #[test]
    fn the_agent_may_use_local_listed_and_granted_sites() {
        let url = |s: &str| Url::parse(s).unwrap();
        let list = vec!["docs.stripe.com".to_string(), "*.vercel.app".to_string()];
        let once = vec!["example.com".to_string()];
        assert!(allowed(&url("http://localhost:1420/"), &[], &[]));
        assert!(allowed(&url("https://docs.stripe.com:8443/api"), &list, &[]));
        assert!(allowed(&url("https://app.vercel.app/"), &list, &[]));
        assert!(allowed(&url("https://example.com/x"), &list, &once));
        assert!(!allowed(&url("https://www.example.com/"), &list, &once));
        assert!(!allowed(&url("https://stripe.com/"), &list, &once));
    }
}
