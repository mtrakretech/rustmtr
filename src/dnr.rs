//! Chrome `declarativeNetRequest` rules -> WebKit content-blocker rules (Linux).
//!
//! WebKit can't run DNR, but it has its own compiled content blockers (the Safari format). Block
//! and allow rules convert well; redirect / header rules and regex rules are skipped (a broken
//! regex would make WebKit reject the whole list).
//!
//! Approximations: `requestDomains` become one rule per domain (WebKit's url-filter has no `|`);
//! a rule with both initiator and excluded-initiator domains keeps only the initiators; DNR
//! priorities are not modelled — all blocks come first, then all allows ("ignore-previous-rules").

use serde_json::{json, Value};
use std::path::Path;

/// Bump when the conversion changes, so cached compiled lists are rebuilt.
pub const VERSION: u32 = 1;

const ALL_TYPES: [&str; 10] = [
    "document",
    "style-sheet",
    "script",
    "image",
    "font",
    "raw",
    "ping",
    "media",
    "websocket",
    "other",
];

fn res_type(t: &str) -> &'static str {
    match t {
        "main_frame" | "sub_frame" => "document",
        "stylesheet" => "style-sheet",
        "script" => "script",
        "image" => "image",
        "font" => "font",
        "xmlhttprequest" => "raw",
        "ping" => "ping",
        "media" => "media",
        "websocket" => "websocket",
        _ => "other",
    }
}

/// Escape a literal for WebKit's (small) regex dialect.
fn esc(s: &str, out: &mut String) {
    for c in s.chars() {
        if ".+?$(){}[]\\|^*".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
}

const HOST_START: &str = "^[^:]+://+([^:/]+\\.)?";
const SEPARATOR: &str = "[^a-zA-Z0-9_.%-]";

/// DNR urlFilter (`||host^path*`, `|start`, `end|`) -> WebKit url-filter regex.
/// None for filters that can't be expressed safely (non-ASCII).
fn url_filter(f: &str) -> Option<String> {
    if !f.is_ascii() {
        return None;
    }
    let mut out = String::new();
    let mut s = f;
    if let Some(r) = s.strip_prefix("||") {
        out.push_str(HOST_START);
        s = r;
    } else if let Some(r) = s.strip_prefix('|') {
        out.push('^');
        s = r;
    }
    let end = s.ends_with('|');
    if end {
        s = &s[..s.len() - 1];
    }
    for c in s.chars() {
        match c {
            '*' => out.push_str(".*"),
            '^' => out.push_str(SEPARATOR),
            c => esc(&c.to_string(), &mut out),
        }
    }
    if end {
        out.push('$');
    }
    if out.is_empty() {
        out.push_str(".*");
    }
    Some(out)
}

/// `example.com` -> WebKit `*example.com` (the domain and its subdomains).
fn domains(v: &Value) -> Vec<Value> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d.as_str())
        .filter(|d| d.is_ascii() && !d.is_empty())
        .map(|d| Value::String(format!("*{}", d.to_ascii_lowercase())))
        .collect()
}

/// Convert DNR rules; blocks and allows go to separate lists (allows must come last).
fn convert_into(rules: &[Value], block: &mut Vec<Value>, allow: &mut Vec<Value>) {
    for r in rules {
        let kind = r["action"]["type"].as_str().unwrap_or("");
        let c = &r["condition"];
        let is_block = match kind {
            "block" => true,
            "allow" | "allowAllRequests" => false,
            _ => continue,
        };
        if c.get("regexFilter").is_some()
            || c.get("requestMethods").is_some()
            || c.get("responseHeaders").is_some()
            || c.get("tabIds").is_some()
        {
            continue;
        }
        let mut t = serde_json::Map::new();
        if kind == "allowAllRequests" {
            // "Trust this site": everything loaded by pages of these domains.
            let mut ds = domains(&c["requestDomains"]);
            ds.extend(domains(&c["initiatorDomains"]));
            if ds.is_empty() {
                continue;
            }
            t.insert("if-domain".into(), Value::Array(ds));
            t.insert("url-filter".into(), Value::String(".*".into()));
            allow.push(json!({ "trigger": t, "action": { "type": "ignore-previous-rules" } }));
            continue;
        }
        let inits = domains(&c["initiatorDomains"]);
        let excl = domains(&c["excludedInitiatorDomains"]);
        if !inits.is_empty() {
            t.insert("if-domain".into(), Value::Array(inits));
        } else if !excl.is_empty() {
            t.insert("unless-domain".into(), Value::Array(excl));
        }
        match c["domainType"].as_str() {
            Some("firstParty") => {
                t.insert("load-type".into(), json!(["first-party"]));
            }
            Some("thirdParty") => {
                t.insert("load-type".into(), json!(["third-party"]));
            }
            _ => {}
        }
        {
            let mut types: Vec<&str> = if let Some(a) = c["resourceTypes"].as_array() {
                a.iter().filter_map(|v| v.as_str()).map(res_type).collect()
            } else if let Some(a) = c["excludedResourceTypes"].as_array() {
                let ex: Vec<&str> = a.iter().filter_map(|v| v.as_str()).map(res_type).collect();
                ALL_TYPES
                    .iter()
                    .copied()
                    .filter(|x| !ex.contains(x))
                    .collect()
            } else {
                vec![]
            };
            types.sort();
            types.dedup();
            if !types.is_empty() {
                t.insert("resource-type".into(), json!(types));
            }
        }
        if c["isUrlFilterCaseSensitive"].as_bool() == Some(true) {
            t.insert("url-filter-is-case-sensitive".into(), Value::Bool(true));
        }
        let action = json!({ "type": if is_block { "block" } else { "ignore-previous-rules" } });
        let filter = c["urlFilter"].as_str();
        let conv = match filter {
            Some(f) => match url_filter(f) {
                Some(v) => Some(v),
                None => continue,
            },
            None => None,
        };
        let out = if is_block { &mut *block } else { &mut *allow };
        let mut push = |uf: String| {
            let mut tr = t.clone();
            tr.insert("url-filter".into(), Value::String(uf));
            out.push(json!({ "trigger": tr, "action": action }));
        };
        let req: Vec<&str> = c["requestDomains"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| d.as_str())
            .filter(|d| d.is_ascii() && !d.is_empty())
            .collect();
        if !req.is_empty() && !filter.is_some_and(|f| f.starts_with("||")) {
            for d in req {
                let mut uf = String::from(HOST_START);
                esc(&d.to_ascii_lowercase(), &mut uf);
                uf.push_str("[:/]");
                if let Some(cv) = &conv {
                    uf.push_str(".*");
                    uf.push_str(cv.trim_start_matches('^'));
                }
                push(uf);
            }
        } else if c.get("requestDomains").is_some() && req.is_empty() {
            continue;
        } else {
            push(conv.unwrap_or_else(|| ".*".into()));
        }
    }
}

