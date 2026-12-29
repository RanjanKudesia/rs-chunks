//! Where an `.odt` file says its pages break: the soft page breaks its writer
//! saved, and styles with `fo:break-before` / `fo:break-after`.

use std::collections::HashMap;

use quick_xml::events::Event;

use super::text::{attr, local};

#[derive(Debug, Clone, Default)]
struct Style {
    parent: Option<String>,
    before: Option<bool>,
    after: Option<bool>,
}

/// The styles of `styles.xml` and `content.xml`, as far as breaks go.
#[derive(Debug, Default)]
pub(super) struct BreakStyles(HashMap<String, Style>);

impl BreakStyles {
    pub(super) fn read(&mut self, xml: &str) {
        let mut reader = quick_xml::Reader::from_str(xml);
        let mut name: Option<String> = None;
        while let Ok(event) = reader.read_event() {
            let (e, open) = match &event {
                Event::Start(e) => (e, true),
                Event::Empty(e) => (e, false),
                Event::Eof => break,
                _ => continue,
            };
            match local(e.name().as_ref()) {
                // Every style comes before these.
                b"body" | b"master-styles" => break,
                b"style" => {
                    let own = attr(e, b"style:name");
                    if let Some(own) = &own {
                        let style = Style {
                            parent: attr(e, b"style:parent-style-name"),
                            ..Style::default()
                        };
                        self.0.insert(own.clone(), style);
                    }
                    name = own.filter(|_| open);
                }
                b"paragraph-properties" | b"table-properties" => {
                    let Some(style) = name.as_ref().and_then(|n| self.0.get_mut(n)) else {
                        continue;
                    };
                    let page = |key: &[u8]| attr(e, key).map(|v| v == "page");
                    style.before = page(b"fo:break-before").or(style.before);
                    style.after = page(b"fo:break-after").or(style.after);
                }
                _ => {}
            }
        }
    }

    /// Whether the style breaks the page before and after what has it.
    pub(super) fn of(&self, name: Option<String>) -> (bool, bool) {
        let (mut before, mut after) = (None, None);
        let mut next = name.as_ref();
        // Bounded: parents can be made to go round.
        for _ in 0..16 {
            let Some(style) = next.and_then(|n| self.0.get(n)) else {
                break;
            };
            before = before.or(style.before);
            after = after.or(style.after);
            next = style.parent.as_ref();
        }
        (before == Some(true), after == Some(true))
    }
}
