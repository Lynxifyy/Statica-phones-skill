#[derive(Debug, Clone, Default)]
pub struct Node {
    pub text: String,
    pub desc: String,
    pub class: String,
    pub id: String,
    pub package: String,
    pub clickable: bool,
    pub focused: bool,
    pub scrollable: bool,
    pub checkable: bool,
    pub checked: bool,
    pub enabled: bool,
    pub selected: bool,
    pub password: bool,
    pub bounds: (i32, i32, i32, i32),
    pub depth: usize,
}

impl Node {
    pub fn label(&self) -> &str {
        if !self.text.is_empty() {
            &self.text
        } else {
            &self.desc
        }
    }

    pub fn center(&self) -> (i32, i32) {
        let (x1, y1, x2, y2) = self.bounds;
        ((x1 + x2) / 2, (y1 + y2) / 2)
    }

    pub fn matches(&self, q: &str) -> bool {
        let q = q.to_lowercase();
        self.text.to_lowercase().contains(&q)
            || self.desc.to_lowercase().contains(&q)
            || self.id.to_lowercase().contains(&q)
    }

    pub fn exact(&self, q: &str) -> bool {
        self.text.eq_ignore_ascii_case(q) || self.desc.eq_ignore_ascii_case(q)
    }

    pub fn meaningful(&self) -> bool {
        !(self.text.is_empty() && self.desc.is_empty() && self.id.is_empty())
    }
}

/// Extract every `<node ...>` element while preserving tree depth. uiautomator
/// emits a nested hierarchy; we track `<node>`/`</node>` so callers can render
/// parent/child structure instead of a flat list. Attribute scanning avoids an
/// XML dependency.
pub fn parse(xml: &str) -> Vec<Node> {
    let mut nodes = Vec::new();
    let bytes = xml.as_bytes();
    let mut i = 0;
    let mut depth = 0usize;
    while i < bytes.len() {
        let rest = &xml[i..];
        if rest.starts_with("</node") {
            depth = depth.saturating_sub(1);
            i += rest.find('>').map(|p| p + 1).unwrap_or(rest.len());
            continue;
        }
        let Some(pos) = rest.find("<node") else {
            break;
        };
        let start = i + pos;
        let after = xml[start + 5..].chars().next();
        if !matches!(after, Some(c) if c == '>' || c == '/' || c.is_whitespace()) {
            i = start + 5;
            continue;
        }
        let mut j = start + 5;
        let mut quote = 0u8;
        while j < bytes.len() {
            let b = bytes[j];
            if quote == 0 {
                if b == b'"' || b == b'\'' {
                    quote = b;
                } else if b == b'>' {
                    break;
                }
            } else if b == quote {
                quote = 0;
            }
            j += 1;
        }
        if j >= bytes.len() {
            break;
        }
        let tag = &xml[start..j];
        let mut n = Node {
            depth,
            enabled: true,
            ..Node::default()
        };
        for (k, v) in attrs(tag) {
            match k.as_str() {
                "text" => n.text = unescape(&v),
                "content-desc" => n.desc = unescape(&v),
                "class" => n.class = v,
                "resource-id" => n.id = v,
                "package" => n.package = v,
                "clickable" => n.clickable = v == "true",
                "focused" => n.focused = v == "true",
                "scrollable" => n.scrollable = v == "true",
                "checkable" => n.checkable = v == "true",
                "checked" => n.checked = v == "true",
                "enabled" => n.enabled = v == "true",
                "selected" => n.selected = v == "true",
                "password" => n.password = v == "true",
                "bounds" => n.bounds = parse_bounds(&v).unwrap_or((0, 0, 0, 0)),
                _ => {}
            }
        }
        let self_closing = tag.trim_end().ends_with('/');
        nodes.push(n);
        if !self_closing {
            depth += 1;
        }
        i = j + 1;
    }
    nodes
}

fn attrs(tag: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let b = tag.as_bytes();
    let mut i = 0;
    // Skip "<name" so the tag name is not mistaken for the first attribute.
    while i < b.len() && b[i] != b' ' && b[i] != b'\t' && b[i] != b'\n' {
        i += 1;
    }
    while i < b.len() {
        while i < b.len() && (b[i] == b' ' || b[i] == b'\t' || b[i] == b'\n') {
            i += 1;
        }
        let ks = i;
        while i < b.len() && b[i] != b'=' && b[i] != b' ' && b[i] != b'>' {
            i += 1;
        }
        let key = tag[ks..i].to_string();
        while i < b.len() && b[i] != b'"' && b[i] != b'\'' {
            if b[i] == b'>' {
                break;
            }
            i += 1;
        }
        if i >= b.len() || b[i] == b'>' {
            if !key.is_empty() && key != "node" {
                out.push((key, String::new()));
            }
            continue;
        }
        let q = b[i];
        i += 1;
        let vs = i;
        while i < b.len() && b[i] != q {
            i += 1;
        }
        if !key.is_empty() && key != "node" {
            out.push((key, tag[vs..i.min(b.len())].to_string()));
        }
        i += 1;
    }
    out
}

