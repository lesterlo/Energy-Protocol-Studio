//! Bounded, local UTF-8 XML. No DTD, custom entity resolver or external access.
use quick_xml::{NsReader, XmlVersion, events::Event, name::ResolveResult};
use std::collections::HashMap;

pub const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_ELEMENTS: usize = 200_000;
const MAX_DEPTH: usize = 64;
const SCL: &[u8] = b"http://www.iec.ch/61850/2003/SCL";

#[derive(Default)]
pub struct Node {
    pub name: String,
    attrs: HashMap<String, String>,
    pub children: Vec<Node>,
    pub text: String,
}

impl Node {
    pub fn attr(&self, name: &str) -> &str {
        self.attrs.get(name).map(String::as_str).unwrap_or_default()
    }

    pub fn children<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Self> {
        self.children.iter().filter(move |n| n.name == name)
    }
}

pub fn read(xml: &str) -> Result<Node, String> {
    if xml.len() > MAX_BYTES {
        return Err("SCL exceeds 16 MiB".into());
    }
    if xml
        .chars()
        .any(|c| c.is_ascii_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err("Invalid character in XML".into());
    }
    let mut reader = NsReader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    reader.config_mut().check_comments = true;
    let mut stack = Vec::<Node>::new();
    let mut root = None;
    let mut count = 0;
    let mut attributes = 0;
    loop {
        let (ns, event) = reader.read_resolved_event().map_err(|e| e.to_string())?;
        let text = match event {
            Event::DocType(_) => return Err("DTDs and external entities are forbidden".into()),
            Event::Start(e) => {
                count += 1;
                if count > MAX_ELEMENTS || stack.len() >= MAX_DEPTH {
                    return Err("SCL exceeds 200000 elements or 64 levels".into());
                }
                let mut node = Node::default();
                match ns {
                    ResolveResult::Bound(uri) if uri.as_ref() == SCL => {
                        node.name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                    }
                    ResolveResult::Unknown(_) => return Err("Unbound XML namespace".into()),
                    _ => {} // Foreign elements cannot introduce SCL children into a known path.
                }
                if stack.is_empty() && (root.is_some() || node.name != "SCL") {
                    return Err("Expected one SCL root in the IEC 61850 namespace".into());
                }
                for (i, attr) in e.attributes().enumerate() {
                    attributes += 1;
                    if i >= 128 || attributes > 500_000 {
                        return Err("Too many XML attributes".into());
                    }
                    let attr = attr.map_err(|e| e.to_string())?;
                    if attr.value.contains(&b'<') {
                        return Err("Invalid XML attribute".into());
                    }
                    let value = attr
                        .normalized_value(XmlVersion::Implicit1_0)
                        .map_err(|e| e.to_string())?;
                    if attr.key.prefix().is_none() {
                        let key = String::from_utf8_lossy(attr.key.as_ref()).into_owned();
                        if value.len() > 256 && !matches!(key.as_str(), "desc" | "xmlns") {
                            return Err("XML attribute exceeds 256 bytes".into());
                        }
                        node.attrs.insert(key, value.into_owned());
                    }
                }
                stack.push(node);
                continue;
            }
            Event::End(_) => {
                let node = stack.pop().ok_or("Unmatched XML end tag")?;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                } else {
                    root = Some(node);
                }
                continue;
            }
            Event::Text(t) => t.decode().map_err(|e| e.to_string())?.into_owned(),
            Event::CData(t) if !stack.is_empty() => {
                t.decode().map_err(|e| e.to_string())?.into_owned()
            }
            Event::GeneralRef(r) if !stack.is_empty() => {
                match r.resolve_char_ref().map_err(|e| e.to_string())? {
                    Some(c) => c.to_string(),
                    None => quick_xml::escape::resolve_predefined_entity(
                        &r.decode().map_err(|e| e.to_string())?,
                    )
                    .ok_or("Unknown entity")?
                    .to_string(),
                }
            }
            Event::Decl(d) if count == 0 => {
                d.version().map_err(|e| e.to_string())?;
                if let Some(encoding) = d.encoding()
                    && !encoding
                        .map_err(|e| e.to_string())?
                        .eq_ignore_ascii_case(b"utf-8")
                {
                    return Err("Only UTF-8 SCL files are supported".into());
                }
                continue;
            }
            Event::PI(_) | Event::Comment(_) => continue,
            Event::Eof if stack.is_empty() => return root.ok_or_else(|| "Missing SCL root".into()),
            _ => return Err("Invalid or incomplete XML".into()),
        };
        if let Some(node) = stack.last_mut() {
            if node.name == "P" {
                node.text.push_str(&text);
            }
        } else if !text.trim().is_empty() {
            return Err("Unexpected text outside SCL".into());
        }
    }
}
