//! Markdown diagram rendering and self-contained HTML-to-PDF export RPC handlers.

use base64::{engine::general_purpose::STANDARD, Engine};
use gugugaga_kit::markdown::{self, Bit, Block};
use serde_json::json;
use std::path::Path;

use super::{document, Backend, Call, Reply};

const MAX_EMBED_IMAGE_BYTES: u64 = 8 << 20;

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn strip_frontmatter(text: &str) -> (Option<Vec<(String, String)>>, &str) {
    let Some(rest) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return (None, text);
    };
    let end = rest
        .find("\n---\n")
        .map(|i| (i, i + 5))
        .or_else(|| rest.find("\n---\r\n").map(|i| (i, i + 6)))
        .or_else(|| {
            rest.strip_suffix("\n---")
                .map(|body| (body.len(), rest.len()))
        });
    let Some((yaml_end, body_start)) = end else {
        return (None, text);
    };
    let mut rows = Vec::new();
    for line in rest[..yaml_end].lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            rows.push((
                k.trim().to_owned(),
                v.trim().trim_matches(['"', '\'']).to_owned(),
            ));
        }
    }
    (Some(rows), &rest[body_start..])
}

fn image_data_uri(base_dir: Option<&Path>, address: &str) -> String {
    if address.starts_with("http://")
        || address.starts_with("https://")
        || address.starts_with("data:")
    {
        return escape_html(address);
    }
    let candidate = if Path::new(address).is_absolute() {
        Path::new(address).to_path_buf()
    } else if let Some(base) = base_dir {
        base.join(address)
    } else {
        return escape_html(address);
    };
    let Ok(meta) = std::fs::metadata(&candidate) else {
        return escape_html(address);
    };
    if !meta.is_file() || meta.len() > MAX_EMBED_IMAGE_BYTES {
        return escape_html(address);
    }
    let Ok(bytes) = std::fs::read(&candidate) else {
        return escape_html(address);
    };
    let mime = match candidate
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    };
    format!("data:{mime};base64,{}", STANDARD.encode(bytes))
}

fn render_bits(bits: &[Bit]) -> String {
    let mut out = String::new();
    for bit in bits {
        let mut s = escape_html(&bit.text).replace('\u{2028}', "<br>");
        if bit.code {
            s = format!("<code>{s}</code>");
        }
        if bit.strike {
            s = format!("<del>{s}</del>");
        }
        if bit.italic {
            s = format!("<em>{s}</em>");
        }
        if bit.bold {
            s = format!("<strong>{s}</strong>");
        }
        if let Some(link) = &bit.link {
            s = format!("<a href=\"{}\">{s}</a>", escape_html(link));
        }
        out.push_str(&s);
    }
    out
}

fn render_blocks(blocks: &[Block], base_dir: Option<&Path>, out: &mut String) {
    for block in blocks {
        match block {
            Block::Text(lines) => {
                for line in lines {
                    let body = render_bits(&line.bits);
                    if line.heading > 0 {
                        let lvl = line.heading.clamp(1, 6);
                        out.push_str(&format!("<h{lvl}>{body}</h{lvl}>\n"));
                    } else if let Some(marker) = &line.marker {
                        let indent = line.depth * 20;
                        out.push_str(&format!(
                            "<div class=\"li\" style=\"margin-left:{indent}px\"><span class=\"mk\">{}</span><span>{body}</span></div>\n",
                            escape_html(marker)
                        ));
                    } else {
                        out.push_str(&format!("<p>{body}</p>\n"));
                    }
                }
            }
            Block::Code { language, text } => {
                if language.eq_ignore_ascii_case("mermaid") {
                    out.push_str(&format!(
                        "<div class=\"mermaid\">{}</div>\n",
                        escape_html(text)
                    ));
                } else {
                    out.push_str(&format!(
                        "<pre><code class=\"lang-{}\">{}</code></pre>\n",
                        escape_html(language),
                        escape_html(text)
                    ));
                }
            }
            Block::Math(tex) => {
                out.push_str(&format!(
                    "<div class=\"math-display\">{}</div>\n",
                    escape_html(tex)
                ));
            }
            Block::Table { rows, .. } => {
                out.push_str("<table>\n");
                for (i, row) in rows.iter().enumerate() {
                    let tag = if i == 0 { "th" } else { "td" };
                    out.push_str("<tr>");
                    for cell in row {
                        out.push_str(&format!("<{tag}>{}</{tag}>", render_bits(cell)));
                    }
                    out.push_str("</tr>\n");
                }
                out.push_str("</table>\n");
            }
            Block::Quote(inner) => {
                out.push_str("<blockquote>\n");
                render_blocks(inner, base_dir, out);
                out.push_str("</blockquote>\n");
            }
            Block::Picture { address, about } => {
                let src = image_data_uri(base_dir, address);
                out.push_str(&format!(
                    "<figure><img src=\"{src}\" alt=\"{}\"></figure>\n",
                    escape_html(about)
                ));
            }
            Block::Rule => out.push_str("<hr>\n"),
        }
    }
}