fn parse_bounds(s: &str) -> Option<(i32, i32, i32, i32)> {
    let cleaned: String = s
        .chars()
        .map(|c| if c == '[' || c == ']' { ',' } else { c })
        .collect();
    let parts: Vec<i32> = cleaned
        .split(',')
        .filter(|p| !p.trim().is_empty())
        .filter_map(|p| p.trim().parse().ok())
        .collect();
    if parts.len() == 4 {
        Some((parts[0], parts[1], parts[2], parts[3]))
    } else {
        None
    }
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

pub fn find<'a>(nodes: &'a [Node], q: &str) -> Option<&'a Node> {
    nodes
        .iter()
        .find(|n| n.exact(q) && n.clickable)
        .or_else(|| nodes.iter().find(|n| n.exact(q)))
        .or_else(|| nodes.iter().find(|n| n.matches(q) && n.clickable))
        .or_else(|| nodes.iter().find(|n| n.matches(q)))
}

pub fn render(nodes: &[Node]) -> String {
    let mut out = String::new();
    for n in nodes {
        if !n.meaningful() {
            continue;
        }
        let (x1, y1, x2, y2) = n.bounds;
        out.push_str(&"  ".repeat(n.depth));
        out.push_str(&format!(
            "[{x1},{y1}][{x2},{y2}] {}{}{}{}",
            n.class.rsplit('.').next().unwrap_or(&n.class),
            if n.text.is_empty() { "".to_string() } else { format!(" text={:?}", n.text) },
            if n.desc.is_empty() { "".to_string() } else { format!(" desc={:?}", n.desc) },
            if n.id.is_empty() { "".to_string() } else { format!(" id={}", n.id) },
        ));
        for (on, name) in [
            (n.clickable, "clickable"),
            (n.focused, "focused"),
            (n.scrollable, "scrollable"),
            (n.checked, "checked"),
            (n.selected, "selected"),
            (n.password, "password"),
            (n.checkable, "checkable"),
        ] {
            if on {
                out.push(' ');
                out.push_str(name);
            }
        }
        if !n.enabled {
            out.push_str(" disabled");
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>
<hierarchy rotation="0">
  <node index="0" text="" resource-id="android:id/decor_content_parent" class="android.widget.FrameLayout" package="com.example" content-desc="" clickable="false" focused="false" enabled="true" bounds="[0,0][1080,2400]">
    <node index="0" text="Statica Phone OK" resource-id="" class="android.widget.TextView" package="com.example" content-desc="" clickable="false" focused="false" enabled="true" bounds="[48,96][1032,194]" />
    <node index="1" text="TAP ME" resource-id="com.example:id/button" class="android.widget.Button" package="com.example" content-desc="tap counter" clickable="true" focused="false" enabled="true" scrollable="false" bounds="[48,271][1032,397]" />
  </node>
</hierarchy>"#;

    #[test]
    fn parses_text_bounds_and_flags() {
        let nodes = parse(XML);
        assert_eq!(nodes.len(), 3);
        let title = nodes.iter().find(|n| n.text == "Statica Phone OK").unwrap();
        assert_eq!(title.bounds, (48, 96, 1032, 194));
        assert!(title.enabled);
        let button = nodes.iter().find(|n| n.text == "TAP ME").unwrap();
        assert!(button.clickable);
        assert_eq!(button.center(), (540, 334));
    }

    #[test]
    fn preserves_hierarchy_depth() {
        let nodes = parse(XML);
        assert_eq!(nodes[0].depth, 0);
        assert_eq!(nodes[1].depth, 1);
        assert_eq!(nodes[2].depth, 1);
    }

    #[test]
    fn parses_extended_attributes() {
        let xml = r#"<node text="row" class="android.widget.ListView" scrollable="true" checkable="true" checked="true" selected="true" enabled="false" password="true" bounds="[0,0][10,10]"/>"#;
        let n = &parse(xml)[0];
        assert!(n.scrollable && n.checkable && n.checked && n.selected && n.password);
        assert!(!n.enabled);
        let rendered = render(&parse(xml));
        assert!(rendered.contains("scrollable"));
        assert!(rendered.contains("disabled"));
    }

    #[test]
    fn finds_clickable_match_by_text_desc_or_id() {
        let nodes = parse(XML);
        assert_eq!(ui_find_label(&nodes, "TAP ME"), Some((540, 334)));
        assert_eq!(ui_find_label(&nodes, "tap counter"), Some((540, 334)));
        assert_eq!(ui_find_label(&nodes, "button"), Some((540, 334)));
        assert_eq!(ui_find_label(&nodes, "nope"), None);
    }

    fn ui_find_label(nodes: &[Node], q: &str) -> Option<(i32, i32)> {
        find(nodes, q).map(|n| n.center())
    }

    #[test]
    fn unescapes_entities() {
        let xml = r#"<node text="a &amp; b &lt;c&gt;" content-desc="&quot;q&quot;" class="x" bounds="[0,0][1,1]"/>"#;
        let nodes = parse(xml);
        assert_eq!(nodes[0].text, "a & b <c>");
        assert_eq!(nodes[0].desc, "\"q\"");
    }
}
