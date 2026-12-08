use crate::model::normalize_jid;
use url::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaLinkTarget {
    Chat {
        jid: String,
        prefill_text: Option<String>,
    },
    GroupInvite {
        code: String,
    },
}

/// Parses `whatsapp://`, `wa.me/`, `api.whatsapp.com/send`, and `chat.whatsapp.com/` links.
pub fn parse_whatsapp_link(raw: &str) -> Option<WaLinkTarget> {
    let trimmed = raw.trim();
    let url = Url::parse(trimmed).ok()?;
    let host = url.host_str().map(str::to_ascii_lowercase);
    match (url.scheme(), host.as_deref()) {
        ("whatsapp", Some("send")) => {
            let phone = query_param(&url, "phone")?;
            let jid = normalize_jid(&phone).ok()?;
            Some(WaLinkTarget::Chat {
                jid,
                prefill_text: query_param(&url, "text"),
            })
        }
        ("whatsapp", Some("chat")) => {
            let code = valid_invite_code(&query_param(&url, "code")?)?;
            Some(WaLinkTarget::GroupInvite { code })
        }
        ("http" | "https", Some("wa.me" | "www.wa.me")) => {
            let mut segs = url.path_segments()?.filter(|s| !s.is_empty());
            let first = segs.next()?;
            if segs.next().is_some() {
                return None;
            }
            let jid = normalize_jid(first).ok()?;
            Some(WaLinkTarget::Chat {
                jid,
                prefill_text: query_param(&url, "text"),
            })
        }
        ("http" | "https", Some("api.whatsapp.com" | "whatsapp.com" | "www.whatsapp.com"))
            if url.path().trim_end_matches('/') == "/send" =>
        {
            let phone = query_param(&url, "phone")?;
            let jid = normalize_jid(&phone).ok()?;
            Some(WaLinkTarget::Chat {
                jid,
                prefill_text: query_param(&url, "text"),
            })
        }
        ("http" | "https", Some("chat.whatsapp.com")) => {
            let mut segs = url.path_segments()?.filter(|s| !s.is_empty());
            let code = valid_invite_code(segs.next()?)?;
            if segs.next().is_some() {
                return None;
            }
            Some(WaLinkTarget::GroupInvite { code })
        }
        _ => None,
    }
}

/// Reads the first valid WhatsApp link from CLI arguments.
pub fn link_from_cli_args() -> Option<WaLinkTarget> {
    std::env::args()
        .skip(1)
        .find_map(|arg| parse_whatsapp_link(&arg))
}

fn query_param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .filter(|v| !v.trim().is_empty())
}

fn valid_invite_code(code: &str) -> Option<String> {
    let clean = code.trim();
    if !clean.is_empty() && clean.len() <= 64 && clean.chars().all(|c| c.is_ascii_alphanumeric()) {
        Some(clean.to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_supported_whatsapp_links() {
        assert_eq!(
            parse_whatsapp_link("https://wa.me/628123456789?text=halo"),
            Some(WaLinkTarget::Chat {
                jid: "628123456789@s.whatsapp.net".to_string(),
                prefill_text: Some("halo".to_string()),
            })
        );
        assert_eq!(
            parse_whatsapp_link("whatsapp://send?phone=08123456789&text=test"),
            Some(WaLinkTarget::Chat {
                jid: "628123456789@s.whatsapp.net".to_string(),
                prefill_text: Some("test".to_string()),
            })
        );
        assert_eq!(
            parse_whatsapp_link("https://api.whatsapp.com/send?phone=6281111111"),
            Some(WaLinkTarget::Chat {
                jid: "6281111111@s.whatsapp.net".to_string(),
                prefill_text: None,
            })
        );
        assert_eq!(
            parse_whatsapp_link("https://chat.whatsapp.com/AbCdEf12345"),
            Some(WaLinkTarget::GroupInvite {
                code: "AbCdEf12345".to_string(),
            })
        );
        assert_eq!(
            parse_whatsapp_link("whatsapp://chat?code=Invite999"),
            Some(WaLinkTarget::GroupInvite {
                code: "Invite999".to_string(),
            })
        );
        assert_eq!(parse_whatsapp_link("https://example.com/docs"), None);
    }
}
