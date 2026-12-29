//! Extract body text only. Never forward original markup, containers or headers.
use crate::{detect::Masker, MaskError, Result, MAX_TEXT};
use ego_tree::iter::Edge;
use mail_parser::{MessageParser, MimeHeaders, PartType};
use scraper::{Html, Node};

const INVALID: MaskError = MaskError("missing or invalid document text");

pub(crate) fn require_text(text: &str) -> Result<()> {
    if text.len() > MAX_TEXT || text.trim().is_empty() || text.contains('\0') {
        return Err(INVALID);
    }
    Ok(())
}

fn html(input: &str) -> Result<String> {
    require_text(input)?;
    if !input.contains('<') || input.bytes().filter(|b| *b == b'<').count() > 100_000 {
        return Err(INVALID);
    }
    let parsed = Html::parse_document(input);
    let mut text = String::new();
    let mut skip = 0;
    for edge in parsed.tree.root().traverse() {
        let (node, opening) = match edge {
            Edge::Open(node) => (node, true),
            Edge::Close(node) => (node, false),
        };
        match node.value() {
            Node::Element(e) => {
                if matches!(
                    e.name(),
                    "script"
                        | "style"
                        | "template"
                        | "noscript"
                        | "head"
                        | "svg"
                        | "canvas"
                        | "iframe"
                        | "object"
                        | "audio"
                        | "video"
                ) || e.attr("hidden").is_some()
                    || e.attr("aria-hidden") == Some("true")
                {
                    if opening {
                        skip += 1;
                    } else {
                        skip -= 1;
                    }
                } else if skip == 0
                    && matches!(
                        e.name(),
                        "p" | "br"
                            | "hr"
                            | "div"
                            | "li"
                            | "table"
                            | "tr"
                            | "td"
                            | "th"
                            | "h1"
                            | "h2"
                            | "h3"
                            | "h4"
                            | "h5"
                            | "h6"
                            | "section"
                            | "article"
                            | "blockquote"
                    )
                    && !text.is_empty()
                    && !text.ends_with('\n')
                {
                    text.push('\n');
                }
            }
            Node::Text(s) if opening && skip == 0 => text.push_str(s),
            _ => {}
        }
    }
    require_text(&text)?;
    Ok(text.trim().to_owned())
}

pub(crate) fn markup(input: &str, fmt: &str, m: &mut Masker) -> Result<String> {
    if fmt == "html" {
        return m.mask(&html(input)?);
    }
    let doc = roxmltree::Document::parse_with_options(
        input,
        roxmltree::ParsingOptions {
            nodes_limit: 100_000,
            ..Default::default()
        },
    )
    .map_err(|_| INVALID)?;
    let mut text = String::new();
    let mut skip_until = 0;
    for node in doc.descendants() {
        if node.range().start < skip_until {
            continue;
        }
        if node.is_element() {
            if let Some(kind) = m.field_kind(node.tag_name().name()) {
                text.push_str(&m.replace(kind));
                skip_until = node.range().end;
            }
        } else if node.is_text() {
            text.push_str(node.text().unwrap_or_default());
        }
    }
    require_text(&text)?;
    m.mask(text.trim())
}

pub(crate) fn email(bytes: &[u8], m: &mut Masker) -> Result<String> {
    let msg = MessageParser::default().parse(bytes).ok_or(INVALID)?;
    // Choose the plain representation of multipart/alternative if available.
    // Never decode a nested attachment into a body just because it holds text.
    let mut body = String::new();
    for part in msg.text_bodies() {
        if part.is_encoding_problem {
            return Err(INVALID);
        }
        if part.attachment_name().is_some()
            || part
                .content_disposition()
                .is_some_and(|v| v.is_attachment())
        {
            continue;
        }
        let text = match &part.body {
            PartType::Text(text) => text.to_string(),
            PartType::Html(text) => html(text)?,
            _ => continue,
        };
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(&text);
        if body.len() > MAX_TEXT {
            return Err(INVALID);
        }
    }
    require_text(&body)?;
    m.mask(&body)
}
