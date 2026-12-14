//! Exact old plain-text projection pipeline, not rendering or sanitization.
//! This is only for a local full-text index and inert plain text.
use czlmail_core::{mail_body::InertHtmlText,mail_sync::WireError};
use regex::Regex;
use std::sync::OnceLock;

pub struct LegacyHtmlText;
struct TextRules {
    hidden:Regex,comment:Regex,newline:Regex,tag:Regex,compress:Regex,spaces:Regex,trailing:Regex,
}
fn rules()->Result<&'static TextRules,WireError> {
    static RULES:OnceLock<Result<TextRules,WireError>>=OnceLock::new();
    RULES.get_or_init(|| {
        let regex=|pattern:&str| Regex::new(pattern).map_err(|_| WireError::Unexpected);
        Ok(TextRules {
            hidden:regex(r"(?is)<(script|style|head|title)\b[^>]*>.*?</(script|style|head|title)\s*>")?,
            comment:regex(r"(?s)<!--.*?-->")?,
            newline:regex(r"(?i)<(br|/p|/div|/tr|/h[1-6]|/li|/blockquote|/table|/ul|/ol)\b[^>]*>")?,
            tag:regex(r"(?s)<[^>]*>")?,compress:regex(r"\n{3,}")?,
            spaces:regex(r"[ \t\x{00a0}]{2,}")?,trailing:regex(r"[ \t]+\n")?,
        })
    }).as_ref().map_err(|e| *e)
}
impl InertHtmlText for LegacyHtmlText {
    fn text_only(&self,html:&str)->Result<String,WireError> {
        if html.len()>2*czlmail_core::mail_body::MAX_BODY_VALUE_BYTES { return Err(WireError::Unexpected); }
        let r=rules()?;
        let visible=r.hidden.replace_all(html,"");
        let no_comments=r.comment.replace_all(&visible,"");
        let multiline=r.newline.replace_all(&no_comments,"\n");
        let no_tags=r.tag.replace_all(&multiline,"");
        let decoded=html_escape::decode_html_entities(&no_tags).replace("\r\n","\n").replace('\r',"\n");
        let spaced=r.spaces.replace_all(&decoded," ");
        let trailing=r.trailing.replace_all(&spaced,"\n");
        Ok(r.compress.replace_all(&trailing,"\n\n").trim().to_owned())
    }
}