/// Converts Markdown body (optional frontmatter table + rendered blocks) to an HTML fragment.
pub fn markdown_body_html(source: &str, base_dir: Option<&Path>) -> String {
    let (frontmatter, body) = strip_frontmatter(source);
    let blocks = markdown::parse(body);
    let mut inner = String::new();
    if let Some(rows) = frontmatter.filter(|r| !r.is_empty()) {
        inner.push_str("<table class=\"frontmatter\">\n");
        for (k, v) in rows {
            inner.push_str(&format!(
                "<tr><th>{}</th><td>{}</td></tr>\n",
                escape_html(&k),
                escape_html(&v)
            ));
        }
        inner.push_str("</table>\n");
    }
    render_blocks(&blocks, base_dir, &mut inner);
    inner
}

/// Converts Markdown source into a self-contained printable HTML document using bundled `pele` + `katex`.
#[cfg(test)]
pub fn markdown_to_html(title: &str, source: &str, base_dir: Option<&Path>) -> String {
    let inner = markdown_body_html(source, base_dir);
    format!(
        r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>{title}</title>
<link rel="stylesheet" href="katex.min.css">
<style>
  @page {{ size: A4; margin: 18mm 16mm; }}
  body {{ font-family: -apple-system, BlinkMacSystemFont, "PingFang SC", system-ui, sans-serif; color: #1f2328; background: #ffffff; line-height: 1.65; font-size: 13.5px; margin: 0; }}
  h1, h2, h3, h4 {{ margin-top: 1.4em; margin-bottom: 0.5em; line-height: 1.3; }}
  h1 {{ font-size: 1.8em; border-bottom: 1px solid #d0d7de; padding-bottom: 0.25em; }}
  h2 {{ font-size: 1.4em; border-bottom: 1px solid #eaeef2; padding-bottom: 0.2em; }}
  p {{ margin: 0.6em 0; }}
  code {{ font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 0.92em; background: #f3f4f6; padding: 0.15em 0.35em; border-radius: 4px; }}
  pre {{ background: #f6f8fa; border: 1px solid #d0d7de; border-radius: 6px; padding: 12px 14px; overflow-x: auto; }}
  pre code {{ background: transparent; padding: 0; }}
  blockquote {{ margin: 0.8em 0; padding: 0.2em 1em; border-left: 3px solid #d0d7de; color: #57606a; }}
  table {{ border-collapse: collapse; margin: 0.9em 0; width: 100%; }}
  th, td {{ border: 1px solid #d0d7de; padding: 6px 10px; text-align: left; }}
  th {{ background: #f6f8fa; font-weight: 600; }}
  table.frontmatter {{ margin-bottom: 1.2em; font-size: 12px; }}
  table.frontmatter th {{ width: 140px; color: #57606a; }}
  .li {{ display: flex; gap: 8px; margin: 0.25em 0; }}
  .mk {{ min-width: 16px; color: #57606a; }}
  .mermaid, .math-display {{ margin: 1em 0; padding: 12px; border: 1px solid #eaeef2; border-radius: 6px; text-align: center; background: #fafbfc; }}
  .mermaid svg {{ max-width: 100%; height: auto; }}
  img {{ max-width: 100%; height: auto; }}
  hr {{ border: none; border-top: 1px solid #d0d7de; margin: 1.4em 0; }}
</style>
<script src="katex.min.js"></script>
<script src="pele.global.js"></script>
</head>
<body>
{inner}
<script>
(function() {{
  var diagrams = document.querySelectorAll('.mermaid');
  diagrams.forEach(function(el, idx) {{
    try {{
      var res = window.pele.render(el.textContent || '', {{
        idPrefix: 'pdfm' + idx,
        fontFamily: '-apple-system, BlinkMacSystemFont, system-ui, sans-serif',
        fontFamilyMono: 'ui-monospace, Menlo, monospace',
        maxEdges: 500,
        limit: 100000,
        images: false
      }});
      el.innerHTML = res.svg;
    }} catch (e) {{
      el.textContent = 'Mermaid error: ' + String(e);
    }}
  }});
  var maths = document.querySelectorAll('.math-display');
  maths.forEach(function(el) {{
    try {{
      el.innerHTML = window.katex.renderToString(el.textContent || '', {{
        displayMode: true,
        throwOnError: false,
        strict: false,
        trust: false
      }});
    }} catch (e) {{
      el.textContent = 'KaTeX error: ' + String(e);
    }}
  }});
  window.__pdfReady = true;
}})();
</script>
</body>
</html>"#,
        title = escape_html(title)
    )
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let args = call.arg(0).clone();
    let win = if call.window == 0 {
        super::MAIN
    } else {
        call.window
    };
    match call.channel.as_str() {
        "markdown:renderDiagram" => {
            let mut message = args;
            message["op"] = json!("render.diagram");
            message["win"] = json!(win);
            let backend = backend.clone();
            Reply::later(move || Ok(backend.ask_shell(message)))
        }
        "export:html-to-pdf" => {
            let backend = backend.clone();
            Reply::later(move || {
                let req = if let Some(raw) = args["html"].as_str().filter(|s| !s.is_empty()) {
                    json!({
                        "op": "render.pdf",
                        "win": win,
                        "html": raw,
                    })
                } else {
                    let md = args["markdown"].as_str().unwrap_or_default();
                    let title = args["title"].as_str().unwrap_or("Document");
                    let base = args["baseDir"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(Path::new);
                    json!({
                        "op": "render.pdf",
                        "win": win,
                        "title": title,
                        "bodyHtml": markdown_body_html(md, base),
                    })
                };
                let output = args["outputPath"].as_str().unwrap_or_default();
                let res = backend.ask_shell(req);
                if res["ok"] != true {
                    return Err(res["error"]
                        .as_str()
                        .unwrap_or("PDF export failed")
                        .to_owned());
                }
                let encoded = res["pdf"].as_str().ok_or("Missing PDF output")?;
                let bytes = STANDARD.decode(encoded).map_err(|e| e.to_string())?;
                if !output.is_empty() {
                    document::write_whole(Path::new(output), &bytes).map_err(|e| e.to_string())?;
                    return Ok(json!({ "ok": true, "outputPath": output, "bytes": bytes.len() }));
                }
                Ok(json!({ "ok": true, "bytes": bytes.len(), "pdf": encoded }))
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_escaped_html_with_frontmatter_mermaid_and_math() {
        let md = "---\ntitle: Spec\nowner: Alice\n---\n\n# Hello <script>\n\n```mermaid\nflowchart LR\n  A --> B\n```\n\n$$E = mc^2$$\n";
        let html = markdown_to_html("Doc <1>", md, None);
        assert!(html.contains("<title>Doc &lt;1&gt;</title>"));
        assert!(html.contains("class=\"frontmatter\""));
        assert!(html.contains("<th>owner</th><td>Alice</td>"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("Hello <script>"));
        assert!(html.contains("class=\"mermaid\""));
        assert!(html.contains("class=\"math-display\""));
        assert!(html.contains("E = mc^2"));
    }
}