/// WebKit rule list for an extension: its enabled static rulesets plus dynamic / session rules.
/// Returns (json, number of rules); None when there is nothing to block.
pub fn build(dir: &Path, enabled: &[String], extra: &[Value]) -> Option<(String, usize)> {
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("manifest.json")).ok()?).ok()?;
    let mut block = vec![];
    let mut allow = vec![];
    for res in manifest["declarative_net_request"]["rule_resources"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let id = res["id"].as_str().unwrap_or("");
        if !enabled.iter().any(|e| e == id) {
            continue;
        }
        let Some(path) = res["path"].as_str() else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(dir.join(path.trim_start_matches('/'))) else {
            continue;
        };
        if let Ok(Value::Array(rules)) = serde_json::from_str::<Value>(&text) {
            convert_into(&rules, &mut block, &mut allow);
        }
    }
    convert_into(extra, &mut block, &mut allow);
    if block.is_empty() {
        return None;
    }
    let n = block.len() + allow.len();
    block.extend(allow);
    Some((Value::Array(block).to_string(), n))
}

/// Whether a rule can become a WebKit rule at all (block / allow kinds).
pub fn convertible(r: &Value) -> bool {
    matches!(
        r["action"]["type"].as_str(),
        Some("block" | "allow" | "allowAllRequests")
    )
}

/// Rulesets the manifest enables by default.
pub fn default_enabled(dir: &Path) -> Vec<String> {
    let Some(m) = std::fs::read_to_string(dir.join("manifest.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return vec![];
    };
    m["declarative_net_request"]["rule_resources"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["enabled"].as_bool().unwrap_or(false))
        .filter_map(|r| r["id"].as_str().map(String::from))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters() {
        assert_eq!(
            url_filter("||ads.example.com^").unwrap(),
            format!("{HOST_START}ads\\.example\\.com{SEPARATOR}")
        );
        assert_eq!(
            url_filter("|https://x/*.js|").unwrap(),
            "^https://x/.*\\.js$"
        );
        assert!(url_filter("||пример.рф").is_none());
    }

    #[test]
    fn rules() {
        let rules = json!([
            {"action":{"type":"block"},"condition":{"requestDomains":["a.com","b.com"],"resourceTypes":["script","xmlhttprequest"]}},
            {"action":{"type":"allow"},"condition":{"urlFilter":"||a.com/ok","initiatorDomains":["site.com"]}},
            {"action":{"type":"redirect"},"condition":{"urlFilter":"x"}},
            {"action":{"type":"block"},"condition":{"regexFilter":"a|b"}}
        ]);
        let (mut b, mut a) = (vec![], vec![]);
        convert_into(rules.as_array().unwrap(), &mut b, &mut a);
        assert_eq!(b.len(), 2);
        assert_eq!(a.len(), 1);
        assert_eq!(b[0]["trigger"]["resource-type"], json!(["raw", "script"]));
        assert_eq!(a[0]["trigger"]["if-domain"], json!(["*site.com"]));
        assert_eq!(a[0]["action"]["type"], "ignore-previous-rules");
    }
}
